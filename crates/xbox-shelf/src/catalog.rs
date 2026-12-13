use std::collections::BTreeSet;
use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::cache::{DiskCache, slug_key};
use crate::config::truncate;
use crate::names::{Confidence, compare};

const USER_AGENT: &str = "xbox-shelf/0.1 (personal read-only Xbox catalog)";
const SEARCH_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const PRODUCT_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const MS_CV: &str = "DGU1mcuYo0WMMp+F.1";

#[derive(Clone)]
pub struct CatalogClient {
    http: reqwest::Client,
    base: String,
    cache: DiskCache,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct StoreProduct {
    pub product_id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub publisher: Option<String>,
    pub play_anywhere: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub in_pc_game_pass: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub in_console_game_pass: Option<bool>,
    pub platforms: Vec<String>,
    pub console_generations: Vec<String>,
    /// True when the Store entry targets Xbox One or Xbox Series X|S (Original Xbox and Xbox 360 discs are ineligible for Disc-to-Digital).
    pub disc_generation_supported: bool,
    #[serde(default, skip_serializing)]
    #[schemars(skip)]
    pub edition_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SearchCandidate {
    product_id: String,
    title: String,
    is_game: bool,
}

impl CatalogClient {
    pub fn new(cache: DiskCache) -> Result<Self, String> {
        Self::with_base(cache, "https://displaycatalog.mp.microsoft.com".into())
    }

    pub fn with_base(cache: DiskCache, base: String) -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .user_agent(USER_AGENT)
            .build()
            .map_err(|err| err.to_string())?;
        Ok(Self { http, base, cache })
    }

    pub async fn product_by_id(
        &self,
        big_id: &str,
        market: &str,
        languages: &str,
    ) -> Result<Option<StoreProduct>, String> {
        let big_id = big_id.trim().to_uppercase();
        if big_id.is_empty() {
            return Ok(None);
        }
        let products = self.products_by_ids(&[big_id], market, languages).await?;
        Ok(products.into_iter().next())
    }

    pub async fn products_by_ids(
        &self,
        big_ids: &[String],
        market: &str,
        languages: &str,
    ) -> Result<Vec<StoreProduct>, String> {
        let mut out = Vec::new();
        let mut missing = Vec::new();
        for raw_id in big_ids {
            let id = raw_id.trim().to_uppercase();
            if id.is_empty() {
                continue;
            }
            let key = slug_key(&format!("prod-{market}-{languages}"), &id);
            if let Some(cached) = self
                .cache
                .get::<Option<StoreProduct>>(&key, PRODUCT_TTL)
                .await
            {
                if let Some(prod) = cached {
                    out.push(prod);
                }
            } else if !missing.contains(&id) {
                missing.push(id);
            }
        }

        for chunk in missing.chunks(20) {
            let joined = chunk.join(",");
            let url = format!("{}/v7.0/products", self.base);
            let value = self
                .get_json(
                    &url,
                    &[
                        ("bigIds", joined),
                        ("market", market.to_string()),
                        ("languages", languages.to_string()),
                    ],
                )
                .await?;
            let parsed = parse_products(&value);
            for id in chunk {
                let found = parsed.iter().find(|prod| prod.product_id == *id).cloned();
                let key = slug_key(&format!("prod-{market}-{languages}"), id);
                let _ = self.cache.put(&key, &found).await;
                if let Some(prod) = found {
                    out.push(prod);
                }
            }
        }
        Ok(out)
    }

    pub async fn search_best(
        &self,
        query: &str,
        market: &str,
        languages: &str,
    ) -> Result<Option<(Confidence, StoreProduct)>, String> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(None);
        }
        let candidates = self.autosuggest(query, market, languages).await?;
        let mut scored: Vec<(Confidence, bool, &SearchCandidate)> = candidates
            .iter()
            .filter_map(|cand| compare(query, &cand.title).map(|conf| (conf, cand.is_game, cand)))
            .collect();
        scored.sort_by(|left, right| {
            right
                .0
                .cmp(&left.0)
                .then(right.1.cmp(&left.1))
                .then(left.2.title.len().cmp(&right.2.title.len()))
        });
        let Some((confidence, _, winner)) = scored.first() else {
            return Ok(None);
        };
        let conf = *confidence;
        let sibling_ids: Vec<String> = scored
            .iter()
            .filter(|(c, is_game, _)| *c == conf && *is_game)
            .map(|(_, _, cand)| cand.product_id.clone())
            .collect();
        let Some(mut prod) = self
            .product_by_id(&winner.product_id, market, languages)
            .await?
        else {
            return Ok(None);
        };
        prod.edition_ids = sibling_ids;
        Ok(Some((conf, prod)))
    }

    pub async fn search_candidates(
        &self,
        query: &str,
        market: &str,
        languages: &str,
        limit: usize,
    ) -> Result<Vec<StoreProduct>, String> {
        let candidates = self.autosuggest(query, market, languages).await?;
        let ids: Vec<String> = candidates
            .into_iter()
            .filter(|cand| cand.is_game)
            .take(limit.clamp(1, 10))
            .map(|cand| cand.product_id)
            .collect();
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        self.products_by_ids(&ids, market, languages).await
    }

    async fn autosuggest(
        &self,
        query: &str,
        market: &str,
        languages: &str,
    ) -> Result<Vec<SearchCandidate>, String> {
        let key = slug_key(&format!("sug-{market}-{languages}"), query);
        if let Some(hit) = self
            .cache
            .get::<Vec<SearchCandidate>>(&key, SEARCH_TTL)
            .await
        {
            return Ok(hit);
        }
        let url = format!("{}/v7.0/productFamilies/autosuggest", self.base);
        let value = self
            .get_json(
                &url,
                &[
                    ("market", market.to_string()),
                    ("languages", languages.to_string()),
                    ("platformdependencyname", "Windows.Xbox".into()),
                    ("productFamilyNames", "Games".into()),
                    ("query", query.to_string()),
                    ("topProducts", "10".into()),
                ],
            )
            .await?;
        let parsed = parse_autosuggest(&value);
        let _ = self.cache.put(&key, &parsed).await;
        Ok(parsed)
    }

    async fn get_json(&self, url: &str, query: &[(&str, String)]) -> Result<Value, String> {
        let mut attempt = 0;
        loop {
            let response = self
                .http
                .get(url)
                .header("MS-CV", MS_CV)
                .query(query)
                .send()
                .await
                .map_err(|err| format!("DisplayCatalog request failed: {err}"))?;
            let status = response.status();
            let retry_after = response
                .headers()
                .get("retry-after")
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse::<u64>().ok())
                .filter(|seconds| *seconds <= 20);
            let body = response
                .text()
                .await
                .map_err(|err| format!("DisplayCatalog body read failed: {err}"))?;
            if status.is_success() {
                return serde_json::from_str(&body).map_err(|err| {
                    format!(
                        "DisplayCatalog returned non-JSON ({status}): {} ({err})",
                        truncate(&body, 120)
                    )
                });
            }
            if attempt == 0 && (status.as_u16() == 429 || status.is_server_error()) {
                attempt += 1;
                tokio::time::sleep(Duration::from_secs(retry_after.unwrap_or(2))).await;
                continue;
            }
            return Err(format!(
                "DisplayCatalog HTTP {status}: {}",
                truncate(&body, 180)
            ));
        }
    }
}

