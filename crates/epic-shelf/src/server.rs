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

use crate::epic_user::{EpicLibraryReport, EpicOwnsReport, EpicUserClient, LibraryAction};
use crate::promotions::{FreeGamesReport, PromotionsClient};

#[derive(Clone)]
pub struct EpicShelf {
    app: Arc<App>,
    tool_router: ToolRouter<Self>,
}

pub struct App {
    pub promotions: PromotionsClient,
    pub epic_user: EpicUserClient,
    pub default_country: String,
    pub default_locale: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct FreeGamesArgs {
    /// Two-letter ISO country code (for example AT, DE, US). Defaults to server EPIC_COUNTRY.
    #[serde(default)]
    pub country: Option<String>,
    /// Store locale (for example en-US, de-DE). Defaults to server EPIC_LOCALE.
    #[serde(default)]
    pub locale: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct OwnsArgs {
    /// Single game title to check against the signed-in Epic Games library.
    #[serde(default)]
    pub name: Option<String>,
    /// Batch of up to 50 game titles (for example from a Steam wishlist) to check at once.
    #[serde(default)]
    pub names: Option<Vec<String>>,
    /// Optional 2-letter ISO country code for catalog resolution (defaults to EPIC_COUNTRY).
    #[serde(default)]
    pub country: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LibraryToolAction {
    /// Check whether Epic Games OAuth is authenticated and show signed-in displayName.
    Status,
    /// Page through base games in the signed-in Epic Games library.
    List,
    /// Search base games in the signed-in Epic Games library by title.
    Search,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct LibraryArgs {
    pub action: LibraryToolAction,
    /// Search substring or title (required when action is search).
    #[serde(default)]
    pub query: Option<String>,
    /// Zero-based pagination offset for list/search (default 0).
    #[serde(default)]
    pub offset: Option<u32>,
    /// Page size, 1..=200 (default 50).
    #[serde(default)]
    pub limit: Option<u32>,
    /// Optional 2-letter ISO country code for catalog resolution (defaults to EPIC_COUNTRY).
    #[serde(default)]
    pub country: Option<String>,
}

const INSTRUCTIONS: &str = "Read-only Epic Games Store free promotions and owned library MCP. epic_free_games returns current (free_now) and upcoming weekly free giveaway games on the Epic Games Store with zero authentication required. epic_owns checks a single game name or a batch of up to 50 names against the signed-in Epic Games account's base-game library (owned, neither, ambiguous, or batch) using sequel- and DLC-safe matching. epic_library inspects OAuth status or pages/searches the signed-in Epic Games base-game library (DLCs with mainGameItem, Unreal Engine assets, audiences, and consumables are excluded).";

#[tool_router(router = tool_router)]
impl EpicShelf {
    pub fn new(app: App) -> Self {
        Self {
            app: Arc::new(app),
            tool_router: Self::tool_router(),
        }
    }

    fn resolve_country_locale(
        &self,
        country: Option<&str>,
        locale: Option<&str>,
    ) -> (String, String) {
        let c = country
            .map(str::trim)
            .filter(|s| s.len() == 2 && s.chars().all(|ch| ch.is_ascii_alphabetic()))
            .map(str::to_uppercase)
            .unwrap_or_else(|| self.app.default_country.clone());
        let l = locale
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| self.app.default_locale.clone());
        (c, l)
    }

    #[tool(
        name = "epic_free_games",
        description = "Fetch current (free_now) and upcoming free giveaway games on the Epic Games Store (no login required). Returns offer id, namespace, title, status, start_date, end_date, original_price, and store_url.",
        annotations(
            title = "Epic Games Store free giveaways",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn epic_free_games(
        &self,
        Parameters(args): Parameters<FreeGamesArgs>,
    ) -> Result<Json<FreeGamesReport>, String> {
        let (country, locale) =
            self.resolve_country_locale(args.country.as_deref(), args.locale.as_deref());
        self.app
            .promotions
            .free_games(&country, &locale)
            .await
            .map(Json)
    }

    #[tool(
        name = "epic_owns",
        description = "Check whether the signed-in Epic Games account already owns a game (name) or batch of up to 50 titles (names). Returns owned, neither, ambiguous, or batch using sequel- and DLC-safe matching against base games in the Epic library.",
        annotations(
            title = "Epic Games ownership check",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn epic_owns(
        &self,
        Parameters(args): Parameters<OwnsArgs>,
    ) -> Result<Json<EpicOwnsReport>, String> {
        let (country, _) = self.resolve_country_locale(args.country.as_deref(), None);
        self.app
            .epic_user
            .query_owns(args.name.as_deref(), args.names.as_deref(), &country)
            .await
            .map(Json)
    }

    #[tool(
        name = "epic_library",
        description = "Query the signed-in Epic Games account's owned base-game library (status, list, or search) with offset and limit pagination (default 50, max 200). Requires one-time OAuth setup via `epic-shelf auth`.",
        annotations(
            title = "Epic Games owned library",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn epic_library(
        &self,
        Parameters(args): Parameters<LibraryArgs>,
    ) -> Result<Json<EpicLibraryReport>, String> {
        let (country, _) = self.resolve_country_locale(args.country.as_deref(), None);
        let action = match args.action {
            LibraryToolAction::Status => LibraryAction::Status,
            LibraryToolAction::List => LibraryAction::List,
            LibraryToolAction::Search => LibraryAction::Search,
        };
        self.app
            .epic_user
            .query_library(
                action,
                args.query.as_deref(),
                args.offset,
                args.limit,
                &country,
            )
            .await
            .map(Json)
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for EpicShelf {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("epic-shelf", env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::{DiskCache, test_dir};
    use crate::epic_user::{DEFAULT_CLIENT_ID, DEFAULT_CLIENT_SECRET, EpicEndpoints};

    #[test]
    fn registers_epic_tools_in_stable_order() {
        let dir = test_dir("server-tools");
        let promotions =
            PromotionsClient::with_base(DiskCache::new(&dir), "http://127.0.0.1:9".into()).unwrap();
        let epic_user = EpicUserClient::with_endpoints(
            DEFAULT_CLIENT_ID.into(),
            DEFAULT_CLIENT_SECRET.into(),
            dir.join("nonexistent-tokens.json"),
            EpicEndpoints::default(),
            DiskCache::new(&dir),
        )
        .unwrap();
        let shelf = EpicShelf::new(App {
            promotions,
            epic_user,
            default_country: "AT".into(),
            default_locale: "en-US".into(),
        });
        let names: Vec<_> = shelf
            .tool_router
            .list_all()
            .into_iter()
            .map(|tool| tool.name.to_string())
            .collect();
        assert_eq!(
            names,
            vec![
                "epic_free_games".to_string(),
                "epic_library".to_string(),
                "epic_owns".to_string()
            ]
        );
        assert!(shelf.tool_router.list_all().iter().all(|tool| {
            tool.annotations.as_ref().is_some_and(|notes| {
                notes.read_only_hint == Some(true) && notes.destructive_hint == Some(false)
            })
        }));
    }

    #[tokio::test]
    async fn unauthenticated_owns_returns_actionable_error() {
        let dir = test_dir("server-unauth");
        let promotions =
            PromotionsClient::with_base(DiskCache::new(&dir), "http://127.0.0.1:9".into()).unwrap();
        let epic_user = EpicUserClient::with_endpoints(
            DEFAULT_CLIENT_ID.into(),
            DEFAULT_CLIENT_SECRET.into(),
            dir.join("missing-tokens.json"),
            EpicEndpoints::default(),
            DiskCache::new(&dir),
        )
        .unwrap();
        let shelf = EpicShelf::new(App {
            promotions,
            epic_user,
            default_country: "AT".into(),
            default_locale: "en-US".into(),
        });
        let Err(err) = shelf
            .epic_owns(Parameters(OwnsArgs {
                name: Some("Control".into()),
                names: None,
                country: None,
            }))
            .await
        else {
            panic!("expected unauthenticated error");
        };
        assert!(err.contains("epic-shelf auth"));
    }
}
