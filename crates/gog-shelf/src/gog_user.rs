use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::Mutex;

use crate::cache::{DiskCache, slug_key};
use crate::config::truncate;
use crate::names::{Confidence, compare};

/// Public GOG Galaxy OAuth2 credentials (same as Heroic gogdl / gogo).
pub const DEFAULT_CLIENT_ID: &str = "46899977096215655";
pub const DEFAULT_CLIENT_SECRET: &str =
    "9d85c43b1482497dbbce61f6e4aa173a433796eeae2ca8c5f6129f2dc4de46d9";
pub const DEFAULT_REDIRECT_URI: &str = "https://embed.gog.com/on_login_success?origin=client";

const USER_AGENT: &str = "gog-shelf/0.1 (personal read-only GOG Galaxy client)";
const OWNED_TTL: Duration = Duration::from_secs(60 * 60);
const WISHLIST_IDS_TTL: Duration = Duration::from_secs(15 * 60);
const PRODUCT_NAME_TTL: Duration = Duration::from_secs(24 * 60 * 60);

const MAX_LIBRARY_PAGES: usize = 50;
const PRODUCT_BATCH_SIZE: usize = 50;
pub const DEFAULT_LIMIT: usize = 50;
pub const MAX_LIMIT: usize = 200;
pub const OWNS_BATCH_CAP: usize = 50;
const CANDIDATE_CAP: usize = 5;

pub const OWNED_NOTE: &str = "owned means the product ID appears in this signed-in GOG account's owned games library (getFilteredProducts mediaType=1).";
pub const SETUP_NOTE: &str = "GOG account is not authenticated yet. Run `gog-shelf auth --print-url`, sign in with your GOG account, then run `gog-shelf auth --code '<redirect_url>'` (for Docker add `--sync-container gog-shelf` or run inside `docker exec gog-shelf ...`).";

#[derive(Clone, Debug)]
pub struct GogEndpoints {
    pub auth_authorize: String,
    pub auth_token: String,
    pub embed_base: String,
    pub api_base: String,
}

impl Default for GogEndpoints {
    fn default() -> Self {
        Self {
            auth_authorize: "https://auth.gog.com/auth".into(),
            auth_token: "https://auth.gog.com/token".into(),
            embed_base: "https://embed.gog.com".into(),
            api_base: "https://api.gog.com".into(),
        }
    }
}

