use clap::Parser;

use appd::{Config, Core, Paths};

/// The Core daemon.
#[derive(Parser)]
#[command(version, about)]
struct Args {
    /// Speak Pi-compatible RPC on stdin/stdout instead of serving the socket (ARC-013).
    #[arg(long)]
    stdio: bool,
    /// Workspace for --stdio mode.
    #[arg(long, default_value = ".")]
    cwd: String,
    /// Model for --stdio mode (`provider/model` or a model of the coder role's provider).
    #[arg(long)]
    model: Option<String>,
    /// Run as a Node Agent for distributed inference (INF-001). Not implemented yet.
    #[arg(long)]
    node: bool,
    /// Socket path or pipe name; defaults to the per-user endpoint.
    #[arg(long)]
    endpoint: Option<String>,
    /// Also accept paired Shells over WebSocket with mutual TLS on this
    /// address (ARC-004), e.g. `0.0.0.0:7443` for the LAN, or
    /// `127.0.0.1:7443` for a Core inside Termux (ADR 0008).
    #[arg(long, value_name = "HOST:PORT")]
    listen: Option<std::net::SocketAddr>,
    /// With --listen: open a pairing code at start and print it with its QR
    /// link. The code comes from APPD_PAIR_CODE if set (so it never shows in
    /// the process list), otherwise it is random.
    #[arg(long, requires = "listen")]
    pair: bool,
    /// Print where config, data and the socket live, then exit.
    #[arg(long)]
    print_paths: bool,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    // Logs go to stderr so --stdio keeps stdout for the protocol.
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("APPD_LOG")
                .unwrap_or_else(|_| "info".into()),
        )
        .with_writer(std::io::stderr)
        .init();
    let paths = Paths::discover();
    if args.print_paths {
        println!("config:   {}", paths.config_file().display());
        println!("sessions: {}", paths.sessions().display());
        println!("endpoint: {}", paths.endpoint());
        println!("pairing:  {}", paths.pairing().display());
        return Ok(());
    }
    if args.node {
        anyhow::bail!("node mode (INF-001) is not implemented yet");
    }
    let config = Config::load(&paths.config_file())?;
    let endpoint = args.endpoint.clone().unwrap_or_else(|| paths.endpoint());
    let core = Core::new(paths, config);
    if args.stdio {
        return appd::pi_rpc::run(
            core,
            args.cwd,
            args.model,
            tokio::io::stdin(),
            tokio::io::stdout(),
        )
        .await;
    }
    let serve = appd::server::serve_local(core.clone(), &endpoint);
    let remote = async {
        let Some(addr) = args.listen else {
            return std::future::pending().await;
        };
        let listener = tokio::net::TcpListener::bind(addr).await?;
        if let Some(p) = core.pairing() {
            p.set_addresses(core_pair::server::advertised_addresses(
                listener.local_addr()?,
            ));
        }
        if args.pair {
            print_offer(&core)?;
        }
        appd::server::serve_remote(core.clone(), listener).await
    };
    tokio::select! {
        r = serve => r,
        r = remote => r,
        _ = tokio::signal::ctrl_c() => {
            tracing::info!("shutting down");
            core.abort_all();
            #[cfg(unix)]
            let _ = std::fs::remove_file(&endpoint);
            Ok(())
        }
    }
}

/// Opens a pairing code and prints it for the person pairing.
fn print_offer(core: &Core) -> anyhow::Result<()> {
    let code = std::env::var(PAIR_CODE_ENV).ok().filter(|c| !c.is_empty());
    let pairing = core
        .pairing()
        .ok_or_else(|| anyhow::anyhow!("pairing state is unavailable"))?;
    let o = pairing.open_offer(code.as_deref())?;
    let mins = o.expires_at_ms.saturating_sub(now_ms()).div_ceil(60_000);
    println!(
        "Pairing code: {} {} (valid for {mins} min, one device)",
        &o.code[..3],
        &o.code[3..]
    );
    println!("Core fingerprint: {}", o.core_fingerprint.short());
    if let Some(uri) = o.uri() {
        println!("Pairing link: {uri}");
    }
    Ok(())
}

/// Lets the Android Shell choose the code when it starts a Core in Termux.
const PAIR_CODE_ENV: &str = "APPD_PAIR_CODE";

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
