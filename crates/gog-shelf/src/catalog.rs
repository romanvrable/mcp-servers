use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::cache::{DiskCache, slug_key};
use crate::config::truncate;
use crate::names::{Confidence, compare, tokens};

const USER_AGENT: &str = "gog-shelf/0.1 (personal read-only GOG catalog)";
const SEARCH_TTL: Duration = Duration::from_secs(12 * 60 * 60);
pub const CATALOG_BATCH_CAP: usize = 25;

#[derive(Clone)]
pub struct CatalogClient {
    http: reqwest::Client,
    base: String,
    cache: DiskCache,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct CatalogProduct {
    pub id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub store_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub product_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub final_price: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_price: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub discount_percent: Option<String>,
    #[serde(default)]
    pub operating_systems: Vec<String>,
    #[serde(default)]
    pub developers: Vec<String>,
    #[serde(default)]
    pub publishers: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct CatalogRow {
    pub query: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confidence: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub product: Option<CatalogProduct>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<CatalogProduct>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct CatalogReport {
    pub country: String,
    pub currency: String,
    pub locale: String,
    pub returned: u32,
    pub truncated: bool,
    pub rows: Vec<CatalogRow>,
}

impl CatalogClient {
    pub fn new(cache: DiskCache) -> Result<Self, String> {
        Self::with_base(cache, "https://catalog.gog.com".into())
    }

    pub fn with_base(cache: DiskCache, base: String) -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .user_agent(USER_AGENT)
            .build()
            .map_err(|err| err.to_string())?;
        Ok(Self { http, base, cache })
    }

    pub async fn search(
        &self,
        query: &str,
        country: &str,
        currency: &str,
        locale: &str,
    ) -> Result<Vec<CatalogProduct>, String> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let key = slug_key(&format!("cat-{country}-{currency}-{locale}"), query);
        if let Some(hit) = self
            .cache
            .get::<Vec<CatalogProduct>>(&key, SEARCH_TTL)
            .await
        {
            return Ok(hit);
        }
        let url = format!("{}/v1/catalog", self.base);
        let value = self
            .get_json(
                &url,
                &[
                    ("limit", "10".to_string()),
                    ("query", query.to_string()),
                    ("countryCode", country.to_string()),
                    ("locale", locale.to_string()),
                    ("currencyCode", currency.to_string()),
                    ("productType", "in:game,pack".to_string()),
                ],
            )
            .await?;
        let parsed = parse_catalog_products(&value);
        let _ = self.cache.put(&key, &parsed).await;
        Ok(parsed)
    }

    pub async fn search_best(
        &self,
        query: &str,
        country: &str,
        currency: &str,
        locale: &str,
    ) -> Result<(Option<(Confidence, CatalogProduct)>, Vec<CatalogProduct>), String> {
        let products = self.search(query, country, currency, locale).await?;
        let best = pick_best_product(query, &products);
        Ok((best, products))
    }

    async fn get_json(&self, url: &str, query: &[(&str, String)]) -> Result<Value, String> {
        let mut attempt = 0;
        loop {
            let response = self
                .http
                .get(url)
                .query(query)
                .send()
                .await
                .map_err(|err| format!("GOG catalog request failed: {err}"))?;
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
                .map_err(|err| format!("GOG catalog body read failed: {err}"))?;
            if status.is_success() {
                return serde_json::from_str(&body).map_err(|err| {
                    format!(
                        "GOG catalog returned non-JSON ({status}): {} ({err})",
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
                "GOG catalog HTTP {status}: {}",
                truncate(&body, 180)
            ));
        }
    }
}

pub fn pick_best_product(
    query: &str,
    products: &[CatalogProduct],
) -> Option<(Confidence, CatalogProduct)> {
    let mut scored: Vec<(Confidence, usize, usize, &CatalogProduct)> = products
        .iter()
        .enumerate()
        .filter_map(|(idx, prod)| {
            compare(query, &prod.title).map(|conf| (conf, tokens(&prod.title).len(), idx, prod))
        })
        .collect();
    scored.sort_by(|left, right| {
        right
            .0
            .cmp(&left.0)
            .then(left.1.cmp(&right.1))
            .then(left.2.cmp(&right.2))
    });
    scored
        .first()
        .map(|(conf, _, _, prod)| (*conf, (*prod).clone()))
}

pub async fn lookup_catalog(
    catalog: &CatalogClient,
    queries: &[String],
    country: &str,
    currency: &str,
    locale: &str,
) -> Result<CatalogReport, String> {
    let cleaned_all: Vec<&str> = queries
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if cleaned_all.is_empty() {
        return Err("pass query or titles with at least one non-empty game name".into());
    }
    let truncated = cleaned_all.len() > CATALOG_BATCH_CAP;
    let cleaned = &cleaned_all[..cleaned_all.len().min(CATALOG_BATCH_CAP)];

    let mut rows = Vec::with_capacity(cleaned.len());
    for q in cleaned {
        let (best, products) = catalog.search_best(q, country, currency, locale).await?;
        if let Some((conf, prod)) = best {
            rows.push(CatalogRow {
                query: (*q).to_string(),
                status: "matched".into(),
                confidence: Some(conf.as_str().into()),
                product: Some(prod),
                candidates: Vec::new(),
            });
        } else {
            let candidates: Vec<CatalogProduct> = products.into_iter().take(3).collect();
            rows.push(CatalogRow {
                query: (*q).to_string(),
                status: if candidates.is_empty() {
                    "not_found".into()
                } else {
                    "candidates_only".into()
                },
                confidence: None,
                product: None,
                candidates,
            });
        }
    }

    Ok(CatalogReport {
        country: country.into(),
        currency: currency.into(),
        locale: locale.into(),
        returned: rows.len() as u32,
        truncated,
        rows,
    })
}

pub fn parse_catalog_products(value: &Value) -> Vec<CatalogProduct> {
    let Some(products) = value.get("products").and_then(Value::as_array) else {
        return Vec::new();
    };
    products.iter().filter_map(parse_one_product).collect()
}

fn parse_one_product(prod: &Value) -> Option<CatalogProduct> {
    let id = json_id_string(prod.get("id")?)?;
    let title = prod
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let slug = prod
        .get("slug")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let store_url = prod
        .get("storeLink")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            slug.as_deref()
                .map(|s| format!("https://www.gog.com/en/game/{s}"))
        });
    let product_type = prod
        .get("productType")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let price = prod.get("price");
    let final_currency = price
        .and_then(|p| p.pointer("/finalMoney/currency"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let final_price = price.and_then(|p| {
        let amount = p
            .pointer("/finalMoney/amount")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let (Some(amount), Some(curr)) = (amount, final_currency) {
            Some(format!("{amount} {curr}"))
        } else {
            p.get("final")
                .and_then(Value::as_str)
                .map(clean_nbsp)
                .filter(|s| !s.is_empty())
        }
    });

    let base_price = price.and_then(|p| {
        let amount = p
            .pointer("/baseMoney/amount")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let curr = p
            .pointer("/baseMoney/currency")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(final_currency);
        if let (Some(amount), Some(curr)) = (amount, curr) {
            Some(format!("{amount} {curr}"))
        } else {
            p.get("base")
                .and_then(Value::as_str)
                .map(clean_nbsp)
                .filter(|s| !s.is_empty())
        }
    });

    let discount_percent = price
        .and_then(|p| p.get("discount"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let operating_systems = string_vec(prod.get("operatingSystems"));
    let developers = string_vec(prod.get("developers"));
    let publishers = string_vec(prod.get("publishers"));

    Some(CatalogProduct {
        id,
        title,
        slug,
        store_url,
        product_type,
        final_price,
        base_price,
        discount_percent,
        operating_systems,
        developers,
        publishers,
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

fn clean_nbsp(input: &str) -> String {
    input.replace('\u{00a0}', " ").trim().to_string()
}

fn string_vec(val: Option<&Value>) -> Vec<String> {
    val.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use axum::{Router, extract::Query, routing::get};

    #[test]
    fn parses_gog_catalog_v1_products_and_fallbacks() {
        let sample = serde_json::json!({
            "products": [
                {
                    "id": "1640424747",
                    "title": "The Witcher 3: Wild Hunt — Remastered",
                    "slug": "the_witcher_3_wild_hunt_game_of_the_year_edition",
                    "storeLink": "https://www.gog.com/en/game/the_witcher_3_wild_hunt_game_of_the_year_edition",
                    "productType": "pack",
                    "operatingSystems": ["windows"],
                    "developers": ["CD PROJEKT RED"],
                    "publishers": ["CD PROJEKT RED"],
                    "price": {
                        "final": "12,49\u{00a0}€",
                        "base": "49,99\u{00a0}€",
                        "discount": "-75%",
                        "finalMoney": {"amount": "12.49", "currency": "EUR"},
                        "baseMoney": {"amount": "49.99", "currency": "EUR"}
                    }
                },
                {
                    "id": 1207658787,
                    "title": "Heroes of Might and Magic 3: Complete",
                    "slug": "heroes_of_might_and_magic_3_complete_edition",
                    "productType": "game",
                    "operatingSystems": ["windows", "osx"],
                    "developers": ["New World Computing"],
                    "publishers": ["Ubisoft"],
                    "price": {
                        "final": "4,55\u{00a0}€",
                        "base": "9,09\u{00a0}€",
                        "discount": null
                    }
                }
            ]
        });
        let parsed = parse_catalog_products(&sample);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].id, "1640424747");
        assert_eq!(parsed[0].final_price.as_deref(), Some("12.49 EUR"));
        assert_eq!(parsed[0].base_price.as_deref(), Some("49.99 EUR"));
        assert_eq!(parsed[0].discount_percent.as_deref(), Some("-75%"));
        assert_eq!(parsed[0].product_type.as_deref(), Some("pack"));
        assert_eq!(parsed[0].operating_systems, vec!["windows".to_string()]);

        assert_eq!(parsed[1].id, "1207658787");
        assert_eq!(
            parsed[1].store_url.as_deref(),
            Some("https://www.gog.com/en/game/heroes_of_might_and_magic_3_complete_edition")
        );
        assert_eq!(parsed[1].final_price.as_deref(), Some("4,55 €"));
        assert_eq!(parsed[1].base_price.as_deref(), Some("9,09 €"));
        assert_eq!(parsed[1].discount_percent, None);
    }

    #[tokio::test]
    async fn lookup_catalog_matches_and_caches_against_mock_gog_server() {
        let hits = Arc::new(AtomicUsize::new(0));
        let route_hits = hits.clone();
        let app = Router::new().route(
            "/v1/catalog",
            get(move |Query(params): Query<HashMap<String, String>>| {
                let route_hits = route_hits.clone();
                async move {
                    route_hits.fetch_add(1, Ordering::SeqCst);
                    assert_eq!(params.get("limit").map(String::as_str), Some("10"));
                    assert_eq!(params.get("countryCode").map(String::as_str), Some("AT"));
                    assert_eq!(params.get("currencyCode").map(String::as_str), Some("EUR"));
                    assert_eq!(params.get("locale").map(String::as_str), Some("en-US"));
                    assert_eq!(
                        params.get("productType").map(String::as_str),
                        Some("in:game,pack")
                    );
                    axum::Json(serde_json::json!({
                        "products": [
                            {
                                "id": "1441199941",
                                "title": "The Witcher 3 REDkit",
                                "slug": "the_witcher_3_redkit",
                                "productType": "game",
                                "operatingSystems": ["windows"],
                                "developers": ["CD PROJEKT RED"],
                                "publishers": ["CD PROJEKT RED"],
                                "price": {"finalMoney": {"amount": "0.00", "currency": "EUR"}}
                            },
                            {
                                "id": "1640424747",
                                "title": "The Witcher 3: Wild Hunt — Remastered",
                                "slug": "the_witcher_3_wild_hunt_game_of_the_year_edition",
                                "productType": "pack",
                                "operatingSystems": ["windows"],
                                "developers": ["CD PROJEKT RED"],
                                "publishers": ["CD PROJEKT RED"],
                                "price": {
                                    "discount": null,
                                    "finalMoney": {"amount": "49.99", "currency": "EUR"},
                                    "baseMoney": {"amount": "49.99", "currency": "EUR"}
                                }
                            }
                        ]
                    }))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target/test-artifacts")
            .join(format!("catalog-mock-{}", std::process::id()));
        let _ = tokio::fs::remove_dir_all(&dir).await;
        let client =
            CatalogClient::with_base(DiskCache::new(&dir), format!("http://{addr}")).unwrap();

        let report = lookup_catalog(
            &client,
            &["The Witcher 3".to_string()],
            "AT",
            "EUR",
            "en-US",
        )
        .await
        .unwrap();
        assert_eq!(report.returned, 1);
        assert_eq!(report.rows[0].status, "matched");
        assert_eq!(report.rows[0].confidence.as_deref(), Some("medium"));
        let prod = report.rows[0].product.as_ref().unwrap();
        assert_eq!(prod.id, "1640424747");
        assert_eq!(prod.final_price.as_deref(), Some("49.99 EUR"));

        // Second lookup must hit the 12-hour disk cache with zero extra HTTP requests.
        let _ = lookup_catalog(
            &client,
            &["The Witcher 3".to_string()],
            "AT",
            "EUR",
            "en-US",
        )
        .await
        .unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        let _ = tokio::fs::remove_dir_all(&dir).await;
    }
}
