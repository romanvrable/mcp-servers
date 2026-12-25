mod client;
mod config;
mod server;

#[cfg(test)]
mod tests;

use axum::{Router, routing::get};
use clap::{Parser, Subcommand};
use mcp_common::{
    http::{healthcheck, init_tracing, shutdown},
    proxy,
};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use tokio_util::sync::CancellationToken;

use crate::{
    client::FreshRssClient,
    config::{ServeConfig, health_url, upstream_url},
    server::FreshRssMcp,
};

#[derive(Parser)]
#[command(
    version,
    about = "FreshRSS MCP with opt-in organization and article writes"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Serve Streamable HTTP on 127.0.0.1:3027 by default.
    Serve,
    /// Proxy an MCP stdio client to the running HTTP server.
    Stdio,
    /// Check that the local HTTP server is running. Does not contact FreshRSS.
    Healthcheck,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    init_tracing();
    match cli.command {
        Command::Serve => serve().await,
        Command::Stdio => proxy::run(&upstream_url())
            .await
            .map_err(anyhow::Error::msg),
        Command::Healthcheck => healthcheck(&health_url()).await,
    }
}

async fn serve() -> anyhow::Result<()> {
    let config = ServeConfig::from_env()?;
    let client = FreshRssClient::new(
        config.api_url,
        config.username,
        config.api_password,
        config.default_category,
    )?;
    let cancel = CancellationToken::new();
    let app = router(
        FreshRssMcp::new(client, config.enable_writes),
        config.allowed_hosts,
        &cancel,
    );
    let listener = tokio::net::TcpListener::bind(config.bind).await?;
    tracing::info!(bind = %config.bind, "freshrss-mcp listening");
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown(cancel))
        .await?;
    Ok(())
}

fn router(mcp: FreshRssMcp, allowed_hosts: Vec<String>, cancel: &CancellationToken) -> Router {
    let service = StreamableHttpService::new(
        move || Ok(mcp.clone()),
        LocalSessionManager::default().into(),
        StreamableHttpServerConfig::default()
            .with_json_response(true)
            .with_allowed_hosts(allowed_hosts)
            .with_cancellation_token(cancel.child_token()),
    );
    Router::new()
        .route(
            "/health",
            get(|| async { axum::Json(serde_json::json!({ "ok": true })) }),
        )
        .nest_service("/mcp", service)
}
