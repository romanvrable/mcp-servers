use std::time::Duration;

use serde_json::Value;
use tokio::sync::Mutex;

use crate::cache::DiskCache;
use crate::config::Secret;
use crate::library::{OwnedGame, WishlistItem};
use crate::scrub::truncate;

const USER_AGENT: &str = "steam-shelf/0.1 (personal read-only library)";
const OWNED_TTL: Duration = Duration::from_secs(6 * 60 * 60);
const WISHLIST_TTL: Duration = Duration::from_secs(6 * 60 * 60);
const NAME_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const RESOLVE_NETWORK_CAP: usize = 40;

#[derive(Clone)]
pub struct SteamClient {
    http: reqwest::Client,
    key: Secret,
    steam_id: u64,
    api_base: String,
    store_base: String,
    cache: DiskCache,
    refresh: std::sync::Arc<Mutex<()>>,
}

#[derive(Debug, Clone)]
pub struct WishlistSnapshot {
    pub items: Vec<WishlistItem>,
    pub names_incomplete: bool,
}

#[derive(Debug)]
pub struct SteamFailure {
    pub message: String,
}

impl std::fmt::Display for SteamFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl SteamClient {
    pub fn new(key: Secret, steam_id: u64, cache: DiskCache) -> Result<Self, String> {
        Self::with_bases(
            key,
            steam_id,
            cache,
            "https://api.steampowered.com".into(),
            "https://store.steampowered.com".into(),
        )
    }

