use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::Mutex;

use crate::cache::{DiskCache, slug_key, unix_now};
use crate::config::truncate;
use crate::names::{Confidence, compare, normalize};

/// Standard Epic Games Launcher OAuth credentials & User-Agent (`derrod/legendary`).
pub const DEFAULT_CLIENT_ID: &str = "34a02cf8f4414e29b15921876da36f9a";
pub const DEFAULT_CLIENT_SECRET: &str = "daafbccc737745039dffe53d94fc76cf";
pub const LAUNCHER_UA: &str =
    "UELauncher/11.0.1-14907503+++Portal+Release-Live Windows/10.0.19041.1.256.64bit";

const CATALOG_NS_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const LIBRARY_TTL: Duration = Duration::from_secs(2 * 60 * 60);
const FOREGROUND_REFRESH_MARGIN_SECS: u64 = 300;
const CATALOG_CHUNK_SIZE: usize = 50;
const MAX_LIBRARY_PAGES: usize = 200;

pub const DEFAULT_LIMIT: usize = 50;
pub const MAX_LIMIT: usize = 200;
pub const BATCH_CAP: usize = 50;
pub const CANDIDATE_CAP: usize = 5;

pub const LIBRARY_NOTE: &str = "Epic Games library resolved from library-service and per-namespace catalog metadata (base games only; DLCs with mainGameItem, Unreal Engine assets, audiences, and consumables are excluded).";
pub const OWNS_NOTE: &str = "owned means the title matched a base game in this Epic Games account's library (claimed free giveaways and store purchases).";

#[derive(Clone)]
pub struct EpicEndpoints {
    pub oauth_token: String,
    pub library_base: String,
    pub catalog_base: String,
}

impl Default for EpicEndpoints {
    fn default() -> Self {
        Self {
            oauth_token:
                "https://account-public-service-prod03.ol.epicgames.com/account/api/oauth/token"
                    .into(),
            library_base: "https://library-service.live.use1a.on.epicgames.com".into(),
            catalog_base: "https://catalog-public-service-prod06.ol.epicgames.com".into(),
        }
    }
}

