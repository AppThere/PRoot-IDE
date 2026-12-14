//! `app`: the terminal Shell (ARC-001).

mod client;
mod pairing;
mod text_surface;

use std::io::Write;
use std::path::PathBuf;

use anyhow::Context;
use clap::{Parser, Subcommand};
use core_protocol::rpc::Message;
use core_protocol::{
    ModelListResult, SessionEvent, SessionEventParams, SessionInfo, SessionListResult,
    SessionState, ToolStatus, TranscriptItem, methods, notifications,
};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::mpsc;

use client::Client;
use text_surface::{Input, Surfaces, set_pointer};

#[derive(Parser)]
#[command(version, about = "Terminal Shell for the agentic IDE")]
struct Cli {
    /// Host a Core in this process even if appd is running.
    #[arg(long, global = true)]
    embedded: bool,
    /// Use a paired Core (by the name or address shown in `app cores`)
    /// instead of the local one (ARC-004).
    #[arg(long, global = true, value_name = "NAME")]
    core: Option<String>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Chat with an agent in a workspace.
    Chat {
        #[arg(long, default_value = ".")]
        cwd: PathBuf,
        /// `provider/model`, or a model name for the coder role's provider.
        #[arg(long)]
        model: Option<String>,
        /// read_only, ask, sandboxed_auto or unrestricted.
        #[arg(long, default_value = "ask")]
        mode: String,
        /// Send one prompt, answer any questions, then exit when the agent is idle.
        #[arg(short, long)]
        prompt: Option<String>,
    },
    /// List sessions hosted by the Core.
    Sessions,
    /// Show the Core's version, platform and models.
    Status,
    /// Plan how a model would run on the reference device cluster (section 7).
    Plan {
        /// A GGUF file to plan for.
        gguf: Option<PathBuf>,
        /// Or a synthetic dense model: billions of parameters.
        #[arg(long, default_value_t = 24.0)]
        params: f64,
        #[arg(long, default_value_t = 4.0)]
        bits: f64,
        #[arg(long, default_value_t = 16384)]
        ctx: u64,
        /// JSON file with a list of nodes; defaults to the reference cluster.
        #[arg(long)]
        nodes: Option<PathBuf>,
    },
    /// Pair this terminal with a Core on another machine (ARC-004). Takes the
    /// `proot-ide://pair` link the Core printed, or its HOST:PORT and the code.
    Pair {
        /// Pairing link, or HOST[:PORT] of the Core's listener.
        target: String,
        /// The six-digit code shown by the Core (read from the link if it has one).
        #[arg(long)]
        code: Option<String>,
        /// What the Core should call this device.
        #[arg(long)]
        name: Option<String>,
        /// What this terminal should call the Core (default: its address).
        #[arg(long = "as", value_name = "NAME")]
        alias: Option<String>,
    },
    /// List the Cores this terminal has paired with, or forget one.
    Cores {
        #[arg(long, value_name = "NAME")]
        forget: Option<String>,
    },
    /// Open a pairing code on this machine's Core for a new device.
    PairCode {
        /// Use these six digits instead of a random code.
        #[arg(long)]
        code: Option<String>,
    },
    /// List devices paired with the Core, or revoke one (SEC-030).
    Devices {
        #[arg(long, value_name = "DEVICE_ID")]
        revoke: Option<String>,
    },
    /// Identify a GitLab, Gitea or Forgejo instance.
    Forge {
        url: String,
        /// Environment variable holding an access token.
        #[arg(long)]
        token_env: Option<String>,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let via = client::Via {
        embedded: cli.embedded,
        core: cli.core.clone(),
    };
    match cli.cmd {
        Cmd::Chat {
            cwd,
            model,
            mode,
            prompt,
        } => chat(&via, cwd, model, mode, prompt).await,
        Cmd::Sessions => {
            let (c, _) = Client::connect(&via).await?;
            c.hello().await?;
            let list: SessionListResult = c.call(methods::SESSION_LIST, json!({})).await?;
            if list.sessions.is_empty() {
                println!("No sessions on {}.", c.endpoint);
            }
            for s in list.sessions {
                println!(
                    "{}  {:<16} {:<10} {}  {}",
                    s.session_id,
                    s.state.as_str(),
                    s.permission_mode.as_str(),
                    s.cwd,
                    s.title
                );
            }
            Ok(())
        }
        Cmd::Status => {
            let (c, _) = Client::connect(&via).await?;
            let h = c.hello().await?;
            println!(
                "Core {} on {} ({}), protocol {}",
                h.core_version, h.platform, c.endpoint, h.protocol_version
            );
            if h.local_only {
                println!("Local only: cloud providers are refused.");
            }
            let models: ModelListResult = c.call(methods::MODELS_LIST, json!({})).await?;
            for m in models.models {
                println!(
                    "  {:<28} {:<10} {}{}",
                    m.id,
                    m.provider,
                    m.roles.join(","),
                    if m.local { "" } else { "  (cloud)" }
                );
            }
            Ok(())
        }
        Cmd::Plan {
            gguf,
            params,
            bits,
            ctx,
            nodes,
        } => plan(gguf, params, bits, ctx, nodes),
        Cmd::Pair {
            target,
            code,
            name,
            alias,
        } => pairing::pair(&target, code, name, alias).await,
        Cmd::Cores { forget } => pairing::cores(forget),
        Cmd::PairCode { code } => {
            let (c, _) = Client::connect(&via).await?;
            c.hello().await?;
            pairing::pair_code(&c, code).await
        }
        Cmd::Devices { revoke } => {
            let (c, _) = Client::connect(&via).await?;
            c.hello().await?;
            pairing::devices(&c, revoke).await
        }
        Cmd::Forge { url, token_env } => {
            let cred = match token_env {
                Some(v) => core_forge::Credential::Token(
                    std::env::var(&v).with_context(|| format!("${v} is not set"))?,
                ),
                None => core_forge::Credential::None,
            };
            let f = core_forge::connect(&url, cred, &Default::default()).await?;
            let i = f.instance();
            println!("{:?} {} at {}", i.kind, i.version, i.base_url);
            println!("{:#?}", i.capabilities);
            Ok(())
        }
    }
}

fn plan(
    gguf: Option<PathBuf>,
    params: f64,
    bits: f64,
    ctx: u64,
    nodes: Option<PathBuf>,
) -> anyhow::Result<()> {
    use core_infer::plan::{PlanRequest, gb, reference_cluster};
    use core_infer::{ModelProfile, gguf::Gguf};
    let model = match gguf {
        Some(p) => ModelProfile::from_gguf(&Gguf::open(&p)?)?,
        None => ModelProfile::synthetic_dense(params, bits, 40, 5120, 8, 32),
    };
    let nodes = match nodes {
        Some(p) => serde_json::from_slice(&std::fs::read(p)?)?,
        None => reference_cluster(),
    };
    println!(
        "Model: {} layers, {:.1} GB of weights",
        model.n_layers(),
        model.weight_bytes() as f64 / gb(1.0) as f64
    );
    let planning = core_infer::plan(
        &model,
        &nodes,
        &PlanRequest {
            ctx,
            ..Default::default()
        },
    );
    for r in &planning.rejected {
        println!("  excluded {}: {}", r.node, r.reason);
    }
    if planning.plans.is_empty() {
        println!("Nothing fits, even at the smallest context.");
    }
    for (i, p) in planning.plans.iter().take(5).enumerate() {
        println!(
            "{}{:?}: {:.1} tok/s generation, {:.0} tok/s prompt, ctx {} ({})",
            if i == 0 { "* " } else { "  " },
            p.kind,
            p.predicted_gen_tps,
            p.predicted_pp_tps,
            p.ctx,
            p.kv_type.flag()
        );
        for a in &p.nodes {
            let used = a.vram_bytes as f64 / a.vram_budget.max(1) as f64;
            let bar = "#".repeat((used * 20.0).round() as usize);
            println!(
                "    {:<16} layers {:>3}..{:<3} [{bar:<20}] {:.1}/{:.1} GB",
                a.node,
                a.first_layer,
                a.first_layer + a.layers,
                a.vram_bytes as f64 / gb(1.0) as f64,
                a.vram_budget as f64 / gb(1.0) as f64
            );
        }
        for w in &p.warnings {
            println!("    ! {w}");
        }
    }
    Ok(())
}

async fn chat(
    via: &client::Via,
    cwd: PathBuf,
    model: Option<String>,
    mode: String,
    once: Option<String>,
) -> anyhow::Result<()> {
    let (c, mut notes) = Client::connect(via).await?;
    c.hello().await?;
    // On a paired Core the workspace is a path on that machine.
    let cwd = if via.core.is_some() {
        cwd
    } else {
        cwd.canonicalize()
            .with_context(|| format!("workspace {}", cwd.display()))?
    };
    let info: SessionInfo = c
        .call(
            methods::SESSION_CREATE,
            json!({"cwd": cwd.to_string_lossy(), "model": model, "permissionMode": mode}),
        )
        .await?;
    let sid = info.session_id.clone();
    eprintln!(
        "Session {} with {} in {} ({}). /help for commands.",
        &sid[..8.min(sid.len())],
        info.model,
        info.cwd,
        c.endpoint
    );
    let mut stdin = BufReader::new(tokio::io::stdin()).lines();
    let mut surfaces = Surfaces::default();
    let mut running = false;
    if let Some(p) = &once {
        c.call_value(
            methods::SESSION_PROMPT,
            json!({"sessionId": sid, "text": p}),
        )
        .await?;
        running = true;
    } else {
        prompt_marker();
    }
    loop {
        tokio::select! {
            line = stdin.next_line(), if once.is_none() => {
                let Some(line) = line? else { break };
                let line = line.trim();
                if line.is_empty() { prompt_marker(); continue; }
                if !command(&c, &sid, line).await? { break; }
            }
            note = notes.recv() => {
                let Some(note) = note else { eprintln!("Disconnected from the Core."); break };
                match render(&note, &sid, &mut surfaces) {
                    Rendered::Idle => {
                        running = false;
                        if once.is_some() { break; }
                        prompt_marker();
                    }
                    Rendered::Running => running = true,
                    Rendered::Ask(id) => {
                        if let Some(s) = surfaces.take(&id) {
                            answer(&c, &sid, s, &mut stdin, &mut notes).await?;
                        }
                    }
                    Rendered::Nothing => {}
                }
            }
        }
    }
    if running {
        eprintln!("The agent is still running in the Core; reattach from another Shell.");
    }
    Ok(())
}

fn prompt_marker() {
    print!("\n> ");
    let _ = std::io::stdout().flush();
}

/// Handles one input line. Returns false to quit.
async fn command(c: &Client, sid: &str, line: &str) -> anyhow::Result<bool> {
    let (cmd, rest) = line.split_once(' ').unwrap_or((line, ""));
    match cmd {
        "/quit" | "/exit" => return Ok(false),
        "/help" => {
            println!(
                "/steer <text>   guide the running turn\n/abort          stop the running turn\n/mode <m>       read_only | ask | sandboxed_auto | unrestricted\n/quit           leave (the session keeps running in appd)"
            );
            prompt_marker();
        }
        "/abort" => {
            c.call_value(methods::SESSION_ABORT, json!({"sessionId": sid}))
                .await?;
        }
        "/steer" => {
            c.call_value(
                methods::SESSION_STEER,
                json!({"sessionId": sid, "text": rest}),
            )
            .await?;
        }
        "/mode" => match c
            .call_value(
                methods::SESSION_SET_PERMISSION_MODE,
                json!({"sessionId": sid, "mode": rest.trim()}),
            )
            .await
        {
            Ok(_) => println!("Permission mode: {}", rest.trim()),
            Err(e) => println!("{e}"),
        },
        _ => {
            let r = c
                .call_value(
                    methods::SESSION_PROMPT,
                    json!({"sessionId": sid, "text": line}),
                )
                .await?;
            if r["disposition"] == "queued" {
                println!("(queued as a follow-up)");
            }
        }
    }
    Ok(true)
}

enum Rendered {
    Nothing,
    Running,
    Idle,
    Ask(String),
}

fn render(note: &Message, sid: &str, surfaces: &mut Surfaces) -> Rendered {
    let params = note.params.clone().unwrap_or(Value::Null);
    if params["sessionId"] != sid {
        return Rendered::Nothing;
    }
    match note.method.as_deref() {
        Some(notifications::A2UI_MESSAGE) => match surfaces.apply(&params["message"]) {
            Some(id) => Rendered::Ask(id),
            None => Rendered::Nothing,
        },
        Some(notifications::SESSION_EVENT) => {
            let Ok(p) = serde_json::from_value::<SessionEventParams>(params) else {
                return Rendered::Nothing;
            };
            let mut out = std::io::stdout();
            match p.event {
                SessionEvent::TextDelta(d) => {
                    let _ = write!(out, "{}", d.delta);
                }
                SessionEvent::ItemAdded(i) => match i.item {
                    TranscriptItem::ToolCall(t) => {
                        let args = t
                            .arguments
                            .as_object()
                            .and_then(|o| o.values().next())
                            .map(|v| {
                                v.as_str()
                                    .map(String::from)
                                    .unwrap_or_else(|| v.to_string())
                            })
                            .unwrap_or_default();
                        let args: String =
                            args.lines().next().unwrap_or("").chars().take(80).collect();
                        let _ = write!(out, "\n  → {} {}", t.tool_name, args);
                    }
                    TranscriptItem::Notice(n) => {
                        let _ = write!(out, "\n  [{}] {}", n.level.as_str(), n.text);
                    }
                    TranscriptItem::AssistantMessage(_) => {
                        let _ = writeln!(out);
                    }
                    _ => {}
                },
                SessionEvent::ToolUpdated(t) => {
                    let mark = match t.status {
                        ToolStatus::Succeeded => "✓",
                        ToolStatus::Failed => "✗",
                        ToolStatus::Denied => "denied",
                        _ => "",
                    };
                    if !mark.is_empty() {
                        let _ = write!(out, "  {mark}");
                    }
                }
                SessionEvent::StateChanged(s) => {
                    let _ = out.flush();
                    return match s.state {
                        SessionState::Idle => Rendered::Idle,
                        SessionState::Error => {
                            println!("\n  [error] {}", s.reason.unwrap_or_default());
                            Rendered::Idle
                        }
                        SessionState::PausedBudget => {
                            println!("\n  [paused] token budget reached");
                            Rendered::Nothing
                        }
                        _ => Rendered::Running,
                    };
                }
                _ => {}
            }
            let _ = out.flush();
            Rendered::Nothing
        }
        _ => Rendered::Nothing,
    }
}

/// Asks the user to fill in and answer a surface in the terminal.
async fn answer(
    c: &Client,
    sid: &str,
    mut s: text_surface::TextSurface,
    stdin: &mut tokio::io::Lines<BufReader<tokio::io::Stdin>>,
    _notes: &mut mpsc::Receiver<Message>,
) -> anyhow::Result<()> {
    let (lines, inputs, actions) = s.layout();
    println!("\n┌ {}", lines.first().cloned().unwrap_or_default());
    for l in lines.iter().skip(1) {
        println!("│ {l}");
    }
    let mut read = async |q: &str| -> anyhow::Result<String> {
        print!("│ {q} ");
        std::io::stdout().flush()?;
        Ok(stdin
            .next_line()
            .await?
            .unwrap_or_default()
            .trim()
            .to_string())
    };
    for input in &inputs {
        match input {
            Input::Choice {
                path,
                options,
                multiple,
            } => {
                for (i, (label, _)) in options.iter().enumerate() {
                    println!("│   {}. {label}", i + 1);
                }
                let picked = read(if *multiple {
                    "Choose (e.g. 1,3):"
                } else {
                    "Choose:"
                })
                .await?;
                let chosen: Vec<Value> = picked
                    .split(',')
                    .filter_map(|n| n.trim().parse::<usize>().ok())
                    .filter_map(|n| options.get(n.wrapping_sub(1)).map(|o| o.1.clone()))
                    .collect();
                // ChoicePicker binds a list of selected values.
                set_pointer(&mut s.data, path, json!(chosen));
            }
            Input::Text { path, label } => {
                let v = read(&format!("{label}:")).await?;
                set_pointer(&mut s.data, path, json!(v));
            }
            Input::Check { path, label } => {
                let v = read(&format!("{label}? [y/N]")).await?;
                set_pointer(&mut s.data, path, json!(v.eq_ignore_ascii_case("y")));
            }
        }
    }
    let labels: Vec<String> = actions
        .iter()
        .enumerate()
        .map(|(i, a)| format!("{}) {}", i + 1, a.label))
        .collect();
    let action = loop {
        let pick = read(&format!("{}:", labels.join("  "))).await?;
        if let Some(a) = pick
            .parse::<usize>()
            .ok()
            .and_then(|n| actions.get(n.wrapping_sub(1)))
        {
            break a.clone();
        }
        if let Some(a) = actions
            .iter()
            .find(|a| a.label.eq_ignore_ascii_case(&pick) || a.name == pick)
        {
            break a.clone();
        }
    };
    println!("└ {}", action.label);
    let context = s.resolve(&action.context);
    c.call_value(
        methods::A2UI_ACTION,
        json!({"sessionId": sid, "surfaceId": s.id, "name": action.name, "context": context}),
    )
    .await?;
    Ok(())
}
