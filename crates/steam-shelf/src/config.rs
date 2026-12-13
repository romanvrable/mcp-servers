use std::fmt;
use std::net::SocketAddr;
use std::path::PathBuf;

use crate::scrub::scrub;

const DEFAULT_BIND: &str = "127.0.0.1:3022";
const DEFAULT_HTTP: &str = "http://127.0.0.1:3022/mcp";
const DEFAULT_HEALTH: &str = "http://127.0.0.1:3022/health";

/// API key newtype. Debug and Display never reveal the value.
#[derive(Clone)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn scrub(&self, text: &str) -> String {
        scrub(&self.0, text)
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret([redacted])")
    }
}

pub struct ServeConfig {
    pub credentials: Result<(Secret, u64), String>,
    pub cache_dir: PathBuf,
    pub bind: SocketAddr,
    pub allowed_hosts: Vec<String>,
}

impl fmt::Debug for ServeConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServeConfig")
            .field("configured", &self.credentials.is_ok())
            .field("cache_dir", &self.cache_dir)
            .field("bind", &self.bind)
            .field("allowed_hosts", &self.allowed_hosts)
            .finish()
    }
}

impl ServeConfig {
    pub fn from_env() -> Result<Self, String> {
        let credentials = parse_credentials();
        let bind = std::env::var("STEAM_SHELF_BIND")
            .unwrap_or_else(|_| DEFAULT_BIND.to_string())
            .parse()
            .map_err(|err| format!("STEAM_SHELF_BIND is not a socket address: {err}"))?;
        let allowed_hosts = std::env::var("STEAM_SHELF_ALLOWED_HOSTS")
            .unwrap_or_else(|_| "localhost,127.0.0.1,::1".into())
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        let cache_dir = std::env::var("STEAM_SHELF_CACHE")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("cache"));
        Ok(Self {
            credentials,
            cache_dir,
            bind,
            allowed_hosts,
        })
    }
}

fn parse_credentials() -> Result<(Secret, u64), String> {
    let key = required("STEAM_API_KEY")?;
    if key.len() < 8 {
        return Err("STEAM_API_KEY is too short".into());
    }
    let steam_id = required("STEAM_ID")?;
    let steam_id: u64 = steam_id
        .parse()
        .map_err(|_| "STEAM_ID must be a 17-digit SteamID64 integer".to_string())?;
    if steam_id == 0 {
        return Err("STEAM_ID must be non-zero".into());
    }
    Ok((Secret::new(key), steam_id))
}

pub fn upstream_url() -> String {
    std::env::var("STEAM_SHELF_HTTP").unwrap_or_else(|_| DEFAULT_HTTP.to_string())
}

pub fn health_url() -> String {
    std::env::var("STEAM_SHELF_HEALTH_URL").unwrap_or_else(|_| DEFAULT_HEALTH.to_string())
}

fn required(name: &str) -> Result<String, String> {
    match std::env::var(name) {
        Ok(value) if !value.trim().is_empty() => Ok(value),
        _ => Err(format!("{name} is not set")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_debug_is_redacted() {
        let secret = Secret::new("0123456789abcdef");
        assert_eq!(format!("{secret:?}"), "Secret([redacted])");
        assert!(!format!("{secret:?}").contains("0123456789abcdef"));
    }
}
