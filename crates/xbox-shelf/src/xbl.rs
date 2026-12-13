use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::Mutex;

use crate::cache::DiskCache;
use crate::config::truncate;
use crate::names::{Confidence, compare};

/// OpenXbox public Desktop App registration (supports Xboxlive.signin + offline_access with no client secret).
pub const DEFAULT_CLIENT_ID: &str = "388ea51c-0b25-4029-aae2-17df49d23905";
pub const DEFAULT_REDIRECT_URI: &str = "http://localhost:8080/auth/callback";
const SCOPES: &str = "Xboxlive.signin Xboxlive.offline_access";
const USER_AGENT: &str = "xbox-shelf/0.2 (personal read-only Xbox Live client)";
const TITLEHUB_TTL: Duration = Duration::from_secs(30 * 60);
const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 200;
const CANDIDATE_CAP: usize = 5;

pub const LIBRARY_NOTE: &str = "Xbox TitleHub lists games launched/played on this Xbox account (Console and Windows Xbox App), including Game Pass, disc, and digital play sessions. Unplayed digital purchases do not appear until launched.";

#[derive(Clone)]
pub struct XblEndpoints {
    pub oauth_authorize: String,
    pub oauth_token: String,
    pub xau_authenticate: String,
    pub xsts_authorize: String,
    pub titlehub_base: String,
}

impl Default for XblEndpoints {
    fn default() -> Self {
        Self {
            oauth_authorize: "https://login.live.com/oauth20_authorize.srf".into(),
            oauth_token: "https://login.live.com/oauth20_token.srf".into(),
            xau_authenticate: "https://user.auth.xboxlive.com/user/authenticate".into(),
            xsts_authorize: "https://xsts.auth.xboxlive.com/xsts/authorize".into(),
            titlehub_base: "https://titlehub.xboxlive.com".into(),
        }
    }
}

