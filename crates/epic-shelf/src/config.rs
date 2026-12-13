use std::net::SocketAddr;
use std::path::PathBuf;

const DEFAULT_BIND: &str = "127.0.0.1:3025";
const DEFAULT_HTTP: &str = "http://127.0.0.1:3025/mcp";
const DEFAULT_HEALTH: &str = "http://127.0.0.1:3025/health";

#[derive(Debug, Clone)]
pub struct ServeConfig {
    pub cache_dir: PathBuf,
    pub token_path: PathBuf,
    pub country: String,
    pub locale: String,
    pub bind: SocketAddr,
    pub allowed_hosts: Vec<String>,
}

impl ServeConfig {
    pub fn from_env() -> Result<Self, String> {
        let bind = std::env::var("EPIC_SHELF_BIND")
            .unwrap_or_else(|_| DEFAULT_BIND.to_string())
            .parse()
            .map_err(|err| format!("EPIC_SHELF_BIND is not a socket address: {err}"))?;
        let allowed_hosts = std::env::var("EPIC_SHELF_ALLOWED_HOSTS")
            .unwrap_or_else(|_| "localhost,127.0.0.1,::1".into())
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        let cache_dir = std::env::var("EPIC_SHELF_CACHE")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("cache"));
        let token_path = std::env::var("EPIC_TOKEN_PATH")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| cache_dir.join("tokens.json"));
        let country = std::env::var("EPIC_COUNTRY")
            .ok()
            .map(|s| s.trim().to_uppercase())
            .filter(|s| s.len() == 2 && s.chars().all(|c| c.is_ascii_alphabetic()))
            .unwrap_or_else(|| "AT".to_string());
        let locale = std::env::var("EPIC_LOCALE")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "en-US".to_string());
        Ok(Self {
            cache_dir,
            token_path,
            country,
            locale,
            bind,
            allowed_hosts,
        })
    }
}

pub fn upstream_url() -> String {
    std::env::var("EPIC_SHELF_HTTP").unwrap_or_else(|_| DEFAULT_HTTP.to_string())
}

pub fn health_url() -> String {
    std::env::var("EPIC_SHELF_HEALTH_URL").unwrap_or_else(|_| DEFAULT_HEALTH.to_string())
}

pub use mcp_common::text::truncate;
