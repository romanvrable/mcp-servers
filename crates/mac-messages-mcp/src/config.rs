use std::net::SocketAddr;
use std::path::PathBuf;

const DEFAULT_BIND: &str = "127.0.0.1:3028";
const DEFAULT_HTTP: &str = "http://127.0.0.1:3028/mcp";
const DEFAULT_HEALTH: &str = "http://127.0.0.1:3028/health";

#[derive(Debug, Clone)]
pub struct ServeConfig {
    pub bind: SocketAddr,
    pub allowed_hosts: Vec<String>,
}

impl ServeConfig {
    pub fn from_env() -> Result<Self, String> {
        let bind = std::env::var("MAC_MESSAGES_BIND")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_BIND.to_string())
            .parse()
            .map_err(|err| format!("MAC_MESSAGES_BIND is not a socket address: {err}"))?;
        let allowed_hosts = std::env::var("MAC_MESSAGES_ALLOWED_HOSTS")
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

pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn messages_db_path() -> PathBuf {
    std::env::var("MAC_MESSAGES_DB_PATH")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join("Library/Messages/chat.db"))
}

pub fn addressbook_root() -> PathBuf {
    std::env::var("MAC_ADDRESSBOOK_ROOT")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join("Library/Application Support/AddressBook"))
}

pub fn use_test_data() -> bool {
    std::env::var("USE_TEST_DATA")
        .map(|v| v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

pub fn upstream_url() -> String {
    std::env::var("MAC_MESSAGES_HTTP")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_HTTP.to_string())
}

pub fn health_url() -> String {
    std::env::var("MAC_MESSAGES_HEALTH_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_HEALTH.to_string())
}
