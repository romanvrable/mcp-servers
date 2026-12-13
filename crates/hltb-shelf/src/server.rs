use std::sync::Arc;

use rmcp::{
    Json, ServerHandler,
    handler::server::router::tool::ToolRouter,
    handler::server::wrapper::Parameters,
    model::{Implementation, ServerCapabilities, ServerConfig},
    tool, tool_handler, tool_router,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::hltb::{DetailMode, HltbClient, HltbGame};

pub const COMPLETION_NOTE: &str =
    "Completion times are community averages in hours, not guarantees.";
pub const MAX_LOOKUP_TITLES: usize = 25;
const DEFAULT_CANDIDATES: u32 = 3;
const MAX_SINGLE_CANDIDATES: usize = 10;
const MAX_BATCH_CANDIDATES: usize = 3;

const INSTRUCTIONS: &str = "Read-only HowLongToBeat completion-time MCP (zero authentication required). hltb_lookup resolves a single game query or a batch of up to 25 game titles using sequel- and DLC-safe matching, returning main_story_hours, main_extra_hours, completionist_hours, and all_styles_hours (or candidates_only / not_found without substituting sequels). hltb_game fetches the full HowLongToBeat entry for a numeric game_id.";

#[derive(Clone)]
pub struct HltbShelf {
    app: Arc<App>,
    tool_router: ToolRouter<Self>,
}

pub struct App {
    pub hltb: HltbClient,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct LookupArgs {
    /// Single game title to look up on HowLongToBeat.
    #[serde(default)]
    pub query: Option<String>,
    /// Batch of up to 25 game titles (for example from a wishlist or sale) to look up at once.
    #[serde(default)]
    pub titles: Option<Vec<String>>,
    /// Exclude DLC entries from HowLongToBeat search results. Defaults to true.
    #[serde(default = "default_true")]
    pub hide_dlc: bool,
    /// Maximum candidate entries returned when no confident match is found (default 3, max 10 when single query).
    #[serde(default)]
    pub limit_candidates: Option<u32>,
    /// Output verbosity: "concise" (default) or "detailed" (includes summary truncated to 600 chars).
    #[serde(default)]
    pub detail: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct GameArgs {
    /// Numeric HowLongToBeat game_id (> 0), e.g. 26286 for Hollow Knight.
    pub game_id: u64,
    /// Include game description summary (truncated to 600 chars). Defaults to true.
    #[serde(default = "default_true")]
    pub include_summary: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct LookupRow {
    pub query: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confidence: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub game: Option<HltbGame>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<HltbGame>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct LookupReport {
    pub note: String,
    pub hide_dlc: bool,
    pub returned: u32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub truncated: bool,
    pub rows: Vec<LookupRow>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct GameReport {
    pub note: String,
    pub game_id: u64,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub game: Option<HltbGame>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

pub async fn run_lookup(
    hltb: &HltbClient,
    queries: &[String],
    hide_dlc: bool,
    limit_candidates: Option<u32>,
    detail: DetailMode,
) -> Result<LookupReport, String> {
    let cleaned_all: Vec<&str> = queries
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if cleaned_all.is_empty() {
        return Err("pass query or titles with at least one non-empty game title".into());
    }

    let truncated = cleaned_all.len() > MAX_LOOKUP_TITLES;
    let cleaned = &cleaned_all[..cleaned_all.len().min(MAX_LOOKUP_TITLES)];
    let is_single = cleaned.len() == 1;
    let max_cap = if is_single {
        MAX_SINGLE_CANDIDATES
    } else {
        MAX_BATCH_CANDIDATES
    };
    let candidate_cap = match limit_candidates {
        Some(0) => 0,
        Some(n) => (n as usize).clamp(1, max_cap),
        None => (DEFAULT_CANDIDATES as usize).min(max_cap),
    };

    let mut rows = Vec::with_capacity(cleaned.len());
    for q in cleaned {
        let (matched, candidates) = hltb.lookup_one(q, hide_dlc, candidate_cap, detail).await?;
        if let Some((conf, game)) = matched {
            rows.push(LookupRow {
                query: (*q).to_string(),
                status: "matched".into(),
                confidence: Some(conf.as_str().into()),
                game: Some(game),
                candidates: Vec::new(),
            });
        } else {
            let status = if candidates.is_empty() {
                "not_found"
            } else {
                "candidates_only"
            };
            rows.push(LookupRow {
                query: (*q).to_string(),
                status: status.into(),
                confidence: None,
                game: None,
                candidates,
            });
        }
    }

    Ok(LookupReport {
        note: COMPLETION_NOTE.to_string(),
        hide_dlc,
        returned: rows.len() as u32,
        truncated,
        rows,
    })
}

#[tool_router(router = tool_router)]
impl HltbShelf {
    pub fn new(app: App) -> Self {
        Self {
            app: Arc::new(app),
            tool_router: Self::tool_router(),
        }
    }

    #[tool(
        name = "hltb_lookup",
        description = "Look up HowLongToBeat completion times (main_story_hours, main_extra_hours, completionist_hours, all_styles_hours) for a single game (query) or a batch of up to 25 game titles (titles, e.g. from a wishlist or sale). Uses sequel- and DLC-safe matching so sequels like Hades II are never substituted for Hades.",
        annotations(
            title = "HowLongToBeat completion-time lookup",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn hltb_lookup(
        &self,
        Parameters(args): Parameters<LookupArgs>,
    ) -> Result<Json<LookupReport>, String> {
        let mut list = args.titles.unwrap_or_default();
        if let Some(q) = args.query {
            list.insert(0, q);
        }
        let detail = DetailMode::from_str_opt(args.detail.as_deref());
        run_lookup(
            &self.app.hltb,
            &list,
            args.hide_dlc,
            args.limit_candidates,
            detail,
        )
        .await
        .map(Json)
    }

    #[tool(
        name = "hltb_game",
        description = "Fetch the full HowLongToBeat entry for a numeric game_id, including completion times in hours, Steam App ID, platforms, release year, review score, and optional summary.",
        annotations(
            title = "HowLongToBeat game detail by ID",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn hltb_game(
        &self,
        Parameters(args): Parameters<GameArgs>,
    ) -> Result<Json<GameReport>, String> {
        let detail = if args.include_summary {
            DetailMode::Detailed
        } else {
            DetailMode::Concise
        };
        let found = self.app.hltb.game_by_id(args.game_id, detail).await?;
        Ok(Json(GameReport {
            note: COMPLETION_NOTE.to_string(),
            game_id: args.game_id,
            status: if found.is_some() {
                "found".into()
            } else {
                "not_found".into()
            },
            game: found,
        }))
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for HltbShelf {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("hltb-shelf", env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    use axum::{
        Json as AxumJson, Router,
        routing::{get, post},
    };
    use serde_json::Value;

    use crate::cache::DiskCache;

    fn test_cache_dir(tag: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("test-cache")
            .join(format!("srv-{tag}-{}", std::process::id()))
    }

    #[test]
    fn registers_hltb_tools_in_stable_order() {
        let dir = test_cache_dir("order");
        let hltb =
            HltbClient::with_origin(DiskCache::new(&dir), "http://127.0.0.1:9".into()).unwrap();
        let shelf = HltbShelf::new(App { hltb });
        let names: Vec<_> = shelf
            .tool_router
            .list_all()
            .into_iter()
            .map(|tool| tool.name.to_string())
            .collect();
        assert_eq!(
            names,
            vec!["hltb_game".to_string(), "hltb_lookup".to_string()]
        );
        assert!(shelf.tool_router.list_all().iter().all(|tool| {
            tool.annotations.as_ref().is_some_and(|notes| {
                notes.read_only_hint == Some(true) && notes.destructive_hint == Some(false)
            })
        }));
    }

    #[tokio::test]
    async fn sequel_safe_selection_for_single_and_batch_lookup() {
        let app = Router::new()
            .route(
                "/api/search/site/init",
                get(|| async { AxumJson(serde_json::json!({ "token": "mock-token" })) }),
            )
            .route(
                "/api/search/site",
                post(|AxumJson(body): AxumJson<Value>| async move {
                    let terms: Vec<String> = body
                        .get("searchTerms")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_lowercase)
                                .collect()
                        })
                        .unwrap_or_default();
                    let data = match terms.first().map(String::as_str) {
                        // Upstream returns ONLY Hades II: must NOT match "Hades"!
                        Some("hades") => serde_json::json!([
                            {
                                "game_id": 118218,
                                "game_name": "Hades II",
                                "game_type": "game",
                                "comp_main": 115200,
                                "release_world": 2025,
                                "profile_platform": "PC"
                            }
                        ]),
                        // Upstream returns Portal (2007), obscure Portal (0s), and Portal 2.
                        Some("portal") => serde_json::json!([
                            {
                                "game_id": 97912,
                                "game_name": "Portal",
                                "game_type": "game",
                                "comp_main": 0,
                                "release_world": 1986,
                                "profile_platform": "Amiga"
                            },
                            {
                                "game_id": 7230,
                                "game_name": "Portal",
                                "game_type": "game",
                                "comp_main": 11233,
                                "comp_plus": 16560,
                                "comp_100": 33120,
                                "comp_all": 15840,
                                "release_world": 2007,
                                "profile_platform": "PC, Xbox 360"
                            },
                            {
                                "game_id": 7231,
                                "game_name": "Portal 2",
                                "game_type": "game",
                                "comp_main": 30886,
                                "release_world": 2011,
                                "profile_platform": "PC"
                            }
                        ]),
                        Some("hollow") => serde_json::json!([
                            {
                                "game_id": 65945,
                                "game_name": "Hollow Knight: Silksong",
                                "game_type": "game",
                                "comp_main": 0,
                                "release_world": 2025,
                                "profile_platform": "PC"
                            },
                            {
                                "game_id": 26286,
                                "game_name": "Hollow Knight",
                                "game_type": "game",
                                "comp_main": 97163,
                                "comp_plus": 149918,
                                "comp_100": 236144,
                                "comp_all": 150637,
                                "review_score": 91,
                                "release_world": 2017,
                                "profile_platform": "PC, Nintendo Switch"
                            }
                        ]),
                        _ => serde_json::json!([]),
                    };
                    AxumJson(serde_json::json!({ "data": data }))
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let dir = test_cache_dir("lookup");
        let _ = tokio::fs::remove_dir_all(&dir).await;
        let client =
            HltbClient::with_origin(DiskCache::new(&dir), format!("http://{addr}")).unwrap();

        // Single lookup on "Hades" must reject sequel "Hades II" and report candidates_only.
        let single = run_lookup(
            &client,
            &["Hades".to_string()],
            true,
            Some(5),
            DetailMode::Concise,
        )
        .await
        .unwrap();
        assert_eq!(single.note, COMPLETION_NOTE);
        assert_eq!(single.rows.len(), 1);
        assert_eq!(single.rows[0].status, "candidates_only");
        assert!(single.rows[0].game.is_none());
        assert_eq!(single.rows[0].candidates.len(), 1);
        assert_eq!(single.rows[0].candidates[0].name, "Hades II");

        // Batch lookup across matched, candidates_only, and not_found.
        let batch = run_lookup(
            &client,
            &[
                "Portal".to_string(),
                "Hollow Knight".to_string(),
                "Hades".to_string(),
                "Completely Unknown Game".to_string(),
            ],
            true,
            None,
            DetailMode::Concise,
        )
        .await
        .unwrap();
        assert_eq!(batch.returned, 4);
        assert!(!batch.truncated);

        // Portal picks 2007 Portal (with hours) over 1986 Portal (0s) and rejects Portal 2.
        assert_eq!(batch.rows[0].status, "matched");
        assert_eq!(batch.rows[0].confidence.as_deref(), Some("high"));
        assert_eq!(batch.rows[0].game.as_ref().unwrap().game_id, 7230);
        assert_eq!(
            batch.rows[0].game.as_ref().unwrap().main_story_hours,
            Some(3.1)
        );

        // Hollow Knight picks exact High confidence over Silksong Medium confidence.
        assert_eq!(batch.rows[1].status, "matched");
        assert_eq!(batch.rows[1].confidence.as_deref(), Some("high"));
        assert_eq!(batch.rows[1].game.as_ref().unwrap().game_id, 26286);

        assert_eq!(batch.rows[2].status, "candidates_only");
        assert_eq!(batch.rows[3].status, "not_found");

        // Over-limit batch truncates cleanly at 25 titles, and empty input errors cleanly.
        let many: Vec<String> = (1..=30).map(|i| format!("Unknown Game {i}")).collect();
        let capped = run_lookup(&client, &many, true, None, DetailMode::Concise)
            .await
            .unwrap();
        assert_eq!(capped.returned, 25);
        assert!(capped.truncated);
        assert!(
            run_lookup(
                &client,
                &["   ".to_string()],
                true,
                None,
                DetailMode::Concise
            )
            .await
            .is_err()
        );

        let _ = tokio::fs::remove_dir_all(&dir).await;
    }
}