#[derive(Clone)]
pub struct EpicUserClient {
    http: reqwest::Client,
    client_id: String,
    client_secret: String,
    token_path: PathBuf,
    endpoints: EpicEndpoints,
    cache: DiskCache,
    lock: Arc<Mutex<()>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredTokens {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_unix: u64,
    #[serde(default)]
    pub refresh_expires_unix: Option<u64>,
    #[serde(default)]
    pub refreshed_unix: u64,
    pub account_id: String,
    pub display_name: String,
}

#[derive(Debug, Clone)]
struct ActiveSession {
    access_token: String,
    account_id: String,
    display_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct OwnedEpicGame {
    pub namespace: String,
    pub catalog_item_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_name: Option<String>,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub developer: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub categories: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confidence: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct BatchOwnsRow {
    pub query: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matched: Option<OwnedEpicGame>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<OwnedEpicGame>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct EpicOwnsReport {
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    pub note: String,
    pub library_size: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matched: Option<OwnedEpicGame>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<OwnedEpicGame>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub batch: Vec<BatchOwnsRow>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct EpicLibraryReport {
    pub action: String,
    pub authenticated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    pub note: String,
    pub total: u32,
    pub offset: u32,
    pub limit: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<u32>,
    pub returned: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<OwnedEpicGame>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibraryAction {
    Status,
    List,
    Search,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct NamespaceCatalogCache {
    queried_ids: BTreeSet<String>,
    items: BTreeMap<String, CatalogItemSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CatalogItemSummary {
    id: String,
    namespace: String,
    title: String,
    developer: Option<String>,
    categories: Vec<String>,
    entitlement_type: Option<String>,
    item_type: Option<String>,
    has_main_game_item: bool,
}

impl CatalogItemSummary {
    fn from_json(fallback_ns: &str, fallback_id: &str, item: &Value) -> Self {
        let id = item
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(fallback_id)
            .to_string();
        let namespace = item
            .get("namespace")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(fallback_ns)
            .to_string();
        let title = item
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string();
        let developer = item
            .get("developer")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let categories = item
            .get("categories")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|c| c.get("path").and_then(Value::as_str))
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let entitlement_type = item
            .get("entitlementType")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let item_type = item
            .get("itemType")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let has_main_game_obj = item
            .get("mainGameItem")
            .is_some_and(|v| !v.is_null() && v.as_object().is_none_or(|o| !o.is_empty()));
        let has_main_game_list = item
            .get("mainGameItemList")
            .and_then(Value::as_array)
            .is_some_and(|arr| !arr.is_empty());
        Self {
            id,
            namespace,
            title,
            developer,
            categories,
            entitlement_type,
            item_type,
            has_main_game_item: has_main_game_obj || has_main_game_list,
        }
    }

    fn is_base_game(&self) -> bool {
        if self.has_main_game_item || self.title.trim().is_empty() {
            return false;
        }
        if self.entitlement_type.as_deref().is_some_and(|t| {
            t.eq_ignore_ascii_case("AUDIENCE") || t.eq_ignore_ascii_case("CONSUMABLE")
        }) {
            return false;
        }
        if self
            .item_type
            .as_deref()
            .is_some_and(|t| t.eq_ignore_ascii_case("CONSUMABLE"))
        {
            return false;
        }
        let is_excluded_cat = self.categories.iter().any(|path| {
            let p = path.to_ascii_lowercase();
            matches!(
                p.as_str(),
                "addons"
                    | "audience"
                    | "mods"
                    | "engines"
                    | "plugins"
                    | "assets"
                    | "digitalextras"
                    | "consumable"
                    | "cosmetics"
            ) || p.starts_with("addons/")
                || p.starts_with("audience/")
                || p.starts_with("mods/")
                || p.starts_with("engines/")
                || p.starts_with("plugins/")
                || p.starts_with("assets/")
                || p.starts_with("digitalextras/")
                || p.starts_with("consumable/")
                || p.starts_with("cosmetics/")
        });
        if is_excluded_cat {
            return false;
        }
        let has_game_category = self.categories.iter().any(|path| {
            let p = path.to_ascii_lowercase();
            p == "games" || p.starts_with("games/edition/base")
        });
        let is_executable = self
            .entitlement_type
            .as_deref()
            .is_some_and(|t| t.eq_ignore_ascii_case("EXECUTABLE"));
        has_game_category || is_executable
    }
}

#[derive(Debug, Clone)]
struct RawLibraryRecord {
    namespace: String,
    catalog_item_id: String,
    app_name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct OAuthWireResponse {
    access_token: String,
    #[serde(default = "default_expires")]
    expires_in: u64,
    refresh_token: String,
    #[serde(default)]
    refresh_expires: Option<u64>,
    account_id: String,
    #[serde(default, rename = "displayName", alias = "display_name")]
    display_name: Option<String>,
}

fn default_expires() -> u64 {
    28_800
}

impl EpicUserClient {
    pub fn from_env(cache: DiskCache, token_path: PathBuf) -> Result<Self, String> {
        let client_id = std::env::var("EPIC_CLIENT_ID")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_CLIENT_ID.to_string());
        let client_secret = std::env::var("EPIC_CLIENT_SECRET")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_CLIENT_SECRET.to_string());
        Self::with_endpoints(
            client_id,
            client_secret,
            token_path,
            EpicEndpoints::default(),
            cache,
        )
    }

    pub fn with_endpoints(
        client_id: String,
        client_secret: String,
        token_path: PathBuf,
        endpoints: EpicEndpoints,
        cache: DiskCache,
    ) -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(25))
            .user_agent(LAUNCHER_UA)
            .build()
            .map_err(|err| scrub_secrets(&err.to_string(), Some(&client_secret), &[]))?;
        Ok(Self {
            http,
            client_id,
            client_secret,
            token_path,
            endpoints,
            cache,
            lock: Arc::new(Mutex::new(())),
        })
    }

    pub fn token_path(&self) -> &Path {
        &self.token_path
    }

    pub fn has_token_file(&self) -> bool {
        self.token_path.exists()
    }

    pub fn get_auth_url(&self) -> String {
        let redirect = format!(
            "https://www.epicgames.com/id/api/redirect?clientId={}&responseType=code",
            self.client_id
        );
        let encoded: String = url::form_urlencoded::byte_serialize(redirect.as_bytes()).collect();
        format!("https://www.epicgames.com/id/login?redirectUrl={encoded}")
    }

    pub async fn exchange_code(&self, raw: &str) -> Result<String, String> {
        let code = extract_code(raw)?;
        let _guard = self.lock.lock().await;
        let form = [
            ("grant_type", "authorization_code".to_string()),
            ("code", code.clone()),
            ("token_type", "eg1".to_string()),
        ];
        let resp = self.post_oauth_form(&form, &[&code]).await?;
        let now = unix_now();
        let display_name = resp
            .display_name
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "EpicUser".to_string());
        let stored = StoredTokens {
            access_token: resp.access_token,
            refresh_token: resp.refresh_token,
            expires_unix: now.saturating_add(resp.expires_in),
            refresh_expires_unix: resp.refresh_expires.map(|s| now.saturating_add(s)),
            refreshed_unix: now,
            account_id: resp.account_id,
            display_name: display_name.clone(),
        };
        self.save_tokens(&stored).await?;
        Ok(display_name)
    }

    /// Background helper: refreshes `tokens.json` if it exists and either `expires_unix`
    /// is within `min_ttl` OR at least `max_age` has elapsed since the last refresh.
    pub async fn refresh_if_needed(
        &self,
        min_ttl: Duration,
        max_age: Duration,
    ) -> Result<bool, String> {
        let _guard = self.lock.lock().await;
        if !self.has_token_file() {
            return Ok(false);
        }
        let mut stored = self.load_tokens().await?;
        let now = unix_now();
        let near_expiry = stored.expires_unix <= now.saturating_add(min_ttl.as_secs());
        let due_periodic = now.saturating_sub(stored.refreshed_unix) >= max_age.as_secs();
        if !near_expiry && !due_periodic {
            return Ok(false);
        }
        self.refresh_locked(&mut stored).await?;
        self.save_tokens(&stored).await?;
        Ok(true)
    }

    pub async fn auth_status(&self) -> EpicLibraryReport {
        if !self.has_token_file() {
            return EpicLibraryReport {
                action: "status".into(),
                authenticated: false,
                display_name: None,
                note: format!(
                    "Epic Games OAuth is not configured yet (no token file at {}). Run `epic-shelf auth --print-url` and complete one-time sign-in with `epic-shelf auth --code '<json_or_code>'`.",
                    self.token_path.display()
                ),
                total: 0,
                offset: 0,
                limit: 0,
                next_offset: None,
                returned: 0,
                items: Vec::new(),
            };
        }
        match self.ensure_session().await {
            Ok(session) => EpicLibraryReport {
                action: "status".into(),
                authenticated: true,
                display_name: Some(session.display_name),
                note: LIBRARY_NOTE.into(),
                total: 0,
                offset: 0,
                limit: 0,
                next_offset: None,
                returned: 0,
                items: Vec::new(),
            },
            Err(err) => EpicLibraryReport {
                action: "status".into(),
                authenticated: false,
                display_name: None,
                note: format!("Epic Games token check failed: {err}"),
                total: 0,
                offset: 0,
                limit: 0,
                next_offset: None,
                returned: 0,
                items: Vec::new(),
            },
        }
    }

    pub async fn owned_games(&self, country: &str) -> Result<(String, Vec<OwnedEpicGame>), String> {
        if !self.has_token_file() {
            return Err(
                "Epic Games account is not authenticated yet. Run `epic-shelf auth --print-url` and complete sign-in with `epic-shelf auth --code '<json_or_code>'`.".into(),
            );
        }
        let session = self.ensure_session().await?;
        let lib_cache_key = slug_key("epic-lib", &format!("{}-{country}", session.account_id));
        if let Some(cached) = self
            .cache
            .get::<Vec<OwnedEpicGame>>(&lib_cache_key, LIBRARY_TTL)
            .await
        {
            return Ok((session.display_name, cached));
        }

        let records = self.fetch_library_records(&session.access_token).await?;
        let mut by_ns: BTreeMap<String, BTreeMap<String, Option<String>>> = BTreeMap::new();
        for rec in records {
            let entry = by_ns
                .entry(rec.namespace)
                .or_default()
                .entry(rec.catalog_item_id)
                .or_insert(None);
            if entry.is_none() && rec.app_name.is_some() {
                *entry = rec.app_name;
            }
        }

        let mut candidates = Vec::new();
        for (namespace, item_map) in by_ns {
            let item_ids: Vec<String> = item_map.keys().cloned().collect();
            let ns_meta = self
                .resolve_namespace_catalog(&session.access_token, &namespace, &item_ids, country)
                .await?;
            for (cat_id, app_name) in item_map {
                let Some(meta) = ns_meta.get(&cat_id) else {
                    continue;
                };
                if !meta.is_base_game() {
                    continue;
                }
                candidates.push(OwnedEpicGame {
                    namespace: meta.namespace.clone(),
                    catalog_item_id: meta.id.clone(),
                    app_name,
                    title: meta.title.clone(),
                    developer: meta.developer.clone(),
                    categories: meta.categories.clone(),
                    confidence: None,
                });
            }
        }

        let games = deduplicate_base_games(candidates);
        let _ = self.cache.put(&lib_cache_key, &games).await;
        Ok((session.display_name, games))
    }

    pub async fn query_library(
        &self,
        action: LibraryAction,
        query: Option<&str>,
        offset: Option<u32>,
        limit: Option<u32>,
        country: &str,
    ) -> Result<EpicLibraryReport, String> {
        if matches!(action, LibraryAction::Status) {
            return Ok(self.auth_status().await);
        }
        let (display_name, games) = self.owned_games(country).await?;
        evaluate_library_query(&display_name, &games, action, query, offset, limit)
    }

    pub async fn query_owns(
        &self,
        name: Option<&str>,
        names: Option<&[String]>,
        country: &str,
    ) -> Result<EpicOwnsReport, String> {
        let (display_name, games) = self.owned_games(country).await?;
        if let Some(batch_names) = names.filter(|list| !list.is_empty()) {
            return check_owns_batch(&games, Some(&display_name), batch_names);
        }
        let single = name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                "pass name or names with at least one non-empty game title".to_string()
            })?;
        check_owns(&games, Some(&display_name), single)
    }

