use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use reqwest::header::{HeaderMap, HeaderValue, ORIGIN, REFERER};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio::sync::RwLock;

use crate::cache::{DiskCache, slug_key};
use crate::config::truncate;
use crate::names::{Confidence, compare, normalize};

pub const BROWSER_USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
pub const HLTB_ORIGIN_HEADER: &str = "https://howlongtobeat.com";
pub const HLTB_REFERER_HEADER: &str = "https://howlongtobeat.com/";

const SESSION_TTL: Duration = Duration::from_secs(10 * 60);
const CACHE_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const SUMMARY_MAX_CHARS: usize = 600;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetailMode {
    Concise,
    Detailed,
}

impl DetailMode {
    pub fn from_str_opt(raw: Option<&str>) -> Self {
        match raw.map(str::trim) {
            Some(s) if s.eq_ignore_ascii_case("detailed") => Self::Detailed,
            _ => Self::Concise,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct HltbGame {
    pub game_id: u64,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub game_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub steam_appid: Option<u64>,
    pub main_story_hours: Option<f64>,
    pub main_extra_hours: Option<f64>,
    pub completionist_hours: Option<f64>,
    pub all_styles_hours: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_score: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_year: Option<u32>,
    pub platforms: Vec<String>,
    pub hltb_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

impl HltbGame {
    pub fn with_detail(mut self, detail: DetailMode) -> Self {
        match detail {
            DetailMode::Detailed => {
                self.summary = self
                    .summary
                    .take()
                    .map(|s| truncate(&collapse_ws(&s), SUMMARY_MAX_CHARS))
                    .filter(|s| !s.is_empty());
            }
            DetailMode::Concise => {
                self.summary = None;
            }
        }
        self
    }

    pub fn has_completion_hours(&self) -> bool {
        self.main_story_hours.is_some()
            || self.main_extra_hours.is_some()
            || self.completionist_hours.is_some()
            || self.all_styles_hours.is_some()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedSearchItem {
    game: HltbGame,
    #[serde(default)]
    alias: Option<String>,
}

#[derive(Debug, Clone)]
struct SessionAuth {
    token: String,
    hp_key: Option<String>,
    hp_val: Option<String>,
    fetched_at: Instant,
}

#[derive(Debug, Deserialize)]
struct InitResponse {
    token: String,
    #[serde(default, rename = "hpKey")]
    hp_key: Option<String>,
    #[serde(default, rename = "hpVal")]
    hp_val: Option<String>,
}

#[derive(Clone)]
pub struct HltbClient {
    http: reqwest::Client,
    origin: String,
    cache: DiskCache,
    session: Arc<RwLock<Option<SessionAuth>>>,
}

impl HltbClient {
    pub fn new(cache: DiskCache) -> Result<Self, String> {
        Self::with_origin(cache, HLTB_ORIGIN_HEADER.to_string())
    }

    pub fn with_origin(cache: DiskCache, origin: String) -> Result<Self, String> {
        let mut headers = HeaderMap::new();
        headers.insert(ORIGIN, HeaderValue::from_static(HLTB_ORIGIN_HEADER));
        headers.insert(REFERER, HeaderValue::from_static(HLTB_REFERER_HEADER));
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .user_agent(BROWSER_USER_AGENT)
            .default_headers(headers)
            .build()
            .map_err(|err| err.to_string())?;
        Ok(Self {
            http,
            origin: origin.trim_end_matches('/').to_string(),
            cache,
            session: Arc::new(RwLock::new(None)),
        })
    }

    #[cfg(test)]
    pub async fn search(
        &self,
        query: &str,
        hide_dlc: bool,
        detail: DetailMode,
    ) -> Result<Vec<HltbGame>, String> {
        let items = self.search_cached_items(query, hide_dlc).await?;
        Ok(items
            .into_iter()
            .map(|item| item.game.with_detail(detail))
            .collect())
    }

    pub async fn lookup_one(
        &self,
        query: &str,
        hide_dlc: bool,
        candidate_cap: usize,
        detail: DetailMode,
    ) -> Result<(Option<(Confidence, HltbGame)>, Vec<HltbGame>), String> {
        let items = self.search_cached_items(query, hide_dlc).await?;
        if items.is_empty() {
            return Ok((None, Vec::new()));
        }

        let norm_query = normalize(query);
        let mut scored: Vec<(Confidence, bool, bool, bool, bool, usize, &CachedSearchItem)> = items
            .iter()
            .enumerate()
            .filter_map(|(idx, item)| {
                if hide_dlc && item.game.game_type.as_deref() == Some("dlc") {
                    return None;
                }
                let primary_conf = compare(query, &item.game.name);
                let (conf, matched_primary) = match primary_conf {
                    Some(c) => (c, true),
                    None => {
                        let alias_conf = item
                            .alias
                            .as_deref()
                            .filter(|a| !a.is_empty())
                            .and_then(|a| compare(query, a))?;
                        (alias_conf, false)
                    }
                };
                let is_base_game = item.game.game_type.as_deref() == Some("game");
                let has_hours = item.game.has_completion_hours();
                let exact_norm = normalize(&item.game.name) == norm_query;
                Some((
                    conf,
                    matched_primary,
                    is_base_game,
                    has_hours,
                    exact_norm,
                    idx,
                    item,
                ))
            })
            .collect();

        scored.sort_by(|left, right| {
            right
                .0
                .cmp(&left.0)
                .then(right.1.cmp(&left.1))
                .then(right.2.cmp(&left.2))
                .then(right.3.cmp(&left.3))
                .then(right.4.cmp(&left.4))
                .then(left.5.cmp(&right.5))
        });

        if let Some((conf, _, _, _, _, _, winner)) = scored.first() {
            let mut best = winner.game.clone();
            if detail == DetailMode::Detailed
                && best.summary.is_none()
                && let Ok(Some(full)) = self.game_by_id(best.game_id, DetailMode::Detailed).await
            {
                best = full;
            }
            return Ok((Some((*conf, best.with_detail(detail))), Vec::new()));
        }

        let candidates = items
            .into_iter()
            .take(candidate_cap)
            .map(|item| item.game.with_detail(detail))
            .collect();
        Ok((None, candidates))
    }

    pub async fn game_by_id(
        &self,
        game_id: u64,
        detail: DetailMode,
    ) -> Result<Option<HltbGame>, String> {
        if game_id == 0 {
            return Err("game_id must be greater than 0".into());
        }
        let cache_key = format!("game-{game_id}");
        if let Some(cached) = self
            .cache
            .get::<Option<HltbGame>>(&cache_key, CACHE_TTL)
            .await
        {
            return Ok(cached.map(|g| g.with_detail(detail)));
        }

        let url = format!("{}/game/{game_id}", self.origin);
        let response = self
            .http
            .get(&url)
            .send()
            .await
            .map_err(|err| format!("HowLongToBeat game request failed: {err}"))?;
        let status = response.status();
        if status.as_u16() == 429 {
            return Err(
                "UPSTREAM_RATE_LIMITED: HowLongToBeat rate-limited game detail request (HTTP 429)"
                    .into(),
            );
        }
        if status.as_u16() == 404 {
            let _ = self.cache.put::<Option<HltbGame>>(&cache_key, &None).await;
            return Ok(None);
        }
        if !status.is_success() {
            return Err(format!(
                "HowLongToBeat game detail failed with HTTP {status}"
            ));
        }

        let html = response
            .text()
            .await
            .map_err(|err| format!("HowLongToBeat game page read failed: {err}"))?;
        let next_data = extract_next_data(&html)?;
        let found = parse_detail_game(&next_data, game_id);
        let _ = self.cache.put(&cache_key, &found).await;
        Ok(found.map(|g| g.with_detail(detail)))
    }

    async fn search_cached_items(
        &self,
        query: &str,
        hide_dlc: bool,
    ) -> Result<Vec<CachedSearchItem>, String> {
        let terms = build_search_terms(query);
        let norm = normalize(query);
        if terms.is_empty() || norm.is_empty() {
            return Ok(Vec::new());
        }
        let prefix = if hide_dlc {
            "search-nodlc"
        } else {
            "search-all"
        };
        let cache_key = slug_key(prefix, &norm);
        if let Some(hit) = self
            .cache
            .get::<Vec<CachedSearchItem>>(&cache_key, CACHE_TTL)
            .await
        {
            return Ok(hit);
        }

        let value = self.post_search(&terms, hide_dlc).await?;
        let parsed = parse_search_items(&value);
        let _ = self.cache.put(&cache_key, &parsed).await;
        Ok(parsed)
    }

    async fn post_search(&self, terms: &[String], hide_dlc: bool) -> Result<Value, String> {
        let mut refreshed = false;
        loop {
            let auth = self.get_or_init_session().await?;
            let payload = build_search_body(terms, hide_dlc, &auth);
            let url = format!("{}/api/search/site", self.origin);
            let mut req = self
                .http
                .post(&url)
                .header("content-type", "application/json")
                .header("x-auth-token", &auth.token);
            if let Some(hp_key) = auth.hp_key.as_deref() {
                req = req.header("x-hp-key", hp_key);
            }
            if let Some(hp_val) = auth.hp_val.as_deref() {
                req = req.header("x-hp-val", hp_val);
            }

            let response = req
                .json(&payload)
                .send()
                .await
                .map_err(|err| format!("HowLongToBeat search request failed: {err}"))?;
            let status = response.status();
            if (status.as_u16() == 401 || status.as_u16() == 403) && !refreshed {
                refreshed = true;
                self.invalidate_session(&auth.token).await;
                continue;
            }
            if status.as_u16() == 429 {
                return Err(
                    "UPSTREAM_RATE_LIMITED: HowLongToBeat rate-limited search request (HTTP 429)"
                        .into(),
                );
            }
            if !status.is_success() {
                return Err(format!("HowLongToBeat search failed with HTTP {status}"));
            }

            let bytes = response
                .bytes()
                .await
                .map_err(|err| format!("HowLongToBeat search body read failed: {err}"))?;
            return serde_json::from_slice(&bytes)
                .map_err(|err| format!("HowLongToBeat search returned invalid JSON: {err}"));
        }
    }

    async fn get_or_init_session(&self) -> Result<SessionAuth, String> {
        {
            let guard = self.session.read().await;
            if let Some(existing) = guard.as_ref()
                && existing.fetched_at.elapsed() < SESSION_TTL
            {
                return Ok(existing.clone());
            }
        }
        let mut guard = self.session.write().await;
        if let Some(existing) = guard.as_ref()
            && existing.fetched_at.elapsed() < SESSION_TTL
        {
            return Ok(existing.clone());
        }
        let fresh = self.fetch_session().await?;
        *guard = Some(fresh.clone());
        Ok(fresh)
    }

    async fn invalidate_session(&self, stale_token: &str) {
        let mut guard = self.session.write().await;
        if guard.as_ref().is_some_and(|s| s.token == stale_token) {
            *guard = None;
        }
    }

    async fn fetch_session(&self) -> Result<SessionAuth, String> {
        let epoch_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let url = format!("{}/api/search/site/init", self.origin);
        let response = self
            .http
            .get(&url)
            .query(&[("t", epoch_ms.to_string())])
            .send()
            .await
            .map_err(|err| format!("HowLongToBeat session init failed: {err}"))?;
        let status = response.status();
        if status.as_u16() == 429 {
            return Err(
                "UPSTREAM_RATE_LIMITED: HowLongToBeat rate-limited session init (HTTP 429)".into(),
            );
        }
        if !status.is_success() {
            return Err(format!(
                "HowLongToBeat session init failed with HTTP {status}"
            ));
        }
        let bytes = response
            .bytes()
            .await
            .map_err(|err| format!("HowLongToBeat session init read failed: {err}"))?;
        let parsed: InitResponse = serde_json::from_slice(&bytes)
            .map_err(|err| format!("HowLongToBeat session init returned invalid JSON: {err}"))?;
        let token = parsed.token.trim().to_string();
        if token.is_empty() {
            return Err("HowLongToBeat session init returned empty token".into());
        }
        let hp_key = parsed
            .hp_key
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let hp_val = parsed
            .hp_val
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        Ok(SessionAuth {
            token,
            hp_key,
            hp_val,
            fetched_at: Instant::now(),
        })
    }
}

fn build_search_body(terms: &[String], hide_dlc: bool, auth: &SessionAuth) -> Value {
    let modifier = if hide_dlc { "hide_dlc" } else { "" };
    let mut value = serde_json::json!({
        "searchType": "games",
        "searchTerms": terms,
        "searchPage": 1,
        "size": 20,
        "searchOptions": {
            "games": {
                "userId": 0,
                "platform": "",
                "sortCategory": "popular",
                "rangeCategory": "main",
                "rangeTime": {"min": 0, "max": 0},
                "rangeYear": {"min": "", "max": ""},
                "gameplay": {"perspective": "", "flow": "", "genre": "", "difficulty": ""},
                "modifier": modifier
            },
            "users": {"sortCategory": "postcount"},
            "filter": "",
            "sort": 0,
            "randomizer": 0
        },
        "useCache": true
    });
    if let (Some(hp_key), Some(hp_val), Some(obj)) = (
        auth.hp_key.as_deref(),
        auth.hp_val.as_deref(),
        value.as_object_mut(),
    ) {
        obj.insert(hp_key.to_string(), Value::String(hp_val.to_string()));
    }
    value
}

pub fn build_search_terms(query: &str) -> Vec<String> {
    let cleaned: String = query
        .replace(['™', '®', '©'], " ")
        .replace('’', "'")
        .chars()
        .map(|ch| {
            if ch.is_alphanumeric() || ch == '\'' || ch.is_whitespace() {
                ch
            } else {
                ' '
            }
        })
        .collect();
    cleaned
        .split_whitespace()
        .map(|w| w.trim_matches('\''))
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

pub fn seconds_to_hours(seconds: Option<u64>) -> Option<f64> {
    let secs = seconds?;
    if secs == 0 {
        return None;
    }
    let rounded = ((secs as f64 / 3600.0) * 10.0).round() / 10.0;
    Some(rounded.max(0.1))
}

pub fn extract_next_data(html: &str) -> Result<Value, String> {
    const MARKER: &str = "<script id=\"__NEXT_DATA__\"";
    let mut search_from = 0;
    while let Some(rel) = html[search_from..].find(MARKER) {
        let tag_start = search_from + rel;
        let after_marker = &html[tag_start + MARKER.len()..];
        let valid_boundary = after_marker
            .chars()
            .next()
            .is_some_and(|ch| ch == '>' || ch.is_ascii_whitespace());
        if !valid_boundary {
            search_from = tag_start + MARKER.len();
            continue;
        }
        let open_end = after_marker
            .find('>')
            .ok_or_else(|| "HowLongToBeat game page has unclosed __NEXT_DATA__ tag".to_string())?;
        let content_after = &after_marker[open_end + 1..];
        let close_start = content_after.find("</script>").ok_or_else(|| {
            "HowLongToBeat game page has unterminated __NEXT_DATA__ script".to_string()
        })?;
        let raw_json = content_after[..close_start].trim();
        return serde_json::from_str(raw_json)
            .map_err(|err| format!("HowLongToBeat __NEXT_DATA__ JSON parse failed: {err}"));
    }
    Err("HowLongToBeat game page missing __NEXT_DATA__ script".into())
}

fn parse_search_items(value: &Value) -> Vec<CachedSearchItem> {
    let Some(arr) = value.get("data").and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter().filter_map(parse_one_item).collect()
}

fn parse_detail_game(next_data: &Value, target_game_id: u64) -> Option<HltbGame> {
    let games = next_data
        .pointer("/props/pageProps/game/data/game")
        .and_then(Value::as_array)?;
    games
        .iter()
        .filter_map(parse_one_item)
        .map(|item| item.game)
        .find(|game| game.game_id == target_game_id)
}

fn parse_one_item(obj_val: &Value) -> Option<CachedSearchItem> {
    let obj: &Map<String, Value> = obj_val.as_object()?;
    let game_id = parse_u64_field(obj.get("game_id"))?;
    if game_id == 0 {
        return None;
    }
    let name = obj
        .get("game_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let alias = obj
        .get("game_alias")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let game_type = obj
        .get("game_type")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let steam_appid = parse_u64_field(obj.get("profile_steam")).filter(|n| *n > 0);
    let main_story_hours = seconds_to_hours(parse_u64_field(obj.get("comp_main")));
    let main_extra_hours = seconds_to_hours(parse_u64_field(obj.get("comp_plus")));
    let completionist_hours = seconds_to_hours(parse_u64_field(obj.get("comp_100")));
    let all_styles_hours = seconds_to_hours(parse_u64_field(obj.get("comp_all")));
    let review_score = parse_u64_field(obj.get("review_score"))
        .and_then(|n| u32::try_from(n).ok())
        .filter(|n| *n > 0);
    let release_year = parse_release_year(obj.get("release_world"));
    let platforms = obj
        .get("profile_platform")
        .and_then(Value::as_str)
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let summary = obj
        .get("profile_summary")
        .and_then(Value::as_str)
        .map(|s| truncate(&collapse_ws(s), SUMMARY_MAX_CHARS))
        .filter(|s| !s.is_empty());

    Some(CachedSearchItem {
        game: HltbGame {
            game_id,
            name,
            game_type,
            steam_appid,
            main_story_hours,
            main_extra_hours,
            completionist_hours,
            all_styles_hours,
            review_score,
            release_year,
            platforms,
            hltb_url: format!("{HLTB_ORIGIN_HEADER}/game/{game_id}"),
            summary,
        },
        alias,
    })
}

fn parse_u64_field(val: Option<&Value>) -> Option<u64> {
    let val = val?;
    if let Some(n) = val.as_u64() {
        return Some(n);
    }
    if let Some(f) = val.as_f64()
        && f.is_finite()
        && f >= 0.0
    {
        return Some(f.round() as u64);
    }
    val.as_str()?.trim().parse::<u64>().ok()
}

fn parse_release_year(val: Option<&Value>) -> Option<u32> {
    let val = val?;
    if let Some(n) = val.as_u64() {
        return u32::try_from(n).ok().filter(|y| *y > 0);
    }
    let s = val.as_str()?.trim();
    let year_part = s.split('-').next()?.trim();
    if year_part.len() == 4 && year_part.chars().all(|c| c.is_ascii_digit()) {
        return year_part.parse::<u32>().ok().filter(|y| *y > 0);
    }
    None
}

fn collapse_ws(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::{
        Json, Router,
        extract::State,
        http::{HeaderMap as AxumHeaderMap, StatusCode},
        response::Html,
        routing::{get, post},
    };

    fn test_cache_dir(tag: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("test-cache")
            .join(format!("hltb-{tag}-{}", std::process::id()))
    }

    #[test]
    fn converts_seconds_to_hours_and_never_emits_zero() {
        assert_eq!(seconds_to_hours(None), None);
        assert_eq!(seconds_to_hours(Some(0)), None);
        assert_eq!(seconds_to_hours(Some(3600)), Some(1.0));
        assert_eq!(seconds_to_hours(Some(5400)), Some(1.5));
        assert_eq!(seconds_to_hours(Some(97163)), Some(27.0));
        assert_eq!(seconds_to_hours(Some(60)), Some(0.1));
    }

    #[test]
    fn extracts_next_data_and_parses_detail_entry() {
        let long_summary = "Hollow Knight adventure ".repeat(40);
        let payload = serde_json::json!({
            "props": {
                "pageProps": {
                    "game": {
                        "data": {
                            "game": [{
                                "game_id": 26286,
                                "game_name": "Hollow Knight",
                                "game_type": "game",
                                "profile_steam": 367520,
                                "comp_main": 97163,
                                "comp_plus": 149918,
                                "comp_100": 236144,
                                "comp_all": 0,
                                "review_score": 91,
                                "release_world": "2017-02-24",
                                "profile_platform": "Linux, Mac, PC, Nintendo Switch",
                                "profile_summary": long_summary
                            }]
                        }
                    }
                }
            }
        });
        let html = format!(
            r#"<!doctype html><html><head><script id="__NEXT_DATA___decoy">ignored</script></head><body><script id="__NEXT_DATA__" type="application/json">{payload}</script></body></html>"#
        );
        let parsed = extract_next_data(&html).unwrap();
        let detailed = parse_detail_game(&parsed, 26286)
            .unwrap()
            .with_detail(DetailMode::Detailed);
        assert_eq!(detailed.game_id, 26286);
        assert_eq!(detailed.name, "Hollow Knight");
        assert_eq!(detailed.steam_appid, Some(367520));
        assert_eq!(detailed.main_story_hours, Some(27.0));
        assert_eq!(detailed.main_extra_hours, Some(41.6));
        assert_eq!(detailed.completionist_hours, Some(65.6));
        assert_eq!(detailed.all_styles_hours, None);
        assert_eq!(detailed.review_score, Some(91));
        assert_eq!(detailed.release_year, Some(2017));
        assert_eq!(
            detailed.platforms,
            vec!["Linux", "Mac", "PC", "Nintendo Switch"]
        );
        assert_eq!(detailed.hltb_url, "https://howlongtobeat.com/game/26286");
        assert_eq!(detailed.summary.as_ref().unwrap().chars().count(), 600);

        let concise = detailed.with_detail(DetailMode::Concise);
        assert!(concise.summary.is_none());
    }

    #[tokio::test]
    async fn caches_init_token_and_retries_once_on_401() {
        #[derive(Clone, Default)]
        struct MockState {
            init_calls: Arc<AtomicUsize>,
            search_calls: Arc<AtomicUsize>,
        }

        let state = MockState::default();
        let app = Router::new()
            .route(
                "/api/search/site/init",
                get(
                    |State(st): State<MockState>, headers: AxumHeaderMap| async move {
                        assert_eq!(
                            headers.get("user-agent").and_then(|v| v.to_str().ok()),
                            Some(BROWSER_USER_AGENT)
                        );
                        assert_eq!(
                            headers.get("origin").and_then(|v| v.to_str().ok()),
                            Some(HLTB_ORIGIN_HEADER)
                        );
                        assert_eq!(
                            headers.get("referer").and_then(|v| v.to_str().ok()),
                            Some(HLTB_REFERER_HEADER)
                        );
                        let n = st.init_calls.fetch_add(1, Ordering::SeqCst) + 1;
                        Json(serde_json::json!({
                            "token": format!("tok-{n}"),
                            "hpKey": "hp_field",
                            "hpVal": format!("hp-{n}")
                        }))
                    },
                ),
            )
            .route(
                "/api/search/site",
                post(
                    |State(st): State<MockState>,
                     headers: AxumHeaderMap,
                     Json(body): Json<Value>| async move {
                        assert_eq!(
                            headers.get("user-agent").and_then(|v| v.to_str().ok()),
                            Some(BROWSER_USER_AGENT)
                        );
                        let call = st.search_calls.fetch_add(1, Ordering::SeqCst) + 1;
                        let tok = headers
                            .get("x-auth-token")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("");
                        // First search succeeds with tok-1; second search forces a 401 so tok-2 is fetched.
                        if call == 2 && tok == "tok-1" {
                            return (
                                StatusCode::UNAUTHORIZED,
                                Json(serde_json::json!({"error": "expired_secret_body"})),
                            );
                        }
                        let expected_hp = if tok == "tok-1" { "hp-1" } else { "hp-2" };
                        assert_eq!(
                            headers.get("x-hp-key").and_then(|v| v.to_str().ok()),
                            Some("hp_field")
                        );
                        assert_eq!(
                            headers.get("x-hp-val").and_then(|v| v.to_str().ok()),
                            Some(expected_hp)
                        );
                        assert_eq!(
                            body.get("hp_field").and_then(Value::as_str),
                            Some(expected_hp)
                        );
                        (
                            StatusCode::OK,
                            Json(serde_json::json!({
                                "data": [{
                                    "game_id": 7230,
                                    "game_name": "Portal",
                                    "game_type": "game",
                                    "comp_main": 11233,
                                    "comp_plus": 16560,
                                    "comp_100": 33120,
                                    "comp_all": 15840,
                                    "review_score": 90,
                                    "release_world": 2007,
                                    "profile_platform": "PC, Xbox 360"
                                }]
                            })),
                        )
                    },
                ),
            )
            .with_state(state.clone());

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let dir = test_cache_dir("auth");
        let _ = tokio::fs::remove_dir_all(&dir).await;
        let client =
            HltbClient::with_origin(DiskCache::new(&dir), format!("http://{addr}")).unwrap();

        let first = client
            .search("Portal", true, DetailMode::Concise)
            .await
            .unwrap();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].main_story_hours, Some(3.1));
        assert_eq!(state.init_calls.load(Ordering::SeqCst), 1);
        assert_eq!(state.search_calls.load(Ordering::SeqCst), 1);

        // Repeat identical query hits disk cache without calling /init or /search.
        let cached = client
            .search("portal", true, DetailMode::Concise)
            .await
            .unwrap();
        assert_eq!(cached.len(), 1);
        assert_eq!(state.init_calls.load(Ordering::SeqCst), 1);
        assert_eq!(state.search_calls.load(Ordering::SeqCst), 1);

        // Distinct query reuses cached tok-1, receives 401 on call 2, refreshes to tok-2 once, and succeeds.
        let second = client
            .search("Hollow Knight", true, DetailMode::Concise)
            .await
            .unwrap();
        assert_eq!(second.len(), 1);
        assert_eq!(state.init_calls.load(Ordering::SeqCst), 2);
        assert_eq!(state.search_calls.load(Ordering::SeqCst), 3);

        let _ = tokio::fs::remove_dir_all(&dir).await;
    }

    #[tokio::test]
    async fn fails_fast_on_429_without_retrying_or_leaking_body() {
        let search_calls = Arc::new(AtomicUsize::new(0));
        let sc = search_calls.clone();
        let app = Router::new()
            .route(
                "/api/search/site/init",
                get(|| async { Json(serde_json::json!({"token": "tok"})) }),
            )
            .route(
                "/api/search/site",
                post(move || {
                    let sc = sc.clone();
                    async move {
                        sc.fetch_add(1, Ordering::SeqCst);
                        (
                            StatusCode::TOO_MANY_REQUESTS,
                            Html("SENSITIVE_UPSTREAM_HTML"),
                        )
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let dir = test_cache_dir("rl");
        let _ = tokio::fs::remove_dir_all(&dir).await;
        let client =
            HltbClient::with_origin(DiskCache::new(&dir), format!("http://{addr}")).unwrap();
        let err = client
            .search("Celeste", true, DetailMode::Concise)
            .await
            .unwrap_err();
        assert!(err.contains("UPSTREAM_RATE_LIMITED"), "{err}");
        assert!(!err.contains("SENSITIVE_UPSTREAM_HTML"), "{err}");
        assert_eq!(search_calls.load(Ordering::SeqCst), 1);
        let _ = tokio::fs::remove_dir_all(&dir).await;
    }

    #[tokio::test]
    async fn validates_game_id_and_fetches_detail_from_mock_html() {
        let app = Router::new().route(
            "/game/26286",
            get(|| async {
                Html(
                    r#"<html><body><script id="__NEXT_DATA__" type="application/json">{"props":{"pageProps":{"game":{"data":{"game":[{"game_id":26286,"game_name":"Hollow Knight","game_type":"game","profile_steam":367520,"comp_main":97163,"comp_plus":149918,"comp_100":236144,"comp_all":150637,"review_score":91,"release_world":"2017-02-24","profile_platform":"PC, Mac","profile_summary":"Explore Hallownest."}]}}}}}</script></body></html>"#,
                )
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let dir = test_cache_dir("detail");
        let _ = tokio::fs::remove_dir_all(&dir).await;
        let client =
            HltbClient::with_origin(DiskCache::new(&dir), format!("http://{addr}")).unwrap();

        assert!(client.game_by_id(0, DetailMode::Detailed).await.is_err());
        let game = client
            .game_by_id(26286, DetailMode::Detailed)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(game.summary.as_deref(), Some("Explore Hallownest."));
        let without_summary = client
            .game_by_id(26286, DetailMode::Concise)
            .await
            .unwrap()
            .unwrap();
        assert!(without_summary.summary.is_none());
        let _ = tokio::fs::remove_dir_all(&dir).await;
    }
}
