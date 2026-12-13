mod catalog;
mod config;
mod dataset;
mod gamepass;
mod matcher;
mod names;
mod server;
mod xbl;

use std::collections::HashMap;
use std::sync::Arc;

use axum::Router;
use axum::extract::Query;
use axum::response::Html;
use axum::routing::get;
use clap::{Args, Parser, Subcommand};
use mcp_common::cache;
use mcp_common::http::{healthcheck, init_tracing, shutdown};
use mcp_common::proxy;
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::catalog::CatalogClient;
use crate::config::{ServeConfig, health_url, upstream_url};
use crate::gamepass::GamePassClient;
use crate::server::{App, XboxShelf};
use crate::xbl::XblClient;

#[derive(Parser)]
#[command(
    name = "xbox-shelf",
    version,
    about = "Read-only Xbox Store, Game Pass, Disc-to-Digital, and Xbox Live library MCP"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Serve Streamable HTTP. Bind address defaults to 127.0.0.1:3023.
    Serve,
    /// MCP stdio proxy to the running HTTP server.
    Stdio,
    /// GET the health URL and exit. Does not call Microsoft APIs.
    Healthcheck,
    /// Sign in to Xbox Live via Microsoft OAuth2 and cache auto-refreshing tokens.
    Auth(AuthCliArgs),
}

#[derive(Args)]
struct AuthCliArgs {
    /// Print the Microsoft sign-in URL and exit without starting a callback server.
    #[arg(long)]
    print_url: bool,
    /// Exchange an authorization code or full http://localhost:8080/auth/callback?code=... redirect URL.
    #[arg(long)]
    code: Option<String>,
    /// Do not automatically open the browser when waiting on localhost callback.
    #[arg(long)]
    no_browser: bool,
    /// After saving tokens locally, copy tokens.json into a running Docker container (e.g. xbox-shelf).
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
    let catalog = CatalogClient::new(cache.clone()).map_err(anyhow::Error::msg)?;
    let game_pass = GamePassClient::new(cache.clone()).map_err(anyhow::Error::msg)?;
    let xbl = XblClient::from_env(cache, &config.cache_dir).map_err(anyhow::Error::msg)?;
    let dataset_path_health = config.dataset_path.clone();
    let xbl_health = xbl.clone();
    let shelf = XboxShelf::new(App {
        catalog,
        game_pass,
        xbl,
        dataset_path: config.dataset_path,
        default_market: config.market.clone(),
        default_languages: config.languages.clone(),
    });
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
            get(move || {
                let ds = dataset_path_health.clone();
                let xbl = xbl_health.clone();
                async move {
                    let has_dataset = ds.as_deref().is_some_and(|p| p.exists());
                    axum::Json(serde_json::json!({
                        "ok": true,
                        "dataset_present": has_dataset,
                        "xbox_live_authenticated": xbl.has_token_file()
                    }))
                }
            }),
        )
        .nest_service("/mcp", service);
    let listener = tokio::net::TcpListener::bind(config.bind).await?;
    tracing::info!(%config.bind, market = %config.market, "xbox-shelf listening");
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown(cancel))
        .await?;
    Ok(())
}

async fn auth(args: AuthCliArgs) -> anyhow::Result<()> {
    let config = ServeConfig::from_env().map_err(anyhow::Error::msg)?;
    let cache = crate::cache::DiskCache::new(&config.cache_dir);
    let xbl = XblClient::from_env(cache, &config.cache_dir).map_err(anyhow::Error::msg)?;
    let auth_url = xbl.authorization_url().map_err(anyhow::Error::msg)?;

    if args.print_url {
        println!("{auth_url}");
        return Ok(());
    }

    let raw_code = if let Some(code) = args.code {
        code
    } else {
        wait_for_browser_callback(&auth_url, xbl.redirect_uri(), args.no_browser).await?
    };

    let gamertag = xbl
        .exchange_code(&raw_code)
        .await
        .map_err(anyhow::Error::msg)?;
    eprintln!(
        "Authenticated Xbox Live Gamertag: {gamertag} (tokens saved to {})",
        xbl.token_path().display()
    );

    if let Some(container) = args
        .sync_container
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let bytes = std::fs::read(xbl.token_path())?;
        let mut child = std::process::Command::new("docker")
            .args([
                "exec",
                "-i",
                container,
                "sh",
                "-c",
                "umask 077 && cat > /var/cache/xbox-shelf/tokens.json.tmp && mv /var/cache/xbox-shelf/tokens.json.tmp /var/cache/xbox-shelf/tokens.json",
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

async fn wait_for_browser_callback(
    auth_url: &str,
    redirect_uri: &str,
    no_browser: bool,
) -> anyhow::Result<String> {
    let parsed = url::Url::parse(redirect_uri)?;
    let port = parsed.port_or_known_default().unwrap_or(8080);
    let path = parsed.path().to_string();

    let (tx, rx) = oneshot::channel::<Result<String, String>>();
    let sender = Arc::new(tokio::sync::Mutex::new(Some(tx)));

    let route_sender = sender.clone();
    let app = Router::new().route(
        &path,
        get(move |Query(params): Query<HashMap<String, String>>| {
            let route_sender = route_sender.clone();
            async move {
                if let Some(err) = params.get("error") {
                    let desc = params.get("error_description").cloned().unwrap_or_default();
                    if let Some(tx) = route_sender.lock().await.take() {
                        let _ = tx.send(Err(format!("{err}: {desc}")));
                    }
                    return Html("<h2>Xbox authentication failed</h2><p>Return to the terminal for details.</p>");
                }
                if let Some(code) = params.get("code") {
                    if let Some(tx) = route_sender.lock().await.take() {
                        let _ = tx.send(Ok(code.clone()));
                    }
                    return Html("<h2>Xbox authentication complete</h2><p>You can close this tab.</p>");
                }
                Html("<h2>Missing code parameter</h2>")
            }
        }),
    );

    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    eprintln!("Sign in with your Microsoft / Xbox account:\n\n  {auth_url}\n");
    if !no_browser {
        #[cfg(target_os = "macos")]
        {
            let _ = std::process::Command::new("/usr/bin/open")
                .arg(auth_url)
                .status();
        }
    }
    eprintln!("Waiting up to 180s for OAuth redirect on http://127.0.0.1:{port}{path} ...");

    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async {
                let _ = stop_rx.await;
            })
            .await;
    });

    let result = tokio::time::timeout(std::time::Duration::from_secs(180), rx)
        .await
        .map_err(|_| anyhow::anyhow!("timed out waiting for OAuth callback (you can also use `xbox-shelf auth --print-url` and `--code <redirect_url>`)"))??;
    let _ = stop_tx.send(());
    result.map_err(anyhow::Error::msg)
}