    async fn fetch_library_records(
        &self,
        access_token: &str,
    ) -> Result<Vec<RawLibraryRecord>, String> {
        let mut out = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen_cursors = HashSet::new();
        let url = format!(
            "{}/library/api/public/items",
            self.endpoints.library_base.trim_end_matches('/')
        );

        for _ in 0..MAX_LIBRARY_PAGES {
            let mut params = vec![("includeMetadata", "true".to_string())];
            if let Some(cur) = &cursor {
                params.push(("cursor", cur.clone()));
            }
            let response = self
                .http
                .get(&url)
                .query(&params)
                .header("Authorization", format!("bearer {access_token}"))
                .header("User-Agent", LAUNCHER_UA)
                .send()
                .await
                .map_err(|err| self.scrub(&err.to_string(), &[access_token]))?;
            let status = response.status();
            let body = response
                .text()
                .await
                .map_err(|err| self.scrub(&err.to_string(), &[access_token]))?;
            if !status.is_success() {
                return Err(self.scrub(
                    &format!(
                        "Epic library-service HTTP {status}: {}",
                        truncate(&body, 180)
                    ),
                    &[access_token],
                ));
            }
            let value: Value = serde_json::from_str(&body).map_err(|err| {
                self.scrub(
                    &format!("Epic library-service invalid JSON: {err}"),
                    &[access_token],
                )
            })?;
            if let Some(records) = value.get("records").and_then(Value::as_array) {
                for rec in records {
                    let Some(namespace) = rec
                        .get("namespace")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        continue;
                    };
                    if namespace.eq_ignore_ascii_case("ue") {
                        continue;
                    }
                    if rec
                        .get("sandboxType")
                        .and_then(Value::as_str)
                        .is_some_and(|s| s.eq_ignore_ascii_case("PRIVATE"))
                    {
                        continue;
                    }
                    let Some(catalog_item_id) = rec
                        .get("catalogItemId")
                        .or_else(|| rec.get("catalog_item_id"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        continue;
                    };
                    let app_name = rec
                        .get("appName")
                        .or_else(|| rec.get("app_name"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty() && *s != "1")
                        .map(str::to_string);
                    out.push(RawLibraryRecord {
                        namespace: namespace.to_string(),
                        catalog_item_id: catalog_item_id.to_string(),
                        app_name,
                    });
                }
            }

            let next = value
                .pointer("/responseMetadata/nextCursor")
                .or_else(|| value.pointer("/responseMetadata/next_cursor"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            match next {
                Some(next_cur) if seen_cursors.insert(next_cur.clone()) => {
                    cursor = Some(next_cur);
                }
                _ => break,
            }
        }
        Ok(out)
    }

    async fn resolve_namespace_catalog(
        &self,
        access_token: &str,
        namespace: &str,
        item_ids: &[String],
        country: &str,
    ) -> Result<BTreeMap<String, CatalogItemSummary>, String> {
        let cache_key = slug_key(&format!("ns-cat-{country}"), namespace);
        let mut cached = self
            .cache
            .get::<NamespaceCatalogCache>(&cache_key, CATALOG_NS_TTL)
            .await
            .unwrap_or_default();

        let missing: Vec<String> = item_ids
            .iter()
            .filter(|id| !cached.queried_ids.contains(*id))
            .cloned()
            .collect();

        if !missing.is_empty() {
            let url = format!(
                "{}/catalog/api/shared/namespace/{namespace}/bulk/items",
                self.endpoints.catalog_base.trim_end_matches('/')
            );
            for chunk in missing.chunks(CATALOG_CHUNK_SIZE) {
                let mut params: Vec<(&str, String)> = Vec::with_capacity(chunk.len() + 4);
                for id in chunk {
                    params.push(("id", id.clone()));
                }
                params.push(("includeDLCDetails", "true".into()));
                params.push(("includeMainGameDetails", "true".into()));
                params.push(("country", country.to_string()));
                params.push(("locale", "en".into()));

                let response = self
                    .http
                    .get(&url)
                    .query(&params)
                    .header("Authorization", format!("bearer {access_token}"))
                    .header("User-Agent", LAUNCHER_UA)
                    .send()
                    .await
                    .map_err(|err| self.scrub(&err.to_string(), &[access_token]))?;
                let status = response.status();
                let body = response
                    .text()
                    .await
                    .map_err(|err| self.scrub(&err.to_string(), &[access_token]))?;
                if !status.is_success() {
                    return Err(self.scrub(
                        &format!(
                            "Epic catalog bulk/items ({namespace}) HTTP {status}: {}",
                            truncate(&body, 180)
                        ),
                        &[access_token],
                    ));
                }
                let value: Value = serde_json::from_str(&body).map_err(|err| {
                    self.scrub(
                        &format!("Epic catalog bulk/items ({namespace}) invalid JSON: {err}"),
                        &[access_token],
                    )
                })?;
                if let Some(obj) = value.as_object() {
                    for (key, item_val) in obj {
                        let summary = CatalogItemSummary::from_json(namespace, key, item_val);
                        cached.items.insert(summary.id.clone(), summary.clone());
                        if key != &summary.id {
                            cached.items.insert(key.clone(), summary);
                        }
                    }
                }
                for id in chunk {
                    cached.queried_ids.insert(id.clone());
                }
            }
            let _ = self.cache.put(&cache_key, &cached).await;
        }

        Ok(cached.items)
    }

    async fn ensure_session(&self) -> Result<ActiveSession, String> {
        let _guard = self.lock.lock().await;
        let mut stored = self.load_tokens().await?;
        let now = unix_now();
        if stored.expires_unix <= now.saturating_add(FOREGROUND_REFRESH_MARGIN_SECS) {
            self.refresh_locked(&mut stored).await?;
            self.save_tokens(&stored).await?;
        }
        Ok(ActiveSession {
            access_token: stored.access_token,
            account_id: stored.account_id,
            display_name: stored.display_name,
        })
    }

    async fn refresh_locked(&self, stored: &mut StoredTokens) -> Result<(), String> {
        let form = [
            ("grant_type", "refresh_token".to_string()),
            ("refresh_token", stored.refresh_token.clone()),
            ("token_type", "eg1".to_string()),
        ];
        let refreshed = self
            .post_oauth_form(&form, &[&stored.refresh_token, &stored.access_token])
            .await?;
        let now = unix_now();
        stored.access_token = refreshed.access_token;
        stored.refresh_token = refreshed.refresh_token;
        stored.expires_unix = now.saturating_add(refreshed.expires_in);
        stored.refresh_expires_unix = refreshed.refresh_expires.map(|s| now.saturating_add(s));
        stored.refreshed_unix = now;
        if !refreshed.account_id.trim().is_empty() {
            stored.account_id = refreshed.account_id;
        }
        if let Some(name) = refreshed
            .display_name
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        {
            stored.display_name = name;
        }
        Ok(())
    }

    async fn post_oauth_form(
        &self,
        form: &[(&str, String)],
        extra_secrets: &[&str],
    ) -> Result<OAuthWireResponse, String> {
        let encoded = serde_urlencoded::to_string(form).map_err(|err| err.to_string())?;
        let basic_b64 = BASE64.encode(format!("{}:{}", self.client_id, self.client_secret));
        let basic_header = format!("Basic {basic_b64}");
        let mut all_secrets: Vec<&str> = Vec::with_capacity(extra_secrets.len() + 2);
        all_secrets.extend_from_slice(extra_secrets);
        all_secrets.push(&basic_b64);
        all_secrets.push(&basic_header);

        let response = self
            .http
            .post(&self.endpoints.oauth_token)
            .header("Authorization", &basic_header)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .header("User-Agent", LAUNCHER_UA)
            .body(encoded)
            .send()
            .await
            .map_err(|err| self.scrub(&err.to_string(), &all_secrets))?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|err| self.scrub(&err.to_string(), &all_secrets))?;
        if !status.is_success() {
            return Err(self.scrub(
                &format!("Epic OAuth HTTP {status}: {}", truncate(&body, 180)),
                &all_secrets,
            ));
        }
        serde_json::from_str(&body)
            .map_err(|err| self.scrub(&format!("Epic OAuth invalid JSON: {err}"), &all_secrets))
    }

    async fn load_tokens(&self) -> Result<StoredTokens, String> {
        let bytes = tokio::fs::read(&self.token_path)
            .await
            .map_err(|err| format!("could not read {}: {err}", self.token_path.display()))?;
        serde_json::from_slice(&bytes)
            .map_err(|err| format!("invalid token JSON at {}: {err}", self.token_path.display()))
    }

    async fn save_tokens(&self, tokens: &StoredTokens) -> Result<(), String> {
        if let Some(parent) = self.token_path.parent()
            && !parent.as_os_str().is_empty()
        {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|err| format!("token dir: {err}"))?;
        }
        let bytes = serde_json::to_vec_pretty(tokens).map_err(|err| err.to_string())?;
        let tmp = self.token_path.with_extension("tmp");
        #[cfg(unix)]
        {
            use std::io::Write;
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .mode(0o600)
                .open(&tmp)
                .map_err(|err| format!("token open: {err}"))?;
            file.write_all(&bytes)
                .map_err(|err| format!("token write: {err}"))?;
            file.sync_all()
                .map_err(|err| format!("token sync: {err}"))?;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))
                .map_err(|err| format!("token chmod: {err}"))?;
        }
        #[cfg(not(unix))]
        {
            tokio::fs::write(&tmp, &bytes)
                .await
                .map_err(|err| format!("token write: {err}"))?;
        }
        tokio::fs::rename(&tmp, &self.token_path)
            .await
            .map_err(|err| format!("token rename: {err}"))?;
        Ok(())
    }

