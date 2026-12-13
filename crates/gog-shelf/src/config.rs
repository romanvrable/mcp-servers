use std::net::SocketAddr;
use std::path::{Path, PathBuf};

pub const DEFAULT_BIND: &str = "127.0.0.1:3024";
pub const DEFAULT_HTTP: &str = "http://127.0.0.1:3024/mcp";
pub const DEFAULT_HEALTH: &str = "http://127.0.0.1:3024/health";
pub const DEFAULT_COUNTRY: &str = "AT";
pub const DEFAULT_CURRENCY: &str = "EUR";
pub const DEFAULT_LOCALE: &str = "en-US";

#[derive(Debug, Clone)]
pub struct ServeConfig {
    pub cache_dir: PathBuf,
    pub token_path: PathBuf,
    pub country: String,
    pub currency: String,
    pub locale: String,
    pub bind: SocketAddr,
    pub allowed_hosts: Vec<String>,
}

impl ServeConfig {
    pub fn from_env() -> Result<Self, String> {
        let bind = std::env::var("GOG_SHELF_BIND")
            .unwrap_or_else(|_| DEFAULT_BIND.to_string())
            .parse()
            .map_err(|err| format!("GOG_SHELF_BIND is not a socket address: {err}"))?;
        let allowed_hosts = std::env::var("GOG_SHELF_ALLOWED_HOSTS")
            .unwrap_or_else(|_| "localhost,127.0.0.1,::1".into())
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        let cache_dir = std::env::var("GOG_SHELF_CACHE")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("cache"));
        let token_path =
            resolve_token_path(&cache_dir, std::env::var("GOG_TOKEN_PATH").ok().as_deref());
        let country = resolve_country(
            std::env::var("GOG_COUNTRY").ok().as_deref(),
            DEFAULT_COUNTRY,
        );
        let currency = resolve_currency(
            std::env::var("GOG_CURRENCY").ok().as_deref(),
            DEFAULT_CURRENCY,
        );
        let locale = resolve_locale(std::env::var("GOG_LOCALE").ok().as_deref(), DEFAULT_LOCALE);
        Ok(Self {
            cache_dir,
            token_path,
            country,
            currency,
            locale,
            bind,
            allowed_hosts,
        })
    }
}

pub fn resolve_country(raw: Option<&str>, fallback: &str) -> String {
    raw.map(str::trim)
        .filter(|s| s.len() == 2 && s.chars().all(|c| c.is_ascii_alphabetic()))
        .map(str::to_uppercase)
        .unwrap_or_else(|| fallback.to_string())
}

pub fn resolve_currency(raw: Option<&str>, fallback: &str) -> String {
    raw.map(str::trim)
        .filter(|s| s.len() == 3 && s.chars().all(|c| c.is_ascii_alphabetic()))
        .map(str::to_uppercase)
        .unwrap_or_else(|| fallback.to_string())
}

pub fn resolve_locale(raw: Option<&str>, fallback: &str) -> String {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| fallback.to_string())
}

pub fn resolve_token_path(cache_dir: &Path, raw: Option<&str>) -> PathBuf {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| cache_dir.join("tokens.json"))
}

pub fn upstream_url() -> String {
    std::env::var("GOG_SHELF_HTTP")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_HTTP.to_string())
}

pub fn health_url() -> String {
    std::env::var("GOG_SHELF_HEALTH_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_HEALTH.to_string())
}

pub use mcp_common::text::truncate;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_country_currency_locale_and_token_path() {
        assert_eq!(resolve_country(Some("de"), DEFAULT_COUNTRY), "DE");
        assert_eq!(resolve_country(Some("invalid"), DEFAULT_COUNTRY), "AT");
        assert_eq!(resolve_currency(Some("usd"), DEFAULT_CURRENCY), "USD");
        assert_eq!(resolve_currency(Some("eu"), DEFAULT_CURRENCY), "EUR");
        assert_eq!(resolve_locale(Some("de-AT"), DEFAULT_LOCALE), "de-AT");
        assert_eq!(resolve_locale(Some("   "), DEFAULT_LOCALE), "en-US");
        assert_eq!(
            resolve_token_path(Path::new("cache"), None),
            PathBuf::from("cache/tokens.json")
        );
        assert_eq!(
            resolve_token_path(Path::new("cache"), Some("custom/tokens.json")),
            PathBuf::from("custom/tokens.json")
        );
    }
}
