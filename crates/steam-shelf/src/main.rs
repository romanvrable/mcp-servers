mod config;
mod library;
mod names;
mod scrub;
mod server;
mod steam;

use std::net::SocketAddr;

use axum::Router;
use axum::routing::get;
use clap::{Parser, Subcommand};
use mcp_common::cache;
use mcp_common::http::{healthcheck, init_tracing, shutdown};
use mcp_common::proxy;
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use tokio_util::sync::CancellationToken;

use crate::config::{ServeConfig, health_url, upstream_url};
use crate::server::{App, Shelf};
use crate::steam::SteamClient;

#[derive(Parser)]
#[command(
    name = "steam-shelf",
    version,
    about = "Read-only Steam owned-games and wishlist MCP"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Serve Streamable HTTP. Bind address defaults to 127.0.0.1:3022.
    Serve,
    /// MCP stdio proxy to the running HTTP server. Does not read the API key.
    Stdio,
    /// GET the health URL and exit. Does not call Steam.
    Healthcheck,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    init_tracing();
    match cli.command {
        Commands::Serve => serve().await?,
        Commands::Stdio => proxy::run(&upstream_url())
            .await
            .map_err(anyhow::Error::msg)?,
        Commands::Healthcheck => healthcheck(&health_url()).await?,
    }
    Ok(())
}

async fn serve() -> anyhow::Result<()> {
    let config = ServeConfig::from_env().map_err(anyhow::Error::msg)?;
    let cache = crate::cache::DiskCache::new(&config.cache_dir);
    let configured = config.credentials.is_ok();
    let steam = match config.credentials {
        Ok((key, steam_id)) => {
            let client = SteamClient::new(key, steam_id, cache).map_err(anyhow::Error::msg)?;
            match client.wishlist_method_advertised().await {
                Ok(present) => {
                    tracing::info!(
                        wishlist_method_advertised = present,
                        "supported API list checked"
                    )
                }
                Err(err) => tracing::warn!(
                    error = %err,
                    "could not read GetSupportedAPIList; wishlist calls will still be attempted"
                ),
            }
            Ok(client)
        }
        Err(reason) => {
            tracing::warn!(%reason, "steam-shelf starting without Steam credentials; tool calls will return setup instructions");
            Err(reason)
        }
    };
    let shelf = Shelf::new(App { steam });
    let cancel = CancellationToken::new();
    let service = StreamableHttpService::new(
        {
            let shelf = shelf.clone();
            move || Ok(shelf.clone())
        },
        LocalSessionManager::default().into(),
        StreamableHttpServerConfig::default()
            .with_json_response(true)
            .with_allowed_hosts(config.allowed_hosts.clone())
            .with_cancellation_token(cancel.child_token()),
    );
    let app = Router::new()
        .route(
            "/health",
            get(move || async move {
                axum::Json(serde_json::json!({"ok": true, "configured": configured}))
            }),
        )
        .nest_service("/mcp", service);
    let listener = tokio::net::TcpListener::bind(config.bind).await?;
    tracing::info!(%config.bind, configured, "steam-shelf listening");
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown(cancel))
        .await?;
    Ok(())
}

#[allow(dead_code)]
fn _bind_hint(addr: SocketAddr) -> SocketAddr {
    addr
}