#[derive(Clone)]
pub struct XblClient {
    http: reqwest::Client,
    client_id: String,
    client_secret: Option<String>,
    redirect_uri: String,
    token_path: PathBuf,
    endpoints: XblEndpoints,
    cache: DiskCache,
    lock: Arc<Mutex<()>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredTokens {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_unix: u64,
    #[serde(default)]
    pub xsts_token: Option<String>,
    #[serde(default)]
    pub userhash: Option<String>,
    #[serde(default)]
    pub xuid: Option<String>,
    #[serde(default)]
    pub gamertag: Option<String>,
    #[serde(default)]
    pub xsts_expires_unix: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct PlayedXboxTitle {
    pub title_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub product_id: Option<String>,
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_played: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub earned_achievements: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_achievements: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub earned_gamerscore: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_gamerscore: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confidence: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct LibraryCheckRow {
    pub query: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matched: Option<PlayedXboxTitle>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<PlayedXboxTitle>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct XboxLibraryReport {
    pub action: String,
    pub authenticated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gamertag: Option<String>,
    pub note: String,
    pub total: u32,
    pub offset: u32,
    pub limit: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<u32>,
    pub returned: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<PlayedXboxTitle>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<LibraryCheckRow>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibraryAction {
    Status,
    List,
    Recent,
    Search,
    Check,
}

#[derive(Debug, Clone)]
struct ActiveXsts {
    xuid: String,
    gamertag: String,
    auth_header: String,
}

impl XblClient {
    pub fn from_env(cache: DiskCache, cache_dir: &Path) -> Result<Self, String> {
        let client_id = std::env::var("XBOX_CLIENT_ID")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_CLIENT_ID.to_string());
        let client_secret = std::env::var("XBOX_CLIENT_SECRET")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let redirect_uri = std::env::var("XBOX_REDIRECT_URI")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_REDIRECT_URI.to_string());
        let token_path = std::env::var("XBOX_TOKEN_PATH")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| cache_dir.join("tokens.json"));
        Self::with_endpoints(
            client_id,
            client_secret,
            redirect_uri,
            token_path,
            XblEndpoints::default(),
            cache,
        )
    }

    pub fn with_endpoints(
        client_id: String,
        client_secret: Option<String>,
        redirect_uri: String,
        token_path: PathBuf,
        endpoints: XblEndpoints,
        cache: DiskCache,
    ) -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .user_agent(USER_AGENT)
            .build()
            .map_err(|err| scrub_secrets(&err.to_string(), client_secret.as_deref(), &[]))?;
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

    pub fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }

    pub fn has_token_file(&self) -> bool {
        self.token_path.exists()
    }

    pub fn authorization_url(&self) -> Result<String, String> {
        let mut parsed = url::Url::parse(&self.endpoints.oauth_authorize)
            .map_err(|err| format!("invalid oauth authorize URL: {err}"))?;
        parsed
            .query_pairs_mut()
            .append_pair("client_id", &self.client_id)
            .append_pair("response_type", "code")
            .append_pair("approval_prompt", "auto")
            .append_pair("scope", SCOPES)
            .append_pair("redirect_uri", &self.redirect_uri);
        Ok(parsed.to_string())
    }

    pub async fn exchange_code(&self, raw_code_or_url: &str) -> Result<String, String> {
        let code = extract_auth_code(raw_code_or_url)?;
        let mut form = vec![
            ("grant_type", "authorization_code".to_string()),
            ("code", code.clone()),
            ("scope", SCOPES.to_string()),
            ("redirect_uri", self.redirect_uri.clone()),
            ("client_id", self.client_id.clone()),
        ];
        if let Some(secret) = &self.client_secret {
            form.push(("client_secret", secret.clone()));
        }
        let oauth = self.post_oauth_form(&form, &[&code]).await?;
        let refresh = oauth
            .refresh_token
            .ok_or_else(|| "Microsoft token response omitted refresh_token (ensure Xboxlive.offline_access scope)".to_string())?;
        let mut stored = StoredTokens {
            access_token: oauth.access_token,
            refresh_token: refresh,
            expires_unix: unix_now().saturating_add(oauth.expires_in.saturating_sub(60)),
            xsts_token: None,
            userhash: None,
            xuid: None,
            gamertag: None,
            xsts_expires_unix: None,
        };
        let active = self.populate_xsts(&mut stored).await?;
        self.save_tokens(&stored).await?;
        Ok(active.gamertag)
    }

    pub async fn auth_status(&self) -> XboxLibraryReport {
        if !self.has_token_file() {
            return XboxLibraryReport {
                action: "status".into(),
                authenticated: false,
                gamertag: None,
                note: format!(
                    "Xbox Live OAuth is not configured yet (no token file at {}). Run `xbox-shelf auth` on the host or `docker exec xbox-shelf xbox-shelf auth --print-url` followed by `--code <redirect_url>`.",
                    self.token_path.display()
                ),
                total: 0,
                offset: 0,
                limit: 0,
                next_offset: None,
                returned: 0,
                items: Vec::new(),
                checks: Vec::new(),
            };
        }
        match self.ensure_xsts().await {
            Ok(active) => XboxLibraryReport {
                action: "status".into(),
                authenticated: true,
                gamertag: Some(active.gamertag),
                note: LIBRARY_NOTE.into(),
                total: 0,
                offset: 0,
                limit: 0,
                next_offset: None,
                returned: 0,
                items: Vec::new(),
                checks: Vec::new(),
            },
            Err(err) => XboxLibraryReport {
                action: "status".into(),
                authenticated: false,
                gamertag: None,
                note: format!("Xbox Live token check failed: {err}"),
                total: 0,
                offset: 0,
                limit: 0,
                next_offset: None,
                returned: 0,
                items: Vec::new(),
                checks: Vec::new(),
            },
        }
    }

    pub async fn played_titles(
        &self,
        languages: &str,
    ) -> Result<(String, Vec<PlayedXboxTitle>), String> {
        let active = self.ensure_xsts().await?;
        let cache_key = "xbl-titlehub-history";
        if let Some(cached) = self
            .cache
            .get::<Vec<PlayedXboxTitle>>(cache_key, TITLEHUB_TTL)
            .await
        {
            return Ok((active.gamertag, cached));
        }

        let url = format!(
            "{}/users/xuid({})/titles/titlehistory/decoration/achievement,productId,scid",
            self.endpoints.titlehub_base, active.xuid
        );
        let response = self
            .http
            .get(&url)
            .query(&[("maxItems", "500")])
            .header("Authorization", &active.auth_header)
            .header("x-xbl-contract-version", "2")
            .header("Accept-Language", languages)
            .send()
            .await
            .map_err(|err| self.scrub(&err.to_string(), &[&active.auth_header, &active.xuid]))?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|err| self.scrub(&err.to_string(), &[&active.auth_header, &active.xuid]))?;
        if !status.is_success() {
            return Err(self.scrub(
                &format!("Xbox TitleHub HTTP {status}: {}", truncate(&body, 180)),
                &[&active.auth_header, &active.xuid],
            ));
        }
        let value: Value = serde_json::from_str(&body).map_err(|err| {
            self.scrub(
                &format!("Xbox TitleHub invalid JSON: {err}"),
                &[&active.auth_header, &active.xuid],
            )
        })?;
        let titles = parse_titlehub(&value);
        let _ = self.cache.put(cache_key, &titles).await;
        Ok((active.gamertag, titles))
    }

