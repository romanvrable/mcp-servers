mod config;
mod epic_user;
mod names;
mod promotions;
mod server;

use std::time::Duration;

use axum::Router;
use axum::routing::get;
use clap::{Args, Parser, Subcommand};
use mcp_common::cache;
use mcp_common::http::{healthcheck, init_tracing, shutdown};
use mcp_common::proxy;
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use tokio_util::sync::CancellationToken;

use crate::config::{ServeConfig, health_url, upstream_url};
use crate::epic_user::EpicUserClient;
use crate::promotions::PromotionsClient;
use crate::server::{App, EpicShelf};

const BG_REFRESH_INTERVAL: Duration = Duration::from_secs(3 * 60 * 60);
const BG_REFRESH_MIN_TTL: Duration = Duration::from_secs(2 * 60 * 60);
const BG_REFRESH_MAX_AGE: Duration = Duration::from_secs(6 * 60 * 60);

#[derive(Parser)]
#[command(
    name = "epic-shelf",
    version,
    about = "Read-only Epic Games Store free promotions and owned library MCP"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Serve Streamable HTTP. Bind address defaults to 127.0.0.1:3025.
    Serve,
    /// MCP stdio proxy to the running HTTP server.
    Stdio,
    /// GET the health URL and exit. Does not call Epic Games APIs.
    Healthcheck,
    /// Sign in to Epic Games via Launcher OAuth and cache auto-refreshing tokens.
    Auth(AuthCliArgs),
}

#[derive(Args)]
struct AuthCliArgs {
    /// Print the Epic Games login + redirect URL and exit.
    #[arg(long)]
    print_url: bool,
    /// Exchange an Epic redirect JSON response, ?code= URL, or raw authorizationCode.
    #[arg(long)]
    code: Option<String>,
    /// After saving tokens locally, copy tokens.json into a running Docker container (e.g. epic-shelf).
    #[arg(long)]
    sync_container: Option<String>,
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
        Commands::Auth(args) => auth(args).await?,
    }
    Ok(())
}

async fn serve() -> anyhow::Result<()> {
    let config = ServeConfig::from_env().map_err(anyhow::Error::msg)?;
    let cache = crate::cache::DiskCache::new(&config.cache_dir);
    let promotions = PromotionsClient::new(cache.clone()).map_err(anyhow::Error::msg)?;
    let epic_user =
        EpicUserClient::from_env(cache, config.token_path.clone()).map_err(anyhow::Error::msg)?;
    let epic_health = epic_user.clone();
    let cancel = CancellationToken::new();
    spawn_token_refresh_loop(epic_user.clone(), cancel.child_token());

    let shelf = EpicShelf::new(App {
        promotions,
        epic_user,
        default_country: config.country.clone(),
        default_locale: config.locale.clone(),
    });
    let app = build_router(
        shelf,
        epic_health,
        config.allowed_hosts.clone(),
        cancel.child_token(),
    );
    let listener = tokio::net::TcpListener::bind(config.bind).await?;
    tracing::info!(%config.bind, country = %config.country, "epic-shelf listening");
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown(cancel))
        .await?;
    Ok(())
}

fn build_router(
    shelf: EpicShelf,
    epic_health: EpicUserClient,
    allowed_hosts: Vec<String>,
    cancel: CancellationToken,
) -> Router {
    let service = StreamableHttpService::new(
        move || Ok(shelf.clone()),
        LocalSessionManager::default().into(),
        StreamableHttpServerConfig::default()
            .with_json_response(true)
            .with_allowed_hosts(allowed_hosts)
            .with_cancellation_token(cancel),
    );
    Router::new()
        .route(
            "/health",
            get(move || {
                let epic = epic_health.clone();
                async move {
                    axum::Json(serde_json::json!({
                        "ok": true,
                        "epic_authenticated": epic.has_token_file()
                    }))
                }
            }),
        )
        .nest_service("/mcp", service)
}

