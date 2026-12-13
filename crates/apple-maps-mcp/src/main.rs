mod config;
mod maps_api;
mod osm_api;
mod server;
mod url_scheme;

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

use crate::config::{ServeConfig, auth_token_from_env, health_url, upstream_url};
use crate::maps_api::AppleMapsClient;
use crate::osm_api::OsmClient;
use crate::server::{App, AppleMapsServer};

#[derive(Parser)]
#[command(
    name = "apple-maps-mcp",
    version,
    about = "MCP server for Apple Maps — URL-scheme launchers plus Apple Maps Server API with OSM/OSRM fallback"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Run MCP directly over stdio (default when no subcommand is given).
    Stdio,
    /// Serve Streamable HTTP. Bind address defaults to 127.0.0.1:3027.
    Serve,
    /// MCP stdio proxy to a running HTTP apple-maps-mcp instance.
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

fn build_server() -> anyhow::Result<(AppleMapsServer, bool)> {
    let osm = OsmClient::new().map_err(anyhow::Error::msg)?;
    let apple = match auth_token_from_env() {
        Some(token) => Some(AppleMapsClient::new(token).map_err(anyhow::Error::msg)?),
        None => None,
    };
    let configured = apple.is_some();
    Ok((AppleMapsServer::new(App { apple, osm }), configured))
}

async fn run_stdio() -> anyhow::Result<()> {
    let (server, configured) = build_server()?;
    tracing::info!(
        apple_token_configured = configured,
        "apple-maps-mcp running on stdio"
    );
    let running = server.serve(rmcp::transport::stdio()).await?;
    running.waiting().await?;
    Ok(())
}

async fn serve() -> anyhow::Result<()> {
    let config = ServeConfig::from_env().map_err(anyhow::Error::msg)?;
    let (server, configured) = build_server()?;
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
                    "apple_token_configured": configured
                }))
            }),
        )
        .nest_service("/mcp", service);
    let listener = tokio::net::TcpListener::bind(config.bind).await?;
    tracing::info!(
        %config.bind,
        apple_token_configured = configured,
        "apple-maps-mcp listening"
    );
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown(cancel))
        .await?;
    Ok(())
}