    pub async fn query_library(
        &self,
        action: LibraryAction,
        query: Option<&str>,
        titles_to_check: &[String],
        offset: Option<u32>,
        limit: Option<u32>,
        languages: &str,
    ) -> Result<XboxLibraryReport, String> {
        if matches!(action, LibraryAction::Status) {
            return Ok(self.auth_status().await);
        }
        if !self.has_token_file() {
            return Err(
                "Xbox Live account is not authenticated yet. Run `docker exec xbox-shelf xbox-shelf auth --print-url` and complete one-time sign-in with `--code <redirect-url>`.".into(),
            );
        }
        let (gamertag, titles) = self.played_titles(languages).await?;
        evaluate_library_query(
            &gamertag,
            &titles,
            action,
            query,
            titles_to_check,
            offset,
            limit,
        )
    }

    async fn ensure_xsts(&self) -> Result<ActiveXsts, String> {
        let _guard = self.lock.lock().await;
        let mut stored = self.load_tokens().await?;
        let now = unix_now();
        if let (Some(token), Some(uhs), Some(xuid), Some(gtg), Some(exp)) = (
            stored.xsts_token.as_ref(),
            stored.userhash.as_ref(),
            stored.xuid.as_ref(),
            stored.gamertag.as_ref(),
            stored.xsts_expires_unix,
        ) && exp > now.saturating_add(300)
        {
            return Ok(ActiveXsts {
                xuid: xuid.clone(),
                gamertag: gtg.clone(),
                auth_header: format!("XBL3.0 x={uhs};{token}"),
            });
        }

        if stored.expires_unix <= now.saturating_add(120) {
            let mut form = vec![
                ("grant_type", "refresh_token".to_string()),
                ("scope", SCOPES.to_string()),
                ("refresh_token", stored.refresh_token.clone()),
                ("client_id", self.client_id.clone()),
            ];
            if let Some(secret) = &self.client_secret {
                form.push(("client_secret", secret.clone()));
            }
            let refreshed = self
                .post_oauth_form(&form, &[&stored.refresh_token, &stored.access_token])
                .await?;
            stored.access_token = refreshed.access_token;
            if let Some(new_refresh) = refreshed.refresh_token {
                stored.refresh_token = new_refresh;
            }
            stored.expires_unix =
                unix_now().saturating_add(refreshed.expires_in.saturating_sub(60));
        }

        let active = self.populate_xsts(&mut stored).await?;
        self.save_tokens(&stored).await?;
        Ok(active)
    }