    fn scrub(&self, text: &str, extra: &[&str]) -> String {
        scrub_secrets(text, Some(&self.client_secret), extra)
    }
}

fn deduplicate_base_games(mut candidates: Vec<OwnedEpicGame>) -> Vec<OwnedEpicGame> {
    candidates.sort_by(|left, right| {
        right
            .app_name
            .is_some()
            .cmp(&left.app_name.is_some())
            .then_with(|| left.title.to_lowercase().cmp(&right.title.to_lowercase()))
            .then_with(|| left.namespace.cmp(&right.namespace))
            .then_with(|| left.catalog_item_id.cmp(&right.catalog_item_id))
    });

    let mut seen_ids = BTreeSet::new();
    let mut seen_titles = BTreeSet::new();
    let mut out = Vec::with_capacity(candidates.len());
    for game in candidates {
        if !seen_ids.insert((game.namespace.clone(), game.catalog_item_id.clone())) {
            continue;
        }
        let norm = normalize(&game.title);
        if !norm.is_empty() && !seen_titles.insert(norm) {
            continue;
        }
        out.push(game);
    }
    out.sort_by(|left, right| {
        left.title
            .to_lowercase()
            .cmp(&right.title.to_lowercase())
            .then_with(|| left.namespace.cmp(&right.namespace))
            .then_with(|| left.catalog_item_id.cmp(&right.catalog_item_id))
    });
    out
}

