use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use mcp_common::text::truncate;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Mutex;

const DEFAULT_NOMINATIM: &str = "https://nominatim.openstreetmap.org";
const DEFAULT_OSRM: &str = "https://router.project-osrm.org";
const USER_AGENT: &str = concat!(
    "apple-maps-mcp/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/romanvrable/mcp-servers)"
);

const TRANSIT_NOTE: &str = "Note: OSM/OSRM has no transit routing — used driving instead. Set APPLE_MAPS_AUTH_TOKEN for real transit.";

#[derive(Clone)]
pub struct OsmClient {
    http: reqwest::Client,
    nominatim_base: String,
    osrm_base: String,
    min_interval: Duration,
    last_nominatim: Arc<Mutex<Option<Instant>>>,
}

#[derive(Deserialize)]
struct NominatimResult {
    lat: String,
    lon: String,
    display_name: String,
    #[serde(default)]
    r#type: Option<String>,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    importance: Option<f64>,
    #[serde(default)]
    address: Option<HashMap<String, String>>,
    #[serde(default)]
    boundingbox: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct OsrmRouteResponse {
    routes: Vec<OsrmRoute>,
}

#[derive(Deserialize)]
struct OsrmRoute {
    distance: f64,
    duration: f64,
    geometry: Value,
    legs: Vec<Value>,
}

#[derive(Deserialize)]
struct OsrmTableResponse {
    durations: Vec<Vec<Option<f64>>>,
    #[serde(default)]
    distances: Option<Vec<Vec<Option<f64>>>>,
}

pub struct OsmGeocodeArgs<'a> {
    pub q: &'a str,
    pub limit_to_countries: Option<&'a str>,
    pub lang: Option<&'a str>,
    pub limit: Option<u32>,
}

pub struct OsmReverseArgs<'a> {
    pub lat: f64,
    pub lon: f64,
    pub lang: Option<&'a str>,
}

pub struct OsmSearchArgs<'a> {
    pub q: &'a str,
    pub limit_to_countries: Option<&'a str>,
    pub lang: Option<&'a str>,
    pub limit: Option<u32>,
    pub viewbox: Option<&'a str>,
    pub bounded: bool,
}

pub struct OsmDirectionsArgs<'a> {
    pub origin: &'a str,
    pub destination: &'a str,
    pub transport_type: Option<&'a str>,
    pub alternatives: bool,
}

pub struct OsmEtaArgs<'a> {
    pub origin: &'a str,
    pub destinations: &'a [String],
    pub transport_type: Option<&'a str>,
}

impl OsmClient {
    pub fn new() -> Result<Self, String> {
        Self::with_bases(
            DEFAULT_NOMINATIM.to_string(),
            DEFAULT_OSRM.to_string(),
            Duration::from_millis(1100),
        )
    }

