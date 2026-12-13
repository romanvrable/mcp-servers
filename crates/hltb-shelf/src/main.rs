mod config;
mod hltb;
mod names;
mod server;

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
use crate::hltb::HltbClient;
use crate::server::{App, HltbShelf};

#[derive(Parser)]
#[command(
    name = "hltb-shelf",
    version,
    about = "Read-only HowLongToBeat completion-time MCP"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Serve Streamable HTTP. Bind address defaults to 127.0.0.1:3026.
    Serve,
    /// MCP stdio proxy to the running HTTP server.
    Stdio,
    /// GET the health URL and exit. Does not call HowLongToBeat.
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
    let hltb = HltbClient::new(cache).map_err(anyhow::Error::msg)?;
    let shelf = HltbShelf::new(App { hltb });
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
            get(|| async { axum::Json(serde_json::json!({ "ok": true })) }),
        )
        .nest_service("/mcp", service);
    let listener = tokio::net::TcpListener::bind(config.bind).await?;
    tracing::info!(%config.bind, "hltb-shelf listening");
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown(cancel))
        .await?;
    Ok(())
}
