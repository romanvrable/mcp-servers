use std::net::SocketAddr;
use std::path::PathBuf;

const DEFAULT_BIND: &str = "127.0.0.1:3026";
const DEFAULT_HTTP: &str = "http://127.0.0.1:3026/mcp";
const DEFAULT_HEALTH: &str = "http://127.0.0.1:3026/health";

#[derive(Debug, Clone)]
pub struct ServeConfig {
    pub cache_dir: PathBuf,
    pub bind: SocketAddr,
    pub allowed_hosts: Vec<String>,
}

impl ServeConfig {
    pub fn from_env() -> Result<Self, String> {
        let bind = std::env::var("HLTB_SHELF_BIND")
            .unwrap_or_else(|_| DEFAULT_BIND.to_string())
            .parse()
            .map_err(|err| format!("HLTB_SHELF_BIND is not a socket address: {err}"))?;
        let allowed_hosts = std::env::var("HLTB_SHELF_ALLOWED_HOSTS")
            .unwrap_or_else(|_| "localhost,127.0.0.1,::1".into())
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        let cache_dir = std::env::var("HLTB_SHELF_CACHE")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("cache"));
        Ok(Self {
            cache_dir,
            bind,
            allowed_hosts,
        })
    }
}

pub fn upstream_url() -> String {
    std::env::var("HLTB_SHELF_HTTP").unwrap_or_else(|_| DEFAULT_HTTP.to_string())
}

pub fn health_url() -> String {
    std::env::var("HLTB_SHELF_HEALTH_URL").unwrap_or_else(|_| DEFAULT_HEALTH.to_string())
}

pub use mcp_common::text::truncate;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncates_within_character_limit() {
        assert_eq!(truncate("short", 10), "short");
        let long = "a".repeat(650);
        let cut = truncate(&long, 600);
        assert_eq!(cut.chars().count(), 600);
        assert!(cut.ends_with('…'));
    }
}
