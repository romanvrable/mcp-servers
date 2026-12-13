use std::sync::Arc;

use rmcp::{
    Json, ServerHandler,
    handler::server::router::tool::ToolRouter,
    handler::server::wrapper::Parameters,
    model::{Implementation, ServerCapabilities, ServerConfig},
    tool, tool_handler, tool_router,
};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::catalog::{CatalogClient, CatalogReport, lookup_catalog};
use crate::config::{resolve_country, resolve_currency, resolve_locale};
use crate::gog_user::{GogLibraryReport, GogUserClient, LibraryAction, OwnsReport};

#[derive(Clone)]
pub struct GogShelf {
    app: Arc<App>,
    tool_router: ToolRouter<Self>,
}

pub struct App {
    pub catalog: CatalogClient,
    pub gog_user: GogUserClient,
    pub default_country: String,
    pub default_currency: String,
    pub default_locale: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CatalogArgs {
    /// Single game title to search on the GOG Store.
    #[serde(default)]
    pub query: Option<String>,
    /// Batch of up to 25 game titles to search on the GOG Store.
    #[serde(default)]
    pub titles: Option<Vec<String>>,
    /// Two-letter uppercase ISO country code (for example AT, DE, US). Defaults to server GOG_COUNTRY.
    #[serde(default)]
    pub country: Option<String>,
    /// Three-letter uppercase currency code (for example EUR, USD). Defaults to server GOG_CURRENCY.
    #[serde(default)]
    pub currency: Option<String>,
    /// Store locale (for example en-US, de-DE). Defaults to server GOG_LOCALE.
    #[serde(default)]
    pub locale: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct OwnsArgs {
    /// Exact GOG product ID (for example "1207658924"), if known.
    #[serde(default)]
    pub product_id: Option<String>,
    /// Single game name to check against owned GOG games and wishlist.
    #[serde(default)]
    pub name: Option<String>,
    /// Batch of up to 50 game names to check at once.
    #[serde(default)]
    pub names: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LibraryToolAction {
    /// Check whether GOG Galaxy OAuth is authenticated and show signed-in user_id.
    Status,
    /// Page through owned GOG games.
    Owned,
    /// Page through GOG wishlist items (resolved with titles).
    Wishlist,
    /// Search owned GOG games and wishlist items by title or product ID.
    Search,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct LibraryArgs {
    pub action: LibraryToolAction,
    /// Search substring or title (required when action is search).
    #[serde(default)]
    pub query: Option<String>,
    /// Zero-based pagination offset for owned/wishlist/search (default 0).
    #[serde(default)]
    pub offset: Option<u32>,
    /// Page size, 1..=200 (default 50).
    #[serde(default)]
    pub limit: Option<u32>,
}

const INSTRUCTIONS: &str = "Read-only GOG.com MCP server for public store catalog lookups, signed-in GOG library ownership checks, and wishlist queries. gog_catalog searches catalog.gog.com/v1/catalog with zero authentication required. gog_owns checks one title, a product_id, or a batch of up to 50 titles against the signed-in GOG account's owned games and wishlist. gog_library lists or searches owned games and wishlist items or reports OAuth status. Cannot purchase, install, launch, or modify the library or wishlist.";

#[tool_router(router = tool_router)]
impl GogShelf {
    pub fn new(app: App) -> Self {
        Self {
            app: Arc::new(app),
            tool_router: Self::tool_router(),
        }
    }

    fn resolve_store_params(
        &self,
        country: Option<&str>,
        currency: Option<&str>,
        locale: Option<&str>,
    ) -> (String, String, String) {
        (
            resolve_country(country, &self.app.default_country),
            resolve_currency(currency, &self.app.default_currency),
            resolve_locale(locale, &self.app.default_locale),
        )
    }

    #[tool(
        name = "gog_catalog",
        description = "Search the public GOG.com store catalog for a single query or batch of up to 25 titles (no login required). Returns product ID, official title, slug, store_url, product_type, final_price, base_price, discount_percent, operating_systems, developers, and publishers.",
        annotations(
            title = "GOG Store catalog lookup",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn gog_catalog(
        &self,
        Parameters(args): Parameters<CatalogArgs>,
    ) -> Result<Json<CatalogReport>, String> {
        let (country, currency, locale) = self.resolve_store_params(
            args.country.as_deref(),
            args.currency.as_deref(),
            args.locale.as_deref(),
        );
        let mut list = args.titles.unwrap_or_default();
        if let Some(q) = args.query {
            list.insert(0, q);
        }
        lookup_catalog(&self.app.catalog, &list, &country, &currency, &locale)
            .await
            .map(Json)
    }

    #[tool(
        name = "gog_owns",
        description = "Check whether the signed-in GOG account owns or wishlists a game (product_id, single name, or batch of up to 50 names). Returns owned, wishlisted, neither, ambiguous, or batch. Requires one-time OAuth setup via `gog-shelf auth`.",
        annotations(
            title = "GOG ownership & wishlist check",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn gog_owns(
        &self,
        Parameters(args): Parameters<OwnsArgs>,
    ) -> Result<Json<OwnsReport>, String> {
        self.app
            .gog_user
            .check_owns_tool(
                args.product_id.as_deref(),
                args.name.as_deref(),
                args.names.as_deref(),
            )
            .await
            .map(Json)
    }

    #[tool(
        name = "gog_library",
        description = "Query the signed-in GOG account's owned games and wishlist (status, owned, wishlist, or search) with offset and limit pagination (default 50, max 200).",
        annotations(
            title = "GOG owned library & wishlist",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn gog_library(
        &self,
        Parameters(args): Parameters<LibraryArgs>,
    ) -> Result<Json<GogLibraryReport>, String> {
        let action = match args.action {
            LibraryToolAction::Status => LibraryAction::Status,
            LibraryToolAction::Owned => LibraryAction::Owned,
            LibraryToolAction::Wishlist => LibraryAction::Wishlist,
            LibraryToolAction::Search => LibraryAction::Search,
        };
        self.app
            .gog_user
            .query_library(action, args.query.as_deref(), args.offset, args.limit)
            .await
            .map(Json)
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for GogShelf {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("gog-shelf", env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    use crate::cache::DiskCache;
    use crate::gog_user::{
        DEFAULT_CLIENT_ID, DEFAULT_CLIENT_SECRET, DEFAULT_REDIRECT_URI, GogEndpoints,
    };

    fn build_test_shelf(dir: &PathBuf) -> GogShelf {
        let catalog =
            CatalogClient::with_base(DiskCache::new(dir), "http://127.0.0.1:9".into()).unwrap();
        let gog_user = GogUserClient::with_endpoints(
            DEFAULT_CLIENT_ID.into(),
            DEFAULT_CLIENT_SECRET.into(),
            DEFAULT_REDIRECT_URI.into(),
            dir.join("nonexistent-tokens.json"),
            GogEndpoints::default(),
            DiskCache::new(dir),
        )
        .unwrap();
        GogShelf::new(App {
            catalog,
            gog_user,
            default_country: "AT".into(),
            default_currency: "EUR".into(),
            default_locale: "en-US".into(),
        })
    }

    #[test]
    fn registers_gog_tools_in_stable_order_with_readonly_annotations() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/test-artifacts/tools");
        let shelf = build_test_shelf(&dir);
        let tools = shelf.tool_router.list_all();
        let names: Vec<_> = tools.iter().map(|tool| tool.name.to_string()).collect();
        assert_eq!(
            names,
            vec![
                "gog_catalog".to_string(),
                "gog_library".to_string(),
                "gog_owns".to_string(),
            ]
        );
        assert!(tools.iter().all(|tool| {
            tool.annotations.as_ref().is_some_and(|notes| {
                notes.read_only_hint == Some(true) && notes.destructive_hint == Some(false)
            })
        }));
    }

    #[tokio::test]
    async fn unauthenticated_owns_and_status_return_clean_setup_instructions() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/test-artifacts/unauth");
        let shelf = build_test_shelf(&dir);

        let Err(err) = shelf
            .gog_owns(Parameters(OwnsArgs {
                product_id: None,
                name: Some("The Witcher 3".into()),
                names: None,
            }))
            .await
        else {
            panic!("expected setup error when unauthenticated");
        };
        assert!(err.contains("gog-shelf auth --print-url"), "{err}");

        let Json(status) = shelf
            .gog_library(Parameters(LibraryArgs {
                action: LibraryToolAction::Status,
                query: None,
                offset: None,
                limit: None,
            }))
            .await
            .unwrap();
        assert!(!status.authenticated);
        assert!(status.note.contains("gog-shelf auth --print-url"));
    }
}
