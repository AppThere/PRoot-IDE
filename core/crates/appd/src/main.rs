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
    tokio::select! {
        r = serve => r,
        _ = tokio::signal::ctrl_c() => {
            tracing::info!("shutting down");
            core.abort_all();
            #[cfg(unix)]
            let _ = std::fs::remove_file(&endpoint);
            Ok(())
        }
    }
}