pub fn extract_code(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("empty authorization code".into());
    }
    if trimmed.starts_with('{') {
        let value: Value = serde_json::from_str(trimmed)
            .map_err(|err| format!("invalid Epic authorization JSON: {err}"))?;
        if let Some(code) = value
            .get("authorizationCode")
            .or_else(|| value.get("code"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Ok(code.to_string());
        }
        if let Some(redirect_url) = value
            .get("redirectUrl")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
        {
            return extract_code(redirect_url);
        }
        if let Some(err_code) = value.get("errorCode").and_then(Value::as_str) {
            return Err(format!("Epic authorization response reported {err_code}"));
        }
        return Err("Epic JSON response did not contain authorizationCode".into());
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        let parsed =
            url::Url::parse(trimmed).map_err(|err| format!("invalid redirect URL: {err}"))?;
        if let Some((_, err_val)) = parsed.query_pairs().find(|(k, _)| k == "error") {
            let desc = parsed
                .query_pairs()
                .find(|(k, _)| k == "error_description")
                .map(|(_, v)| v.to_string())
                .unwrap_or_default();
            return Err(format!("Epic OAuth redirect reported {err_val}: {desc}"));
        }
        if let Some((_, code)) = parsed
            .query_pairs()
            .find(|(k, _)| k == "code" || k == "authorizationCode")
            && !code.trim().is_empty()
        {
            return Ok(code.trim().to_string());
        }
        return Err("redirect URL did not contain a ?code= parameter".into());
    }
    let unquoted = trimmed.trim_matches('"').trim_matches('\'').trim();
    if unquoted.is_empty() || unquoted.chars().any(char::is_whitespace) {
        return Err("invalid raw authorizationCode".into());
    }
    Ok(unquoted.to_string())
}

