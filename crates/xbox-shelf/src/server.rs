use std::path::PathBuf;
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

use crate::catalog::CatalogClient;
use crate::dataset::Dataset;
use crate::gamepass::GamePassClient;
use crate::matcher::{CatalogReport, D2dReport, evaluate_d2d, lookup_catalog};
use crate::xbl::{LibraryAction, XblClient, XboxLibraryReport};

#[derive(Clone)]
pub struct XboxShelf {
    app: Arc<App>,
    tool_router: ToolRouter<Self>,
}

pub struct App {
    pub catalog: CatalogClient,
    pub game_pass: GamePassClient,
    pub xbl: XblClient,
    pub dataset_path: Option<PathBuf>,
    pub default_market: String,
    pub default_languages: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CatalogArgs {
    /// Exact 12-character Microsoft Store ProductId / BigId (for example 9P69RDT766Q6), if known.
    #[serde(default)]
    pub product_id: Option<String>,
    /// Single game title to look up on the Xbox Store.
    #[serde(default)]
    pub query: Option<String>,
    /// Batch of up to 25 game titles to look up on the Xbox Store.
    #[serde(default)]
    pub titles: Option<Vec<String>>,
    /// Two-letter ISO country/store market (for example AT, DE, US). Defaults to server XBOX_MARKET.
    #[serde(default)]
    pub market: Option<String>,
    /// Store locale (for example en-US, de-AT). Defaults to server XBOX_LANGUAGES.
    #[serde(default)]
    pub languages: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct D2dArgs {
    /// Single game title to evaluate for Xbox Disc-to-Digital.
    #[serde(default)]
    pub title: Option<String>,
    /// Batch of up to 50 game titles (for example from a Steam wishlist) to evaluate at once.
    #[serde(default)]
    pub titles: Option<Vec<String>>,
    /// Also query the live Xbox Store catalog (up to 25 titles) for Xbox Play Anywhere (XPA) and console generation compatibility. Defaults to true.
    #[serde(default = "default_true")]
    pub enrich_store: bool,
    /// Two-letter ISO country/store market (for example AT, DE, US).
    #[serde(default)]
    pub market: Option<String>,
    /// Store locale (for example en-US, de-AT).
    #[serde(default)]
    pub languages: Option<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LibraryToolAction {
    /// Check whether Xbox Live OAuth is authenticated and show signed-in Gamertag.
    Status,
    /// Check whether one title or up to 50 titles appear in this Xbox account's played history.
    Check,
    /// List most recently played Xbox / PC Xbox App titles.
    Recent,
    /// Page through all played Xbox / PC Xbox App titles.
    List,
    /// Search played Xbox / PC Xbox App titles by name.
    Search,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct LibraryArgs {
    pub action: LibraryToolAction,
    /// Search substring (required for search) or single game name (for check).
    #[serde(default)]
    pub query: Option<String>,
    /// Single game title to check when action is check.
    #[serde(default)]
    pub title: Option<String>,
    /// Batch of up to 50 game titles to check when action is check.
    #[serde(default)]
    pub titles: Option<Vec<String>>,
    /// Zero-based pagination offset for list/recent/search (default 0).
    #[serde(default)]
    pub offset: Option<u32>,
    /// Page size, 1..=200 (default 50, or 25 for recent).
    #[serde(default)]
    pub limit: Option<u32>,
    /// Locale for TitleHub metadata (defaults to server XBOX_LANGUAGES).
    #[serde(default)]
    pub languages: Option<String>,
}

const INSTRUCTIONS: &str = "Read-only Xbox Store, Game Pass, Disc-to-Digital, and Xbox Live account library MCP. xbox_catalog queries Microsoft's DisplayCatalog + public Game Pass SIGLs (zero auth) for Xbox Play Anywhere (XPA — playable on Windows PC), PC/Console Game Pass membership, platforms, and console generations. xbox_disc_to_digital checks up to 50 titles against XBOX_D2D_DATASET plus Store/Game Pass/Xbox played-history enrichment (always include its disclaimer). xbox_library queries the signed-in user's Xbox Live TitleHub played history and achievements when OAuth tokens are configured.";

#[tool_router(router = tool_router)]
impl XboxShelf {
    pub fn new(app: App) -> Self {
        Self {
            app: Arc::new(app),
            tool_router: Self::tool_router(),
        }
    }

    fn resolve_locale(&self, market: Option<&str>, languages: Option<&str>) -> (String, String) {
        let m = market
            .map(str::trim)
            .filter(|s| s.len() == 2 && s.chars().all(|c| c.is_ascii_alphabetic()))
            .map(str::to_uppercase)
            .unwrap_or_else(|| self.app.default_market.clone());
        let l = languages
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| self.app.default_languages.clone());
        (m, l)
    }

    #[tool(
        name = "xbox_catalog",
        description = "Look up a game (product_id or query) or batch of up to 25 titles on Microsoft's Xbox Store and Game Pass catalogs (no login required). Returns ProductId, title, publisher, play_anywhere (XPA — whether a digital/disc-converted license also works on Windows PC), in_pc_game_pass, in_console_game_pass, platforms, and console generation compatibility.",
        annotations(
            title = "Xbox Store & Game Pass lookup",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn xbox_catalog(
        &self,
        Parameters(args): Parameters<CatalogArgs>,
    ) -> Result<Json<CatalogReport>, String> {
        let (market, languages) =
            self.resolve_locale(args.market.as_deref(), args.languages.as_deref());
        let mut list = args.titles.unwrap_or_default();
        if let Some(q) = args.query {
            list.insert(0, q);
        }
        let gp = self.app.game_pass.snapshot(&market, &languages).await.ok();
        lookup_catalog(
            &self.app.catalog,
            gp.as_ref(),
            args.product_id.as_deref(),
            &list,
            &market,
            &languages,
        )
        .await
        .map(Json)
    }

    #[tool(
        name = "xbox_disc_to_digital",
        description = "Check one title or a batch of up to 50 titles (e.g. from a Steam wishlist) for Xbox Disc-to-Digital eligibility against XBOX_D2D_DATASET, enriched with live Xbox Store Play Anywhere (XPA), PC/Console Game Pass membership, and (when authenticated) whether you have already played it on Xbox. Always read disclaimer in the output.",
        annotations(
            title = "Xbox Disc-to-Digital & Game Pass check",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn xbox_disc_to_digital(
        &self,
        Parameters(args): Parameters<D2dArgs>,
    ) -> Result<Json<D2dReport>, String> {
        let (market, languages) =
            self.resolve_locale(args.market.as_deref(), args.languages.as_deref());
        let mut list = args.titles.unwrap_or_default();
        if let Some(single) = args.title {
            list.insert(0, single);
        }
        let dataset = match self.app.dataset_path.as_deref() {
            Some(path) if path.exists() => Some(Dataset::load(path)?),
            Some(path) => {
                return Err(format!(
                    "XBOX_D2D_DATASET points to missing file {}",
                    path.display()
                ));
            }
            None => None,
        };
        let catalog = args.enrich_store.then_some(&self.app.catalog);
        let gp = if args.enrich_store {
            self.app.game_pass.snapshot(&market, &languages).await.ok()
        } else {
            None
        };
        let played = if self.app.xbl.has_token_file() {
            self.app
                .xbl
                .played_titles(&languages)
                .await
                .ok()
                .map(|(_, titles)| titles)
        } else {
            None
        };
        evaluate_d2d(
            &list,
            dataset.as_ref(),
            catalog,
            gp.as_ref(),
            played.as_deref(),
            &market,
            &languages,
        )
        .await
        .map(Json)
    }

    #[tool(
        name = "xbox_library",
        description = "Query the signed-in Xbox Live account's TitleHub played game library and achievement progress (status, check, recent, list, or search). Requires one-time OAuth setup via `xbox-shelf auth`. Reflects games launched on Xbox Console or Windows Xbox App; unplayed digital purchases do not appear until launched.",
        annotations(
            title = "Xbox Live played library",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn xbox_library(
        &self,
        Parameters(args): Parameters<LibraryArgs>,
    ) -> Result<Json<XboxLibraryReport>, String> {
        let (_, languages) = self.resolve_locale(None, args.languages.as_deref());
        let action = match args.action {
            LibraryToolAction::Status => LibraryAction::Status,
            LibraryToolAction::Check => LibraryAction::Check,
            LibraryToolAction::Recent => LibraryAction::Recent,
            LibraryToolAction::List => LibraryAction::List,
            LibraryToolAction::Search => LibraryAction::Search,
        };
        let mut check_list = args.titles.unwrap_or_default();
        if let Some(single) = args.title {
            check_list.insert(0, single);
        } else if matches!(action, LibraryAction::Check)
            && let Some(q) = args.query.clone()
        {
            check_list.push(q);
        }
        self.app
            .xbl
            .query_library(
                action,
                args.query.as_deref(),
                &check_list,
                args.offset,
                args.limit,
                &languages,
            )
            .await
            .map(Json)
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for XboxShelf {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("xbox-shelf", env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::DiskCache;

    #[test]
    fn registers_xbox_tools_in_stable_order() {
        let dir = std::env::temp_dir();
        let catalog =
            CatalogClient::with_base(DiskCache::new(&dir), "http://127.0.0.1:9".into()).unwrap();
        let game_pass =
            GamePassClient::with_base(DiskCache::new(&dir), "http://127.0.0.1:9".into()).unwrap();
        let xbl = XblClient::with_endpoints(
            "client".into(),
            None,
            "http://localhost:8080/auth/callback".into(),
            dir.join("nonexistent-tokens.json"),
            crate::xbl::XblEndpoints::default(),
            DiskCache::new(&dir),
        )
        .unwrap();
        let shelf = XboxShelf::new(App {
            catalog,
            game_pass,
            xbl,
            dataset_path: None,
            default_market: "US".into(),
            default_languages: "en-US".into(),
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
                "xbox_catalog".to_string(),
                "xbox_disc_to_digital".to_string(),
                "xbox_library".to_string()
            ]
        );
        assert!(shelf.tool_router.list_all().iter().all(|tool| {
            tool.annotations.as_ref().is_some_and(|notes| {
                notes.read_only_hint == Some(true) && notes.destructive_hint == Some(false)
            })
        }));
    }
}
