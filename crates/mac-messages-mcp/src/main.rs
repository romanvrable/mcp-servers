mod applescript;
mod attributed;
mod config;
mod fuzzy;
mod messages;
mod server;

use axum::Router;
use axum::routing::get;
use clap::{Parser, Subcommand};
use mcp_common::http::{healthcheck, init_tracing, shutdown};
use mcp_common::proxy;
use rmcp::ServiceExt;
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use tokio_util::sync::CancellationToken;

use crate::config::{ServeConfig, health_url, upstream_url};
use crate::messages::MessagesBridge;
use crate::server::MacMessagesServer;

#[derive(Parser)]
#[command(
    name = "mac-messages-mcp",
    version,
    about = "Rust MCP server for macOS Messages (chat.db, AddressBook contacts, fuzzy search, AppleScript send)"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Run MCP directly over stdio (default when no subcommand is given).
    Stdio,
    /// Serve Streamable HTTP. Bind address defaults to 127.0.0.1:3028.
    Serve,
    /// MCP stdio proxy to a running HTTP mac-messages-mcp instance.
    Proxy,
    /// GET the health URL and exit.
    Healthcheck,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    init_tracing();
    match cli.command.unwrap_or(Commands::Stdio) {
        Commands::Stdio => run_stdio().await?,
        Commands::Serve => serve().await?,
        Commands::Proxy => proxy::run(&upstream_url())
            .await
            .map_err(anyhow::Error::msg)?,
        Commands::Healthcheck => healthcheck(&health_url()).await?,
    }
    Ok(())
}

async fn run_stdio() -> anyhow::Result<()> {
    let bridge = MessagesBridge::from_env();
    let db_present = bridge.db_exists();
    tracing::info!(db_present, "mac-messages-mcp running on stdio");
    let server = MacMessagesServer::new(bridge);
    let running = server.serve(rmcp::transport::stdio()).await?;
    running.waiting().await?;
    Ok(())
}

async fn serve() -> anyhow::Result<()> {
    let config = ServeConfig::from_env().map_err(anyhow::Error::msg)?;
    let bridge = MessagesBridge::from_env();
    let db_present = bridge.db_exists();
    let server = MacMessagesServer::new(bridge);
    let cancel = CancellationToken::new();
    let service = StreamableHttpService::new(
        {
            let server = server.clone();
            move || Ok(server.clone())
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
                axum::Json(serde_json::json!({
                    "ok": true,
                    "messages_db_present": db_present
                }))
            }),
        )
        .nest_service("/mcp", service);
    let listener = tokio::net::TcpListener::bind(config.bind).await?;
    tracing::info!(%config.bind, db_present, "mac-messages-mcp listening");
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown(cancel))
        .await?;
    Ok(())
}