#[derive(Clone)]
pub struct GogUserClient {
    http: reqwest::Client,
    client_id: String,
    client_secret: String,
    redirect_uri: String,
    token_path: PathBuf,
    endpoints: GogEndpoints,
    cache: DiskCache,
    lock: Arc<Mutex<()>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredTokens {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_unix: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnedGogGame {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WishlistGogItem {
    pub id: String,
    pub title: String,
}

#[derive(Debug, Clone)]
pub struct WishlistFetchOutcome {
    pub items: Vec<WishlistGogItem>,
    pub names_incomplete: bool,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct GogGameRef {
    pub id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    pub in_owned_games: bool,
    pub wishlisted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confidence: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct BatchOwnsRow {
    pub query: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matched: Option<GogGameRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<GogGameRef>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct OwnsReport {
    pub status: String,
    pub note: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    pub names_incomplete: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matched: Option<GogGameRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<GogGameRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub batch: Vec<BatchOwnsRow>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct GogLibraryReport {
    pub action: String,
    pub authenticated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    pub note: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    pub names_incomplete: bool,
    pub owned_count: u32,
    pub wishlist_count: u32,
    pub total: u32,
    pub offset: u32,
    pub limit: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<u32>,
    pub returned: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<GogGameRef>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibraryAction {
    Status,
    Owned,
    Wishlist,
    Search,
}

impl GogUserClient {
    pub fn from_env(cache: DiskCache, token_path: PathBuf) -> Result<Self, String> {
        let client_id = std::env::var("GOG_CLIENT_ID")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_CLIENT_ID.to_string());
        let client_secret = std::env::var("GOG_CLIENT_SECRET")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_CLIENT_SECRET.to_string());
        let redirect_uri = std::env::var("GOG_REDIRECT_URI")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_REDIRECT_URI.to_string());
        Self::with_endpoints(
            client_id,
            client_secret,
            redirect_uri,
            token_path,
            GogEndpoints::default(),
            cache,
        )
    }

    pub fn with_endpoints(
        client_id: String,
        client_secret: String,
        redirect_uri: String,
        token_path: PathBuf,
        endpoints: GogEndpoints,
        cache: DiskCache,
    ) -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .user_agent(USER_AGENT)
            .build()
            .map_err(|err| scrub_secrets(&err.to_string(), Some(&client_secret), &[]))?;
        Ok(Self {
            http,
            client_id,
            client_secret,
            redirect_uri,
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

    pub fn authorization_url(&self) -> Result<String, String> {
        let mut parsed = url::Url::parse(&self.endpoints.auth_authorize)
            .map_err(|err| format!("invalid GOG authorize URL: {err}"))?;
        parsed
            .query_pairs_mut()
            .append_pair("client_id", &self.client_id)
            .append_pair("redirect_uri", &self.redirect_uri)
            .append_pair("response_type", "code")
            .append_pair("layout", "client2");
        Ok(parsed.to_string())
    }

    pub async fn exchange_code(&self, raw_code_or_url: &str) -> Result<Option<String>, String> {
        let code = extract_code(raw_code_or_url)
            .map_err(|err| self.scrub(&err, &[raw_code_or_url.trim()]))?;
        let query = [
            ("client_id", self.client_id.clone()),
            ("client_secret", self.client_secret.clone()),
            ("grant_type", "authorization_code".to_string()),
            ("code", code.clone()),
            ("redirect_uri", self.redirect_uri.clone()),
        ];
        let oauth = self
            .get_oauth_token(&query, &[&code, raw_code_or_url.trim()])
            .await?;
        let refresh_token = oauth
            .refresh_token
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| "GOG token response omitted refresh_token".to_string())?;
        let stored = StoredTokens {
            access_token: oauth.access_token,
            refresh_token,
            expires_unix: unix_now().saturating_add(oauth.expires_in.saturating_sub(60)),
            user_id: oauth.user_id,
        };
        self.save_tokens(&stored).await?;
        Ok(stored.user_id)
    }

    pub async fn auth_status(&self) -> GogLibraryReport {
        if !self.has_token_file() {
            return GogLibraryReport {
                action: "status".into(),
                authenticated: false,
                user_id: None,
                note: SETUP_NOTE.into(),
                warning: None,
                names_incomplete: false,
                owned_count: 0,
                wishlist_count: 0,
                total: 0,
                offset: 0,
                limit: 0,
                next_offset: None,
                returned: 0,
                items: Vec::new(),
            };
        }
        match self.ensure_access_token().await {
            Ok((_, user_id)) => GogLibraryReport {
                action: "status".into(),
                authenticated: true,
                user_id,
                note: OWNED_NOTE.into(),
                warning: None,
                names_incomplete: false,
                owned_count: 0,
                wishlist_count: 0,
                total: 0,
                offset: 0,
                limit: 0,
                next_offset: None,
                returned: 0,
                items: Vec::new(),
            },
            Err(err) => GogLibraryReport {
                action: "status".into(),
                authenticated: false,
                user_id: None,
                note: format!("GOG token check failed: {err}"),
                warning: None,
                names_incomplete: false,
                owned_count: 0,
                wishlist_count: 0,
                total: 0,
                offset: 0,
                limit: 0,
                next_offset: None,
                returned: 0,
                items: Vec::new(),
            },
        }
    }

    pub async fn owned_games(&self) -> Result<(Option<String>, Vec<OwnedGogGame>), String> {
        if !self.has_token_file() {
            return Err(SETUP_NOTE.into());
        }
        let (mut access_token, mut user_id) = self.ensure_access_token().await?;
        let cache_key = "gog-owned-games";
        if let Some(cached) = self
            .cache
            .get::<Vec<OwnedGogGame>>(cache_key, OWNED_TTL)
            .await
        {
            return Ok((user_id, cached));
        }

        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut page = 1usize;
        let mut total_pages = 1usize;

        while page <= total_pages && page <= MAX_LIBRARY_PAGES {
            let url = format!("{}/account/getFilteredProducts", self.endpoints.embed_base);
            let query = [("mediaType", "1".to_string()), ("page", page.to_string())];
            let value = match self.get_authed_json(&url, &query, &access_token).await {
                Ok(val) => val,
                Err(AuthedError::Unauthorized) if page == 1 => {
                    let refreshed = self.force_refresh_token().await?;
                    access_token = refreshed.0;
                    user_id = refreshed.1;
                    self.get_authed_json(&url, &query, &access_token)
                        .await
                        .map_err(|e| e.into_message())?
                }
                Err(err) => return Err(err.into_message()),
            };

            if page == 1 {
                let reported =
                    value.get("totalPages").and_then(Value::as_u64).unwrap_or(1) as usize;
                if reported == 0 {
                    total_pages = 0;
                } else {
                    total_pages = reported.min(MAX_LIBRARY_PAGES);
                }
            }
            for game in parse_filtered_products(&value) {
                if seen.insert(game.id.clone()) {
                    out.push(game);
                }
            }
            if total_pages == 0 {
                break;
            }
            page += 1;
        }

        let _ = self.cache.put(cache_key, &out).await;
        Ok((user_id, out))
    }

    pub async fn wishlist(&self, owned_hint: &[OwnedGogGame]) -> WishlistFetchOutcome {
        let (mut access_token, _) = match self.ensure_access_token().await {
            Ok(pair) => pair,
            Err(err) => {
                return WishlistFetchOutcome {
                    items: Vec::new(),
                    names_incomplete: false,
                    warning: Some(format!("GOG wishlist skipped: {err}")),
                };
            }
        };

        let ids_cache_key = "gog-wishlist-ids";
        let ids = if let Some(cached) = self
            .cache
            .get::<Vec<String>>(ids_cache_key, WISHLIST_IDS_TTL)
            .await
        {
            cached
        } else {
            let url = format!("{}/user/wishlist.json", self.endpoints.embed_base);
            let value = match self.get_authed_json(&url, &[], &access_token).await {
                Ok(val) => val,
                Err(AuthedError::Unauthorized) => match self.force_refresh_token().await {
                    Ok((new_tok, _)) => {
                        access_token = new_tok;
                        match self.get_authed_json(&url, &[], &access_token).await {
                            Ok(val) => val,
                            Err(err) => {
                                return WishlistFetchOutcome {
                                    items: Vec::new(),
                                    names_incomplete: false,
                                    warning: Some(format!(
                                        "GOG wishlist fetch failed (treated as empty): {}",
                                        err.into_message()
                                    )),
                                };
                            }
                        }
                    }
                    Err(err) => {
                        return WishlistFetchOutcome {
                            items: Vec::new(),
                            names_incomplete: false,
                            warning: Some(format!(
                                "GOG wishlist fetch failed (treated as empty): {err}"
                            )),
                        };
                    }
                },
                Err(err) => {
                    return WishlistFetchOutcome {
                        items: Vec::new(),
                        names_incomplete: false,
                        warning: Some(format!(
                            "GOG wishlist fetch failed (treated as empty): {}",
                            err.into_message()
                        )),
                    };
                }
            };
            let parsed_ids = parse_wishlist_ids(&value);
            let _ = self.cache.put(ids_cache_key, &parsed_ids).await;
            parsed_ids
        };

        if ids.is_empty() {
            return WishlistFetchOutcome {
                items: Vec::new(),
                names_incomplete: false,
                warning: None,
            };
        }

        let mut resolved: HashMap<String, String> = HashMap::with_capacity(ids.len());
        for game in owned_hint {
            if !game.title.is_empty() {
                resolved.insert(game.id.clone(), game.title.clone());
            }
        }

        let mut missing = Vec::new();
        for id in &ids {
            if resolved.contains_key(id) {
                continue;
            }
            let key = slug_key("gog-prod-name", id);
            if let Some(title) = self.cache.get::<String>(&key, PRODUCT_NAME_TTL).await
                && !title.is_empty()
            {
                resolved.insert(id.clone(), title);
                continue;
            }
            missing.push(id.clone());
        }

        let mut warnings = Vec::new();
        let mut names_incomplete = false;

        for chunk in missing.chunks(PRODUCT_BATCH_SIZE) {
            let joined = chunk.join(",");
            let url = format!("{}/products", self.endpoints.api_base);
            match self.get_public_json(&url, &[("ids", joined)]).await {
                Ok(val) => {
                    for (id, title) in parse_api_products(&val) {
                        let key = slug_key("gog-prod-name", &id);
                        let _ = self.cache.put(&key, &title).await;
                        resolved.insert(id, title);
                    }
                }
                Err(err) => {
                    names_incomplete = true;
                    warnings.push(err);
                }
            }
        }

        let mut items = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(title) = resolved.get(&id) {
                items.push(WishlistGogItem {
                    id,
                    title: title.clone(),
                });
            } else {
                names_incomplete = true;
                items.push(WishlistGogItem {
                    id,
                    title: String::new(),
                });
            }
        }

        WishlistFetchOutcome {
            items,
            names_incomplete,
            warning: (!warnings.is_empty()).then(|| warnings.join("; ")),
        }
    }

    pub async fn check_owns_tool(
        &self,
        product_id: Option<&str>,
        name: Option<&str>,
        names: Option<&[String]>,
    ) -> Result<OwnsReport, String> {
        if !self.has_token_file() {
            return Err(SETUP_NOTE.into());
        }
        let has_batch = names.is_some_and(|list| list.iter().any(|s| !s.trim().is_empty()));
        let has_pid = product_id.map(str::trim).is_some_and(|s| !s.is_empty());
        let has_name = name.map(str::trim).is_some_and(|s| !s.is_empty());
        if !has_batch && !has_pid && !has_name {
            return Err("pass product_id, name, or names".into());
        }

        let (_, owned) = self.owned_games().await?;
        let wish = self.wishlist(&owned).await;

        if let Some(list) = names.filter(|l| l.iter().any(|s| !s.trim().is_empty())) {
            return check_owns_batch(
                &owned,
                &wish.items,
                list,
                wish.names_incomplete,
                wish.warning,
            );
        }
        check_owns(
            &owned,
            &wish.items,
            product_id,
            name,
            wish.names_incomplete,
            wish.warning,
        )
    }

    pub async fn query_library(
        &self,
        action: LibraryAction,
        query: Option<&str>,
        offset: Option<u32>,
        limit: Option<u32>,
    ) -> Result<GogLibraryReport, String> {
        if matches!(action, LibraryAction::Status) {
            return Ok(self.auth_status().await);
        }
        if !self.has_token_file() {
            return Err(SETUP_NOTE.into());
        }
        if matches!(action, LibraryAction::Search)
            && query.map(str::trim).filter(|s| !s.is_empty()).is_none()
        {
            return Err("search action requires query".into());
        }

        let (user_id, owned) = self.owned_games().await?;
        let wish = self.wishlist(&owned).await;
        evaluate_library_query(
            user_id,
            &owned,
            &wish.items,
            action,
            query,
            offset,
            limit,
            wish.names_incomplete,
            wish.warning,
        )
    }

    async fn ensure_access_token(&self) -> Result<(String, Option<String>), String> {
        let _guard = self.lock.lock().await;
        let stored = self.load_tokens().await?;
        let now = unix_now();
        if !stored.access_token.is_empty() && stored.expires_unix > now.saturating_add(120) {
            return Ok((stored.access_token, stored.user_id));
        }
        let refreshed = self.refresh_tokens_locked(&stored).await?;
        Ok((refreshed.access_token, refreshed.user_id))
    }

    async fn force_refresh_token(&self) -> Result<(String, Option<String>), String> {
        let _guard = self.lock.lock().await;
        let stored = self.load_tokens().await?;
        let refreshed = self.refresh_tokens_locked(&stored).await?;
        Ok((refreshed.access_token, refreshed.user_id))
    }

    async fn refresh_tokens_locked(&self, current: &StoredTokens) -> Result<StoredTokens, String> {
        let query = [
            ("client_id", self.client_id.clone()),
            ("client_secret", self.client_secret.clone()),
            ("grant_type", "refresh_token".to_string()),
            ("refresh_token", current.refresh_token.clone()),
        ];
        let oauth = self
            .get_oauth_token(&query, &[&current.refresh_token, &current.access_token])
            .await?;
        let updated = StoredTokens {
            access_token: oauth.access_token,
            refresh_token: oauth
                .refresh_token
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| current.refresh_token.clone()),
            expires_unix: unix_now().saturating_add(oauth.expires_in.saturating_sub(60)),
            user_id: oauth.user_id.or_else(|| current.user_id.clone()),
        };
        self.save_tokens(&updated).await?;
        Ok(updated)
    }

    async fn get_oauth_token(
        &self,
        query: &[(&str, String)],
        extra_secrets: &[&str],
    ) -> Result<OAuthWireResponse, String> {
        let response = self
            .http
            .get(&self.endpoints.auth_token)
            .query(query)
            .send()
            .await
            .map_err(|err| self.scrub(&err.to_string(), extra_secrets))?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|err| self.scrub(&err.to_string(), extra_secrets))?;
        if !status.is_success() {
            return Err(self.scrub(
                &format!("GOG OAuth HTTP {status}: {}", truncate(&body, 180)),
                extra_secrets,
            ));
        }
        let parsed: Value = serde_json::from_str(&body)
            .map_err(|err| self.scrub(&format!("GOG OAuth invalid JSON: {err}"), extra_secrets))?;
        let access_token = parsed
            .get("access_token")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                self.scrub(
                    "GOG OAuth token response missing access_token",
                    extra_secrets,
                )
            })?
            .to_string();
        let refresh_token = parsed
            .get("refresh_token")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let expires_in = parsed
            .get("expires_in")
            .and_then(Value::as_u64)
            .unwrap_or(3600);
        let user_id = parsed.get("user_id").and_then(json_id_string);
        Ok(OAuthWireResponse {
            access_token,
            refresh_token,
            expires_in,
            user_id,
        })
    }

    async fn get_authed_json(
        &self,
        url: &str,
        query: &[(&str, String)],
        access_token: &str,
    ) -> Result<Value, AuthedError> {
        let bearer = format!("Bearer {access_token}");
        let response = self
            .http
            .get(url)
            .query(query)
            .header("Authorization", &bearer)
            .send()
            .await
            .map_err(|err| {
                AuthedError::Other(self.scrub(&err.to_string(), &[access_token, &bearer]))
            })?;
        let status = response.status();
        if status.as_u16() == 401 {
            return Err(AuthedError::Unauthorized);
        }
        let body = response.text().await.map_err(|err| {
            AuthedError::Other(self.scrub(&err.to_string(), &[access_token, &bearer]))
        })?;
        if !status.is_success() {
            return Err(AuthedError::Other(self.scrub(
                &format!("GOG API HTTP {status}: {}", truncate(&body, 180)),
                &[access_token, &bearer],
            )));
        }
        serde_json::from_str(&body).map_err(|err| {
            AuthedError::Other(self.scrub(
                &format!("GOG API invalid JSON: {err}"),
                &[access_token, &bearer],
            ))
        })
    }

    async fn get_public_json(&self, url: &str, query: &[(&str, String)]) -> Result<Value, String> {
        let response = self
            .http
            .get(url)
            .query(query)
            .send()
            .await
            .map_err(|err| self.scrub(&err.to_string(), &[]))?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|err| self.scrub(&err.to_string(), &[]))?;
        if !status.is_success() {
            return Err(self.scrub(
                &format!("GOG products HTTP {status}: {}", truncate(&body, 180)),
                &[],
            ));
        }
        serde_json::from_str(&body)
            .map_err(|err| self.scrub(&format!("GOG products invalid JSON: {err}"), &[]))
    }