    pub fn with_bases(
        key: Secret,
        steam_id: u64,
        cache: DiskCache,
        api_base: String,
        store_base: String,
    ) -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .user_agent(USER_AGENT)
            .build()
            .map_err(|err| key.scrub(&err.to_string()))?;
        Ok(Self {
            http,
            key,
            steam_id,
            api_base,
            store_base,
            cache,
            refresh: std::sync::Arc::new(Mutex::new(())),
        })
    }

    pub async fn wishlist_method_advertised(&self) -> Result<bool, SteamFailure> {
        let url = format!("{}/ISteamWebAPIUtil/GetSupportedAPIList/v1/", self.api_base);
        let value = self.get_json(&url, &[("format", "json".into())]).await?;
        Ok(value.to_string().contains("GetWishlist"))
    }

    pub async fn owned_games(&self) -> Result<Vec<OwnedGame>, SteamFailure> {
        let key = format!("owned-{}", self.steam_id);
        if let Some(hit) = self.cache.get(&key, OWNED_TTL).await {
            return Ok(hit);
        }
        let _guard = self.refresh.lock().await;
        if let Some(hit) = self.cache.get(&key, OWNED_TTL).await {
            return Ok(hit);
        }
        let url = format!("{}/IPlayerService/GetOwnedGames/v1/", self.api_base);
        let value = self
            .get_json(&url, &owned_games_query(self.steam_id))
            .await?;
        let games = parse_owned(&value)?;
        self.cache
            .put(&key, &games)
            .await
            .map_err(|err| self.fail(err))?;
        Ok(games)
    }

    pub async fn wishlist(&self) -> Result<WishlistSnapshot, SteamFailure> {
        let key = format!("wishlist-{}", self.steam_id);
        if let Some(hit) = self
            .cache
            .get::<Vec<WishlistItem>>(&key, WISHLIST_TTL)
            .await
            .filter(|items| items.iter().all(|it| !it.name.is_empty()))
        {
            return Ok(WishlistSnapshot {
                items: hit,
                names_incomplete: false,
            });
        }
        let _guard = self.refresh.lock().await;
        if let Some(hit) = self
            .cache
            .get::<Vec<WishlistItem>>(&key, WISHLIST_TTL)
            .await
            .filter(|items| items.iter().all(|it| !it.name.is_empty()))
        {
            return Ok(WishlistSnapshot {
                items: hit,
                names_incomplete: false,
            });
        }
        let items = self.fetch_wishlist().await?;
        let (items, names_incomplete) = self.resolve_names(items).await?;
        self.cache
            .put(&key, &items)
            .await
            .map_err(|err| self.fail(err))?;
        Ok(WishlistSnapshot {
            items,
            names_incomplete,
        })
    }

    async fn fetch_wishlist(&self) -> Result<Vec<WishlistItem>, SteamFailure> {
        let url = format!("{}/IWishlistService/GetWishlist/v1/", self.api_base);
        let query = vec![
            ("steamid", self.steam_id.to_string()),
            ("format", "json".into()),
        ];
        match self.get_json(&url, &query).await {
            Ok(value) => parse_service_wishlist(&value),
            Err(err) => {
                let store = self.fetch_store_wishlist().await;
                match store {
                    Ok(items) if !items.is_empty() => Ok(items),
                    Ok(_) => Err(self.fail(format!(
                        "wishlist Web API failed ({err}) and the public store wishlist was empty. The wishlist may be private."
                    ))),
                    Err(store_err) => Err(self.fail(format!(
                        "wishlist Web API failed ({err}); store fallback failed ({store_err})"
                    ))),
                }
            }
        }
    }

    async fn fetch_store_wishlist(&self) -> Result<Vec<WishlistItem>, SteamFailure> {
        let url = format!(
            "{}/wishlist/profiles/{}/wishlistdata/",
            self.store_base, self.steam_id
        );
        let value = self.get_json_no_key(&url).await?;
        parse_store_wishlist(&value)
    }

    async fn resolve_names(
        &self,
        mut items: Vec<WishlistItem>,
    ) -> Result<(Vec<WishlistItem>, bool), SteamFailure> {
        let mut uncached = Vec::new();
        for item in &mut items {
            if !item.name.is_empty() {
                continue;
            }
            let cache_key = format!("appname-{}", item.appid);
            if let Some(cached) = self.cache.get::<Option<String>>(&cache_key, NAME_TTL).await {
                if let Some(name) = cached {
                    item.name = name;
                }
            } else {
                uncached.push(item.appid);
            }
        }

        for chunk in uncached.chunks(100) {
            if let Ok(batch_names) = self.fetch_batch_app_names(chunk).await {
                for (appid, name) in batch_names {
                    let cache_key = format!("appname-{appid}");
                    let _ = self.cache.put(&cache_key, &Some(name.clone())).await;
                    if let Some(item) = items.iter_mut().find(|item| item.appid == appid) {
                        item.name = name;
                    }
                }
            }
        }

        let still_missing: Vec<u32> = items
            .iter()
            .filter(|item| item.name.is_empty())
            .map(|item| item.appid)
            .collect();
        let mut network_calls = 0usize;
        for appid in still_missing {
            let cache_key = format!("appname-{appid}");
            if self
                .cache
                .get::<Option<String>>(&cache_key, NAME_TTL)
                .await
                .is_some()
            {
                continue;
            }
            if network_calls >= RESOLVE_NETWORK_CAP {
                break;
            }
            network_calls += 1;
            if let Ok(name) = self.fetch_app_name(appid).await {
                let _ = self.cache.put(&cache_key, &name).await;
                if let Some(name) = name
                    && let Some(item) = items.iter_mut().find(|item| item.appid == appid)
                {
                    item.name = name;
                }
            }
        }
        let incomplete = items.iter().any(|item| item.name.is_empty());
        Ok((items, incomplete))
    }

    async fn fetch_batch_app_names(
        &self,
        appids: &[u32],
    ) -> Result<Vec<(u32, String)>, SteamFailure> {
        let ids: Vec<Value> = appids
            .iter()
            .map(|appid| serde_json::json!({"appid": appid}))
            .collect();
        let payload = serde_json::json!({
            "ids": ids,
            "context": {"language": "english", "country_code": "US"},
            "data_request": {"include_basic_info": true}
        });
        let url = format!("{}/IStoreBrowseService/GetItems/v1/", self.api_base);
        let value = self
            .get_json(
                &url,
                &[
                    ("input_json", payload.to_string()),
                    ("format", "json".into()),
                ],
            )
            .await?;
        let mut out = Vec::new();
        if let Some(store_items) = value
            .pointer("/response/store_items")
            .and_then(Value::as_array)
        {
            for entry in store_items {
                if let (Some(appid), Some(name)) = (
                    entry.get("appid").and_then(Value::as_u64),
                    entry.get("name").and_then(Value::as_str),
                ) && !name.trim().is_empty()
                {
                    out.push((appid as u32, name.to_string()));
                }
            }
        }
        Ok(out)
    }

    async fn fetch_app_name(&self, appid: u32) -> Result<Option<String>, SteamFailure> {
        let url = format!("{}/api/appdetails", self.store_base);
        let value = self
            .get_json_no_key_query(&url, &[("appids", appid.to_string())])
            .await?;
        Ok(parse_app_name(appid, &value))
    }

    async fn get_json(&self, url: &str, query: &[(&str, String)]) -> Result<Value, SteamFailure> {
        self.send(url, query, true).await
    }

    async fn get_json_no_key(&self, url: &str) -> Result<Value, SteamFailure> {
        self.send(url, &[], false).await
    }

    async fn get_json_no_key_query(
        &self,
        url: &str,
        query: &[(&str, String)],
    ) -> Result<Value, SteamFailure> {
        self.send(url, query, false).await
    }

    async fn send(
        &self,
        url: &str,
        query: &[(&str, String)],
        with_key: bool,
    ) -> Result<Value, SteamFailure> {
        debug_assert!(
            !url.contains("key=") && query.iter().all(|(name, _)| *name != "key"),
            "API key must not be placed in the URL"
        );
        let mut attempt = 0;
        loop {
            let mut request = self.http.get(url).query(query);
            if with_key {
                request = request.header("x-webapi-key", self.key.expose());
            }
            let response = request
                .send()
                .await
                .map_err(|err| self.fail(err.to_string()))?;
            let status = response.status();
            let retry_after = response
                .headers()
                .get("retry-after")
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse::<u64>().ok())
                .filter(|seconds| *seconds <= 30);
            let body = response
                .text()
                .await
                .map_err(|err| self.fail(err.to_string()))?;
            let body = self.key.scrub(&body);
            if status.is_success() {
                return serde_json::from_str(&body).map_err(|err| {
                    self.fail(format!(
                        "steam returned non-JSON ({status}): {}",
                        truncate(&body, 120)
                    ))
                    .with_parse(err)
                });
            }
            if attempt == 0 && (status.as_u16() == 429 || status.is_server_error()) {
                attempt += 1;
                tokio::time::sleep(Duration::from_secs(retry_after.unwrap_or(2))).await;
                continue;
            }
            return Err(self.fail(format!("steam HTTP {status}: {}", truncate(&body, 180))));
        }
    }

    fn fail(&self, message: String) -> SteamFailure {
        SteamFailure {
            message: self.key.scrub(&message),
        }
    }
}