    async fn populate_xsts(&self, stored: &mut StoredTokens) -> Result<ActiveXsts, String> {
        let user_token = match self.request_xau(&stored.access_token, false).await {
            Ok(tok) => tok,
            Err(_) => self.request_xau(&stored.access_token, true).await?,
        };
        let payload = serde_json::json!({
            "RelyingParty": "http://xboxlive.com",
            "TokenType": "JWT",
            "Properties": {
                "UserTokens": [user_token],
                "SandboxId": "RETAIL"
            }
        });
        let response = self
            .http
            .post(&self.endpoints.xsts_authorize)
            .header("x-xbl-contract-version", "1")
            .json(&payload)
            .send()
            .await
            .map_err(|err| {
                self.scrub(
                    &err.to_string(),
                    &[&stored.access_token, &stored.refresh_token],
                )
            })?;
        let status = response.status();
        let body = response.text().await.map_err(|err| {
            self.scrub(
                &err.to_string(),
                &[&stored.access_token, &stored.refresh_token],
            )
        })?;
        if !status.is_success() {
            return Err(self.scrub(
                &format!("XSTS authorize HTTP {status}: {}", truncate(&body, 180)),
                &[&stored.access_token, &stored.refresh_token],
            ));
        }
        let value: Value =
            serde_json::from_str(&body).map_err(|err| format!("XSTS invalid JSON: {err}"))?;
        let token = value
            .get("Token")
            .and_then(Value::as_str)
            .ok_or_else(|| "XSTS response missing Token".to_string())?
            .to_string();
        let xui = value
            .pointer("/DisplayClaims/xui/0")
            .ok_or_else(|| "XSTS response missing DisplayClaims.xui[0]".to_string())?;
        let uhs = xui
            .get("uhs")
            .and_then(Value::as_str)
            .ok_or_else(|| "XSTS response missing uhs".to_string())?
            .to_string();
        let xuid = xui
            .get("xid")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if xuid.is_empty() {
            return Err("XSTS response did not include an XUID (xid)".into());
        }
        let gamertag = xui
            .get("gtg")
            .and_then(Value::as_str)
            .unwrap_or("XboxUser")
            .to_string();
        let auth_header = format!("XBL3.0 x={uhs};{token}");
        stored.xsts_token = Some(token);
        stored.userhash = Some(uhs);
        stored.xuid = Some(xuid.clone());
        stored.gamertag = Some(gamertag.clone());
        stored.xsts_expires_unix = Some(unix_now().saturating_add(12 * 60 * 60));
        Ok(ActiveXsts {
            xuid,
            gamertag,
            auth_header,
        })
    }

    async fn request_xau(&self, access_token: &str, compact: bool) -> Result<String, String> {
        let ticket = if compact {
            access_token.to_string()
        } else {
            format!("d={access_token}")
        };
        let payload = serde_json::json!({
            "RelyingParty": "http://auth.xboxlive.com",
            "TokenType": "JWT",
            "Properties": {
                "AuthMethod": "RPS",
                "SiteName": "user.auth.xboxlive.com",
                "RpsTicket": ticket
            }
        });
        let response = self
            .http
            .post(&self.endpoints.xau_authenticate)
            .header("x-xbl-contract-version", "1")
            .json(&payload)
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
                &format!("XAU authenticate HTTP {status}: {}", truncate(&body, 160)),
                &[access_token],
            ));
        }
        let value: Value =
            serde_json::from_str(&body).map_err(|err| format!("XAU invalid JSON: {err}"))?;
        value
            .get("Token")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| "XAU response missing Token".into())
    }

    async fn post_oauth_form(
        &self,
        form: &[(&str, String)],
        extra_secrets: &[&str],
    ) -> Result<OAuthWireResponse, String> {
        let encoded = serde_urlencoded::to_string(form).map_err(|err| err.to_string())?;
        let response = self
            .http
            .post(&self.endpoints.oauth_token)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(encoded)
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
                &format!("MSA OAuth HTTP {status}: {}", truncate(&body, 180)),
                extra_secrets,
            ));
        }
        serde_json::from_str(&body)
            .map_err(|err| self.scrub(&format!("MSA OAuth invalid JSON: {err}"), extra_secrets))
    }

    async fn load_tokens(&self) -> Result<StoredTokens, String> {
        let bytes = tokio::fs::read(&self.token_path)
            .await
            .map_err(|err| format!("could not read {}: {err}", self.token_path.display()))?;
        serde_json::from_slice(&bytes)
            .map_err(|err| format!("invalid token JSON at {}: {err}", self.token_path.display()))
    }

    async fn save_tokens(&self, tokens: &StoredTokens) -> Result<(), String> {
        if let Some(parent) = self.token_path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|err| format!("token dir: {err}"))?;
        }
        let bytes = serde_json::to_vec_pretty(tokens).map_err(|err| err.to_string())?;
        let tmp = self.token_path.with_extension("tmp");
        tokio::fs::write(&tmp, &bytes)
            .await
            .map_err(|err| format!("token write: {err}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        tokio::fs::rename(&tmp, &self.token_path)
            .await
            .map_err(|err| format!("token rename: {err}"))?;
        Ok(())
    }

    fn scrub(&self, text: &str, extra: &[&str]) -> String {
        scrub_secrets(text, self.client_secret.as_deref(), extra)
    }
}