    pub fn with_bases(
        nominatim_base: String,
        osrm_base: String,
        min_interval: Duration,
    ) -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|err| format!("failed to build HTTP client: {err}"))?;
        Ok(Self {
            http,
            nominatim_base: nominatim_base.trim_end_matches('/').to_string(),
            osrm_base: osrm_base.trim_end_matches('/').to_string(),
            min_interval,
            last_nominatim: Arc::new(Mutex::new(None)),
        })
    }

    async fn rate_limit_nominatim(&self) {
        if self.min_interval.is_zero() {
            return;
        }
        let mut last = self.last_nominatim.lock().await;
        if let Some(prev) = *last {
            let elapsed = prev.elapsed();
            if elapsed < self.min_interval {
                tokio::time::sleep(self.min_interval - elapsed).await;
            }
        }
        *last = Some(Instant::now());
    }

    async fn nominatim<T>(&self, path: &str, mut params: Vec<(&str, String)>) -> Result<T, String>
    where
        T: for<'de> Deserialize<'de>,
    {
        self.rate_limit_nominatim().await;
        params.push(("format", "jsonv2".to_string()));
        params.push(("addressdetails", "1".to_string()));
        let url = format!("{}{}", self.nominatim_base, path);
        let res = self
            .http
            .get(&url)
            .header("Accept", "application/json")
            .query(&params)
            .send()
            .await
            .map_err(|err| format!("Nominatim request failed: {err}"))?;
        if !res.status().is_success() {
            let status = res.status();
            let body = res.text().await.unwrap_or_default();
            return Err(format!("Nominatim {status}: {}", truncate(&body, 300)));
        }
        res.json::<T>()
            .await
            .map_err(|err| format!("Nominatim JSON parse failed: {err}"))
    }

    pub async fn geocode(&self, args: OsmGeocodeArgs<'_>) -> Result<Value, String> {
        let mut params = vec![
            ("q", args.q.to_string()),
            ("limit", args.limit.unwrap_or(5).to_string()),
        ];
        if let Some(cc) = args.limit_to_countries.filter(|s| !s.is_empty()) {
            params.push(("countrycodes", cc.to_lowercase()));
        }
        if let Some(lang) = args.lang.filter(|s| !s.is_empty()) {
            params.push(("accept-language", lang.to_string()));
        }
        let rs: Vec<NominatimResult> = self.nominatim("/search", params).await?;
        Ok(json!({
            "source": "OpenStreetMap/Nominatim",
            "results": shape_results(&rs),
        }))
    }

    pub async fn reverse_geocode(&self, args: OsmReverseArgs<'_>) -> Result<Value, String> {
        let mut params = vec![("lat", args.lat.to_string()), ("lon", args.lon.to_string())];
        if let Some(lang) = args.lang.filter(|s| !s.is_empty()) {
            params.push(("accept-language", lang.to_string()));
        }
        let r: NominatimResult = self.nominatim("/reverse", params).await?;
        Ok(json!({
            "source": "OpenStreetMap/Nominatim",
            "result": shape_result(&r),
        }))
    }

    pub async fn search(&self, args: OsmSearchArgs<'_>) -> Result<Value, String> {
        let mut params = vec![
            ("q", args.q.to_string()),
            ("limit", args.limit.unwrap_or(10).to_string()),
        ];
        if let Some(cc) = args.limit_to_countries.filter(|s| !s.is_empty()) {
            params.push(("countrycodes", cc.to_lowercase()));
        }
        if let Some(lang) = args.lang.filter(|s| !s.is_empty()) {
            params.push(("accept-language", lang.to_string()));
        }
        if let Some(vb) = args.viewbox.filter(|s| !s.is_empty()) {
            params.push(("viewbox", vb.to_string()));
            if args.bounded {
                params.push(("bounded", "1".to_string()));
            }
        }
        let rs: Vec<NominatimResult> = self.nominatim("/search", params).await?;
        Ok(json!({
            "source": "OpenStreetMap/Nominatim",
            "results": shape_results(&rs),
        }))
    }

    async fn to_osrm_coord(&self, input: &str) -> Result<String, String> {
        if let Some(parsed) = parse_lat_lon_to_osrm(input) {
            return Ok(parsed);
        }
        let g = self
            .geocode(OsmGeocodeArgs {
                q: input,
                limit_to_countries: None,
                lang: None,
                limit: Some(1),
            })
            .await?;
        let first = g["results"]
            .as_array()
            .and_then(|arr| arr.first())
            .ok_or_else(|| format!("Could not geocode: {input}"))?;
        let lat = first["latitude"]
            .as_f64()
            .ok_or_else(|| format!("Missing latitude for geocoded location: {input}"))?;
        let lon = first["longitude"]
            .as_f64()
            .ok_or_else(|| format!("Missing longitude for geocoded location: {input}"))?;
        Ok(format!("{lon},{lat}"))
    }

    pub async fn directions(&self, args: OsmDirectionsArgs<'_>) -> Result<Value, String> {
        let profile = profile_from_transport(args.transport_type);
        let note = transit_note(args.transport_type);
        let from = self.to_osrm_coord(args.origin).await?;
        let to = self.to_osrm_coord(args.destination).await?;
        let url = format!("{}/route/v1/{profile}/{from};{to}", self.osrm_base);
        let res = self
            .http
            .get(&url)
            .query(&[
                ("overview", "simplified"),
                ("geometries", "geojson"),
                ("steps", "true"),
                (
                    "alternatives",
                    if args.alternatives { "true" } else { "false" },
                ),
            ])
            .send()
            .await
            .map_err(|err| format!("OSRM request failed: {err}"))?;
        if !res.status().is_success() {
            let status = res.status();
            let body = res.text().await.unwrap_or_default();
            return Err(format!("OSRM {status}: {}", truncate(&body, 300)));
        }
        let parsed: OsrmRouteResponse = res
            .json()
            .await
            .map_err(|err| format!("OSRM JSON parse failed: {err}"))?;
        let routes: Vec<Value> = parsed
            .routes
            .into_iter()
            .map(|r| {
                json!({
                    "distanceMeters": r.distance,
                    "durationSeconds": r.duration,
                    "durationHuman": human_duration(r.duration),
                    "geometry": r.geometry,
                    "legs": r.legs,
                })
            })
            .collect();
        let mut obj = serde_json::Map::new();
        obj.insert("source".into(), json!("OSRM"));
        obj.insert("profile".into(), json!(profile));
        if let Some(n) = note {
            obj.insert("note".into(), json!(n));
        }
        obj.insert("routes".into(), Value::Array(routes));
        Ok(Value::Object(obj))
    }

    pub async fn eta(&self, args: OsmEtaArgs<'_>) -> Result<Value, String> {
        let profile = profile_from_transport(args.transport_type);
        let note = transit_note(args.transport_type);
        let from = self.to_osrm_coord(args.origin).await?;
        let mut coords = Vec::with_capacity(args.destinations.len() + 1);
        coords.push(from);
        for dest in args.destinations {
            coords.push(self.to_osrm_coord(dest).await?);
        }
        let joined = coords.join(";");
        let url = format!("{}/table/v1/{profile}/{joined}", self.osrm_base);
        let res = self
            .http
            .get(&url)
            .query(&[("sources", "0"), ("annotations", "duration,distance")])
            .send()
            .await
            .map_err(|err| format!("OSRM table request failed: {err}"))?;
        if !res.status().is_success() {
            let status = res.status();
            let body = res.text().await.unwrap_or_default();
            return Err(format!("OSRM {status}: {}", truncate(&body, 300)));
        }
        let parsed: OsrmTableResponse = res
            .json()
            .await
            .map_err(|err| format!("OSRM table JSON parse failed: {err}"))?;
        let durations_row = parsed
            .durations
            .first()
            .ok_or_else(|| "OSRM table response missing durations".to_string())?;
        let durations = durations_row.get(1..).unwrap_or(&[]);
        let distances = parsed
            .distances
            .as_ref()
            .and_then(|d| d.first())
            .and_then(|row| row.get(1..));

        let etas: Vec<Value> = args
            .destinations
            .iter()
            .enumerate()
            .map(|(i, dest)| {
                let dur = durations.get(i).copied().flatten();
                let dist = distances.and_then(|d| d.get(i).copied().flatten());
                json!({
                    "destination": dest,
                    "durationSeconds": dur,
                    "durationHuman": dur.map(human_duration),
                    "distanceMeters": dist,
                })
            })
            .collect();

        let mut obj = serde_json::Map::new();
        obj.insert("source".into(), json!("OSRM"));
        obj.insert("profile".into(), json!(profile));
        if let Some(n) = note {
            obj.insert("note".into(), json!(n));
        }
        obj.insert("etas".into(), Value::Array(etas));
        Ok(Value::Object(obj))
    }
}