    async fn load_tokens(&self) -> Result<StoredTokens, String> {
        let bytes = tokio::fs::read(&self.token_path)
            .await
            .map_err(|err| format!("could not read token file: {err}"))?;
        serde_json::from_slice(&bytes).map_err(|err| format!("invalid token file JSON: {err}"))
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
        write_private_file(&tmp, &bytes).await?;
        tokio::fs::rename(&tmp, &self.token_path)
            .await
            .map_err(|err| format!("token rename: {err}"))?;
        Ok(())
    }

    fn scrub(&self, text: &str, extra: &[&str]) -> String {
        scrub_secrets(text, Some(&self.client_secret), extra)
    }
}

enum AuthedError {
    Unauthorized,
    Other(String),
}

impl AuthedError {
    fn into_message(self) -> String {
        match self {
            Self::Unauthorized => "GOG API returned 401 Unauthorized after token refresh".into(),
            Self::Other(msg) => msg,
        }
    }
}

struct OAuthWireResponse {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: u64,
    user_id: Option<String>,
}

async fn write_private_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let path_owned = path.to_path_buf();
    let data = bytes.to_vec();
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        use std::io::Write;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts
            .open(&path_owned)
            .map_err(|err| format!("token write open: {err}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))
                .map_err(|err| format!("token chmod: {err}"))?;
        }
        file.write_all(&data)
            .map_err(|err| format!("token write: {err}"))?;
        file.sync_all()
            .map_err(|err| format!("token sync: {err}"))?;
        Ok(())
    })
    .await
    .map_err(|err| format!("token write task: {err}"))?
}