pub fn scrub_secrets(text: &str, client_secret: Option<&str>, extra: &[&str]) -> String {
    let mut out = text.to_string();
    let default_b64 = BASE64.encode(format!("{DEFAULT_CLIENT_ID}:{DEFAULT_CLIENT_SECRET}"));
    out = out.replace(DEFAULT_CLIENT_SECRET, "[redacted]");
    out = out.replace(&default_b64, "[redacted]");

    if let Some(secret) = client_secret.filter(|s| s.len() >= 4) {
        out = out.replace(secret, "[redacted]");
    }
    for item in extra {
        if item.len() >= 4 {
            out = out.replace(item, "[redacted]");
        }
    }

    while let Some(idx) = out.find("eg1~") {
        let end = out[idx..]
            .find(|ch: char| {
                ch.is_whitespace() || matches!(ch, '"' | '\'' | ',' | ';' | ')' | ']' | '}')
            })
            .map(|rel| idx + rel)
            .unwrap_or(out.len());
        out.replace_range(idx..end, "[eg1-redacted]");
    }

    for prefix in ["Basic ", "Bearer ", "bearer "] {
        let mut search_from = 0;
        while let Some(rel_idx) = out[search_from..].find(prefix) {
            let idx = search_from + rel_idx;
            let after = idx + prefix.len();
            if out[after..].starts_with("[redacted]") || out[after..].starts_with("[eg1-redacted]")
            {
                search_from = after + 10;
                continue;
            }
            let end = out[after..]
                .find(|ch: char| {
                    ch.is_whitespace() || matches!(ch, '"' | '\'' | ',' | ';' | ')' | ']')
                })
                .map(|rel| after + rel)
                .unwrap_or(out.len());
            if end > after {
                let replacement = format!("{prefix}[redacted]");
                let next_pos = idx + replacement.len();
                out.replace_range(idx..end, &replacement);
                search_from = next_pos;
            } else {
                search_from = after;
            }
        }
    }

    while let Some(idx) = out.find("eyJ") {
        let end = out[idx..]
            .find(|ch: char| !(ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.')))
            .map(|rel| idx + rel)
            .unwrap_or(out.len());
        if end.saturating_sub(idx) >= 12 {
            out.replace_range(idx..end, "[jwt-redacted]");
        } else {
            break;
        }
    }
    out
}

pub fn check_owns_batch(
    owned: &[OwnedEpicGame],
    display_name: Option<&str>,
    names: &[String],
) -> Result<EpicOwnsReport, String> {
    let cleaned: Vec<&str> = names
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .take(BATCH_CAP)
        .collect();
    if cleaned.is_empty() {
        return Err("names must contain at least one non-empty title".into());
    }
    let mut batch = Vec::with_capacity(cleaned.len());
    for query in cleaned {
        let single = check_owns(owned, display_name, query)?;
        batch.push(BatchOwnsRow {
            query: query.to_string(),
            status: single.status,
            matched: single.matched,
            candidates: single.candidates,
        });
    }
    Ok(EpicOwnsReport {
        status: "batch".into(),
        display_name: display_name.map(str::to_string),
        note: OWNS_NOTE.into(),
        library_size: owned.len() as u32,
        matched: None,
        candidates: Vec::new(),
        batch,
    })
}

pub fn check_owns(
    owned: &[OwnedEpicGame],
    display_name: Option<&str>,
    query: &str,
) -> Result<EpicOwnsReport, String> {
    let cleaned = query.trim();
    if cleaned.is_empty() {
        return Err("pass name or names with at least one non-empty game title".into());
    }

    let mut hits: Vec<(Confidence, OwnedEpicGame)> = owned
        .iter()
        .filter_map(|game| {
            compare(cleaned, &game.title).map(|conf| {
                let mut copy = game.clone();
                copy.confidence = Some(conf.as_str().into());
                (conf, copy)
            })
        })
        .collect();
    hits.sort_by(|left, right| right.0.cmp(&left.0).then(left.1.title.cmp(&right.1.title)));

    let high: Vec<_> = hits
        .iter()
        .filter(|(conf, _)| *conf == Confidence::High)
        .cloned()
        .collect();
    if high.len() == 1 {
        return Ok(EpicOwnsReport {
            status: "owned".into(),
            display_name: display_name.map(str::to_string),
            note: OWNS_NOTE.into(),
            library_size: owned.len() as u32,
            matched: Some(high[0].1.clone()),
            candidates: Vec::new(),
            batch: Vec::new(),
        });
    }
    if !hits.is_empty() {
        let shown: Vec<OwnedEpicGame> = hits
            .into_iter()
            .take(CANDIDATE_CAP)
            .map(|(_, game)| game)
            .collect();
        return Ok(EpicOwnsReport {
            status: "ambiguous".into(),
            display_name: display_name.map(str::to_string),
            note: format!(
                "{OWNS_NOTE} Multiple titles matched or the only match was non-exact; inspect candidates."
            ),
            library_size: owned.len() as u32,
            matched: None,
            candidates: shown,
            batch: Vec::new(),
        });
    }
    Ok(EpicOwnsReport {
        status: "neither".into(),
        display_name: display_name.map(str::to_string),
        note: OWNS_NOTE.into(),
        library_size: owned.len() as u32,
        matched: None,
        candidates: Vec::new(),
        batch: Vec::new(),
    })
}

pub fn evaluate_library_query(
    display_name: &str,
    games: &[OwnedEpicGame],
    action: LibraryAction,
    query: Option<&str>,
    offset: Option<u32>,
    limit: Option<u32>,
) -> Result<EpicLibraryReport, String> {
    let offset_usize = offset.unwrap_or(0) as usize;
    let limit_usize = limit
        .map(|v| (v as usize).clamp(1, MAX_LIMIT))
        .unwrap_or(DEFAULT_LIMIT);

    let filtered: Vec<OwnedEpicGame> = match action {
        LibraryAction::List => games.to_vec(),
        LibraryAction::Search => {
            let q = query
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "search requires query".to_string())?;
            let q_lower = q.to_lowercase();
            games
                .iter()
                .filter(|g| {
                    compare(q, &g.title).is_some() || g.title.to_lowercase().contains(&q_lower)
                })
                .cloned()
                .collect()
        }
        LibraryAction::Status => Vec::new(),
    };

    let total = filtered.len();
    let shown: Vec<OwnedEpicGame> = filtered
        .into_iter()
        .skip(offset_usize)
        .take(limit_usize)
        .collect();
    let next_offset = if offset_usize.saturating_add(shown.len()) < total {
        Some((offset_usize + shown.len()) as u32)
    } else {
        None
    };

    Ok(EpicLibraryReport {
        action: match action {
            LibraryAction::List => "list",
            LibraryAction::Search => "search",
            LibraryAction::Status => "status",
        }
        .into(),
        authenticated: true,
        display_name: Some(display_name.to_string()),
        note: LIBRARY_NOTE.into(),
        total: total as u32,
        offset: offset_usize as u32,
        limit: limit_usize as u32,
        next_offset,
        returned: shown.len() as u32,
        items: shown,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::test_dir;
    use axum::{
        Router,
        extract::{Path as AxumPath, Query, RawQuery},
        http::HeaderMap,
        routing::{get, post},
    };
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn builds_exact_legendary_login_url() {
        let dir = test_dir("auth-url");
        let client = EpicUserClient::with_endpoints(
            DEFAULT_CLIENT_ID.into(),
            DEFAULT_CLIENT_SECRET.into(),
            dir.join("tokens.json"),
            EpicEndpoints::default(),
            DiskCache::new(&dir),
        )
        .unwrap();
        assert_eq!(
            client.get_auth_url(),
            "https://www.epicgames.com/id/login?redirectUrl=https%3A%2F%2Fwww.epicgames.com%2Fid%2Fapi%2Fredirect%3FclientId%3D34a02cf8f4414e29b15921876da36f9a%26responseType%3Dcode"
        );
    }

    #[test]
    fn extracts_code_from_json_url_and_raw_string() {
        let epic_json = r#"{"redirectUrl":"https://localhost/launcher/authorized?code=0123456789abcdef0123456789abcdef","authorizationCode":"0123456789abcdef0123456789abcdef","exchangeCode":null,"sid":null}"#;
        assert_eq!(
            extract_code(epic_json).unwrap(),
            "0123456789abcdef0123456789abcdef"
        );
        assert_eq!(
            extract_code("https://localhost/launcher/authorized?code=fedcba9876543210").unwrap(),
            "fedcba9876543210"
        );
        assert_eq!(
            extract_code("  aabbccddeeff00112233445566778899  ").unwrap(),
            "aabbccddeeff00112233445566778899"
        );
        assert!(extract_code("   ").is_err());
    }

    #[test]
    fn scrubs_eg1_tokens_client_secret_and_auth_codes() {
        let dirty = format!(
            "Epic error with access=eg1~eyJ0ZXN0IjoxfQ.testpayload refresh=eg1~refresh998877 secret={DEFAULT_CLIENT_SECRET} code=authcode776655 Basic ZGFhZmJjY2M="
        );
        let cleaned = scrub_secrets(
            &dirty,
            Some(DEFAULT_CLIENT_SECRET),
            &["authcode776655", "eg1~refresh998877"],
        );
        assert!(!cleaned.contains("eg1~"));
        assert!(!cleaned.contains("testpayload"));
        assert!(!cleaned.contains("refresh998877"));
        assert!(!cleaned.contains(DEFAULT_CLIENT_SECRET));
        assert!(!cleaned.contains("authcode776655"));
        assert!(!cleaned.contains("ZGFhZmJjY2M="));
    }

    #[tokio::test]
    async fn oauth_exchange_refresh_pagination_and_dlc_filtering_against_mock() {
        let token_calls = Arc::new(AtomicUsize::new(0));
        let token_calls_route = token_calls.clone();

        let expected_basic = format!(
            "Basic {}",
            BASE64.encode(format!("{DEFAULT_CLIENT_ID}:{DEFAULT_CLIENT_SECRET}"))
        );
        let expected_basic_route = expected_basic.clone();

        let app = Router::new()
            .route(
                "/account/api/oauth/token",
                post(move |headers: HeaderMap, body: String| {
                    let token_calls_route = token_calls_route.clone();
                    let expected_basic_route = expected_basic_route.clone();
                    async move {
                        assert_eq!(
                            headers.get("authorization").and_then(|v| v.to_str().ok()),
                            Some(expected_basic_route.as_str())
                        );
                        assert_eq!(
                            headers.get("user-agent").and_then(|v| v.to_str().ok()),
                            Some(LAUNCHER_UA)
                        );
                        let form: HashMap<String, String> =
                            serde_urlencoded::from_str(&body).unwrap();
                        assert_eq!(form.get("token_type").map(String::as_str), Some("eg1"));
                        let call_no = token_calls_route.fetch_add(1, Ordering::SeqCst);
                        if call_no == 0 {
                            assert_eq!(
                                form.get("grant_type").map(String::as_str),
                                Some("authorization_code")
                            );
                            assert_eq!(form.get("code").map(String::as_str), Some("hexcode123456"));
                            axum::Json(serde_json::json!({
                                "access_token": "eg1~initial_access_token_secret",
                                "expires_in": 3600,
                                "refresh_token": "eg1~initial_refresh_token_secret",
                                "refresh_expires": 86400,
                                "account_id": "acct_0001",
                                "displayName": "ShelfTester"
                            }))
                        } else {
                            assert_eq!(
                                form.get("grant_type").map(String::as_str),
                                Some("refresh_token")
                            );
                            assert_eq!(
                                form.get("refresh_token").map(String::as_str),
                                Some("eg1~initial_refresh_token_secret")
                            );
                            axum::Json(serde_json::json!({
                                "access_token": "eg1~refreshed_access_token_secret",
                                "expires_in": 28800,
                                "refresh_token": "eg1~rotated_refresh_token_secret",
                                "refresh_expires": 86400,
                                "account_id": "acct_0001",
                                "displayName": "ShelfTester"
                            }))
                        }
                    }
                }),
            )
            .route(
                "/library/api/public/items",
                get(
                    |headers: HeaderMap, Query(params): Query<HashMap<String, String>>| async move {
                        assert_eq!(
                            headers.get("authorization").and_then(|v| v.to_str().ok()),
                            Some("bearer eg1~refreshed_access_token_secret")
                        );
                        assert_eq!(
                            headers.get("user-agent").and_then(|v| v.to_str().ok()),
                            Some(LAUNCHER_UA)
                        );
                        assert_eq!(
                            params.get("includeMetadata").map(String::as_str),
                            Some("true")
                        );
                        match params.get("cursor").map(String::as_str) {
                            None => axum::Json(serde_json::json!({
                                "records": [
                                    {
                                        "namespace": "ue",
                                        "catalogItemId": "ue_asset_1",
                                        "appName": "UEAssetPack"
                                    },
                                    {
                                        "namespace": "ns_remedy",
                                        "catalogItemId": "cat_control_base",
                                        "appName": "Calluna"
                                    },
                                    {
                                        "namespace": "ns_remedy",
                                        "catalogItemId": "cat_control_dlc1",
                                        "appName": "CallunaDLC1"
                                    }
                                ],
                                "responseMetadata": {
                                    "nextCursor": "page_2"
                                }
                            })),
                            Some("page_2") => axum::Json(serde_json::json!({
                                "records": [
                                    {
                                        "namespace": "ns_remedy",
                                        "catalogItemId": "cat_control_audience",
                                        "appName": "CallunaAudience"
                                    },
                                    {
                                        "namespace": "ns_indie",
                                        "catalogItemId": "cat_celeste",
                                        "appName": "Salt"
                                    },
                                    {
                                        "namespace": "ns_indie",
                                        "catalogItemId": "cat_celeste_dup",
                                        "appName": null
                                    }
                                ],
                                "responseMetadata": {}
                            })),
                            other => panic!("unexpected cursor: {other:?}"),
                        }
                    },
                ),
            )
            .route(
                "/catalog/api/shared/namespace/{ns}/bulk/items",
                get(
                    |headers: HeaderMap,
                     AxumPath(ns): AxumPath<String>,
                     RawQuery(raw_q): RawQuery| async move {
                        assert_eq!(
                            headers.get("authorization").and_then(|v| v.to_str().ok()),
                            Some("bearer eg1~refreshed_access_token_secret")
                        );
                        let q = raw_q.unwrap_or_default();
                        assert!(q.contains("includeDLCDetails=true"), "{q}");
                        assert!(q.contains("includeMainGameDetails=true"), "{q}");
                        assert!(q.contains("country=AT"), "{q}");
                        assert!(q.contains("locale=en"), "{q}");
                        match ns.as_str() {
                            "ns_remedy" => {
                                assert!(q.contains("id=cat_control_base"), "{q}");
                                assert!(q.contains("id=cat_control_dlc1"), "{q}");
                                axum::Json(serde_json::json!({
                                    "cat_control_base": {
                                        "id": "cat_control_base",
                                        "namespace": "ns_remedy",
                                        "title": "Control",
                                        "developer": "Remedy Entertainment",
                                        "entitlementType": "EXECUTABLE",
                                        "categories": [
                                            {"path": "games"},
                                            {"path": "games/edition/base"},
                                            {"path": "applications"}
                                        ],
                                        "mainGameItem": null
                                    },
                                    "cat_control_dlc1": {
                                        "id": "cat_control_dlc1",
                                        "namespace": "ns_remedy",
                                        "title": "Control - The Foundation",
                                        "developer": "Remedy Entertainment",
                                        "entitlementType": "EXECUTABLE",
                                        "categories": [
                                            {"path": "addons"},
                                            {"path": "applications"}
                                        ],
                                        "mainGameItem": {
                                            "id": "cat_control_base",
                                            "namespace": "ns_remedy",
                                            "unsearchable": false
                                        }
                                    },
                                    "cat_control_audience": {
                                        "id": "cat_control_audience",
                                        "namespace": "ns_remedy",
                                        "title": "ControlGeneralAudience",
                                        "entitlementType": "AUDIENCE",
                                        "categories": [{"path": "audience"}]
                                    }
                                }))
                            }
                            "ns_indie" => axum::Json(serde_json::json!({
                                "cat_celeste": {
                                    "id": "cat_celeste",
                                    "namespace": "ns_indie",
                                    "title": "Celeste",
                                    "developer": "Maddy Makes Games",
                                    "entitlementType": "EXECUTABLE",
                                    "categories": [{"path": "games/edition/base"}]
                                },
                                "cat_celeste_dup": {
                                    "id": "cat_celeste_dup",
                                    "namespace": "ns_indie",
                                    "title": "Celeste™",
                                    "developer": "Maddy Makes Games",
                                    "entitlementType": "ENTITLEMENT",
                                    "categories": [{"path": "games"}]
                                }
                            })),
                            other => panic!("unexpected namespace queried: {other}"),
                        }
                    },
                ),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let dir = test_dir("epic-user-mock");
        let token_path = dir.join("tokens.json");
        let base = format!("http://{addr}");
        let client = EpicUserClient::with_endpoints(
            DEFAULT_CLIENT_ID.into(),
            DEFAULT_CLIENT_SECRET.into(),
            token_path.clone(),
            EpicEndpoints {
                oauth_token: format!("{base}/account/api/oauth/token"),
                library_base: base.clone(),
                catalog_base: base,
            },
            DiskCache::new(&dir),
        )
        .unwrap();

        let display_name = client
            .exchange_code(
                r#"{"authorizationCode":"hexcode123456","redirectUrl":"https://epicgames.com"}"#,
            )
            .await
            .unwrap();
        assert_eq!(display_name, "ShelfTester");
        assert!(token_path.exists());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&token_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Force background refresh via min_ttl > 3600s.
        let did_refresh = client
            .refresh_if_needed(Duration::from_secs(7200), Duration::from_secs(21_600))
            .await
            .unwrap();
        assert!(did_refresh);
        assert_eq!(token_calls.load(Ordering::SeqCst), 2);

        // Verify library pagination, UE exclusion, DLC mainGameItem exclusion, audience exclusion, and title dedup.
        let lib = client
            .query_library(LibraryAction::List, None, Some(0), Some(50), "AT")
            .await
            .unwrap();
        assert!(lib.authenticated);
        assert_eq!(lib.display_name.as_deref(), Some("ShelfTester"));
        assert_eq!(lib.total, 2);
        assert_eq!(lib.items[0].title, "Celeste");
        assert_eq!(lib.items[0].app_name.as_deref(), Some("Salt"));
        assert_eq!(lib.items[1].title, "Control");
        assert_eq!(lib.items[1].app_name.as_deref(), Some("Calluna"));

        // Verify epic_owns single & batch (sequel/DLC-safe).
        let single_owned = client
            .query_owns(Some("Control Ultimate Edition"), None, "AT")
            .await
            .unwrap();
        assert_eq!(single_owned.status, "owned");
        assert_eq!(
            single_owned.matched.as_ref().map(|g| g.title.as_str()),
            Some("Control")
        );

        let batch = client
            .query_owns(
                None,
                Some(&[
                    "Celeste".into(),
                    "Control 2".into(),
                    "Control - The Foundation".into(),
                    "Celeste Farewell Chapter".into(),
                    "Unowned Game".into(),
                ]),
                "AT",
            )
            .await
            .unwrap();
        assert_eq!(batch.status, "batch");
        assert_eq!(batch.batch.len(), 5);
        assert_eq!(batch.batch[0].status, "owned");
        assert_eq!(batch.batch[1].status, "neither"); // sequel rejected!
        assert_eq!(batch.batch[2].status, "neither"); // DLC with mainGameItem excluded!
        assert_eq!(batch.batch[3].status, "neither"); // single-word prefix rejected!
        assert_eq!(batch.batch[4].status, "neither");

        // Verify ambiguous match on multi-token base title with subtitle.
        let ambig = check_owns(
            &[OwnedEpicGame {
                namespace: "ns_zaum".into(),
                catalog_item_id: "cat_disco".into(),
                app_name: Some("Disco".into()),
                title: "Disco Elysium - The Final Cut".into(),
                developer: Some("ZA/UM".into()),
                categories: vec!["games".into()],
                confidence: None,
            }],
            Some("ShelfTester"),
            "Disco Elysium",
        )
        .unwrap();
        assert_eq!(ambig.status, "ambiguous");
        assert_eq!(ambig.candidates.len(), 1);

        // Verify search + pagination.
        let searched = client
            .query_library(LibraryAction::Search, Some("remedy"), None, None, "AT")
            .await
            .unwrap();
        assert_eq!(searched.total, 0);
        let searched_title = client
            .query_library(
                LibraryAction::Search,
                Some("celeste"),
                Some(0),
                Some(1),
                "AT",
            )
            .await
            .unwrap();
        assert_eq!(searched_title.total, 1);
        assert_eq!(searched_title.items[0].title, "Celeste");

        let _ = tokio::fs::remove_dir_all(&dir).await;
    }

    #[tokio::test]
    async fn oauth_error_scrubs_echoed_secrets_and_catalog_chunks_by_50() {
        let bulk_calls = Arc::new(AtomicUsize::new(0));
        let bulk_calls_route = bulk_calls.clone();

        let app = Router::new()
            .route(
                "/oauth/fail",
                post(|| async {
                    (
                        axum::http::StatusCode::BAD_REQUEST,
                        format!(
                            r#"{{"errorCode":"invalid_grant","detail":"code=supersecretcode99 token=eg1~leakedtoken123 secret={DEFAULT_CLIENT_SECRET}"}}"#
                        ),
                    )
                }),
            )
            .route(
                "/library/api/public/items",
                get(|| async {
                    let records: Vec<Value> = (0..55)
                        .map(|i| {
                            serde_json::json!({
                                "namespace": "ns_bulk",
                                "catalogItemId": format!("item_{i:03}"),
                                "appName": format!("App{i:03}")
                            })
                        })
                        .collect();
                    axum::Json(serde_json::json!({
                        "records": records,
                        "responseMetadata": {}
                    }))
                }),
            )
            .route(
                "/catalog/api/shared/namespace/{ns}/bulk/items",
                get(move |AxumPath(ns): AxumPath<String>, RawQuery(raw_q): RawQuery| {
                    let bulk_calls_route = bulk_calls_route.clone();
                    async move {
                        assert_eq!(ns, "ns_bulk");
                        bulk_calls_route.fetch_add(1, Ordering::SeqCst);
                        let q = raw_q.unwrap_or_default();
                        let ids: Vec<String> = url::form_urlencoded::parse(q.as_bytes())
                            .filter(|(k, _)| k == "id")
                            .map(|(_, v)| v.into_owned())
                            .collect();
                        assert!(ids.len() <= 50, "chunk exceeded 50: {}", ids.len());
                        let mut map = serde_json::Map::new();
                        for id in ids {
                            map.insert(
                                id.clone(),
                                serde_json::json!({
                                    "id": id,
                                    "namespace": "ns_bulk",
                                    "title": format!("Game {id}"),
                                    "entitlementType": "EXECUTABLE",
                                    "categories": [{"path": "games"}]
                                }),
                            );
                        }
                        axum::Json(Value::Object(map))
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let dir = test_dir("epic-chunk-scrub");
        let token_path = dir.join("tokens.json");
        let base = format!("http://{addr}");
        let client = EpicUserClient::with_endpoints(
            DEFAULT_CLIENT_ID.into(),
            DEFAULT_CLIENT_SECRET.into(),
            token_path.clone(),
            EpicEndpoints {
                oauth_token: format!("{base}/oauth/fail"),
                library_base: base.clone(),
                catalog_base: base,
            },
            DiskCache::new(&dir),
        )
        .unwrap();

        let err = client.exchange_code("supersecretcode99").await.unwrap_err();
        assert!(!err.contains("supersecretcode99"), "{err}");
        assert!(!err.contains("eg1~"), "{err}");
        assert!(!err.contains("leakedtoken123"), "{err}");
        assert!(!err.contains(DEFAULT_CLIENT_SECRET), "{err}");

        // Seed valid non-expired token to exercise 55-item bulk catalog chunking (50 + 5).
        let now = unix_now();
        client
            .save_tokens(&StoredTokens {
                access_token: "eg1~valid_session_tok".into(),
                refresh_token: "eg1~valid_refresh_tok".into(),
                expires_unix: now + 28_800,
                refresh_expires_unix: Some(now + 86_400),
                refreshed_unix: now,
                account_id: "acct_bulk".into(),
                display_name: "BulkTester".into(),
            })
            .await
            .unwrap();

        let (_, games) = client.owned_games("AT").await.unwrap();
        assert_eq!(games.len(), 55);
        assert_eq!(bulk_calls.load(Ordering::SeqCst), 2);

        let _ = tokio::fs::remove_dir_all(&dir).await;
    }
}
