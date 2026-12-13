use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::names::{Confidence, compare};

pub const DEFAULT_LIMIT: usize = 50;
pub const MAX_LIMIT: usize = 200;
pub const BATCH_CAP: usize = 50;
pub const CANDIDATE_CAP: usize = 5;

pub const OWNED_NOTE: &str = "owned means the appid is in this account's Steam owned-games list. It is not proof of purchase, family sharing, or a disc license. Free-to-play games are excluded.";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnedGame {
    pub appid: u32,
    pub name: String,
    pub playtime_minutes: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WishlistItem {
    pub appid: u32,
    pub name: String,
    pub priority: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct GameRef {
    pub appid: u32,
    pub name: String,
    pub in_owned_games: bool,
    pub wishlisted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub playtime_hours: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub playtime_minutes: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confidence: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct BatchOwnsRow {
    pub query: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matched: Option<GameRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<GameRef>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct OwnsReport {
    pub status: String,
    pub note: String,
    pub names_incomplete: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matched: Option<GameRef>,
    pub candidates: Vec<GameRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub batch: Vec<BatchOwnsRow>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct WishlistReport {
    pub action: String,
    pub total: u32,
    pub offset: u32,
    pub limit: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<u32>,
    pub returned: u32,
    pub owned_count: u32,
    pub wishlist_count: u32,
    pub names_incomplete: bool,
    pub items: Vec<GameRef>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WishlistAction {
    List,
    Search,
    MissingFromLibrary,
    Count,
}

pub fn check_owns_batch(
    owned: &[OwnedGame],
    wishlist: &[WishlistItem],
    names: &[String],
    names_incomplete: bool,
) -> Result<OwnsReport, String> {
    let cleaned: Vec<&str> = names
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .take(BATCH_CAP)
        .collect();
    if cleaned.is_empty() {
        return Err("names must contain at least one non-empty title".into());
    }
    let mut batch = Vec::with_capacity(cleaned.len());
    for query in cleaned {
        let single = check_owns(owned, wishlist, None, Some(query), names_incomplete)?;
        batch.push(BatchOwnsRow {
            query: query.to_string(),
            status: single.status,
            matched: single.matched,
            candidates: single.candidates,
        });
    }
    Ok(OwnsReport {
        status: "batch".into(),
        note: OWNED_NOTE.into(),
        names_incomplete,
        matched: None,
        candidates: Vec::new(),
        batch,
    })
}

pub fn check_owns(
    owned: &[OwnedGame],
    wishlist: &[WishlistItem],
    appid: Option<u32>,
    name: Option<&str>,
    names_incomplete: bool,
) -> Result<OwnsReport, String> {
    if appid.is_none() && name.map(str::trim).filter(|s| !s.is_empty()).is_none() {
        return Err("pass an appid, a name, or names".into());
    }
    if let Some(appid) = appid {
        if let Some(game) = owned.iter().find(|game| game.appid == appid) {
            return Ok(hit("owned", game_from_owned(game, None), names_incomplete));
        }
        if let Some(item) = wishlist.iter().find(|item| item.appid == appid) {
            return Ok(hit(
                "wishlisted",
                game_from_wish(item, None),
                names_incomplete,
            ));
        }
        if name.map(str::trim).filter(|s| !s.is_empty()).is_none() {
            return Ok(OwnsReport {
                status: "neither".into(),
                note: OWNED_NOTE.into(),
                names_incomplete,
                matched: None,
                candidates: Vec::new(),
                batch: Vec::new(),
            });
        }
    }

    let query = name.unwrap_or("").trim();
    let mut candidates = Vec::new();
    for game in owned {
        if game.name.is_empty() {
            continue;
        }
        if let Some(confidence) = compare(query, &game.name) {
            candidates.push((confidence, game_from_owned(game, Some(confidence))));
        }
    }
    for item in wishlist {
        if item.name.is_empty() || owned.iter().any(|game| game.appid == item.appid) {
            continue;
        }
        if let Some(confidence) = compare(query, &item.name) {
            candidates.push((confidence, game_from_wish(item, Some(confidence))));
        }
    }
    candidates.sort_by(|left, right| right.0.cmp(&left.0).then(left.1.name.cmp(&right.1.name)));
    let high: Vec<_> = candidates
        .iter()
        .filter(|(confidence, _)| *confidence == Confidence::High)
        .cloned()
        .collect();
    if high.len() == 1 {
        let status = if high[0].1.in_owned_games {
            "owned"
        } else {
            "wishlisted"
        };
        return Ok(hit(status, high[0].1.clone(), names_incomplete));
    }
    if !candidates.is_empty() {
        let shown: Vec<_> = candidates
            .into_iter()
            .take(CANDIDATE_CAP)
            .map(|(_, game)| game)
            .collect();
        return Ok(OwnsReport {
            status: "ambiguous".into(),
            note: format!(
                "{OWNED_NOTE} More than one title matched, or the only match was not exact. Do not pick one."
            ),
            names_incomplete,
            matched: None,
            candidates: shown,
            batch: Vec::new(),
        });
    }
    Ok(OwnsReport {
        status: "neither".into(),
        note: OWNED_NOTE.into(),
        names_incomplete,
        matched: None,
        candidates: Vec::new(),
        batch: Vec::new(),
    })
}

pub fn wishlist_query(
    owned: &[OwnedGame],
    wishlist: &[WishlistItem],
    action: WishlistAction,
    query: Option<&str>,
    offset: Option<u32>,
    limit: Option<u32>,
    names_incomplete: bool,
) -> Result<WishlistReport, String> {
    let owned_ids: std::collections::HashSet<u32> = owned.iter().map(|game| game.appid).collect();
    let offset_usize = offset.unwrap_or(0) as usize;
    let limit_usize = limit
        .map(|value| (value as usize).clamp(1, MAX_LIMIT))
        .unwrap_or(DEFAULT_LIMIT);

    let items: Vec<GameRef> = match action {
        WishlistAction::Count => Vec::new(),
        WishlistAction::List => wishlist
            .iter()
            .map(|item| {
                let mut entry = game_from_wish(item, None);
                entry.in_owned_games = owned_ids.contains(&item.appid);
                entry
            })
            .collect(),
        WishlistAction::Search => {
            let query = query
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or("search requires query")?;
            wishlist
                .iter()
                .filter(|item| {
                    item.appid.to_string() == query
                        || (!item.name.is_empty() && compare(query, &item.name).is_some())
                        || item.name.to_lowercase().contains(&query.to_lowercase())
                })
                .map(|item| {
                    let mut entry = game_from_wish(item, None);
                    entry.in_owned_games = owned_ids.contains(&item.appid);
                    entry
                })
                .collect()
        }
        WishlistAction::MissingFromLibrary => wishlist
            .iter()
            .filter(|item| !owned_ids.contains(&item.appid))
            .map(|item| game_from_wish(item, None))
            .collect(),
    };
    let total = items.len();
    let shown: Vec<_> = if matches!(action, WishlistAction::Count) {
        Vec::new()
    } else {
        items
            .into_iter()
            .skip(offset_usize)
            .take(limit_usize)
            .collect()
    };
    let next_offset = if !matches!(action, WishlistAction::Count)
        && offset_usize.saturating_add(shown.len()) < total
    {
        Some((offset_usize + shown.len()) as u32)
    } else {
        None
    };

    Ok(WishlistReport {
        action: match action {
            WishlistAction::List => "list",
            WishlistAction::Search => "search",
            WishlistAction::MissingFromLibrary => "missing_from_library",
            WishlistAction::Count => "count",
        }
        .into(),
        total: total as u32,
        offset: offset_usize as u32,
        limit: if matches!(action, WishlistAction::Count) {
            0
        } else {
            limit_usize as u32
        },
        next_offset,
        returned: shown.len() as u32,
        owned_count: owned.len() as u32,
        wishlist_count: wishlist.len() as u32,
        names_incomplete,
        items: shown,
    })
}

fn hit(status: &str, matched: GameRef, names_incomplete: bool) -> OwnsReport {
    OwnsReport {
        status: status.into(),
        note: OWNED_NOTE.into(),
        names_incomplete,
        matched: Some(matched),
        candidates: Vec::new(),
        batch: Vec::new(),
    }
}

fn game_from_owned(game: &OwnedGame, confidence: Option<Confidence>) -> GameRef {
    GameRef {
        appid: game.appid,
        name: display_name(game.appid, &game.name),
        in_owned_games: true,
        wishlisted: false,
        playtime_hours: Some(hours(game.playtime_minutes)),
        playtime_minutes: Some(game.playtime_minutes),
        confidence: confidence.map(|value| value.as_str().into()),
        priority: None,
    }
}

fn game_from_wish(item: &WishlistItem, confidence: Option<Confidence>) -> GameRef {
    GameRef {
        appid: item.appid,
        name: display_name(item.appid, &item.name),
        in_owned_games: false,
        wishlisted: true,
        playtime_hours: None,
        playtime_minutes: None,
        confidence: confidence.map(|value| value.as_str().into()),
        priority: item.priority,
    }
}

fn display_name(appid: u32, name: &str) -> String {
    if name.trim().is_empty() {
        format!("app {appid}")
    } else {
        name.to_string()
    }
}

fn hours(minutes: u32) -> f64 {
    (minutes as f64 / 60.0 * 10.0).round() / 10.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owned(appid: u32, name: &str) -> OwnedGame {
        OwnedGame {
            appid,
            name: name.into(),
            playtime_minutes: 90,
        }
    }

    fn wish(appid: u32, name: &str) -> WishlistItem {
        WishlistItem {
            appid,
            name: name.into(),
            priority: Some(1),
        }
    }

    #[test]
    fn appid_hit_is_owned_not_bought() {
        let report = check_owns(&[owned(10, "Hades")], &[], Some(10), None, false).unwrap();
        assert_eq!(report.status, "owned");
        assert!(report.note.contains("not proof of purchase"));
        assert_eq!(report.matched.unwrap().playtime_hours, Some(1.5));
    }

    #[test]
    fn missing_appid_is_neither() {
        let report = check_owns(&[owned(10, "Hades")], &[], Some(99), None, false).unwrap();
        assert_eq!(report.status, "neither");
    }

    #[test]
    fn wishlist_only_name_is_wishlisted() {
        let report = check_owns(&[], &[wish(10, "Hades")], None, Some("hades"), false).unwrap();
        assert_eq!(report.status, "wishlisted");
    }

    #[test]
    fn sequel_does_not_count_as_owned() {
        let report = check_owns(&[owned(20, "Hades II")], &[], None, Some("Hades"), false).unwrap();
        assert_eq!(report.status, "neither");
    }

    #[test]
    fn medium_only_is_ambiguous() {
        let report = check_owns(
            &[owned(30, "The Witcher 3: Wild Hunt")],
            &[],
            None,
            Some("The Witcher 3"),
            false,
        )
        .unwrap();
        assert_eq!(report.status, "ambiguous");
        assert_eq!(report.candidates.len(), 1);
    }

    #[test]
    fn batch_checks_multiple_titles() {
        let report = check_owns_batch(
            &[owned(10, "Hades")],
            &[wish(20, "Alan Wake 2")],
            &["Hades".into(), "Alan Wake 2".into(), "Portal".into()],
            false,
        )
        .unwrap();
        assert_eq!(report.status, "batch");
        assert_eq!(report.batch.len(), 3);
        assert_eq!(report.batch[0].status, "owned");
        assert_eq!(report.batch[1].status, "wishlisted");
        assert_eq!(report.batch[2].status, "neither");
    }

    #[test]
    fn missing_from_library_excludes_owned_and_paginates() {
        let owned = vec![owned(1, "Owned")];
        let wishlist: Vec<_> = (1..25).map(|id| wish(id, &format!("Game {id}"))).collect();
        let page1 = wishlist_query(
            &owned,
            &wishlist,
            WishlistAction::MissingFromLibrary,
            None,
            Some(0),
            Some(10),
            true,
        )
        .unwrap();
        assert_eq!(page1.total, 23);
        assert_eq!(page1.returned, 10);
        assert_eq!(page1.next_offset, Some(10));
        assert!(page1.names_incomplete);
        assert!(page1.items.iter().all(|item| item.appid != 1));

        let page3 = wishlist_query(
            &owned,
            &wishlist,
            WishlistAction::MissingFromLibrary,
            None,
            Some(20),
            Some(10),
            false,
        )
        .unwrap();
        assert_eq!(page3.returned, 3);
        assert_eq!(page3.next_offset, None);
    }
}