#[derive(Deserialize)]
struct OAuthWireResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default = "default_expires")]
    expires_in: u64,
}

fn default_expires() -> u64 {
    3600
}

pub fn extract_auth_code(raw: &str) -> Result<String, String> {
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
        if let Some((_, code)) = parsed.query_pairs().find(|(k, _)| k == "code")
            && !code.trim().is_empty()
        {
            return Ok(code.into_owned());
        }
        return Err("redirect URL did not contain a ?code= parameter".into());
    }
    Ok(trimmed.to_string())
}

pub fn scrub_secrets(text: &str, client_secret: Option<&str>, extra: &[&str]) -> String {
    let mut out = text.to_string();
    if let Some(secret) = client_secret.filter(|s| s.len() >= 6) {
        out = out.replace(secret, "[redacted]");
    }
    for item in extra {
        if item.len() >= 6 {
            out = out.replace(item, "[redacted]");
        }
    }
    // Redact any XBL3.0 authorization header values (`XBL3.0 x=<uhs>;<token>`).
    let prefix = "XBL3.0 x=";
    while let Some(idx) = out.find(prefix) {
        let after = idx + prefix.len();
        let end = out[after..]
            .find(|ch: char| ch.is_whitespace() || ch == '"' || ch == '\'')
            .map(|rel| after + rel)
            .unwrap_or(out.len());
        out.replace_range(idx..end, "XBL3.0 [redacted]");
    }
    // Redact any standalone JWT-like `eyJ...` tokens if echoed by an upstream error.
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

pub fn parse_titlehub(value: &Value) -> Vec<PlayedXboxTitle> {
    let Some(titles) = value.get("titles").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(titles.len());
    for entry in titles {
        let Some(name) = entry
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let kind = entry.get("type").and_then(Value::as_str).unwrap_or("Game");
        if !kind.eq_ignore_ascii_case("game") {
            continue;
        }
        let title_id = entry
            .get("titleId")
            .and_then(|v| {
                v.as_str()
                    .map(str::to_string)
                    .or_else(|| v.as_u64().map(|n| n.to_string()))
            })
            .unwrap_or_default();
        let product_id = entry
            .get("productId")
            .or_else(|| entry.get("bingId"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_uppercase);
        let devices = entry
            .get("devices")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let last_played = entry
            .pointer("/titleHistory/lastTimePlayed")
            .and_then(Value::as_str)
            .map(str::to_string);
        let ach = entry.get("achievement");
        let earned_achievements = ach
            .and_then(|a| a.get("currentAchievements"))
            .and_then(Value::as_u64)
            .map(|n| n as u32);
        let total_achievements = ach
            .and_then(|a| a.get("totalAchievements"))
            .and_then(Value::as_u64)
            .map(|n| n as u32);
        let earned_gamerscore = ach
            .and_then(|a| a.get("currentGamerscore"))
            .and_then(Value::as_u64)
            .map(|n| n as u32);
        let total_gamerscore = ach
            .and_then(|a| a.get("totalGamerscore"))
            .and_then(Value::as_u64)
            .map(|n| n as u32);
        out.push(PlayedXboxTitle {
            title_id,
            product_id,
            name: name.to_string(),
            devices,
            last_played,
            earned_achievements,
            total_achievements,
            earned_gamerscore,
            total_gamerscore,
            confidence: None,
        });
    }
    out
}

pub fn evaluate_library_query(
    gamertag: &str,
    titles: &[PlayedXboxTitle],
    action: LibraryAction,
    query: Option<&str>,
    titles_to_check: &[String],
    offset: Option<u32>,
    limit: Option<u32>,
) -> Result<XboxLibraryReport, String> {
    if matches!(action, LibraryAction::Check) {
        let cleaned: Vec<&str> = titles_to_check
            .iter()
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .take(50)
            .collect();
        if cleaned.is_empty() {
            return Err("check action requires title or titles".into());
        }
        let checks: Vec<LibraryCheckRow> = cleaned
            .into_iter()
            .map(|q| check_played_one(q, titles))
            .collect();
        return Ok(XboxLibraryReport {
            action: "check".into(),
            authenticated: true,
            gamertag: Some(gamertag.to_string()),
            note: LIBRARY_NOTE.into(),
            total: titles.len() as u32,
            offset: 0,
            limit: 0,
            next_offset: None,
            returned: checks.len() as u32,
            items: Vec::new(),
            checks,
        });
    }

    let offset_usize = offset.unwrap_or(0) as usize;
    let default_cap = if matches!(action, LibraryAction::Recent) {
        25
    } else {
        DEFAULT_LIMIT
    };
    let limit_usize = limit
        .map(|v| (v as usize).clamp(1, MAX_LIMIT))
        .unwrap_or(default_cap);

    let filtered: Vec<PlayedXboxTitle> = match action {
        LibraryAction::List | LibraryAction::Recent => titles.to_vec(),
        LibraryAction::Search => {
            let q = query
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or("search requires query")?;
            let q_lower = q.to_lowercase();
            titles
                .iter()
                .filter(|t| {
                    compare(q, &t.name).is_some() || t.name.to_lowercase().contains(&q_lower)
                })
                .cloned()
                .collect()
        }
        LibraryAction::Status | LibraryAction::Check => Vec::new(),
    };

    let total = filtered.len();
    let shown: Vec<PlayedXboxTitle> = filtered
        .into_iter()
        .skip(offset_usize)
        .take(limit_usize)
        .collect();
    let next_offset = if offset_usize.saturating_add(shown.len()) < total {
        Some((offset_usize + shown.len()) as u32)
    } else {
        None
    };

    Ok(XboxLibraryReport {
        action: match action {
            LibraryAction::List => "list",
            LibraryAction::Recent => "recent",
            LibraryAction::Search => "search",
            LibraryAction::Status => "status",
            LibraryAction::Check => "check",
        }
        .into(),
        authenticated: true,
        gamertag: Some(gamertag.to_string()),
        note: LIBRARY_NOTE.into(),
        total: total as u32,
        offset: offset_usize as u32,
        limit: limit_usize as u32,
        next_offset,
        returned: shown.len() as u32,
        items: shown,
        checks: Vec::new(),
    })
}

pub fn check_played_one(query: &str, titles: &[PlayedXboxTitle]) -> LibraryCheckRow {
    let mut hits: Vec<(Confidence, PlayedXboxTitle)> = titles
        .iter()
        .filter_map(|item| {
            compare(query, &item.name).map(|conf| {
                let mut copy = item.clone();
                copy.confidence = Some(conf.as_str().into());
                (conf, copy)
            })
        })
        .collect();
    hits.sort_by(|left, right| right.0.cmp(&left.0).then(left.1.name.cmp(&right.1.name)));

    let high: Vec<_> = hits
        .iter()
        .filter(|(conf, _)| *conf == Confidence::High)
        .cloned()
        .collect();
    if high.len() == 1 {
        return LibraryCheckRow {
            query: query.to_string(),
            status: "played".into(),
            matched: Some(high[0].1.clone()),
            candidates: Vec::new(),
        };
    }
    if !hits.is_empty() {
        return LibraryCheckRow {
            query: query.to_string(),
            status: "ambiguous".into(),
            matched: None,
            candidates: hits
                .into_iter()
                .take(CANDIDATE_CAP)
                .map(|(_, item)| item)
                .collect(),
        };
    }
    LibraryCheckRow {
        query: query.to_string(),
        status: "not_in_history".into(),
        matched: None,
        candidates: Vec::new(),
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
    use axum::{Router, routing::get, routing::post};

    #[test]
    fn extracts_code_from_redirect_url_or_raw_code() {
        assert_eq!(
            extract_auth_code("http://localhost:8080/auth/callback?code=M.C507_BAY.2.abc").unwrap(),
            "M.C507_BAY.2.abc"
        );
        assert_eq!(extract_auth_code("M.C507_RAW").unwrap(), "M.C507_RAW");
    }

    #[test]
    fn scrubs_xbl_header_and_secrets() {
        let cleaned = scrub_secrets(
            "failed auth XBL3.0 x=uhs123;eyJhbGciOiJIUzI1NiJ9 with secret=mytopsecret99",
            Some("mytopsecret99"),
            &[],
        );
        assert!(!cleaned.contains("eyJhbGciOiJIUzI1NiJ9"));
        assert!(!cleaned.contains("mytopsecret99"));
        assert!(cleaned.contains("XBL3.0 [redacted]"));
    }

    #[tokio::test]
    async fn full_oauth_xau_xsts_titlehub_chain_against_mock() {
        let app = Router::new()
            .route(
                "/oauth20_token.srf",
                post(|| async {
                    axum::Json(serde_json::json!({
                        "token_type": "bearer",
                        "expires_in": 3600,
                        "scope": SCOPES,
                        "access_token": "msa_access_secret_token",
                        "refresh_token": "msa_refresh_secret_token"
                    }))
                }),
            )
            .route(
                "/user/authenticate",
                post(|| async {
                    axum::Json(serde_json::json!({
                        "Token": "xau_user_secret_token",
                        "DisplayClaims": {"xui": [{"uhs": "uhs_test"}]}
                    }))
                }),
            )
            .route(
                "/xsts/authorize",
                post(|| async {
                    axum::Json(serde_json::json!({
                        "Token": "xsts_secret_token",
                        "DisplayClaims": {
                            "xui": [{
                                "uhs": "uhs_test",
                                "xid": "2535400000000001",
                                "gtg": "TestGamer"
                            }]
                        }
                    }))
                }),
            )
            .route(
                "/users/{xuid}/titles/titlehistory/decoration/{fields}",
                get(|| async {
                    axum::Json(serde_json::json!({
                        "xuid": "2535400000000001",
                        "titles": [
                            {
                                "titleId": "12345",
                                "productId": "9NTRS771L8HL",
                                "name": "Disco Elysium - The Final Cut",
                                "type": "Game",
                                "devices": ["XboxSeries", "PC"],
                                "titleHistory": {"lastTimePlayed": "2026-10-01T12:00:00Z"},
                                "achievement": {
                                    "currentAchievements": 12,
                                    "totalAchievements": 40,
                                    "currentGamerscore": 250,
                                    "totalGamerscore": 1000
                                }
                            },
                            {
                                "titleId": "99999",
                                "name": "Netflix",
                                "type": "App",
                                "devices": ["XboxSeries"]
                            }
                        ]
                    }))
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let dir = std::env::temp_dir().join(format!("xbox-shelf-xbl-{}", std::process::id()));
        let token_path = dir.join("tokens.json");
        let base = format!("http://{addr}");
        let client = XblClient::with_endpoints(
            DEFAULT_CLIENT_ID.into(),
            None,
            DEFAULT_REDIRECT_URI.into(),
            token_path.clone(),
            XblEndpoints {
                oauth_authorize: format!("{base}/authorize"),
                oauth_token: format!("{base}/oauth20_token.srf"),
                xau_authenticate: format!("{base}/user/authenticate"),
                xsts_authorize: format!("{base}/xsts/authorize"),
                titlehub_base: base,
            },
            DiskCache::new(&dir),
        )
        .unwrap();

        let gtg = client
            .exchange_code("http://localhost:8080/auth/callback?code=testcode123")
            .await
            .unwrap();
        assert_eq!(gtg, "TestGamer");
        assert!(token_path.exists());

        let report = client
            .query_library(
                LibraryAction::Check,
                None,
                &[
                    "Disco Elysium - The Final Cut".into(),
                    "Unplayed Title".into(),
                ],
                None,
                None,
                "en-US",
            )
            .await
            .unwrap();
        assert!(report.authenticated);
        assert_eq!(report.total, 1); // App "Netflix" filtered out
        assert_eq!(report.checks[0].status, "played");
        assert_eq!(report.checks[1].status, "not_in_history");
        let _ = tokio::fs::remove_dir_all(&dir).await;
    }
}
