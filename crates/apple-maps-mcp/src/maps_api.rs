use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use mcp_common::text::truncate;
use reqwest::StatusCode;
use serde::Deserialize;
use serde_json::Value;
use tokio::sync::Mutex;

const DEFAULT_BASE: &str = "https://maps-api.apple.com";

#[derive(Clone)]
struct CachedToken {
    token: String,
    expires_at: Instant,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TokenResponse {
    access_token: String,
    expires_in_seconds: u64,
}

#[derive(Clone)]
pub struct AppleMapsClient {
    http: reqwest::Client,
    base: String,
    auth_token: String,
    cached: Arc<Mutex<Option<CachedToken>>>,
}

impl fmt::Debug for AppleMapsClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppleMapsClient")
            .field("base", &self.base)
            .field("auth_token", &"[redacted]")
            .finish()
    }
}

pub struct GeocodeArgs<'a> {
    pub q: &'a str,
    pub limit_to_countries: Option<&'a str>,
    pub lang: Option<&'a str>,
    pub search_location: Option<&'a str>,
}

pub struct ReverseGeocodeArgs<'a> {
    pub lat: f64,
    pub lon: f64,
    pub lang: Option<&'a str>,
}

pub struct SearchArgs<'a> {
    pub q: &'a str,
    pub search_location: Option<&'a str>,
    pub search_region: Option<&'a str>,
    pub lang: Option<&'a str>,
    pub limit_to_countries: Option<&'a str>,
    pub result_type_filter: Option<&'a str>,
}

pub struct DirectionsArgs<'a> {
    pub origin: &'a str,
    pub destination: &'a str,
    pub transport_type: Option<&'a str>,
    pub departure_date: Option<&'a str>,
    pub arrival_date: Option<&'a str>,
    pub requests_alternate_routes: Option<bool>,
    pub avoid: Option<&'a str>,
    pub lang: Option<&'a str>,
}

pub struct EtaArgs<'a> {
    pub origin: &'a str,
    pub destinations: &'a [String],
    pub transport_type: Option<&'a str>,
    pub departure_date: Option<&'a str>,
    pub arrival_date: Option<&'a str>,
}

impl AppleMapsClient {
    pub fn new(auth_token: String) -> Result<Self, String> {
        Self::with_base(auth_token, DEFAULT_BASE.to_string())
    }

    pub fn with_base(auth_token: String, base: String) -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|err| format!("failed to build HTTP client: {err}"))?;
        Ok(Self {
            http,
            base: base.trim_end_matches('/').to_string(),
            auth_token,
            cached: Arc::new(Mutex::new(None)),
        })
    }

    fn scrub(&self, text: &str, access_token: Option<&str>) -> String {
        let mut out = text.to_string();
        if self.auth_token.len() >= 8 {
            out = out.replace(&self.auth_token, "[redacted]");
        }
        if let Some(tok) = access_token
            && tok.len() >= 8
        {
            out = out.replace(tok, "[redacted]");
        }
        out
    }

    async fn refresh_access_token(&self) -> Result<CachedToken, String> {
        let url = format!("{}/v1/token", self.base);
        let res = self
            .http
            .get(&url)
            .bearer_auth(&self.auth_token)
            .send()
            .await
            .map_err(|err| self.scrub(&format!("Apple Maps token exchange error: {err}"), None))?;
        if !res.status().is_success() {
            let status = res.status();
            let body = res.text().await.unwrap_or_default();
            let msg = format!(
                "Apple Maps token exchange failed: {status} {}",
                truncate(&body, 200)
            );
            return Err(self.scrub(&msg, None));
        }
        let parsed: TokenResponse = res.json().await.map_err(|err| {
            self.scrub(
                &format!("Apple Maps token response parse failed: {err}"),
                None,
            )
        })?;
        let ttl = parsed.expires_in_seconds.saturating_sub(60);
        Ok(CachedToken {
            token: parsed.access_token,
            expires_at: Instant::now() + Duration::from_secs(ttl),
        })
    }

    async fn get_access_token(&self, force_refresh: bool) -> Result<String, String> {
        let mut guard = self.cached.lock().await;
        if !force_refresh
            && let Some(cached) = guard.as_ref()
            && Instant::now() < cached.expires_at
        {
            return Ok(cached.token.clone());
        }
        let fresh = self.refresh_access_token().await?;
        let token = fresh.token.clone();
        *guard = Some(fresh);
        Ok(token)
    }

    async fn api_get(&self, path: &str, params: Vec<(&str, String)>) -> Result<Value, String> {
        let url = format!("{}{}", self.base, path);
        let token = self.get_access_token(false).await?;
        let res = self
            .http
            .get(&url)
            .bearer_auth(&token)
            .query(&params)
            .send()
            .await
            .map_err(|err| {
                self.scrub(
                    &format!("Apple Maps API request failed: {err}"),
                    Some(&token),
                )
            })?;

        if res.status() == StatusCode::UNAUTHORIZED {
            let fresh_token = self.get_access_token(true).await?;
            let retry = self
                .http
                .get(&url)
                .bearer_auth(&fresh_token)
                .query(&params)
                .send()
                .await
                .map_err(|err| {
                    self.scrub(
                        &format!("Apple Maps API retry failed: {err}"),
                        Some(&fresh_token),
                    )
                })?;
            return self.decode_json_response(retry, &fresh_token).await;
        }

        self.decode_json_response(res, &token).await
    }

    async fn decode_json_response(
        &self,
        res: reqwest::Response,
        token: &str,
    ) -> Result<Value, String> {
        if !res.status().is_success() {
            let status = res.status();
            let body = res.text().await.unwrap_or_default();
            let msg = format!("Apple Maps API {status}: {}", truncate(&body, 300));
            return Err(self.scrub(&msg, Some(token)));
        }
        res.json::<Value>().await.map_err(|err| {
            self.scrub(
                &format!("Apple Maps API JSON parse error: {err}"),
                Some(token),
            )
        })
    }

    pub async fn geocode(&self, args: GeocodeArgs<'_>) -> Result<Value, String> {
        let mut params = vec![("q", args.q.to_string())];
        push_opt(&mut params, "limitToCountries", args.limit_to_countries);
        push_opt(&mut params, "lang", args.lang);
        push_opt(&mut params, "searchLocation", args.search_location);
        self.api_get("/v1/geocode", params).await
    }

    pub async fn reverse_geocode(&self, args: ReverseGeocodeArgs<'_>) -> Result<Value, String> {
        let mut params = vec![("loc", format!("{},{}", args.lat, args.lon))];
        push_opt(&mut params, "lang", args.lang);
        self.api_get("/v1/reverseGeocode", params).await
    }

    pub async fn search(&self, args: SearchArgs<'_>) -> Result<Value, String> {
        let mut params = vec![("q", args.q.to_string())];
        push_opt(&mut params, "searchLocation", args.search_location);
        push_opt(&mut params, "searchRegion", args.search_region);
        push_opt(&mut params, "lang", args.lang);
        push_opt(&mut params, "limitToCountries", args.limit_to_countries);
        push_opt(&mut params, "resultTypeFilter", args.result_type_filter);
        self.api_get("/v1/search", params).await
    }

    pub async fn search_autocomplete(&self, args: SearchArgs<'_>) -> Result<Value, String> {
        let mut params = vec![("q", args.q.to_string())];
        push_opt(&mut params, "searchLocation", args.search_location);
        push_opt(&mut params, "searchRegion", args.search_region);
        push_opt(&mut params, "lang", args.lang);
        push_opt(&mut params, "limitToCountries", args.limit_to_countries);
        push_opt(&mut params, "resultTypeFilter", args.result_type_filter);
        self.api_get("/v1/searchAutocomplete", params).await
    }

    pub async fn directions(&self, args: DirectionsArgs<'_>) -> Result<Value, String> {
        let mut params = vec![
            ("origin", args.origin.to_string()),
            ("destination", args.destination.to_string()),
        ];
        push_opt(&mut params, "transportType", args.transport_type);
        push_opt(&mut params, "departureDate", args.departure_date);
        push_opt(&mut params, "arrivalDate", args.arrival_date);
        if let Some(alt) = args.requests_alternate_routes {
            params.push(("requestsAlternateRoutes", alt.to_string()));
        }
        push_opt(&mut params, "avoid", args.avoid);
        push_opt(&mut params, "lang", args.lang);
        self.api_get("/v1/directions", params).await
    }

    pub async fn eta(&self, args: EtaArgs<'_>) -> Result<Value, String> {
        let mut params = vec![
            ("origin", args.origin.to_string()),
            ("destinations", args.destinations.join("|")),
        ];
        push_opt(&mut params, "transportType", args.transport_type);
        push_opt(&mut params, "departureDate", args.departure_date);
        push_opt(&mut params, "arrivalDate", args.arrival_date);
        self.api_get("/v1/etas", params).await
    }
}

