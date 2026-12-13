use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug)]
pub struct DiskCache {
    dir: PathBuf,
}

#[derive(Serialize, Deserialize)]
struct Envelope<T> {
    stored_unix: u64,
    value: T,
}

impl DiskCache {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub async fn get<T>(&self, key: &str, ttl: Duration) -> Option<T>
    where
        T: for<'de> Deserialize<'de>,
    {
        let path = self.path(key)?;
        let bytes = tokio::fs::read(&path).await.ok()?;
        let envelope: Envelope<T> = serde_json::from_slice(&bytes).ok()?;
        let now = unix_now();
        if now.saturating_sub(envelope.stored_unix) > ttl.as_secs() {
            return None;
        }
        Some(envelope.value)
    }

    pub async fn put<T>(&self, key: &str, value: &T) -> Result<(), String>
    where
        T: Serialize,
    {
        let path = self
            .path(key)
            .ok_or_else(|| format!("refusing cache key {key}"))?;
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|err| format!("cache dir: {err}"))?;
        }
        let envelope = Envelope {
            stored_unix: unix_now(),
            value,
        };
        let bytes = serde_json::to_vec(&envelope).map_err(|err| err.to_string())?;
        let tmp = path.with_extension("tmp");
        tokio::fs::write(&tmp, &bytes)
            .await
            .map_err(|err| format!("cache write: {err}"))?;
        tokio::fs::rename(&tmp, &path)
            .await
            .map_err(|err| format!("cache rename: {err}"))?;
        Ok(())
    }

    fn path(&self, key: &str) -> Option<PathBuf> {
        if !valid_key(key) {
            return None;
        }
        Some(self.dir.join(key).with_extension("json"))
    }
}

pub fn slug_key(prefix: &str, raw: &str) -> String {
    let mut slug = String::with_capacity(prefix.len() + 48);
    slug.push_str(prefix);
    slug.push('-');
    for ch in raw.chars() {
        if slug.len() >= 62 {
            break;
        }
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
        } else {
            slug.push('_');
        }
    }
    // Append FNV-1a 64-bit hex suffix so long/non-ASCII titles never collide.
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in raw.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{slug}-{hash:016x}")
}

fn valid_key(key: &str) -> bool {
    let mut chars = key.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphanumeric() || key.len() > 96 {
        return false;
    }
    chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
}

pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn test_dir(label: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir()
        .join("mcp-servers-test-scratch")
        .join(format!("{label}-{}-{n}", std::process::id()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_traversal_and_builds_safe_slugs() {
        let cache = DiskCache::new("/tmp/mcp-common-cache");
        assert!(cache.path("../bad").is_none());
        let key = slug_key("search-us", "Disco Elysium - The Final Cut™");
        assert!(cache.path(&key).is_some(), "{key}");
    }

    #[tokio::test]
    async fn round_trip_respects_ttl() {
        let dir = std::env::temp_dir().join(format!("mcp-common-cache-{}", std::process::id()));
        let cache = DiskCache::new(&dir);
        cache.put("prod-1", &"ok".to_string()).await.unwrap();
        let hit: Option<String> = cache.get("prod-1", Duration::from_secs(60)).await;
        assert_eq!(hit.as_deref(), Some("ok"));
        std::fs::write(
            dir.join("prod-1.json"),
            r#"{"stored_unix":0,"value":"old"}"#,
        )
        .unwrap();
        let miss: Option<String> = cache.get("prod-1", Duration::from_secs(60)).await;
        assert!(miss.is_none());
        let _ = tokio::fs::remove_dir_all(&dir).await;
    }
}
