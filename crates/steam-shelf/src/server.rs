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

use crate::library::{
    OwnsReport, WishlistAction, WishlistReport, check_owns, check_owns_batch, wishlist_query,
};
use crate::steam::SteamClient;

#[derive(Clone)]
pub struct Shelf {
    app: Arc<App>,
    tool_router: ToolRouter<Self>,
}

pub struct App {
    pub steam: Result<SteamClient, String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct OwnsArgs {
    /// Steam appid, if known. This is not a SteamID.
    #[serde(default)]
    pub appid: Option<u32>,
    /// Single game name. Optional when appid or names is set.
    #[serde(default)]
    pub name: Option<String>,
    /// Batch of up to 50 game names to check at once.
    #[serde(default)]
    pub names: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WishlistToolAction {
    List,
    Search,
    MissingFromLibrary,
    Count,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct WishlistArgs {
    pub action: WishlistToolAction,
    /// Required when action is search.
    #[serde(default)]
    pub query: Option<String>,
    /// Zero-based item offset for pagination (default 0).
    #[serde(default)]
    pub offset: Option<u32>,
    /// Page size, 1..=200 (default 50).
    #[serde(default)]
    pub limit: Option<u32>,
}

const INSTRUCTIONS: &str = "Read-only Steam MCP for one configured Steam account. steam_owns answers whether a game (or batch of names) is already in the owned-games list or only on the wishlist. Say 'in the Steam owned-games list', never 'bought'. steam_wishlist lists, searches, or pages through wishlist items so you can cross-reference them with other tools. Do not ask for a SteamID. Cannot install, launch, trade, or modify the wishlist.";

#[tool_router(router = tool_router)]
impl Shelf {
    pub fn new(app: App) -> Self {
        Self {
            app: Arc::new(app),
            tool_router: Self::tool_router(),
        }
    }

    fn client(&self) -> Result<&SteamClient, String> {
        self.app.steam.as_ref().map_err(|reason| {
            format!("steam-shelf is not configured yet ({reason}). Set STEAM_API_KEY and STEAM_ID in the service environment.")
        })
    }

    #[tool(
        name = "steam_owns",
        description = "Check whether the configured Steam account already has a game (or batch of up to 50 names). Pass appid, name, or names. Returns owned, wishlisted, neither, ambiguous, or batch. owned means the appid is in GetOwnedGames with free-to-play excluded; it is not proof of purchase. Does not accept a steamid.",
        annotations(
            title = "Steam ownership check",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn steam_owns(
        &self,
        Parameters(args): Parameters<OwnsArgs>,
    ) -> Result<Json<OwnsReport>, String> {
        let steam = self.client()?;
        let owned = steam.owned_games().await.map_err(|err| err.message)?;
        let wishlist = steam.wishlist().await.map_err(|err| err.message)?;
        if let Some(names) = args.names.as_ref().filter(|list| !list.is_empty()) {
            return check_owns_batch(&owned, &wishlist.items, names, wishlist.names_incomplete)
                .map(Json);
        }
        check_owns(
            &owned,
            &wishlist.items,
            args.appid,
            args.name.as_deref(),
            wishlist.names_incomplete,
        )
        .map(Json)
    }

    #[tool(
        name = "steam_wishlist",
        description = "List, search, or count this account's Steam wishlist, or list wishlist items missing from the owned-games list. Supports offset and limit (default 50, max 200) with next_offset for paging through large wishlists. Does not modify the wishlist and does not accept a steamid.",
        annotations(
            title = "Steam wishlist",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn steam_wishlist(
        &self,
        Parameters(args): Parameters<WishlistArgs>,
    ) -> Result<Json<WishlistReport>, String> {
        let steam = self.client()?;
        let owned = steam.owned_games().await.map_err(|err| err.message)?;
        let wishlist = steam.wishlist().await.map_err(|err| err.message)?;
        let action = match args.action {
            WishlistToolAction::List => WishlistAction::List,
            WishlistToolAction::Search => WishlistAction::Search,
            WishlistToolAction::MissingFromLibrary => WishlistAction::MissingFromLibrary,
            WishlistToolAction::Count => WishlistAction::Count,
        };
        wishlist_query(
            &owned,
            &wishlist.items,
            action,
            args.query.as_deref(),
            args.offset,
            args.limit,
            wishlist.names_incomplete,
        )
        .map(Json)
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for Shelf {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                "steam-shelf",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(INSTRUCTIONS.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::DiskCache;
    use crate::config::Secret;

    #[test]
    fn registers_only_steam_tools_in_stable_order() {
        let steam = SteamClient::with_bases(
            Secret::new("0123456789abcdef"),
            1,
            DiskCache::new(std::env::temp_dir()),
            "http://127.0.0.1:9".into(),
            "http://127.0.0.1:9".into(),
        )
        .unwrap();
        let shelf = Shelf::new(App { steam: Ok(steam) });
        let names: Vec<_> = shelf
            .tool_router
            .list_all()
            .into_iter()
            .map(|tool| tool.name.to_string())
            .collect();
        assert_eq!(
            names,
            vec!["steam_owns".to_string(), "steam_wishlist".to_string()]
        );
        assert!(shelf.tool_router.list_all().iter().all(|tool| {
            tool.annotations.as_ref().is_some_and(|notes| {
                notes.read_only_hint == Some(true) && notes.destructive_hint == Some(false)
            })
        }));
    }

    #[tokio::test]
    async fn unconfigured_server_returns_actionable_error() {
        let shelf = Shelf::new(App {
            steam: Err("STEAM_API_KEY is not set".into()),
        });
        let Err(err) = shelf
            .steam_owns(Parameters(OwnsArgs {
                appid: None,
                name: Some("Hades".into()),
                names: None,
            }))
            .await
        else {
            panic!("expected unconfigured error");
        };
        assert!(err.contains("STEAM_API_KEY"));
    }
}
