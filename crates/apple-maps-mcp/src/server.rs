use std::sync::Arc;

use rmcp::{
    ServerHandler,
    handler::server::router::tool::ToolRouter,
    handler::server::wrapper::Parameters,
    model::{Implementation, ServerCapabilities, ServerConfig},
    tool, tool_handler, tool_router,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

use crate::maps_api::{
    AppleMapsClient, DirectionsArgs as AppleDirectionsArgs, EtaArgs as AppleEtaArgs,
    GeocodeArgs as AppleGeocodeArgs, ReverseGeocodeArgs as AppleReverseArgs,
    SearchArgs as AppleSearchArgs,
};
use crate::osm_api::{
    OsmClient, OsmDirectionsArgs, OsmEtaArgs, OsmGeocodeArgs, OsmReverseArgs, OsmSearchArgs,
    parse_lat_lon_to_osrm,
};
use crate::url_scheme::{
    DirectionsMode, open_maps_url, url_for_address, url_for_directions, url_for_pin, url_for_search,
};

#[derive(Clone)]
pub struct AppleMapsServer {
    app: Arc<App>,
    tool_router: ToolRouter<Self>,
}

pub struct App {
    pub apple: Option<AppleMapsClient>,
    pub osm: OsmClient,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SearchPlaceArgs {
    pub query: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ShowAddressArgs {
    pub address: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct DropPinArgs {
    pub latitude: f64,
    pub longitude: f64,
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct OpenDirectionsArgs {
    pub from: String,
    pub to: String,
    /// Directions mode: "driving" (default), "walking", or "transit".
    #[serde(default)]
    pub mode: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct OpenUrlArgs {
    pub url: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct GeocodeToolArgs {
    pub query: String,
    /// ISO 3166-1 alpha-2, comma-separated.
    #[serde(default)]
    pub limit_to_countries: Option<String>,
    #[serde(default)]
    pub lang: Option<String>,
    /// Optional "lat,lon" bias.
    #[serde(default)]
    pub search_location: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReverseGeocodeToolArgs {
    pub latitude: f64,
    pub longitude: f64,
    #[serde(default)]
    pub lang: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SearchToolArgs {
    pub query: String,
    /// Optional "lat,lon" bias.
    #[serde(default)]
    pub search_location: Option<String>,
    /// Optional bounding box ("north,west,south,east" for Apple Maps, or "west,south,east,north" for OSM).
    #[serde(default)]
    pub search_region: Option<String>,
    #[serde(default)]
    pub lang: Option<String>,
    #[serde(default)]
    pub limit_to_countries: Option<String>,
    /// e.g. "Poi,Address".
    #[serde(default)]
    pub result_type_filter: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DirectionsToolArgs {
    /// Address or "lat,lon".
    pub origin: String,
    pub destination: String,
    /// "Automobile", "Walking", or "Transit".
    #[serde(default)]
    pub transport_type: Option<String>,
    #[serde(default)]
    pub departure_date: Option<String>,
    #[serde(default)]
    pub arrival_date: Option<String>,
    #[serde(default)]
    pub requests_alternate_routes: Option<bool>,
    /// e.g. "Tolls,Highways".
    #[serde(default)]
    pub avoid: Option<String>,
    #[serde(default)]
    pub lang: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EtaToolArgs {
    /// Origin as "lat,lon".
    pub origin: String,
    /// Up to 10 destinations, each as "lat,lon".
    pub destinations: Vec<String>,
    /// "Automobile", "Walking", or "Transit".
    #[serde(default)]
    pub transport_type: Option<String>,
    #[serde(default)]
    pub departure_date: Option<String>,
    #[serde(default)]
    pub arrival_date: Option<String>,
}

const INSTRUCTIONS: &str = "MCP server for Apple Maps on macOS. Provides Maps.app URL-scheme launchers and geocoding/search/directions/ETA data tools backed by the Apple Maps Server API when APPLE_MAPS_AUTH_TOKEN is set or free OpenStreetMap/Nominatim + OSRM otherwise.";

#[tool_router(router = tool_router)]
impl AppleMapsServer {
    pub fn new(app: App) -> Self {
        Self {
            app: Arc::new(app),
            tool_router: Self::tool_router(),
        }
    }

    #[tool(
        name = "open_in_maps_search",
        description = "Open Maps.app on this Mac with a search query. Does NOT return results — use 'search' tool for that.",
        annotations(
            title = "Open search in Maps.app",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn open_in_maps_search(
        &self,
        Parameters(args): Parameters<SearchPlaceArgs>,
    ) -> Result<String, String> {
        validate_required(&args.query, "query", 500)?;
        let url = url_for_search(&args.query);
        open_maps_url(&url).await?;
        Ok(format!("Opened: {url}"))
    }

    #[tool(
        name = "open_in_maps_address",
        description = "Open Maps.app centred on a specific address.",
        annotations(
            title = "Open address in Maps.app",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn open_in_maps_address(
        &self,
        Parameters(args): Parameters<ShowAddressArgs>,
    ) -> Result<String, String> {
        validate_required(&args.address, "address", 500)?;
        let url = url_for_address(&args.address);
        open_maps_url(&url).await?;
        Ok(format!("Opened: {url}"))
    }

    #[tool(
        name = "open_in_maps_pin",
        description = "Drop a pin in Maps.app at the given lat/lon, with optional label.",
        annotations(
            title = "Drop pin in Maps.app",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn open_in_maps_pin(
        &self,
        Parameters(args): Parameters<DropPinArgs>,
    ) -> Result<String, String> {
        validate_lat_lon(args.latitude, args.longitude)?;
        validate_opt_max(args.label.as_deref(), "label", 200)?;
        let url = url_for_pin(args.latitude, args.longitude, args.label.as_deref());
        open_maps_url(&url).await?;
        Ok(format!("Opened: {url}"))
    }

    #[tool(
        name = "open_in_maps_directions",
        description = "Open Maps.app showing directions from one place to another.",
        annotations(
            title = "Open directions in Maps.app",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn open_in_maps_directions(
        &self,
        Parameters(args): Parameters<OpenDirectionsArgs>,
    ) -> Result<String, String> {
        validate_required(&args.from, "from", 500)?;
        validate_required(&args.to, "to", 500)?;
        let mode = DirectionsMode::parse(args.mode.as_deref())?;
        let url = url_for_directions(&args.from, &args.to, mode);
        open_maps_url(&url).await?;
        Ok(format!("Opened: {url}"))
    }

    #[tool(
        name = "open_maps_url",
        description = "Open an arbitrary maps:// or https://maps.apple.com/ URL. Other URL schemes are rejected.",
        annotations(
            title = "Open Maps URL",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn open_maps_url_tool(
        &self,
        Parameters(args): Parameters<OpenUrlArgs>,
    ) -> Result<String, String> {
        validate_required(&args.url, "url", 4096)?;
        let opened = open_maps_url(&args.url).await?;
        Ok(format!("Opened: {opened}"))
    }

    #[tool(
        name = "geocode",
        description = "Convert an address or place name to coordinates. Uses Apple Maps Server API if APPLE_MAPS_AUTH_TOKEN is set, otherwise falls back to free OpenStreetMap/Nominatim.",
        annotations(
            title = "Geocode address or place",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn geocode(
        &self,
        Parameters(args): Parameters<GeocodeToolArgs>,
    ) -> Result<String, String> {
        validate_required(&args.query, "query", 500)?;
        validate_opt_max(args.limit_to_countries.as_deref(), "limitToCountries", 200)?;
        validate_opt_max(args.lang.as_deref(), "lang", 20)?;
        if let Some(loc) = args.search_location.as_deref() {
            validate_coord_pair(loc, "searchLocation")?;
        }
        let val = match self.app.apple.as_ref() {
            Some(apple) => {
                apple
                    .geocode(AppleGeocodeArgs {
                        q: &args.query,
                        limit_to_countries: args.limit_to_countries.as_deref(),
                        lang: args.lang.as_deref(),
                        search_location: args.search_location.as_deref(),
                    })
                    .await?
            }
            None => {
                self.app
                    .osm
                    .geocode(OsmGeocodeArgs {
                        q: &args.query,
                        limit_to_countries: args.limit_to_countries.as_deref(),
                        lang: args.lang.as_deref(),
                        limit: None,
                    })
                    .await?
            }
        };
        pretty_json(&val)
    }

    #[tool(
        name = "reverse_geocode",
        description = "Convert coordinates to a postal address. Uses Apple Maps Server API if token set, else OSM/Nominatim.",
        annotations(
            title = "Reverse geocode coordinates",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn reverse_geocode(
        &self,
        Parameters(args): Parameters<ReverseGeocodeToolArgs>,
    ) -> Result<String, String> {
        validate_lat_lon(args.latitude, args.longitude)?;
        validate_opt_max(args.lang.as_deref(), "lang", 20)?;
        let val = match self.app.apple.as_ref() {
            Some(apple) => {
                apple
                    .reverse_geocode(AppleReverseArgs {
                        lat: args.latitude,
                        lon: args.longitude,
                        lang: args.lang.as_deref(),
                    })
                    .await?
            }
            None => {
                self.app
                    .osm
                    .reverse_geocode(OsmReverseArgs {
                        lat: args.latitude,
                        lon: args.longitude,
                        lang: args.lang.as_deref(),
                    })
                    .await?
            }
        };
        pretty_json(&val)
    }

    #[tool(
        name = "search",
        description = "Search for places, addresses, or POIs. Returns structured results (name, address, coords, category). Uses Apple Maps Server API if token set, else OSM/Nominatim.",
        annotations(
            title = "Search places or POIs",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn search(&self, Parameters(args): Parameters<SearchToolArgs>) -> Result<String, String> {
        validate_search_args(&args)?;
        let val = match self.app.apple.as_ref() {
            Some(apple) => {
                apple
                    .search(AppleSearchArgs {
                        q: &args.query,
                        search_location: args.search_location.as_deref(),
                        search_region: args.search_region.as_deref(),
                        lang: args.lang.as_deref(),
                        limit_to_countries: args.limit_to_countries.as_deref(),
                        result_type_filter: args.result_type_filter.as_deref(),
                    })
                    .await?
            }
            None => {
                self.app
                    .osm
                    .search(OsmSearchArgs {
                        q: &args.query,
                        limit_to_countries: args.limit_to_countries.as_deref(),
                        lang: args.lang.as_deref(),
                        limit: None,
                        viewbox: args.search_region.as_deref(),
                        bounded: args.search_region.as_deref().is_some_and(|s| !s.is_empty()),
                    })
                    .await?
            }
        };
        pretty_json(&val)
    }

    #[tool(
        name = "search_autocomplete",
        description = "Typeahead suggestions for a partial query. Apple Maps Server API if token set; otherwise degrades to a top-5 OSM search.",
        annotations(
            title = "Search autocomplete",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn search_autocomplete(
        &self,
        Parameters(args): Parameters<SearchToolArgs>,
    ) -> Result<String, String> {
        validate_search_args(&args)?;
        let val = match self.app.apple.as_ref() {
            Some(apple) => {
                apple
                    .search_autocomplete(AppleSearchArgs {
                        q: &args.query,
                        search_location: args.search_location.as_deref(),
                        search_region: args.search_region.as_deref(),
                        lang: args.lang.as_deref(),
                        limit_to_countries: args.limit_to_countries.as_deref(),
                        result_type_filter: args.result_type_filter.as_deref(),
                    })
                    .await?
            }
            None => {
                let mut res = self
                    .app
                    .osm
                    .search(OsmSearchArgs {
                        q: &args.query,
                        limit_to_countries: args.limit_to_countries.as_deref(),
                        lang: args.lang.as_deref(),
                        limit: Some(5),
                        viewbox: None,
                        bounded: false,
                    })
                    .await?;
                if let Some(obj) = res.as_object_mut() {
                    obj.insert(
                        "note".to_string(),
                        Value::String(
                            "OSM fallback: returning top-5 search results (no native autocomplete)."
                                .to_string(),
                        ),
                    );
                }
                res
            }
        };
        pretty_json(&val)
    }

    #[tool(
        name = "directions",
        description = "Compute a route with steps, distance, and ETA. Apple Maps Server API if token set, else OSRM (driving/walking/cycling).",
        annotations(
            title = "Compute route directions",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn directions(
        &self,
        Parameters(args): Parameters<DirectionsToolArgs>,
    ) -> Result<String, String> {
        validate_required(&args.origin, "origin", 500)?;
        validate_required(&args.destination, "destination", 500)?;
        validate_transport_type(args.transport_type.as_deref())?;
        validate_opt_max(args.avoid.as_deref(), "avoid", 100)?;
        validate_opt_max(args.lang.as_deref(), "lang", 20)?;
        let val = match self.app.apple.as_ref() {
            Some(apple) => {
                apple
                    .directions(AppleDirectionsArgs {
                        origin: &args.origin,
                        destination: &args.destination,
                        transport_type: args.transport_type.as_deref(),
                        departure_date: args.departure_date.as_deref(),
                        arrival_date: args.arrival_date.as_deref(),
                        requests_alternate_routes: args.requests_alternate_routes,
                        avoid: args.avoid.as_deref(),
                        lang: args.lang.as_deref(),
                    })
                    .await?
            }
            None => {
                self.app
                    .osm
                    .directions(OsmDirectionsArgs {
                        origin: &args.origin,
                        destination: &args.destination,
                        transport_type: args.transport_type.as_deref(),
                        alternatives: args.requests_alternate_routes.unwrap_or(false),
                    })
                    .await?
            }
        };
        pretty_json(&val)
    }

    #[tool(
        name = "eta",
        description = "Fast ETA from one origin to up to 10 destinations. Apple Maps Server API if token set, else OSRM table service.",
        annotations(
            title = "Compute ETA matrix",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn eta(&self, Parameters(args): Parameters<EtaToolArgs>) -> Result<String, String> {
        validate_coord_pair(&args.origin, "origin")?;
        if args.destinations.is_empty() || args.destinations.len() > 10 {
            return Err("destinations must contain between 1 and 10 'lat,lon' entries".to_string());
        }
        for (i, dest) in args.destinations.iter().enumerate() {
            validate_coord_pair(dest, &format!("destinations[{i}]"))?;
        }
        validate_transport_type(args.transport_type.as_deref())?;
        let val = match self.app.apple.as_ref() {
            Some(apple) => {
                apple
                    .eta(AppleEtaArgs {
                        origin: &args.origin,
                        destinations: &args.destinations,
                        transport_type: args.transport_type.as_deref(),
                        departure_date: args.departure_date.as_deref(),
                        arrival_date: args.arrival_date.as_deref(),
                    })
                    .await?
            }
            None => {
                self.app
                    .osm
                    .eta(OsmEtaArgs {
                        origin: &args.origin,
                        destinations: &args.destinations,
                        transport_type: args.transport_type.as_deref(),
                    })
                    .await?
            }
        };
        pretty_json(&val)
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for AppleMapsServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                "apple-maps-mcp",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(INSTRUCTIONS.to_string())
    }
}

fn validate_required(val: &str, name: &str, max_len: usize) -> Result<(), String> {
    if val.is_empty() {
        return Err(format!("{name} must not be empty"));
    }
    if val.chars().count() > max_len {
        return Err(format!("{name} must be <= {max_len} chars"));
    }
    Ok(())
}

fn validate_opt_max(val: Option<&str>, name: &str, max_len: usize) -> Result<(), String> {
    if let Some(v) = val
        && v.chars().count() > max_len
    {
        return Err(format!("{name} must be <= {max_len} chars"));
    }
    Ok(())
}

fn validate_lat_lon(lat: f64, lon: f64) -> Result<(), String> {
    if !lat.is_finite() || !(-90.0..=90.0).contains(&lat) {
        return Err("latitude must be between -90 and 90".to_string());
    }
    if !lon.is_finite() || !(-180.0..=180.0).contains(&lon) {
        return Err("longitude must be between -180 and 180".to_string());
    }
    Ok(())
}

fn validate_coord_pair(val: &str, name: &str) -> Result<(), String> {
    if parse_lat_lon_to_osrm(val).is_none() {
        return Err(format!("{name} must be in 'lat,lon' decimal format"));
    }
    Ok(())
}

fn validate_transport_type(val: Option<&str>) -> Result<(), String> {
    match val {
        None | Some("Automobile" | "Walking" | "Transit") => Ok(()),
        Some(other) => Err(format!(
            "invalid transportType '{other}': expected Automobile, Walking, or Transit"
        )),
    }
}

fn validate_search_args(args: &SearchToolArgs) -> Result<(), String> {
    validate_required(&args.query, "query", 500)?;
    if let Some(loc) = args.search_location.as_deref() {
        validate_coord_pair(loc, "searchLocation")?;
    }
    validate_opt_max(args.search_region.as_deref(), "searchRegion", 100)?;
    validate_opt_max(args.lang.as_deref(), "lang", 20)?;
    validate_opt_max(args.limit_to_countries.as_deref(), "limitToCountries", 200)?;
    validate_opt_max(args.result_type_filter.as_deref(), "resultTypeFilter", 200)?;
    Ok(())
}

fn pretty_json(value: &Value) -> Result<String, String> {
    serde_json::to_string_pretty(value).map_err(|err| format!("JSON serialization failed: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registers_all_eleven_apple_maps_tools() {
        let server = AppleMapsServer::new(App {
            apple: None,
            osm: OsmClient::new().unwrap(),
        });
        let names: Vec<String> = server
            .tool_router
            .list_all()
            .into_iter()
            .map(|t| t.name.to_string())
            .collect();
        assert_eq!(
            names,
            vec![
                "directions",
                "eta",
                "geocode",
                "open_in_maps_address",
                "open_in_maps_directions",
                "open_in_maps_pin",
                "open_in_maps_search",
                "open_maps_url",
                "reverse_geocode",
                "search",
                "search_autocomplete",
            ]
        );
    }

    #[tokio::test]
    async fn validates_coordinates_and_eta_limits() {
        let server = AppleMapsServer::new(App {
            apple: None,
            osm: OsmClient::new().unwrap(),
        });
        assert!(
            server
                .reverse_geocode(Parameters(ReverseGeocodeToolArgs {
                    latitude: 95.0,
                    longitude: 16.0,
                    lang: None,
                }))
                .await
                .is_err()
        );
        assert!(
            server
                .eta(Parameters(EtaToolArgs {
                    origin: "not-a-coord".into(),
                    destinations: vec!["48.2,16.3".into()],
                    transport_type: None,
                    departure_date: None,
                    arrival_date: None,
                }))
                .await
                .is_err()
        );
        assert!(
            server
                .eta(Parameters(EtaToolArgs {
                    origin: "48.2,16.3".into(),
                    destinations: vec![],
                    transport_type: None,
                    departure_date: None,
                    arrival_date: None,
                }))
                .await
                .is_err()
        );
    }
}