fn shape_result(r: &NominatimResult) -> Value {
    let lat: Option<f64> = r.lat.parse().ok();
    let lon: Option<f64> = r.lon.parse().ok();
    let bbox: Option<Vec<f64>> = r
        .boundingbox
        .as_ref()
        .map(|b| b.iter().filter_map(|s| s.parse::<f64>().ok()).collect());
    json!({
        "name": r.display_name,
        "latitude": lat,
        "longitude": lon,
        "category": r.category,
        "type": r.r#type,
        "importance": r.importance,
        "address": r.address,
        "boundingBox": bbox,
    })
}

fn shape_results(rs: &[NominatimResult]) -> Vec<Value> {
    rs.iter().map(shape_result).collect()
}

pub fn profile_from_transport(t: Option<&str>) -> &'static str {
    match t {
        Some("Walking" | "walking") => "walking",
        Some("Cycling" | "cycling") => "cycling",
        // OSRM has no transit profile — map to driving and surface transit_note.
        _ => "driving",
    }
}

pub fn transit_note(t: Option<&str>) -> Option<&'static str> {
    match t {
        Some("Transit" | "transit") => Some(TRANSIT_NOTE),
        _ => None,
    }
}

/// Parse a `"lat,lon"` coordinate pair into OSRM's `"lon,lat"` form,
/// returning `None` if the string is not a numeric coordinate pair.
pub fn parse_lat_lon_to_osrm(s: &str) -> Option<String> {
    let (lat_raw, lon_raw) = s.split_once(',')?;
    let lat_s = lat_raw.trim();
    let lon_s = lon_raw.trim();
    if !is_plain_decimal(lat_s) || !is_plain_decimal(lon_s) {
        return None;
    }
    let _lat: f64 = lat_s.parse().ok()?;
    let _lon: f64 = lon_s.parse().ok()?;
    Some(format!("{lon_s},{lat_s}"))
}