pub fn extract_code(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("empty authorization code".into());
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
            return Err(format!("OAuth redirect reported {err_val}: {desc}"));
        }
        if let Some((_, code)) = parsed.query_pairs().find(|(k, _)| k == "code") {
            let code_trimmed = code.trim();
            if !code_trimmed.is_empty() {
                return Ok(code_trimmed.to_string());
            }
        }
        if let Some(fragment) = parsed.fragment() {
            let frag = fragment.trim_start_matches('?');
            let pairs: Vec<(String, String)> = url::form_urlencoded::parse(frag.as_bytes())
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
            if let Some((_, err_val)) = pairs.iter().find(|(k, _)| k == "error") {
                let desc = pairs
                    .iter()
                    .find(|(k, _)| k == "error_description")
                    .map(|(_, v)| v.clone())
                    .unwrap_or_default();
                return Err(format!("OAuth redirect reported {err_val}: {desc}"));
            }
            if let Some((_, code)) = pairs.iter().find(|(k, _)| k == "code") {
                let code_trimmed = code.trim();
                if !code_trimmed.is_empty() {
                    return Ok(code_trimmed.to_string());
                }
            }
        }
        return Err("redirect URL did not contain a code parameter in query or fragment".into());
    }
    if trimmed.starts_with('?') || trimmed.starts_with('#') || trimmed.contains("code=") {
        let query_like = trimmed.trim_start_matches(['?', '#']);
        for (k, v) in url::form_urlencoded::parse(query_like.as_bytes()) {
            if k == "code" && !v.trim().is_empty() {
                return Ok(v.trim().to_string());
            }
        }
    }
    Ok(trimmed.to_string())
}

pub fn scrub_secrets(text: &str, client_secret: Option<&str>, extra: &[&str]) -> String {
    let mut out = text.to_string();
    if let Some(secret) = client_secret.filter(|s| s.len() >= 4) {
        out = out.replace(secret, "[redacted]");
    }
    for item in extra {
        let s = item.trim();
        if s.len() >= 4 {
            out = out.replace(s, "[redacted]");
            if let Ok(encoded) = serde_urlencoded::to_string([("v", s)])
                && let Some(val) = encoded.strip_prefix("v=")
                && val.len() >= 4
            {
                out = out.replace(val, "[redacted]");
            }
        }
    }
    for key in ["client_secret=", "access_token=", "refresh_token=", "code="] {
        let mut search_from = 0;
        while let Some(rel) = out[search_from..].find(key) {
            let idx = search_from + rel;
            let val_start = idx + key.len();
            let val_end = out[val_start..]
                .find(|ch: char| {
                    ch == '&' || ch == '#' || ch.is_whitespace() || ch == '"' || ch == '\''
                })
                .map(|r| val_start + r)
                .unwrap_or(out.len());
            out.replace_range(val_start..val_end, "[redacted]");
            search_from = val_start + "[redacted]".len();
        }
    }
    for json_key in [
        "\"client_secret\"",
        "\"access_token\"",
        "\"refresh_token\"",
        "\"code\"",
    ] {
        let mut search_from = 0;
        while let Some(rel) = out[search_from..].find(json_key) {
            let after_key = search_from + rel + json_key.len();
            let rest = &out[after_key..];
            let trimmed = rest.trim_start();
            if let Some(after_colon) = trimmed.strip_prefix(':') {
                let after_ws = after_colon.trim_start();
                if let Some(inner) = after_ws.strip_prefix('"')
                    && let Some(end_quote) = inner.find('"')
                {
                    let quote_start = out.len() - inner.len();
                    let quote_end = quote_start + end_quote;
                    out.replace_range(quote_start..quote_end, "[redacted]");
                    search_from = quote_start + "[redacted]".len() + 1;
                    continue;
                }
            }
            search_from = after_key;
        }
    }
    let bearer_prefix = "Bearer ";
    let mut search_from = 0;
    while let Some(rel) = out[search_from..].find(bearer_prefix) {
        let val_start = search_from + rel + bearer_prefix.len();
        let val_end = out[val_start..]
            .find(|ch: char| ch.is_whitespace() || ch == '"' || ch == '\'' || ch == ',')
            .map(|r| val_start + r)
            .unwrap_or(out.len());
        out.replace_range(val_start..val_end, "[redacted]");
        search_from = val_start + "[redacted]".len();
    }
    out
}

