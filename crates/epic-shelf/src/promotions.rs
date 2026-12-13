use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::cache::{DiskCache, slug_key, unix_now};
use crate::config::truncate;

const DEFAULT_BASE: &str = "https://store-site-backend-static.ak.epicgames.com";
const USER_AGENT: &str = "epic-shelf/0.1 (personal read-only Epic Games Store client)";
const PROMOTIONS_TTL: Duration = Duration::from_secs(30 * 60);
const STORE_PRODUCT_PREFIX: &str = "https://store.epicgames.com/en-US/p/";

#[derive(Clone)]
pub struct PromotionsClient {
    http: reqwest::Client,
    base: String,
    cache: DiskCache,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct FreeGameOffer {
    pub id: String,
    pub namespace: String,
    pub title: String,
    /// Either "free_now" or "upcoming".
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_price: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub store_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct FreeGamesReport {
    pub country: String,
    pub locale: String,
    pub free_now_count: u32,
    pub upcoming_count: u32,
    pub returned: u32,
    pub offers: Vec<FreeGameOffer>,
}

impl PromotionsClient {
    pub fn new(cache: DiskCache) -> Result<Self, String> {
        Self::with_base(cache, DEFAULT_BASE.into())
    }

    pub fn with_base(cache: DiskCache, base: String) -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .user_agent(USER_AGENT)
            .build()
            .map_err(|err| err.to_string())?;
        Ok(Self {
            http,
            base: base.trim_end_matches('/').to_string(),
            cache,
        })
    }

    pub async fn free_games(&self, country: &str, locale: &str) -> Result<FreeGamesReport, String> {
        let cache_key = slug_key("free-promos", &format!("{country}-{locale}"));
        let offers = if let Some(cached) = self
            .cache
            .get::<Vec<FreeGameOffer>>(&cache_key, PROMOTIONS_TTL)
            .await
        {
            cached
        } else {
            let url = format!("{}/freeGamesPromotions", self.base);
            let response = self
                .http
                .get(&url)
                .query(&[
                    ("locale", locale),
                    ("country", country),
                    ("allowCountries", country),
                ])
                .send()
                .await
                .map_err(|err| format!("Epic freeGamesPromotions request failed: {err}"))?;
            let status = response.status();
            let body = response
                .text()
                .await
                .map_err(|err| format!("Epic freeGamesPromotions read failed: {err}"))?;
            if !status.is_success() {
                return Err(format!(
                    "Epic freeGamesPromotions HTTP {status}: {}",
                    truncate(&body, 180)
                ));
            }
            let value: Value = serde_json::from_str(&body)
                .map_err(|err| format!("Epic freeGamesPromotions invalid JSON: {err}"))?;
            let parsed = parse_free_promotions(&value, Some(unix_now() as i64));
            let _ = self.cache.put(&cache_key, &parsed).await;
            parsed
        };

        let free_now_count = offers.iter().filter(|o| o.status == "free_now").count() as u32;
        let upcoming_count = offers.iter().filter(|o| o.status == "upcoming").count() as u32;
        Ok(FreeGamesReport {
            country: country.to_string(),
            locale: locale.to_string(),
            free_now_count,
            upcoming_count,
            returned: offers.len() as u32,
            offers,
        })
    }
}

pub fn parse_free_promotions(value: &Value, now_unix: Option<i64>) -> Vec<FreeGameOffer> {
    let Some(elements) = value
        .pointer("/data/Catalog/searchStore/elements")
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for el in elements {
        let Some(title) = el
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(promotions) = el.get("promotions").filter(|v| !v.is_null()) else {
            continue;
        };

        let active_hit = find_free_window(promotions.get("promotionalOffers"), now_unix, true);
        let (status, start_date, end_date) = if let Some((start, end)) = active_hit {
            ("free_now", start, end)
        } else if let Some((start, end, already_live)) =
            find_upcoming_free_window(promotions.get("upcomingPromotionalOffers"), now_unix)
        {
            (
                if already_live { "free_now" } else { "upcoming" },
                start,
                end,
            )
        } else {
            continue;
        };

        let id = el
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let namespace = el
            .get("namespace")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let original_price = el
            .pointer("/price/totalPrice/fmtPrice/originalPrice")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let store_url = extract_store_url(el);

        out.push(FreeGameOffer {
            id,
            namespace,
            title: title.to_string(),
            status: status.to_string(),
            start_date,
            end_date,
            original_price,
            store_url,
        });
    }

    out.sort_by(|left, right| {
        let rank = |s: &str| if s == "free_now" { 0u8 } else { 1u8 };
        rank(&left.status)
            .cmp(&rank(&right.status))
            .then_with(|| left.start_date.cmp(&right.start_date))
            .then_with(|| left.title.to_lowercase().cmp(&right.title.to_lowercase()))
    });
    out
}

fn find_free_window(
    groups_val: Option<&Value>,
    now_unix: Option<i64>,
    require_active: bool,
) -> Option<(Option<String>, Option<String>)> {
    let groups = groups_val?.as_array()?;
    for group in groups {
        for offer in iter_group_offers(group) {
            if !is_zero_discount_percentage(offer) {
                continue;
            }
            let start = offer
                .get("startDate")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let end = offer
                .get("endDate")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            if require_active && let Some(now) = now_unix {
                if let Some(s_ts) = start.as_deref().and_then(parse_iso8601_unix)
                    && now < s_ts
                {
                    continue;
                }
                if let Some(e_ts) = end.as_deref().and_then(parse_iso8601_unix)
                    && now >= e_ts
                {
                    continue;
                }
            }
            return Some((start, end));
        }
    }
    None
}

fn find_upcoming_free_window(
    groups_val: Option<&Value>,
    now_unix: Option<i64>,
) -> Option<(Option<String>, Option<String>, bool)> {
    let groups = groups_val?.as_array()?;
    for group in groups {
        for offer in iter_group_offers(group) {
            if !is_zero_discount_percentage(offer) {
                continue;
            }
            let start = offer
                .get("startDate")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let end = offer
                .get("endDate")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let mut already_live = false;
            if let Some(now) = now_unix {
                if let Some(e_ts) = end.as_deref().and_then(parse_iso8601_unix)
                    && now >= e_ts
                {
                    continue;
                }
                if let Some(s_ts) = start.as_deref().and_then(parse_iso8601_unix)
                    && now >= s_ts
                {
                    already_live = true;
                }
            }
            return Some((start, end, already_live));
        }
    }
    None
}

fn iter_group_offers(group: &Value) -> Vec<&Value> {
    if let Some(inner) = group.get("promotionalOffers").and_then(Value::as_array) {
        inner.iter().collect()
    } else if group.get("discountSetting").is_some() {
        vec![group]
    } else {
        Vec::new()
    }
}

fn is_zero_discount_percentage(offer: &Value) -> bool {
    offer
        .pointer("/discountSetting/discountPercentage")
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_u64().map(|n| n as i64))
                .or_else(|| {
                    v.as_f64()
                        .filter(|f| f.fract().abs() < f64::EPSILON)
                        .map(|f| f as i64)
                })
        })
        == Some(0)
}