pub fn is_plain_decimal(s: &str) -> bool {
    let body = s.strip_prefix('-').unwrap_or(s);
    if body.is_empty() {
        return false;
    }
    let mut parts = body.split('.');
    let int_part = parts.next().unwrap_or("");
    if int_part.is_empty() || !int_part.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    match (parts.next(), parts.next()) {
        (None, _) => true,
        (Some(frac), None) => !frac.is_empty() && frac.bytes().all(|b| b.is_ascii_digit()),
        _ => false,
    }
}

pub fn human_duration(seconds: f64) -> String {
    let s = seconds.round().max(0.0) as u64;
    let h = s / 3600;
    let m = (s % 3600) / 60;
    if h > 0 {
        format!("{h}h {m}m")
    } else {
        format!("{m}m")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::routing::get;

    #[test]
    fn profile_from_transport_maps_variants() {
        assert_eq!(profile_from_transport(Some("Walking")), "walking");
        assert_eq!(profile_from_transport(Some("walking")), "walking");
        assert_eq!(profile_from_transport(Some("Cycling")), "cycling");
        assert_eq!(profile_from_transport(Some("cycling")), "cycling");
        assert_eq!(profile_from_transport(None), "driving");
        assert_eq!(profile_from_transport(Some("Automobile")), "driving");
        assert_eq!(profile_from_transport(Some("driving")), "driving");
        assert_eq!(profile_from_transport(Some("Transit")), "driving");
        assert_eq!(profile_from_transport(Some("transit")), "driving");
    }

    #[test]
    fn transit_note_only_for_transit_and_mentions_env_var() {
        let note = transit_note(Some("Transit")).expect("transit note");
        assert!(note.contains("APPLE_MAPS_AUTH_TOKEN"));
        assert!(transit_note(Some("transit")).is_some());
        assert!(transit_note(Some("Walking")).is_none());
        assert!(transit_note(None).is_none());
    }

    #[test]
    fn parse_lat_lon_to_osrm_flips_and_validates() {
        assert_eq!(
            parse_lat_lon_to_osrm("48.2082,16.3738").as_deref(),
            Some("16.3738,48.2082")
        );
        assert_eq!(
            parse_lat_lon_to_osrm("  48.2082 , 16.3738  ").as_deref(),
            Some("16.3738,48.2082")
        );
        assert_eq!(
            parse_lat_lon_to_osrm("-33.8688,151.2093").as_deref(),
            Some("151.2093,-33.8688")
        );
        assert_eq!(parse_lat_lon_to_osrm("Stephansdom, Wien"), None);
        assert_eq!(parse_lat_lon_to_osrm(""), None);
        assert_eq!(parse_lat_lon_to_osrm("48.2082"), None);
    }

    #[test]
    fn human_duration_formats_minutes_and_hours() {
        assert_eq!(human_duration(0.0), "0m");
        assert_eq!(human_duration(59.0), "0m");
        assert_eq!(human_duration(60.0), "1m");
        assert_eq!(human_duration(1525.0), "25m");
        assert_eq!(human_duration(3600.0), "1h 0m");
        assert_eq!(human_duration(3660.0), "1h 1m");
        assert_eq!(human_duration(11820.0), "3h 17m");
    }

    #[tokio::test]
    async fn osm_geocode_directions_and_eta_against_mock_http() {
        let app = Router::new()
            .route(
                "/search",
                get(|| async {
                    axum::Json(json!([{
                        "lat": "48.2082",
                        "lon": "16.3738",
                        "display_name": "Stephansplatz, Vienna, Austria",
                        "category": "place",
                        "type": "square",
                        "importance": 0.85,
                        "boundingbox": ["48.20", "48.21", "16.37", "16.38"]
                    }]))
                }),
            )
            .route(
                "/route/v1/driving/{coords}",
                get(|| async {
                    axum::Json(json!({
                        "routes": [{
                            "distance": 12500.0,
                            "duration": 900.0,
                            "geometry": {"type": "LineString", "coordinates": []},
                            "legs": []
                        }]
                    }))
                }),
            )
            .route(
                "/table/v1/driving/{coords}",
                get(|| async {
                    axum::Json(json!({
                        "durations": [[0.0, 900.0, 3660.0]],
                        "distances": [[0.0, 12500.0, 50000.0]]
                    }))
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let base = format!("http://{addr}");
        let client = OsmClient::with_bases(base.clone(), base, Duration::ZERO).unwrap();

        let geo = client
            .geocode(OsmGeocodeArgs {
                q: "Stephansplatz",
                limit_to_countries: Some("AT"),
                lang: Some("en"),
                limit: Some(5),
            })
            .await
            .unwrap();
        assert_eq!(geo["source"], "OpenStreetMap/Nominatim");
        assert_eq!(geo["results"][0]["latitude"], 48.2082);

        let dir = client
            .directions(OsmDirectionsArgs {
                origin: "48.2082,16.3738",
                destination: "Stephansplatz",
                transport_type: Some("Transit"),
                alternatives: false,
            })
            .await
            .unwrap();
        assert_eq!(dir["source"], "OSRM");
        assert_eq!(dir["profile"], "driving");
        assert!(
            dir["note"]
                .as_str()
                .unwrap()
                .contains("APPLE_MAPS_AUTH_TOKEN")
        );
        assert_eq!(dir["routes"][0]["durationHuman"], "15m");

        let dests = vec!["48.21,16.38".to_string(), "48.30,16.50".to_string()];
        let eta = client
            .eta(OsmEtaArgs {
                origin: "48.2082,16.3738",
                destinations: &dests,
                transport_type: Some("Automobile"),
            })
            .await
            .unwrap();
        assert_eq!(eta["etas"][0]["durationHuman"], "15m");
        assert_eq!(eta["etas"][1]["durationHuman"], "1h 1m");
    }
}