pub fn parse_filtered_products(value: &Value) -> Vec<OwnedGogGame> {
    let Some(products) = value.get("products").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(products.len());
    for prod in products {
        let Some(id) = prod.get("id").and_then(json_id_string) else {
            continue;
        };
        let Some(title) = prod
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let category = prod
            .get("category")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        out.push(OwnedGogGame {
            id,
            title: title.to_string(),
            category,
        });
    }
    out
}

pub fn parse_wishlist_ids(value: &Value) -> Vec<String> {
    let mut ids = BTreeSet::new();
    match value.get("wishlist") {
        Some(Value::Object(map)) => {
            for (raw_id, flag) in map {
                let active = match flag {
                    Value::Bool(b) => *b,
                    Value::Number(n) => n.as_i64().unwrap_or(0) != 0,
                    _ => false,
                };
                let trimmed = raw_id.trim();
                if active && !trimmed.is_empty() {
                    ids.insert(trimmed.to_string());
                }
            }
        }
        Some(Value::Array(arr)) => {
            for item in arr {
                if let Some(id) = json_id_string(item) {
                    ids.insert(id);
                }
            }
        }
        _ => {}
    }
    ids.into_iter().collect()
}

pub fn parse_api_products(value: &Value) -> Vec<(String, String)> {
    let Some(arr) = value.as_array() else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            let id = item.get("id").and_then(json_id_string)?;
            let title = item
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())?
                .to_string();
            Some((id, title))
        })
        .collect()
}

pub fn check_owns_batch(
    owned: &[OwnedGogGame],
    wishlist: &[WishlistGogItem],
    names: &[String],
    names_incomplete: bool,
    warning: Option<String>,
) -> Result<OwnsReport, String> {
    let cleaned: Vec<&str> = names
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .take(OWNS_BATCH_CAP)
        .collect();
    if cleaned.is_empty() {
        return Err("names must contain at least one non-empty title".into());
    }
    let mut batch = Vec::with_capacity(cleaned.len());
    for query in cleaned {
        let single = check_owns(owned, wishlist, None, Some(query), names_incomplete, None)?;
        batch.push(BatchOwnsRow {
            query: query.to_string(),
            status: single.status,
            matched: single.matched,
            candidates: single.candidates,
        });
    }
    Ok(OwnsReport {
        status: "batch".into(),
        note: OWNED_NOTE.into(),
        warning,
        names_incomplete,
        matched: None,
        candidates: Vec::new(),
        batch,
    })
}

pub fn check_owns(
    owned: &[OwnedGogGame],
    wishlist: &[WishlistGogItem],
    product_id: Option<&str>,
    name: Option<&str>,
    names_incomplete: bool,
    warning: Option<String>,
) -> Result<OwnsReport, String> {
    let pid = product_id.map(str::trim).filter(|s| !s.is_empty());
    let query_opt = name.map(str::trim).filter(|s| !s.is_empty());
    if pid.is_none() && query_opt.is_none() {
        return Err("pass product_id, name, or names".into());
    }

    let wishlist_ids: HashSet<&str> = wishlist.iter().map(|w| w.id.as_str()).collect();

    if let Some(pid) = pid {
        if let Some(game) = owned.iter().find(|g| g.id == pid) {
            return Ok(OwnsReport {
                status: "owned".into(),
                note: OWNED_NOTE.into(),
                warning,
                names_incomplete,
                matched: Some(GogGameRef {
                    id: game.id.clone(),
                    title: game.title.clone(),
                    category: game.category.clone(),
                    in_owned_games: true,
                    wishlisted: wishlist_ids.contains(game.id.as_str()),
                    confidence: Some("exact_id".into()),
                }),
                candidates: Vec::new(),
                batch: Vec::new(),
            });
        }
        if let Some(item) = wishlist.iter().find(|w| w.id == pid) {
            return Ok(OwnsReport {
                status: "wishlisted".into(),
                note: OWNED_NOTE.into(),
                warning,
                names_incomplete,
                matched: Some(GogGameRef {
                    id: item.id.clone(),
                    title: item.title.clone(),
                    category: None,
                    in_owned_games: false,
                    wishlisted: true,
                    confidence: Some("exact_id".into()),
                }),
                candidates: Vec::new(),
                batch: Vec::new(),
            });
        }
        if query_opt.is_none() {
            return Ok(OwnsReport {
                status: "neither".into(),
                note: OWNED_NOTE.into(),
                warning,
                names_incomplete,
                matched: None,
                candidates: Vec::new(),
                batch: Vec::new(),
            });
        }
    }

    let query = query_opt.unwrap_or("");
    let owned_ids: HashSet<&str> = owned.iter().map(|g| g.id.as_str()).collect();
    let mut candidates: Vec<(Confidence, GogGameRef)> = Vec::new();

    for game in owned {
        if game.title.is_empty() {
            continue;
        }
        if let Some(conf) = compare(query, &game.title) {
            candidates.push((
                conf,
                GogGameRef {
                    id: game.id.clone(),
                    title: game.title.clone(),
                    category: game.category.clone(),
                    in_owned_games: true,
                    wishlisted: wishlist_ids.contains(game.id.as_str()),
                    confidence: Some(conf.as_str().into()),
                },
            ));
        }
    }
    for item in wishlist {
        if item.title.is_empty() || owned_ids.contains(item.id.as_str()) {
            continue;
        }
        if let Some(conf) = compare(query, &item.title) {
            candidates.push((
                conf,
                GogGameRef {
                    id: item.id.clone(),
                    title: item.title.clone(),
                    category: None,
                    in_owned_games: false,
                    wishlisted: true,
                    confidence: Some(conf.as_str().into()),
                },
            ));
        }
    }

    candidates.sort_by(|left, right| {
        right
            .0
            .cmp(&left.0)
            .then(right.1.in_owned_games.cmp(&left.1.in_owned_games))
            .then(left.1.title.cmp(&right.1.title))
    });

    let high: Vec<_> = candidates
        .iter()
        .filter(|(conf, _)| *conf == Confidence::High)
        .cloned()
        .collect();
    if high.len() == 1 {
        let status = if high[0].1.in_owned_games {
            "owned"
        } else {
            "wishlisted"
        };
        return Ok(OwnsReport {
            status: status.into(),
            note: OWNED_NOTE.into(),
            warning,
            names_incomplete,
            matched: Some(high[0].1.clone()),
            candidates: Vec::new(),
            batch: Vec::new(),
        });
    }
    if !candidates.is_empty() {
        let shown: Vec<_> = candidates
            .into_iter()
            .take(CANDIDATE_CAP)
            .map(|(_, item)| item)
            .collect();
        return Ok(OwnsReport {
            status: "ambiguous".into(),
            note: format!(
                "{OWNED_NOTE} More than one title matched, or the only match was not exact. Do not pick one."
            ),
            warning,
            names_incomplete,
            matched: None,
            candidates: shown,
            batch: Vec::new(),
        });
    }
    Ok(OwnsReport {
        status: "neither".into(),
        note: OWNED_NOTE.into(),
        warning,
        names_incomplete,
        matched: None,
        candidates: Vec::new(),
        batch: Vec::new(),
    })
}