fn extract_store_url(el: &Value) -> Option<String> {
    let offer_mapping_slug = el
        .pointer("/offerMappings/0/pageSlug")
        .and_then(Value::as_str)
        .and_then(clean_slug);
    let product_slug = el
        .get("productSlug")
        .and_then(Value::as_str)
        .and_then(clean_slug);
    let url_slug = el
        .get("urlSlug")
        .and_then(Value::as_str)
        .and_then(clean_slug);
    let catalog_ns_slug = el
        .pointer("/catalogNs/mappings/0/pageSlug")
        .and_then(Value::as_str)
        .and_then(clean_slug);

    let chosen =
        offer_mapping_slug
            .or(product_slug)
            .or_else(|| match (url_slug, catalog_ns_slug) {
                (Some(u), Some(c)) if is_opaque_hex_id(u) => Some(c),
                (Some(u), _) => Some(u),
                (None, Some(c)) => Some(c),
                (None, None) => None,
            })?;
    Some(format!("{STORE_PRODUCT_PREFIX}{chosen}"))
}

fn clean_slug(raw: &str) -> Option<&str> {
    let trimmed = raw.trim().trim_matches('/');
    let without_home = trimmed
        .strip_suffix("/home")
        .unwrap_or(trimmed)
        .trim_matches('/');
    if without_home.is_empty() || without_home == "[]" {
        None
    } else {
        Some(without_home)
    }
}

