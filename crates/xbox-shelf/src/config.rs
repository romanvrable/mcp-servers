use std::net::SocketAddr;
use std::path::PathBuf;

const DEFAULT_BIND: &str = "127.0.0.1:3023";
const DEFAULT_HTTP: &str = "http://127.0.0.1:3023/mcp";
const DEFAULT_HEALTH: &str = "http://127.0.0.1:3023/health";

#[derive(Debug, Clone)]
pub struct ServeConfig {
    pub cache_dir: PathBuf,
    pub dataset_path: Option<PathBuf>,
    pub market: String,
    pub languages: String,
    pub bind: SocketAddr,
    pub allowed_hosts: Vec<String>,
}

impl ServeConfig {
    pub fn from_env() -> Result<Self, String> {
        let bind = std::env::var("XBOX_SHELF_BIND")
            .unwrap_or_else(|_| DEFAULT_BIND.to_string())
            .parse()
            .map_err(|err| format!("XBOX_SHELF_BIND is not a socket address: {err}"))?;
        let allowed_hosts = std::env::var("XBOX_SHELF_ALLOWED_HOSTS")
            .unwrap_or_else(|_| "localhost,127.0.0.1,::1".into())
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        let cache_dir = std::env::var("XBOX_SHELF_CACHE")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("cache"));
        let dataset_path = std::env::var("XBOX_D2D_DATASET")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let market = std::env::var("XBOX_MARKET")
            .ok()
            .map(|s| s.trim().to_uppercase())
            .filter(|s| s.len() == 2 && s.chars().all(|c| c.is_ascii_alphabetic()))
            .unwrap_or_else(|| "US".to_string());
        let languages = std::env::var("XBOX_LANGUAGES")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "en-US".to_string());
        Ok(Self {
            cache_dir,
            dataset_path,
            market,
            languages,
            bind,
            allowed_hosts,
        })
    }
}

pub fn upstream_url() -> String {
    std::env::var("XBOX_SHELF_HTTP").unwrap_or_else(|_| DEFAULT_HTTP.to_string())
}

pub fn health_url() -> String {
    std::env::var("XBOX_SHELF_HEALTH_URL").unwrap_or_else(|_| DEFAULT_HEALTH.to_string())
}

pub use mcp_common::text::truncate;
