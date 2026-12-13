use std::collections::BTreeSet;
use std::time::Duration;

use serde_json::Value;

use crate::cache::{DiskCache, slug_key};
use crate::config::truncate;

const USER_AGENT: &str = "xbox-shelf/0.2 (personal read-only Xbox Game Pass)";
const GAMEPASS_TTL: Duration = Duration::from_secs(6 * 60 * 60);

/// Official Xbox.com SIGL v2 collection IDs for Console and PC Game Pass catalogs.
const CONSOLE_SIGL_ID: &str = "29a81209-df6f-41fd-a528-2ae6b91f719c";
const PC_SIGL_ID: &str = "fdd9e2a7-0fee-49f6-ad69-4354098401ff";

#[derive(Clone)]
pub struct GamePassClient {
    http: reqwest::Client,
    base: String,
    cache: DiskCache,
}

#[derive(Debug, Clone, Default)]
pub struct GamePassSnapshot {
    pub pc_ids: BTreeSet<String>,
    pub console_ids: BTreeSet<String>,
}

impl GamePassSnapshot {
    pub fn in_pc(&self, product_id: &str) -> bool {
        self.pc_ids.contains(&product_id.trim().to_uppercase())
    }

    pub fn in_console(&self, product_id: &str) -> bool {
        self.console_ids.contains(&product_id.trim().to_uppercase())
    }
}

impl GamePassClient {
    pub fn new(cache: DiskCache) -> Result<Self, String> {
        Self::with_base(cache, "https://catalog.gamepass.com".into())
    }

    pub fn with_base(cache: DiskCache, base: String) -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .user_agent(USER_AGENT)
            .build()
            .map_err(|err| err.to_string())?;
        Ok(Self { http, base, cache })
    }

    pub async fn snapshot(
        &self,
        market: &str,
        languages: &str,
    ) -> Result<GamePassSnapshot, String> {
        let console_ids = self
            .fetch_sigl("console", CONSOLE_SIGL_ID, market, languages)
            .await?;
        let pc_ids = self.fetch_sigl("pc", PC_SIGL_ID, market, languages).await?;
        Ok(GamePassSnapshot {
            pc_ids: pc_ids.into_iter().collect(),
            console_ids: console_ids.into_iter().collect(),
        })
    }

    async fn fetch_sigl(
        &self,
        tier: &str,
        sigl_id: &str,
        market: &str,
        languages: &str,
    ) -> Result<Vec<String>, String> {
        let key = slug_key(&format!("gp-{tier}"), &format!("{market}-{languages}"));
        if let Some(hit) = self.cache.get::<Vec<String>>(&key, GAMEPASS_TTL).await {
            return Ok(hit);
        }
        let url = format!("{}/sigls/v2", self.base);
        let response = self
            .http
            .get(&url)
            .query(&[
                ("id", sigl_id),
                ("market", market),
                ("language", &languages.to_ascii_lowercase()),
            ])
            .send()
            .await
            .map_err(|err| format!("Game Pass SIGL request failed: {err}"))?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|err| format!("Game Pass SIGL read failed: {err}"))?;
        if !status.is_success() {
            return Err(format!(
                "Game Pass SIGL HTTP {status}: {}",
                truncate(&body, 160)
            ));
        }
        let value: Value =
            serde_json::from_str(&body).map_err(|err| format!("Game Pass SIGL non-JSON: {err}"))?;
        let ids = parse_sigl_ids(&value);
        let _ = self.cache.put(&key, &ids).await;
        Ok(ids)
    }
}

pub fn parse_sigl_ids(value: &Value) -> Vec<String> {
    let Some(arr) = value.as_array() else {
        return Vec::new();
    };
    let mut set = BTreeSet::new();
    for entry in arr {
        if let Some(id) = entry.get("id").and_then(Value::as_str) {
            let trimmed = id.trim();
            if !trimmed.is_empty() {
                set.insert(trimmed.to_uppercase());
            }
        }
    }
    set.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, extract::Query, routing::get};
    use std::collections::HashMap;

    #[test]
    fn extracts_sigl_product_ids_skipping_metadata_header() {
        let raw = serde_json::json!([
            {"siglId": "fdd9e2a7-0fee-49f6-ad69-4354098401ff", "title": "PC Game Pass"},
            {"id": "9p8lr42ptrgj"},
            {"id": "9NGLST31DG26"}
        ]);
        let ids = parse_sigl_ids(&raw);
        assert_eq!(
            ids,
            vec!["9NGLST31DG26".to_string(), "9P8LR42PTRGJ".to_string()]
        );
    }

    #[tokio::test]
    async fn snapshot_queries_both_pc_and_console_sigls() {
        let app = Router::new().route(
            "/sigls/v2",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                match q.get("id").map(String::as_str) {
                    Some(CONSOLE_SIGL_ID) => {
                        axum::Json(serde_json::json!([{"id": "9P69RDT766Q6"}]))
                    }
                    Some(PC_SIGL_ID) => axum::Json(serde_json::json!([{"id": "9NTRS771L8HL"}])),
                    _ => axum::Json(serde_json::json!([])),
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let dir = std::env::temp_dir().join(format!("xbox-shelf-gp-{}", std::process::id()));
        let client =
            GamePassClient::with_base(DiskCache::new(&dir), format!("http://{addr}")).unwrap();
        let snap = client.snapshot("AT", "en-US").await.unwrap();
        assert!(snap.in_console("9P69RDT766Q6"));
        assert!(!snap.in_pc("9P69RDT766Q6"));
        assert!(snap.in_pc("9NTRS771L8HL"));
        let _ = tokio::fs::remove_dir_all(&dir).await;
    }
}