fn push_opt<'a>(params: &mut Vec<(&'a str, String)>, key: &'a str, val: Option<&str>) {
    if let Some(v) = val.filter(|s| !s.is_empty()) {
        params.push((key, v.to_string()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::get;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test]
    async fn caches_token_and_retries_once_on_401() {
        let token_calls = Arc::new(AtomicUsize::new(0));
        let geocode_calls = Arc::new(AtomicUsize::new(0));

        let tc = token_calls.clone();
        let gc = geocode_calls.clone();

        let app = Router::new()
            .route(
                "/v1/token",
                get(move |headers: HeaderMap| {
                    let tc = tc.clone();
                    async move {
                        let auth = headers
                            .get("authorization")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("");
                        assert_eq!(auth, "Bearer test-auth-jwt-123456");
                        let n = tc.fetch_add(1, Ordering::SeqCst) + 1;
                        axum::Json(serde_json::json!({
                            "accessToken": format!("access-tok-{n}-abcdef"),
                            "expiresInSeconds": 1800
                        }))
                    }
                }),
            )
            .route(
                "/v1/geocode",
                get(move |headers: HeaderMap| {
                    let gc = gc.clone();
                    async move {
                        let n = gc.fetch_add(1, Ordering::SeqCst) + 1;
                        let auth = headers
                            .get("authorization")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("");
                        if n == 2 {
                            return (StatusCode::UNAUTHORIZED, axum::Json(serde_json::json!({})));
                        }
                        (
                            StatusCode::OK,
                            axum::Json(serde_json::json!({ "seenAuth": auth })),
                        )
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let client = AppleMapsClient::with_base(
            "test-auth-jwt-123456".to_string(),
            format!("http://{addr}"),
        )
        .unwrap();

        // First call exchanges token.
        let r1 = client
            .geocode(GeocodeArgs {
                q: "Vienna",
                limit_to_countries: None,
                lang: None,
                search_location: None,
            })
            .await
            .unwrap();
        assert_eq!(r1["seenAuth"], "Bearer access-tok-1-abcdef");
        assert_eq!(token_calls.load(Ordering::SeqCst), 1);

        // Second call hits 401 once, refreshes token, and succeeds on retry.
        let r2 = client
            .geocode(GeocodeArgs {
                q: "Salzburg",
                limit_to_countries: None,
                lang: None,
                search_location: None,
            })
            .await
            .unwrap();
        assert_eq!(r2["seenAuth"], "Bearer access-tok-2-abcdef");
        assert_eq!(token_calls.load(Ordering::SeqCst), 2);
    }
}