fn spawn_token_refresh_loop(epic_user: EpicUserClient, cancel: CancellationToken) {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(BG_REFRESH_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = ticker.tick() => {
                    if !epic_user.has_token_file() {
                        continue;
                    }
                    match epic_user
                        .refresh_if_needed(BG_REFRESH_MIN_TTL, BG_REFRESH_MAX_AGE)
                        .await
                    {
                        Ok(true) => tracing::info!("refreshed Epic OAuth session"),
                        Ok(false) => tracing::debug!("Epic OAuth session still fresh"),
                        Err(err) => tracing::warn!(error = %err, "background Epic OAuth refresh failed"),
                    }
                }
            }
        }
    });
}

async fn auth(args: AuthCliArgs) -> anyhow::Result<()> {
    let config = ServeConfig::from_env().map_err(anyhow::Error::msg)?;
    let cache = crate::cache::DiskCache::new(&config.cache_dir);
    let epic_user =
        EpicUserClient::from_env(cache, config.token_path).map_err(anyhow::Error::msg)?;
    let auth_url = epic_user.get_auth_url();

    if args.print_url {
        println!("{auth_url}");
        return Ok(());
    }

    let Some(raw_code) = args.code.filter(|s| !s.trim().is_empty()) else {
        eprintln!(
            "1. Open this Epic Games sign-in URL in your browser:\n\n  {auth_url}\n\n2. Copy the JSON response (or authorizationCode) shown after login and run:\n\n  epic-shelf auth --code '<json_or_code>'\n"
        );
        anyhow::bail!("missing --code <json_or_url_or_code> (or pass --print-url)");
    };

    let display_name = epic_user
        .exchange_code(&raw_code)
        .await
        .map_err(anyhow::Error::msg)?;
    println!("Authenticated Epic account: {display_name}");

    if let Some(container) = args
        .sync_container
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let bytes = std::fs::read(epic_user.token_path())?;
        let mut child = std::process::Command::new("docker")
            .args([
                "exec",
                "-i",
                container,
                "sh",
                "-c",
                "umask 077 && cat > /var/cache/epic-shelf/tokens.json.tmp && mv /var/cache/epic-shelf/tokens.json.tmp /var/cache/epic-shelf/tokens.json",
            ])
            .stdin(std::process::Stdio::piped())
            .spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            use std::io::Write;
            stdin.write_all(&bytes)?;
        }
        let status = child.wait()?;
        if !status.success() {
            anyhow::bail!("docker exec token sync into container {container} failed");
        }
        eprintln!("Synced tokens.json (mode 0600, user shelf) into running container {container}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::{DiskCache, test_dir};
    use crate::epic_user::{DEFAULT_CLIENT_ID, DEFAULT_CLIENT_SECRET, EpicEndpoints};

    #[tokio::test]
    async fn health_endpoint_reports_auth_state_without_network() {
        let dir = test_dir("health-route");
        tokio::fs::create_dir_all(&dir).await.unwrap();
        let token_path = dir.join("tokens.json");
        let promotions =
            PromotionsClient::with_base(DiskCache::new(&dir), "http://127.0.0.1:9".into()).unwrap();
        let epic_user = EpicUserClient::with_endpoints(
            DEFAULT_CLIENT_ID.into(),
            DEFAULT_CLIENT_SECRET.into(),
            token_path.clone(),
            EpicEndpoints::default(),
            DiskCache::new(&dir),
        )
        .unwrap();
        let shelf = EpicShelf::new(App {
            promotions,
            epic_user: epic_user.clone(),
            default_country: "AT".into(),
            default_locale: "en-US".into(),
        });
        let cancel = CancellationToken::new();
        let app = build_router(shelf, epic_user, vec!["127.0.0.1".into()], cancel.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let url = format!("http://{addr}/health");
        let body1: serde_json::Value = reqwest::get(&url).await.unwrap().json().await.unwrap();
        assert_eq!(
            body1,
            serde_json::json!({"ok": true, "epic_authenticated": false})
        );

        tokio::fs::write(&token_path, b"{}").await.unwrap();
        let body2: serde_json::Value = reqwest::get(&url).await.unwrap().json().await.unwrap();
        assert_eq!(
            body2,
            serde_json::json!({"ok": true, "epic_authenticated": true})
        );

        cancel.cancel();
        let _ = tokio::fs::remove_dir_all(&dir).await;
    }
}
