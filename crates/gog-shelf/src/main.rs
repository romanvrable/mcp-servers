mod catalog;
mod config;
mod gog_user;
mod names;
mod server;

use std::io::BufRead;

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

use crate::catalog::CatalogClient;
use crate::config::{ServeConfig, health_url, upstream_url};
use crate::gog_user::GogUserClient;
use crate::server::{App, GogShelf};

#[derive(Parser)]
#[command(
    name = "gog-shelf",
    version,
    about = "Read-only GOG catalog, owned library, and wishlist MCP"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Serve Streamable HTTP. Bind address defaults to 127.0.0.1:3024.
    Serve,
    /// MCP stdio proxy to the running HTTP server.
    Stdio,
    /// GET the health URL and exit. Does not call GOG APIs.
    Healthcheck,
    /// Sign in to GOG Galaxy via OAuth2 and cache auto-refreshing tokens.
    Auth(AuthCliArgs),
}

#[derive(Args)]
struct AuthCliArgs {
    /// Print the GOG Galaxy sign-in URL and exit.
    #[arg(long)]
    print_url: bool,
    /// Exchange an authorization code or full https://embed.gog.com/on_login_success?origin=client&code=... URL.
    #[arg(long)]
    code: Option<String>,
    /// Do not automatically open the browser during interactive auth.
    #[arg(long)]
    no_browser: bool,
    /// After saving tokens locally, copy tokens.json into a running Docker container (e.g. gog-shelf).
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
    let gog_user =
        GogUserClient::from_env(cache, config.token_path.clone()).map_err(anyhow::Error::msg)?;
    let gog_health = gog_user.clone();
    let shelf = GogShelf::new(App {
        catalog,
        gog_user,
        default_country: config.country.clone(),
        default_currency: config.currency.clone(),
        default_locale: config.locale.clone(),
    });
    let cancel = CancellationToken::new();
    let app = build_router(
        shelf,
        gog_health,
        config.allowed_hosts.clone(),
        cancel.child_token(),
    );
    let listener = tokio::net::TcpListener::bind(config.bind).await?;
    tracing::info!(
        %config.bind,
        country = %config.country,
        currency = %config.currency,
        "gog-shelf listening"
    );
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown(cancel))
        .await?;
    Ok(())
}

fn build_router(
    shelf: GogShelf,
    gog_health: GogUserClient,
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
                let gog = gog_health.clone();
                async move {
                    axum::Json(serde_json::json!({
                        "ok": true,
                        "gog_authenticated": gog.has_token_file()
                    }))
                }
            }),
        )
        .nest_service("/mcp", service)
}

async fn auth(args: AuthCliArgs) -> anyhow::Result<()> {
    let config = ServeConfig::from_env().map_err(anyhow::Error::msg)?;
    let cache = crate::cache::DiskCache::new(&config.cache_dir);
    let gog_user = GogUserClient::from_env(cache, config.token_path).map_err(anyhow::Error::msg)?;
    let auth_url = gog_user.authorization_url().map_err(anyhow::Error::msg)?;

    if args.print_url {
        println!("{auth_url}");
        return Ok(());
    }

    let raw_code = if let Some(code) = args.code {
        code
    } else {
        prompt_for_redirect_url(&auth_url, args.no_browser)?
    };

    let user_id = gog_user
        .exchange_code(&raw_code)
        .await
        .map_err(anyhow::Error::msg)?;
    let user_label = user_id.as_deref().unwrap_or("unknown");
    eprintln!(
        "Authenticated GOG user_id: {user_label} (tokens saved to {})",
        gog_user.token_path().display()
    );

    if let Some(container) = args
        .sync_container
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let bytes = std::fs::read(gog_user.token_path())?;
        let mut child = std::process::Command::new("docker")
            .args([
                "exec",
                "-i",
                container,
                "sh",
                "-c",
                "umask 077 && cat > /var/cache/gog-shelf/tokens.json.tmp && mv /var/cache/gog-shelf/tokens.json.tmp /var/cache/gog-shelf/tokens.json",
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

fn prompt_for_redirect_url(auth_url: &str, no_browser: bool) -> anyhow::Result<String> {
    eprintln!("Sign in with your GOG account:\n\n  {auth_url}\n");
    if !no_browser {
        #[cfg(target_os = "macos")]
        {
            let _ = std::process::Command::new("/usr/bin/open")
                .arg(auth_url)
                .status();
        }
    }
    eprintln!(
        "After signing in, paste the full https://embed.gog.com/on_login_success?... URL (or code) and press Enter:"
    );
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    let trimmed = line.trim();
    if trimmed.is_empty() {
        anyhow::bail!(
            "no authorization code provided (use `gog-shelf auth --print-url` and `gog-shelf auth --code '<redirect_url>'`)"
        );
    }
    Ok(trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    use crate::cache::DiskCache;
    use crate::gog_user::{
        DEFAULT_CLIENT_ID, DEFAULT_CLIENT_SECRET, DEFAULT_REDIRECT_URI, GogEndpoints,
    };

    #[tokio::test]
    async fn health_endpoint_reports_auth_presence_without_network() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target/test-artifacts")
            .join(format!("health-{}", std::process::id()));
        let _ = tokio::fs::remove_dir_all(&dir).await;
        tokio::fs::create_dir_all(&dir).await.unwrap();
        let token_path = dir.join("tokens.json");

        let catalog =
            CatalogClient::with_base(DiskCache::new(&dir), "http://127.0.0.1:9".into()).unwrap();
        let gog_user = GogUserClient::with_endpoints(
            DEFAULT_CLIENT_ID.into(),
            DEFAULT_CLIENT_SECRET.into(),
            DEFAULT_REDIRECT_URI.into(),
            token_path.clone(),
            GogEndpoints::default(),
            DiskCache::new(&dir),
        )
        .unwrap();
        let shelf = GogShelf::new(App {
            catalog,
            gog_user: gog_user.clone(),
            default_country: "AT".into(),
            default_currency: "EUR".into(),
            default_locale: "en-US".into(),
        });
        let cancel = CancellationToken::new();
        let app = build_router(
            shelf,
            gog_user,
            vec!["localhost".into(), "127.0.0.1".into()],
            cancel.child_token(),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = reqwest::Client::new();
        let unauth: serde_json::Value = client
            .get(format!("http://{addr}/health"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(
            unauth,
            serde_json::json!({"ok": true, "gog_authenticated": false})
        );

        tokio::fs::write(&token_path, b"{}").await.unwrap();
        let authed: serde_json::Value = client
            .get(format!("http://{addr}/health"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(
            authed,
            serde_json::json!({"ok": true, "gog_authenticated": true})
        );

        cancel.cancel();
        let _ = tokio::fs::remove_dir_all(&dir).await;
    }
}