fn parse_autosuggest(value: &Value) -> Vec<SearchCandidate> {
    let mut out = Vec::new();
    let Some(results) = value.get("Results").and_then(Value::as_array) else {
        return out;
    };
    for family in results {
        let Some(products) = family.get("Products").and_then(Value::as_array) else {
            continue;
        };
        for prod in products {
            let Some(product_id) = prod.get("ProductId").and_then(Value::as_str) else {
                continue;
            };
            let Some(title) = prod.get("Title").and_then(Value::as_str) else {
                continue;
            };
            let kind = prod.get("Type").and_then(Value::as_str).unwrap_or("Game");
            let lower_title = title.to_ascii_lowercase();
            let is_demo_or_dlc = lower_title.ends_with(" - demo")
                || lower_title.ends_with(" demo")
                || !kind.eq_ignore_ascii_case("game");
            out.push(SearchCandidate {
                product_id: product_id.to_uppercase(),
                title: title.to_string(),
                is_game: !is_demo_or_dlc,
            });
        }
    }
    out
}

pub fn parse_products(value: &Value) -> Vec<StoreProduct> {
    let Some(products) = value.get("Products").and_then(Value::as_array) else {
        return Vec::new();
    };
    products.iter().filter_map(parse_one_product).collect()
}

fn parse_one_product(prod: &Value) -> Option<StoreProduct> {
    let product_id = prod.get("ProductId")?.as_str()?.to_uppercase();
    let localized = prod
        .get("LocalizedProperties")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first());
    let title = localized
        .and_then(|lp| lp.get("ProductTitle"))
        .and_then(Value::as_str)?
        .to_string();
    let publisher = localized
        .and_then(|lp| lp.get("PublisherName"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let props = prod.get("Properties");
    let mut attr_names = BTreeSet::new();
    if let Some(attrs) = props
        .and_then(|p| p.get("Attributes"))
        .and_then(Value::as_array)
    {
        for attr in attrs {
            if let Some(name) = attr.get("Name").and_then(Value::as_str) {
                attr_names.insert(name.to_string());
            }
        }
    }
    let xbox_xpa_prop = props
        .and_then(|p| p.get("XboxXPA"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let play_anywhere = attr_names.contains("XPA") || xbox_xpa_prop;

    let mut generations = BTreeSet::new();
    for key in ["XboxConsoleGenCompatible", "XboxConsoleGenOptimized"] {
        if let Some(arr) = props.and_then(|p| p.get(key)).and_then(Value::as_array) {
            for item in arr {
                if let Some(gen_str) = item.as_str() {
                    match gen_str {
                        "ConsoleGen8" => {
                            generations.insert("XboxOne".to_string());
                        }
                        "ConsoleGen9" => {
                            generations.insert("XboxSeriesXS".to_string());
                        }
                        other => {
                            generations.insert(other.to_string());
                        }
                    }
                }
            }
        }
    }
    if attr_names.contains("ConsoleGen9Optimized") || attr_names.contains("ConsoleCrossGen") {
        generations.insert("XboxSeriesXS".to_string());
    }

    let mut platforms = BTreeSet::new();
    let mut modern_packaging = false;
    if let Some(skus) = prod
        .get("DisplaySkuAvailabilities")
        .and_then(Value::as_array)
    {
        for sku_entry in skus {
            if let Some(ft) = sku_entry
                .pointer("/Sku/Properties/FulfillmentType")
                .and_then(Value::as_str)
                && matches!(ft, "XVC" | "MSIXVC")
            {
                modern_packaging = true;
            }
            if let Some(avails) = sku_entry.get("Availabilities").and_then(Value::as_array) {
                for av in avails {
                    if let Some(allowed) = av
                        .pointer("/Conditions/ClientConditions/AllowedPlatforms")
                        .and_then(Value::as_array)
                    {
                        for plat in allowed {
                            if let Some(name) = plat.get("PlatformName").and_then(Value::as_str)
                                && matches!(name, "Windows.Xbox" | "Windows.Desktop")
                            {
                                platforms.insert(name.to_string());
                            }
                        }
                    }
                }
            }
        }
    }
    if generations.is_empty() && modern_packaging && platforms.contains("Windows.Xbox") {
        generations.insert("XboxOne".to_string());
    }
    let is_legacy_backcompat_only = (attr_names.contains("Xbox360BackwardCompat")
        || attr_names.contains("XboxOriginalBackwardCompat"))
        && !generations.contains("XboxOne")
        && !generations.contains("XboxSeriesXS");
    let disc_generation_supported = !is_legacy_backcompat_only
        && (generations.contains("XboxOne")
            || generations.contains("XboxSeriesXS")
            || modern_packaging);

    Some(StoreProduct {
        product_id,
        title,
        publisher,
        play_anywhere,
        in_pc_game_pass: None,
        in_console_game_pass: None,
        platforms: platforms.into_iter().collect(),
        console_generations: generations.into_iter().collect(),
        disc_generation_supported,
        edition_ids: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, routing::get};

    #[test]
    fn parses_xpa_platforms_and_generations() {
        let sample = serde_json::json!({
            "Products": [{
                "ProductId": "9P69RDT766Q6",
                "LocalizedProperties": [{
                    "ProductTitle": "Hot Wheels Monster Trucks: Stunt Mayhem™",
                    "PublisherName": "Outright Games"
                }],
                "Properties": {
                    "Attributes": [{"Name": "XPA"}, {"Name": "ConsoleGen9Optimized"}],
                    "XboxConsoleGenCompatible": ["ConsoleGen8", "ConsoleGen9"]
                },
                "DisplaySkuAvailabilities": [{
                    "Sku": {"Properties": {"FulfillmentType": "MSIXVC"}},
                    "Availabilities": [{
                        "Conditions": {
                            "ClientConditions": {
                                "AllowedPlatforms": [
                                    {"PlatformName": "Windows.Desktop"},
                                    {"PlatformName": "Windows.Xbox"}
                                ]
                            }
                        }
                    }]
                }]
            }]
        });
        let parsed = parse_products(&sample);
        assert_eq!(parsed.len(), 1);
        assert!(parsed[0].play_anywhere);
        assert!(parsed[0].disc_generation_supported);
        assert_eq!(
            parsed[0].platforms,
            vec!["Windows.Desktop".to_string(), "Windows.Xbox".to_string()]
        );
        assert_eq!(
            parsed[0].console_generations,
            vec!["XboxOne".to_string(), "XboxSeriesXS".to_string()]
        );
    }

    #[tokio::test]
    async fn search_best_matches_and_caches_from_mock_store() {
        let app = Router::new()
            .route(
                "/v7.0/productFamilies/autosuggest",
                get(|| async {
                    axum::Json(serde_json::json!({
                        "Results": [{
                            "Products": [
                                {"ProductId": "9NDEMO000001", "Title": "Disco Elysium - Demo", "Type": "Game"},
                                {"ProductId": "9NTRS771L8HL", "Title": "Disco Elysium - The Final Cut", "Type": "Game"}
                            ]
                        }]
                    }))
                }),
            )
            .route(
                "/v7.0/products",
                get(|| async {
                    axum::Json(serde_json::json!({
                        "Products": [{
                            "ProductId": "9NTRS771L8HL",
                            "LocalizedProperties": [{"ProductTitle": "Disco Elysium - The Final Cut", "PublisherName": "ZA/UM"}],
                            "Properties": {"Attributes": [{"Name": "XPA"}]},
                            "DisplaySkuAvailabilities": [{
                                "Sku": {"Properties": {"FulfillmentType": "MSIXVC"}},
                                "Availabilities": [{
                                    "Conditions": {"ClientConditions": {"AllowedPlatforms": [{"PlatformName": "Windows.Desktop"}, {"PlatformName": "Windows.Xbox"}]}}
                                }]
                            }]
                        }]
                    }))
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let dir = std::env::temp_dir().join(format!("xbox-shelf-cat-{}", std::process::id()));
        let client =
            CatalogClient::with_base(DiskCache::new(&dir), format!("http://{addr}")).unwrap();
        let (conf, prod) = client
            .search_best("Disco Elysium", "US", "en-US")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(conf, Confidence::Medium);
        assert_eq!(prod.product_id, "9NTRS771L8HL");
        assert!(prod.play_anywhere);
        let _ = tokio::fs::remove_dir_all(&dir).await;
    }
}
