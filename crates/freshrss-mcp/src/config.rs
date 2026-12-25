use std::{env, net::SocketAddr};

use anyhow::{Context, ensure};
use url::{Host, Url};

const DEFAULT_BIND: &str = "127.0.0.1:3027";
const DEFAULT_HTTP: &str = "http://127.0.0.1:3027/mcp";
const DEFAULT_HEALTH: &str = "http://127.0.0.1:3027/health";
const DEFAULT_HOSTS: &str = "localhost,127.0.0.1,::1";

pub struct ServeConfig {
    pub bind: SocketAddr,
    pub allowed_hosts: Vec<String>,
    pub api_url: Url,
    pub username: String,
    pub api_password: String,
    pub enable_writes: bool,
    pub default_category: String,
}

impl ServeConfig {
    pub fn from_env() -> anyhow::Result<Self> {
        let bind = env::var("FRESHRSS_MCP_BIND")
            .unwrap_or_else(|_| DEFAULT_BIND.into())
            .parse()
            .context("FRESHRSS_MCP_BIND must be a socket address")?;
        let allowed_hosts: Vec<_> = env::var("FRESHRSS_MCP_ALLOWED_HOSTS")
            .unwrap_or_else(|_| DEFAULT_HOSTS.into())
            .split(',')
            .map(str::trim)
            .filter(|host| !host.is_empty())
            .map(str::to_owned)
            .collect();
        ensure!(
            !allowed_hosts.is_empty(),
            "FRESHRSS_MCP_ALLOWED_HOSTS must include at least one hostname"
        );
        let api_url = api_url(
            &required("FRESHRSS_URL")?,
            env::var("FRESHRSS_ALLOW_HTTP").is_ok_and(|value| value == "1"),
        )?;
        let enable_writes = match env::var("FRESHRSS_MCP_ENABLE_WRITES").as_deref() {
            Err(env::VarError::NotPresent) | Ok("0") => false,
            Ok("1") => true,
            _ => anyhow::bail!("FRESHRSS_MCP_ENABLE_WRITES must be 0 or 1"),
        };
        Ok(Self {
            bind,
            allowed_hosts,
            api_url,
            username: required("FRESHRSS_USERNAME")?.trim().to_owned(),
            api_password: required("FRESHRSS_API_PASSWORD")?,
            enable_writes,
            default_category: env::var("FRESHRSS_MCP_DEFAULT_CATEGORY")
                .unwrap_or_else(|_| "Uncategorized".into()),
        })
    }
}

fn required(name: &str) -> anyhow::Result<String> {
    let value = env::var(name).ok().with_context(|| format!("set {name}"))?;
    ensure!(!value.trim().is_empty(), "set {name}");
    Ok(value)
}

pub fn api_url(raw: &str, allow_http: bool) -> anyhow::Result<Url> {
    let raw = raw.trim();
    ensure!(
        !raw.chars().any(|c| c.is_whitespace() || c.is_control()),
        "FRESHRSS_URL must be a single URL without embedded whitespace"
    );
    let mut url = Url::parse(raw).context("FRESHRSS_URL must be an absolute URL")?;
    ensure!(
        matches!(url.scheme(), "https" | "http") && url.has_host(),
        "FRESHRSS_URL must be an HTTP(S) FreshRSS URL"
    );
    ensure!(
        url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "FRESHRSS_URL must not contain credentials, a query, or a fragment"
    );
    let loopback = match url.host() {
        Some(Host::Domain("localhost")) => true,
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    };
    ensure!(
        url.scheme() == "https" || loopback || allow_http,
        "use HTTPS for FreshRSS, or explicitly set FRESHRSS_ALLOW_HTTP=1 on a trusted network"
    );

    let path = url.path().trim_end_matches('/');
    let lower = path.to_ascii_lowercase();
    ensure!(
        !["%00", "%09", "%0a", "%0d"]
            .iter()
            .any(|c| lower.contains(c)),
        "remove encoded whitespace or control characters from FRESHRSS_URL"
    );
    let endpoint = if path.ends_with("/api/greader.php") {
        path.to_owned()
    } else if path.ends_with("/api") {
        format!("{path}/greader.php")
    } else {
        ensure!(
            !lower.contains("/api/greader.php") && !lower.ends_with(".php"),
            "use the FreshRSS base URL or its /api/greader.php endpoint"
        );
        format!("{path}/api/greader.php")
    };
    url.set_path(&endpoint);
    Ok(url)
}

pub fn upstream_url() -> String {
    env::var("FRESHRSS_MCP_HTTP").unwrap_or_else(|_| DEFAULT_HTTP.into())
}

pub fn health_url() -> String {
    env::var("FRESHRSS_MCP_HEALTH_URL").unwrap_or_else(|_| DEFAULT_HEALTH.into())
}
