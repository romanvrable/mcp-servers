use std::net::SocketAddr;

const DEFAULT_BIND: &str = "127.0.0.1:3027";
const DEFAULT_HTTP: &str = "http://127.0.0.1:3027/mcp";
const DEFAULT_HEALTH: &str = "http://127.0.0.1:3027/health";

#[derive(Debug, Clone)]
pub struct ServeConfig {
    pub bind: SocketAddr,
    pub allowed_hosts: Vec<String>,
}

impl ServeConfig {
    pub fn from_env() -> Result<Self, String> {
        let bind = std::env::var("APPLE_MAPS_BIND")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_BIND.to_string())
            .parse()
            .map_err(|err| format!("APPLE_MAPS_BIND is not a socket address: {err}"))?;
        let allowed_hosts = std::env::var("APPLE_MAPS_ALLOWED_HOSTS")
            .unwrap_or_else(|_| "localhost,127.0.0.1,::1".into())
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        Ok(Self {
            bind,
            allowed_hosts,
        })
    }
}

pub fn auth_token_from_env() -> Option<String> {
    std::env::var("APPLE_MAPS_AUTH_TOKEN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub fn upstream_url() -> String {
    std::env::var("APPLE_MAPS_HTTP")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_HTTP.to_string())
}

pub fn health_url() -> String {
    std::env::var("APPLE_MAPS_HEALTH_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_HEALTH.to_string())
}