fn is_opaque_hex_id(slug: &str) -> bool {
    slug.len() == 32 && slug.chars().all(|c| c.is_ascii_hexdigit())
}

pub fn parse_iso8601_unix(input: &str) -> Option<i64> {
    let s = input.trim();
    if s.len() < 19 {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    if s.as_bytes().get(4) != Some(&b'-') || s.as_bytes().get(7) != Some(&b'-') {
        return None;
    }
    let month: i64 = s.get(5..7)?.parse().ok()?;
    let day: i64 = s.get(8..10)?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let sep = *s.as_bytes().get(10)?;
    if sep != b'T' && sep != b't' && sep != b' ' {
        return None;
    }
    if s.as_bytes().get(13) != Some(&b':') || s.as_bytes().get(16) != Some(&b':') {
        return None;
    }
    let hour: i64 = s.get(11..13)?.parse().ok()?;
    let minute: i64 = s.get(14..16)?.parse().ok()?;
    let second: i64 = s.get(17..19)?.parse().ok()?;
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }

    let mut rest = &s[19..];
    if let Some(after_dot) = rest.strip_prefix('.') {
        let digits = after_dot.bytes().take_while(u8::is_ascii_digit).count();
        rest = &after_dot[digits..];
    }

    let offset_secs: i64 = if rest.is_empty() || rest.eq_ignore_ascii_case("Z") {
        0
    } else {
        let sign = rest.chars().next().filter(|c| matches!(c, '+' | '-'))?;
        let off = &rest[1..];
        let (oh, om): (i64, i64) = if let Some((h, m)) = off.split_once(':') {
            (h.parse().ok()?, m.parse().ok()?)
        } else if off.len() == 4 {
            (off[0..2].parse().ok()?, off[2..4].parse().ok()?)
        } else {
            return None;
        };
        let total = oh * 3600 + om * 60;
        if sign == '+' { total } else { -total }
    };

    let days = days_from_civil(year, month, day);
    Some(days * 86_400 + hour * 3_600 + minute * 60 + second - offset_secs)
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::test_dir;
    use axum::{Router, extract::Query, routing::get};
    use std::collections::HashMap;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    fn sample_promotions_payload() -> Value {
        serde_json::json!({
            "data": {
                "Catalog": {
                    "searchStore": {
                        "elements": [
                            {
                                "id": "paid-discount",
                                "namespace": "ns-paid",
                                "title": "TerraScape",
                                "offerMappings": [{"pageSlug": "terrascape-2b12b1"}],
                                "price": {
                                    "totalPrice": {
                                        "fmtPrice": { "originalPrice": "€14.99" }
                                    }
                                },
                                "promotions": {
                                    "promotionalOffers": [{
                                        "promotionalOffers": [{
                                            "startDate": "2020-01-01T16:00:00.000Z",
                                            "endDate": "2099-01-01T16:00:00.000Z",
                                            "discountSetting": {
                                                "discountType": "PERCENTAGE",
                                                "discountPercentage": 70
                                            }
                                        }]
                                    }],
                                    "upcomingPromotionalOffers": []
                                }
                            },
                            {
                                "id": "upcoming-free",
                                "namespace": "ns-upcoming",
                                "title": "Bread and Fred",
                                "offerMappings": [],
                                "productSlug": "bread-and-fred/home",
                                "urlSlug": "ignored-url-slug",
                                "price": {
                                    "totalPrice": {
                                        "fmtPrice": { "originalPrice": "€13.49" }
                                    }
                                },
                                "promotions": {
                                    "promotionalOffers": [],
                                    "upcomingPromotionalOffers": [{
                                        "promotionalOffers": [
                                            {
                                                "startDate": "2099-12-10T16:00:00.000Z",
                                                "endDate": "2100-01-07T16:00:00.000Z",
                                                "discountSetting": {
                                                    "discountType": "PERCENTAGE",
                                                    "discountPercentage": 40
                                                }
                                            },
                                            {
                                                "startDate": "2099-11-26T16:00:00.000Z",
                                                "endDate": "2099-12-03T16:00:00.000Z",
                                                "discountSetting": {
                                                    "discountType": "PERCENTAGE",
                                                    "discountPercentage": 0
                                                }
                                            }
                                        ]
                                    }]
                                }
                            },
                            {
                                "id": "active-free",
                                "namespace": "ns-active",
                                "title": "Mark of the Deep",
                                "offerMappings": [{"pageSlug": "mark-of-the-deep-f7dc08/home"}],
                                "productSlug": "fallback-product",
                                "urlSlug": "fallback-url",
                                "price": {
                                    "totalPrice": {
                                        "fmtPrice": { "originalPrice": "€29.99" }
                                    }
                                },
                                "promotions": {
                                    "promotionalOffers": [{
                                        "promotionalOffers": [{
                                            "startDate": "2020-11-19T16:00:00.000Z",
                                            "endDate": "2099-11-26T16:00:00.000Z",
                                            "discountSetting": {
                                                "discountType": "PERCENTAGE",
                                                "discountPercentage": 0
                                            }
                                        }]
                                    }],
                                    "upcomingPromotionalOffers": []
                                }
                            },
                            {
                                "id": "url-slug-fallback",
                                "namespace": "ns-url",
                                "title": "Mystery Indie",
                                "offerMappings": null,
                                "productSlug": null,
                                "urlSlug": "mystery-indie/home",
                                "price": {
                                    "totalPrice": {
                                        "fmtPrice": { "originalPrice": "€9.99" }
                                    }
                                },
                                "promotions": {
                                    "promotionalOffers": [],
                                    "upcomingPromotionalOffers": [{
                                        "promotionalOffers": [{
                                            "startDate": "2099-11-26T16:00:00.000Z",
                                            "endDate": "2099-12-03T16:00:00.000Z",
                                            "discountSetting": {
                                                "discountType": "PERCENTAGE",
                                                "discountPercentage": 0
                                            }
                                        }]
                                    }]
                                }
                            }
                        ]
                    }
                }
            }
        })
    }

    #[test]
    fn parses_free_now_and_upcoming_offers_and_store_slugs() {
        let now = parse_iso8601_unix("2026-11-22T12:00:00.000Z").unwrap();
        let offers = parse_free_promotions(&sample_promotions_payload(), Some(now));
        assert_eq!(offers.len(), 3);

        assert_eq!(offers[0].title, "Mark of the Deep");
        assert_eq!(offers[0].status, "free_now");
        assert_eq!(offers[0].original_price.as_deref(), Some("€29.99"));
        assert_eq!(
            offers[0].store_url.as_deref(),
            Some("https://store.epicgames.com/en-US/p/mark-of-the-deep-f7dc08")
        );

        assert_eq!(offers[1].title, "Bread and Fred");
        assert_eq!(offers[1].status, "upcoming");
        assert_eq!(
            offers[1].store_url.as_deref(),
            Some("https://store.epicgames.com/en-US/p/bread-and-fred")
        );

        assert_eq!(offers[2].title, "Mystery Indie");
        assert_eq!(offers[2].status, "upcoming");
        assert_eq!(
            offers[2].store_url.as_deref(),
            Some("https://store.epicgames.com/en-US/p/mystery-indie")
        );
    }

    #[tokio::test]
    async fn fetches_and_caches_free_games_against_mock_http() {
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_route = hits.clone();
        let app = Router::new().route(
            "/freeGamesPromotions",
            get(move |Query(params): Query<HashMap<String, String>>| {
                let hits_route = hits_route.clone();
                async move {
                    assert_eq!(params.get("country").map(String::as_str), Some("AT"));
                    assert_eq!(params.get("allowCountries").map(String::as_str), Some("AT"));
                    assert_eq!(params.get("locale").map(String::as_str), Some("en-US"));
                    hits_route.fetch_add(1, Ordering::SeqCst);
                    axum::Json(sample_promotions_payload())
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let dir = test_dir("promos-mock");
        let client =
            PromotionsClient::with_base(DiskCache::new(&dir), format!("http://{addr}")).unwrap();

        let first = client.free_games("AT", "en-US").await.unwrap();
        assert_eq!(first.free_now_count, 1);
        assert_eq!(first.upcoming_count, 2);
        assert_eq!(first.returned, 3);
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        let second = client.free_games("AT", "en-US").await.unwrap();
        assert_eq!(second, first);
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        let _ = tokio::fs::remove_dir_all(&dir).await;
    }
}
