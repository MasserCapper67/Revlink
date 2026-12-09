use clap::Parser;
use std::net::SocketAddr;
use revlink_server::{Server, ServerConfig};

/// Self-hosted lobby and relay server for revlink.
///
/// Open the chosen port for both TCP and UDP.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Address to listen on (TCP and UDP).
    #[arg(long, default_value_t = ServerConfig::default().bind)]
    bind: SocketAddr,
    /// Name shown to players.
    #[arg(long, default_value_t = ServerConfig::default().name)]
    name: String,
    /// Require this password from every player.
    #[arg(long, env = "REVLINK_PASSWORD")]
    password: Option<String>,
    #[arg(long, default_value_t = ServerConfig::default().max_clients)]
    max_clients: usize,
    #[arg(long, default_value_t = ServerConfig::default().max_rooms)]
    max_rooms: usize,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().with_env_filter(
        tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
    ).init();
    let args = Args::parse();
    let server = Server::bind(ServerConfig {
        bind: args.bind,
        name: args.name,
        password: args.password.filter(|p| !p.is_empty()),
        max_clients: args.max_clients,
        max_rooms: args.max_rooms,
    })
    .await?;
    tracing::info!("listening on {} (tcp+udp)", server.local_addr()?);
    tokio::select! {
        result = server.run() => result?,
        _ = tokio::signal::ctrl_c() => tracing::info!("shutting down"),
    }
    Ok(())
}