#[allow(clippy::too_many_arguments)]
pub fn evaluate_library_query(
    user_id: Option<String>,
    owned: &[OwnedGogGame],
    wishlist: &[WishlistGogItem],
    action: LibraryAction,
    query: Option<&str>,
    offset: Option<u32>,
    limit: Option<u32>,
    names_incomplete: bool,
    warning: Option<String>,
) -> Result<GogLibraryReport, String> {
    let offset_usize = offset.unwrap_or(0) as usize;
    let limit_usize = limit
        .map(|v| (v as usize).clamp(1, MAX_LIMIT))
        .unwrap_or(DEFAULT_LIMIT);

    let owned_ids: HashSet<&str> = owned.iter().map(|g| g.id.as_str()).collect();
    let wishlist_ids: HashSet<&str> = wishlist.iter().map(|w| w.id.as_str()).collect();

    let filtered: Vec<GogGameRef> = match action {
        LibraryAction::Owned => owned
            .iter()
            .map(|g| GogGameRef {
                id: g.id.clone(),
                title: g.title.clone(),
                category: g.category.clone(),
                in_owned_games: true,
                wishlisted: wishlist_ids.contains(g.id.as_str()),
                confidence: None,
            })
            .collect(),
        LibraryAction::Wishlist => wishlist
            .iter()
            .map(|w| GogGameRef {
                id: w.id.clone(),
                title: w.title.clone(),
                category: None,
                in_owned_games: owned_ids.contains(w.id.as_str()),
                wishlisted: true,
                confidence: None,
            })
            .collect(),
        LibraryAction::Search => {
            let q = query
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "search action requires query".to_string())?;
            let q_lower = q.to_lowercase();
            let mut results = Vec::new();
            for g in owned {
                let conf = (!g.title.is_empty())
                    .then(|| compare(q, &g.title))
                    .flatten();
                if g.id == q || conf.is_some() || g.title.to_lowercase().contains(&q_lower) {
                    results.push(GogGameRef {
                        id: g.id.clone(),
                        title: g.title.clone(),
                        category: g.category.clone(),
                        in_owned_games: true,
                        wishlisted: wishlist_ids.contains(g.id.as_str()),
                        confidence: conf.map(|c| c.as_str().into()),
                    });
                }
            }
            for w in wishlist {
                if owned_ids.contains(w.id.as_str()) {
                    continue;
                }
                let conf = (!w.title.is_empty())
                    .then(|| compare(q, &w.title))
                    .flatten();
                if w.id == q || conf.is_some() || w.title.to_lowercase().contains(&q_lower) {
                    results.push(GogGameRef {
                        id: w.id.clone(),
                        title: w.title.clone(),
                        category: None,
                        in_owned_games: false,
                        wishlisted: true,
                        confidence: conf.map(|c| c.as_str().into()),
                    });
                }
            }
            results
        }
        LibraryAction::Status => Vec::new(),
    };

    let total = filtered.len();
    let shown: Vec<GogGameRef> = filtered
        .into_iter()
        .skip(offset_usize)
        .take(limit_usize)
        .collect();
    let next_offset = if offset_usize.saturating_add(shown.len()) < total {
        Some((offset_usize + shown.len()) as u32)
    } else {
        None
    };

    Ok(GogLibraryReport {
        action: match action {
            LibraryAction::Status => "status",
            LibraryAction::Owned => "owned",
            LibraryAction::Wishlist => "wishlist",
            LibraryAction::Search => "search",
        }
        .into(),
        authenticated: true,
        user_id,
        note: OWNED_NOTE.into(),
        warning,
        names_incomplete,
        owned_count: owned.len() as u32,
        wishlist_count: wishlist.len() as u32,
        total: total as u32,
        offset: offset_usize as u32,
        limit: limit_usize as u32,
        next_offset,
        returned: shown.len() as u32,
        items: shown,
    })
}