pub fn owned_games_query(steam_id: u64) -> Vec<(&'static str, String)> {
    vec![
        ("steamid", steam_id.to_string()),
        ("include_appinfo", "true".into()),
        ("include_played_free_games", "false".into()),
        ("format", "json".into()),
    ]
}

fn parse_owned(value: &Value) -> Result<Vec<OwnedGame>, SteamFailure> {
    let response = value.get("response").ok_or_else(|| SteamFailure {
        message: "owned-games response had no response object".into(),
    })?;
    if response.get("game_count").is_none() && response.get("games").is_none() {
        return Err(SteamFailure {
            message: "Steam returned no owned-games list. The profile's game details may be private, or the API key cannot see this account.".into(),
        });
    }
    let games = response
        .get("games")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::with_capacity(games.len());
    for game in games {
        let appid = game
            .get("appid")
            .and_then(Value::as_u64)
            .ok_or_else(|| SteamFailure {
                message: "owned game was missing appid".into(),
            })? as u32;
        let name = game
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let playtime_minutes = game
            .get("playtime_forever")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32;
        out.push(OwnedGame {
            appid,
            name,
            playtime_minutes,
        });
    }
    Ok(out)
}

fn parse_service_wishlist(value: &Value) -> Result<Vec<WishlistItem>, SteamFailure> {
    let response = value
        .get("response")
        .cloned()
        .unwrap_or_else(|| value.clone());
    let items = response
        .get("items")
        .or_else(|| response.get("wishlist"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::new();
    for item in items {
        let Some(appid) = item.get("appid").and_then(Value::as_u64) else {
            continue;
        };
        out.push(WishlistItem {
            appid: appid as u32,
            name: item
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            priority: item.get("priority").and_then(Value::as_i64),
        });
    }
    Ok(out)
}

fn parse_store_wishlist(value: &Value) -> Result<Vec<WishlistItem>, SteamFailure> {
    if value.as_array().is_some() {
        return Ok(Vec::new());
    }
    let Some(object) = value.as_object() else {
        return Err(SteamFailure {
            message: "store wishlist was not a JSON object".into(),
        });
    };
    if object.contains_key("success")
        && object.get("success").and_then(Value::as_bool) == Some(false)
    {
        return Err(SteamFailure {
            message: "store wishlist request was rejected".into(),
        });
    }
    let mut out = Vec::new();
    for (key, item) in object {
        let Ok(appid) = key.parse::<u32>() else {
            continue;
        };
        out.push(WishlistItem {
            appid,
            name: item
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            priority: item.get("priority").and_then(Value::as_i64),
        });
    }
    out.sort_by_key(|item| item.priority.unwrap_or(i64::MAX));
    Ok(out)
}

fn parse_app_name(appid: u32, value: &Value) -> Option<String> {
    let entry = value.get(appid.to_string())?;
    if entry.get("success").and_then(Value::as_bool) == Some(false) {
        return None;
    }
    entry
        .get("data")
        .and_then(|data| data.get("name"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

impl SteamFailure {
    fn with_parse(mut self, err: serde_json::Error) -> Self {
        self.message = format!("{} ({err})", self.message);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Secret;
    use axum::response::IntoResponse;
    use axum::{Router, extract::Query, http::HeaderMap, routing::get};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn owned_query_has_no_key_parameter() {
        let query = owned_games_query(1);
        assert!(query.iter().all(|(name, _)| *name != "key"));
        assert!(
            query
                .iter()
                .any(|(name, value)| *name == "include_played_free_games" && value == "false")
        );
    }

    #[test]
    fn private_profile_is_an_error() {
        let err = parse_owned(&serde_json::json!({"response": {}})).unwrap_err();
        assert!(err.message.contains("private"));
    }

    #[test]
    fn empty_library_is_not_private() {
        let games = parse_owned(&serde_json::json!({"response": {"game_count": 0}})).unwrap();
        assert!(games.is_empty());
    }

    #[tokio::test]
    async fn retries_429_and_scrubs_key_from_errors() {
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_route = hits.clone();
        let app = Router::new().route(
            "/IPlayerService/GetOwnedGames/v1/",
            get(
                move |headers: HeaderMap, Query(query): Query<Vec<(String, String)>>| {
                    let hits_route = hits_route.clone();
                    async move {
                        assert!(headers.get("x-webapi-key").is_some());
                        assert!(query.iter().all(|(name, _)| name != "key"));
                        let n = hits_route.fetch_add(1, Ordering::SeqCst);
                        if n == 0 {
                            (
                                axum::http::StatusCode::TOO_MANY_REQUESTS,
                                "slow down key=0123456789abcdef",
                            )
                                .into_response()
                        } else {
                            axum::Json(serde_json::json!({
                            "response": {
                                "game_count": 1,
                                "games": [{"appid": 10, "name": "Hades", "playtime_forever": 60}]
                            }
                        }))
                        .into_response()
                        }
                    }
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let client = SteamClient::with_bases(
            Secret::new("0123456789abcdef"),
            42,
            DiskCache::new(
                std::env::temp_dir().join(format!("steam-shelf-http-{}", std::process::id())),
            ),
            format!("http://{addr}"),
            format!("http://{addr}"),
        )
        .unwrap();
        let games = client.owned_games().await.unwrap();
        assert_eq!(games[0].name, "Hades");
        assert_eq!(hits.load(Ordering::SeqCst), 2);

        let bad = client.fail("leaked 0123456789abcdef".into());
        assert!(!bad.message.contains("0123456789abcdef"));
    }

    #[tokio::test]
    async fn wishlist_falls_back_to_store_names() {
        let app = Router::new()
            .route(
                "/IWishlistService/GetWishlist/v1/",
                get(|| async { axum::http::StatusCode::NOT_FOUND }),
            )
            .route(
                "/wishlist/profiles/42/wishlistdata/",
                get(|| async {
                    axum::Json(serde_json::json!({
                        "10": {"name": "Hades", "priority": 2}
                    }))
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let client = SteamClient::with_bases(
            Secret::new("0123456789abcdef"),
            42,
            DiskCache::new(
                std::env::temp_dir().join(format!("steam-shelf-wish-{}", std::process::id())),
            ),
            format!("http://{addr}"),
            format!("http://{addr}"),
        )
        .unwrap();
        let snapshot = client.wishlist().await.unwrap();
        assert_eq!(snapshot.items[0].name, "Hades");
        assert!(!snapshot.names_incomplete);
    }
}