fn json_id_string(val: &Value) -> Option<String> {
    match val {
        Value::String(s) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::{
        Router,
        extract::Query,
        http::{HeaderMap, StatusCode},
        response::IntoResponse,
        routing::get,
    };

    fn test_dir(label: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target/test-artifacts")
            .join(format!("{label}-{}", std::process::id()))
    }

    #[test]
    fn builds_exact_gog_galaxy_authorization_url() {
        let dir = test_dir("auth-url");
        let client = GogUserClient::with_endpoints(
            DEFAULT_CLIENT_ID.into(),
            DEFAULT_CLIENT_SECRET.into(),
            DEFAULT_REDIRECT_URI.into(),
            dir.join("tokens.json"),
            GogEndpoints::default(),
            DiskCache::new(&dir),
        )
        .unwrap();
        assert_eq!(
            client.authorization_url().unwrap(),
            "https://auth.gog.com/auth?client_id=46899977096215655&redirect_uri=https%3A%2F%2Fembed.gog.com%2Fon_login_success%3Forigin%3Dclient&response_type=code&layout=client2"
        );
    }

    #[test]
    fn extracts_code_from_query_fragment_or_raw_string() {
        assert_eq!(
            extract_code(
                "https://embed.gog.com/on_login_success?origin=client&code=gog_auth_code_991"
            )
            .unwrap(),
            "gog_auth_code_991"
        );
        assert_eq!(
            extract_code(
                "https://embed.gog.com/on_login_success?origin=client#code=frag_code_777&state=ok"
            )
            .unwrap(),
            "frag_code_777"
        );
        assert_eq!(extract_code("raw_code_abc").unwrap(), "raw_code_abc");
        assert!(extract_code("   ").is_err());
        assert!(
            extract_code("https://embed.gog.com/on_login_success?error=access_denied").is_err()
        );
    }

    #[test]
    fn scrubs_access_refresh_client_secret_and_code_everywhere() {
        let raw = concat!(
            "GET https://auth.gog.com/token?client_id=4689&client_secret=supersecret123",
            "&code=myauthcode99&refresh_token=myrefresh88 failed: ",
            "Bearer myaccesstoken77 body={\"access_token\":\"json_access_66\",\"refresh_token\":\"json_refresh_55\"}"
        );
        let scrubbed = scrub_secrets(
            raw,
            Some("supersecret123"),
            &["myauthcode99", "myrefresh88", "myaccesstoken77"],
        );
        for leaked in [
            "supersecret123",
            "myauthcode99",
            "myrefresh88",
            "myaccesstoken77",
            "json_access_66",
            "json_refresh_55",
        ] {
            assert!(!scrubbed.contains(leaked), "leaked {leaked} in: {scrubbed}");
        }
        assert!(scrubbed.contains("[redacted]"));
    }

    #[tokio::test]
    async fn oauth_exchange_refresh_multipage_library_wishlist_and_owns_flow() {
        let token_calls = Arc::new(AtomicUsize::new(0));
        let product_batch_calls = Arc::new(AtomicUsize::new(0));

        let token_calls_route = token_calls.clone();
        let product_batch_route = product_batch_calls.clone();

        let app = Router::new()
            .route(
                "/token",
                get(move |Query(params): Query<HashMap<String, String>>| {
                    let token_calls_route = token_calls_route.clone();
                    async move {
                        token_calls_route.fetch_add(1, Ordering::SeqCst);
                        assert_eq!(
                            params.get("client_id").map(String::as_str),
                            Some("test-client-id")
                        );
                        assert_eq!(
                            params.get("client_secret").map(String::as_str),
                            Some("test-client-secret-xyz")
                        );
                        match params.get("grant_type").map(String::as_str) {
                            Some("authorization_code") => {
                                assert_eq!(
                                    params.get("code").map(String::as_str),
                                    Some("initial-oauth-code-123")
                                );
                                (
                                    StatusCode::OK,
                                    axum::Json(serde_json::json!({
                                        "access_token": "expired-access-tok-111",
                                        "refresh_token": "valid-refresh-tok-222",
                                        "expires_in": 10,
                                        "user_id": "900001"
                                    })),
                                )
                                    .into_response()
                            }
                            Some("refresh_token") => {
                                assert_eq!(
                                    params.get("refresh_token").map(String::as_str),
                                    Some("valid-refresh-tok-222")
                                );
                                (
                                    StatusCode::OK,
                                    axum::Json(serde_json::json!({
                                        "access_token": "fresh-access-tok-333",
                                        "refresh_token": "fresh-refresh-tok-444",
                                        "expires_in": 3600,
                                        "user_id": "900001"
                                    })),
                                )
                                    .into_response()
                            }
                            _ => (StatusCode::BAD_REQUEST, "bad grant").into_response(),
                        }
                    }
                }),
            )
            .route(
                "/account/getFilteredProducts",
                get(
                    |headers: HeaderMap, Query(params): Query<HashMap<String, String>>| async move {
                        let auth = headers
                            .get("authorization")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("");
                        assert_eq!(auth, "Bearer fresh-access-tok-333");
                        assert_eq!(params.get("mediaType").map(String::as_str), Some("1"));
                        match params.get("page").map(String::as_str) {
                            Some("1") => axum::Json(serde_json::json!({
                                "page": 1,
                                "totalPages": 2,
                                "products": [
                                    {"id": 1207658924, "title": "The Witcher 3: Wild Hunt - Game of the Year Edition", "category": "Role-playing"},
                                    {"id": "1001", "title": "Disco Elysium - The Final Cut", "category": "Role-playing"}
                                ]
                            })),
                            Some("2") => axum::Json(serde_json::json!({
                                "page": 2,
                                "totalPages": 2,
                                "products": [
                                    {"id": 1002, "title": "Stardew Valley", "category": "Simulation"}
                                ]
                            })),
                            _ => axum::Json(serde_json::json!({"page": 3, "totalPages": 2, "products": []})),
                        }
                    },
                ),
            )
            .route(
                "/user/wishlist.json",
                get(|headers: HeaderMap| async move {
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    assert_eq!(auth, "Bearer fresh-access-tok-333");
                    let mut map = serde_json::Map::new();
                    for idx in 1..=55 {
                        map.insert(format!("200{idx:02}"), Value::Bool(true));
                    }
                    map.insert("99999".into(), Value::Bool(false));
                    axum::Json(serde_json::json!({ "wishlist": map }))
                }),
            )
            .route(
                "/products",
                get(move |Query(params): Query<HashMap<String, String>>| {
                    let product_batch_route = product_batch_route.clone();
                    async move {
                        product_batch_route.fetch_add(1, Ordering::SeqCst);
                        let ids_raw = params.get("ids").cloned().unwrap_or_default();
                        let split: Vec<&str> = ids_raw.split(',').filter(|s| !s.is_empty()).collect();
                        assert!(split.len() <= 50);
                        let items: Vec<Value> = split
                            .into_iter()
                            .map(|id| {
                                let title = if id == "20001" {
                                    "Cyberpunk 2077: Ultimate Edition".to_string()
                                } else {
                                    format!("Wishlisted Title {id}")
                                };
                                serde_json::json!({
                                    "id": id.parse::<u64>().unwrap(),
                                    "title": title
                                })
                            })
                            .collect();
                        axum::Json(Value::Array(items))
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let dir = test_dir("oauth-flow");
        let _ = tokio::fs::remove_dir_all(&dir).await;
        let token_path = dir.join("tokens.json");
        let base = format!("http://{addr}");
        let client = GogUserClient::with_endpoints(
            "test-client-id".into(),
            "test-client-secret-xyz".into(),
            DEFAULT_REDIRECT_URI.into(),
            token_path.clone(),
            GogEndpoints {
                auth_authorize: format!("{base}/auth"),
                auth_token: format!("{base}/token"),
                embed_base: base.clone(),
                api_base: base,
            },
            DiskCache::new(&dir),
        )
        .unwrap();

        let user_id = client
            .exchange_code(
                "https://embed.gog.com/on_login_success?origin=client&code=initial-oauth-code-123",
            )
            .await
            .unwrap();
        assert_eq!(user_id.as_deref(), Some("900001"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&token_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Single owns check (triggers automatic refresh because expires_in=10 <= 120s window)
        let single_owned = client
            .check_owns_tool(None, Some("The Witcher 3: Wild Hunt"), None)
            .await
            .unwrap();
        assert_eq!(single_owned.status, "owned");
        assert_eq!(single_owned.matched.as_ref().unwrap().id, "1207658924");
        // 55 wishlist IDs must have been resolved in 2 batches of <= 50
        assert_eq!(product_batch_calls.load(Ordering::SeqCst), 2);
        // Exchange (1) + Refresh (1) = 2 token calls
        assert_eq!(token_calls.load(Ordering::SeqCst), 2);

        // Batch owns check covering owned, wishlisted, ambiguous (subtitle medium), and neither
        let batch_queries = vec![
            "Stardew Valley".to_string(),
            "Cyberpunk 2077".to_string(),
            "Disco Elysium".to_string(),
            "Hades".to_string(),
        ];
        let batch_report = client
            .check_owns_tool(None, None, Some(&batch_queries))
            .await
            .unwrap();
        assert_eq!(batch_report.status, "batch");
        assert_eq!(batch_report.batch.len(), 4);
        assert_eq!(batch_report.batch[0].status, "owned");
        assert_eq!(batch_report.batch[1].status, "wishlisted");
        assert_eq!(batch_report.batch[2].status, "ambiguous");
        assert_eq!(batch_report.batch[3].status, "neither");

        // Exact product_id lookup
        let by_pid = client
            .check_owns_tool(Some("20001"), None, None)
            .await
            .unwrap();
        assert_eq!(by_pid.status, "wishlisted");
        assert_eq!(
            by_pid.matched.as_ref().unwrap().confidence.as_deref(),
            Some("exact_id")
        );

        // Library pagination & search
        let wish_page = client
            .query_library(LibraryAction::Wishlist, None, Some(0), Some(20))
            .await
            .unwrap();
        assert_eq!(wish_page.total, 55);
        assert_eq!(wish_page.returned, 20);
        assert_eq!(wish_page.next_offset, Some(20));

        let search_res = client
            .query_library(LibraryAction::Search, Some("Cyberpunk"), None, None)
            .await
            .unwrap();
        assert_eq!(search_res.returned, 1);
        assert!(search_res.items[0].wishlisted);

        let _ = tokio::fs::remove_dir_all(&dir).await;
    }

    #[tokio::test]
    async fn wishlist_failure_degrades_gracefully_with_warning_and_oauth_error_scrubs_secrets() {
        let app = Router::new()
            .route(
                "/token",
                get(|Query(params): Query<HashMap<String, String>>| async move {
                    let code = params.get("code").cloned().unwrap_or_default();
                    let secret = params.get("client_secret").cloned().unwrap_or_default();
                    (
                        StatusCode::BAD_REQUEST,
                        format!("invalid grant for code={code} and secret={secret}"),
                    )
                }),
            )
            .route(
                "/account/getFilteredProducts",
                get(|| async {
                    axum::Json(serde_json::json!({
                        "page": 1,
                        "totalPages": 1,
                        "products": [
                            {"id": "555", "title": "Hollow Knight", "category": "Action"}
                        ]
                    }))
                }),
            )
            .route(
                "/user/wishlist.json",
                get(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "upstream down") }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let dir = test_dir("wishlist-fallback");
        let _ = tokio::fs::remove_dir_all(&dir).await;
        let token_path = dir.join("tokens.json");
        let base = format!("http://{addr}");
        let client = GogUserClient::with_endpoints(
            "test-client".into(),
            "top-secret-client-val".into(),
            DEFAULT_REDIRECT_URI.into(),
            token_path,
            GogEndpoints {
                auth_authorize: format!("{base}/auth"),
                auth_token: format!("{base}/token"),
                embed_base: base.clone(),
                api_base: base,
            },
            DiskCache::new(&dir),
        )
        .unwrap();

        let err = client
            .exchange_code("secret-oauth-code-val")
            .await
            .unwrap_err();
        assert!(!err.contains("top-secret-client-val"), "{err}");
        assert!(!err.contains("secret-oauth-code-val"), "{err}");

        // Seed valid token directly to verify wishlist failure fallback
        client
            .save_tokens(&StoredTokens {
                access_token: "live-access-token-abc".into(),
                refresh_token: "live-refresh-token-def".into(),
                expires_unix: unix_now() + 3600,
                user_id: Some("42".into()),
            })
            .await
            .unwrap();

        let report = client
            .check_owns_tool(None, Some("Hollow Knight"), None)
            .await
            .unwrap();
        assert_eq!(report.status, "owned");
        assert!(report.warning.is_some());

        let _ = tokio::fs::remove_dir_all(&dir).await;
    }
}
