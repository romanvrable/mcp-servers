use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::catalog::{CatalogClient, StoreProduct};
use crate::dataset::{Dataset, DatasetTitle, FIXED_DISCLAIMER};
use crate::gamepass::GamePassSnapshot;
use crate::names::{Confidence, compare};
use crate::xbl::{PlayedXboxTitle, check_played_one};

pub const MAX_TITLES: usize = 50;
pub const STORE_ENRICH_CAP: usize = 25;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct CatalogRow {
    pub query: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confidence: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub product: Option<StoreProduct>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<StoreProduct>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct CatalogReport {
    pub market: String,
    pub languages: String,
    pub game_pass_loaded: bool,
    pub returned: u32,
    pub rows: Vec<CatalogRow>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct D2dCounts {
    pub converts: u32,
    pub converts_and_play_anywhere: u32,
    pub in_game_pass: u32,
    pub already_played_on_xbox: u32,
    pub edition_dependent: u32,
    pub does_not_convert: u32,
    pub ambiguous: u32,
    pub not_in_dataset: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct D2dRow {
    pub query: String,
    pub d2d_status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dataset_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub match_confidence: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub play_anywhere: Option<bool>,
    /// True only when d2d_status is converts and Xbox Play Anywhere is supported (playable on Windows PC).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pc_playable_if_converted: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub in_pc_game_pass: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub in_console_game_pass: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub played_on_xbox: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub xbox_product_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub xbox_store_title: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub platforms: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub console_generations: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disc_generation_supported: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct D2dReport {
    pub disclaimer: String,
    pub dataset_configured: bool,
    pub dataset_source: String,
    pub dataset_retrieved: String,
    pub dataset_title_count: u32,
    pub market: String,
    pub game_pass_loaded: bool,
    pub xbox_library_checked: bool,
    pub store_enriched_count: u32,
    pub counts: D2dCounts,
    pub returned: u32,
    pub truncated: bool,
    pub rows: Vec<D2dRow>,
}

fn attach_game_pass(prod: &mut StoreProduct, gp: Option<&GamePassSnapshot>) {
    if let Some(gp) = gp {
        let in_pc = gp.in_pc(&prod.product_id) || prod.edition_ids.iter().any(|id| gp.in_pc(id));
        let in_console =
            gp.in_console(&prod.product_id) || prod.edition_ids.iter().any(|id| gp.in_console(id));
        prod.in_pc_game_pass = Some(in_pc);
        prod.in_console_game_pass = Some(in_console);
    }
}

pub async fn lookup_catalog(
    catalog: &CatalogClient,
    game_pass: Option<&GamePassSnapshot>,
    product_id: Option<&str>,
    queries: &[String],
    market: &str,
    languages: &str,
) -> Result<CatalogReport, String> {
    let mut rows = Vec::new();
    if let Some(pid) = product_id.map(str::trim).filter(|s| !s.is_empty()) {
        let mut found = catalog.product_by_id(pid, market, languages).await?;
        if let Some(prod) = found.as_mut() {
            attach_game_pass(prod, game_pass);
        }
        rows.push(CatalogRow {
            query: pid.to_string(),
            status: if found.is_some() {
                "matched".into()
            } else {
                "not_found".into()
            },
            confidence: found.as_ref().map(|_| "exact_id".into()),
            product: found,
            candidates: Vec::new(),
        });
        return Ok(CatalogReport {
            market: market.into(),
            languages: languages.into(),
            game_pass_loaded: game_pass.is_some(),
            returned: 1,
            rows,
        });
    }

    let cleaned: Vec<&str> = queries
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .take(STORE_ENRICH_CAP)
        .collect();
    if cleaned.is_empty() {
        return Err("pass product_id, query, or titles".into());
    }

    for q in cleaned {
        if let Some((conf, mut prod)) = catalog.search_best(q, market, languages).await? {
            attach_game_pass(&mut prod, game_pass);
            rows.push(CatalogRow {
                query: q.to_string(),
                status: "matched".into(),
                confidence: Some(conf.as_str().into()),
                product: Some(prod),
                candidates: Vec::new(),
            });
        } else {
            let mut candidates = catalog.search_candidates(q, market, languages, 3).await?;
            for cand in &mut candidates {
                attach_game_pass(cand, game_pass);
            }
            rows.push(CatalogRow {
                query: q.to_string(),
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
        market: market.into(),
        languages: languages.into(),
        game_pass_loaded: game_pass.is_some(),
        returned: rows.len() as u32,
        rows,
    })
}

pub async fn evaluate_d2d(
    titles: &[String],
    dataset: Option<&Dataset>,
    catalog: Option<&CatalogClient>,
    game_pass: Option<&GamePassSnapshot>,
    played_history: Option<&[PlayedXboxTitle]>,
    market: &str,
    languages: &str,
) -> Result<D2dReport, String> {
    let cleaned_all: Vec<&str> = titles
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if cleaned_all.is_empty() {
        return Err("pass title or titles with at least one non-empty game name".into());
    }
    let truncated = cleaned_all.len() > MAX_TITLES;
    let cleaned = &cleaned_all[..cleaned_all.len().min(MAX_TITLES)];

    let mut rows = Vec::with_capacity(cleaned.len());
    let mut store_enriched_count = 0u32;

    for (idx, query) in cleaned.iter().enumerate() {
        let mut row = match dataset {
            Some(ds) if !ds.titles.is_empty() => match_dataset_one(query, ds),
            _ => D2dRow {
                query: (*query).to_string(),
                d2d_status: "not_in_dataset".into(),
                dataset_title: None,
                match_confidence: None,
                play_anywhere: None,
                pc_playable_if_converted: None,
                in_pc_game_pass: None,
                in_console_game_pass: None,
                played_on_xbox: None,
                xbox_product_id: None,
                xbox_store_title: None,
                platforms: Vec::new(),
                console_generations: Vec::new(),
                disc_generation_supported: None,
                notes: if dataset.is_none_or(|ds| ds.titles.is_empty()) {
                    Some(
                        "local XBOX_D2D_DATASET has 0 titles; Xbox Store and Game Pass metadata shown when available".into(),
                    )
                } else {
                    None
                },
            },
        };

        if let Some(cat) = catalog
            && idx < STORE_ENRICH_CAP
            && let Ok(Some((_, prod))) = cat.search_best(query, market, languages).await
        {
            store_enriched_count += 1;
            if let Some(gp) = game_pass {
                row.in_pc_game_pass = Some(
                    gp.in_pc(&prod.product_id) || prod.edition_ids.iter().any(|id| gp.in_pc(id)),
                );
                row.in_console_game_pass = Some(
                    gp.in_console(&prod.product_id)
                        || prod.edition_ids.iter().any(|id| gp.in_console(id)),
                );
            }
            row.play_anywhere = Some(prod.play_anywhere);
            row.xbox_product_id = Some(prod.product_id);
            row.xbox_store_title = Some(prod.title);
            row.platforms = prod.platforms;
            row.console_generations = prod.console_generations;
            row.disc_generation_supported = Some(prod.disc_generation_supported);
            if !prod.disc_generation_supported && row.notes.is_none() {
                row.notes = Some(
                            "Xbox Store listing appears to be legacy backward-compatibility rather than Xbox One / Series X|S.".into(),
                        );
            }
        }

        if let Some(history) = played_history {
            let played_by_id = row
                .xbox_product_id
                .as_deref()
                .is_some_and(|pid| history.iter().any(|h| h.product_id.as_deref() == Some(pid)));
            let played_by_name = check_played_one(query, history).status == "played";
            row.played_on_xbox = Some(played_by_id || played_by_name);
        }

        row.pc_playable_if_converted = match (row.d2d_status.as_str(), row.play_anywhere) {
            ("converts", Some(xpa)) => Some(xpa),
            ("does_not_convert", _) => Some(false),
            _ => None,
        };
        rows.push(row);
    }

    let counts = D2dCounts {
        converts: rows.iter().filter(|r| r.d2d_status == "converts").count() as u32,
        converts_and_play_anywhere: rows
            .iter()
            .filter(|r| r.pc_playable_if_converted == Some(true))
            .count() as u32,
        in_game_pass: rows
            .iter()
            .filter(|r| r.in_pc_game_pass == Some(true) || r.in_console_game_pass == Some(true))
            .count() as u32,
        already_played_on_xbox: rows
            .iter()
            .filter(|r| r.played_on_xbox == Some(true))
            .count() as u32,
        edition_dependent: rows
            .iter()
            .filter(|r| r.d2d_status == "edition_dependent")
            .count() as u32,
        does_not_convert: rows
            .iter()
            .filter(|r| r.d2d_status == "does_not_convert")
            .count() as u32,
        ambiguous: rows.iter().filter(|r| r.d2d_status == "ambiguous").count() as u32,
        not_in_dataset: rows
            .iter()
            .filter(|r| r.d2d_status == "not_in_dataset")
            .count() as u32,
    };

    rows.sort_by_key(|row| match (row.d2d_status.as_str(), row.play_anywhere) {
        ("converts", Some(true)) => 0,
        ("converts", _) => 1,
        ("edition_dependent", _) => 2,
        ("ambiguous", _) => 3,
        ("unconfirmed", _) => 4,
        ("does_not_convert", _) => 5,
        _ => 6,
    });

    let (disclaimer, dataset_configured, dataset_source, dataset_retrieved, dataset_title_count) =
        match dataset {
            Some(ds) => (
                ds.disclaimer(),
                !ds.titles.is_empty(),
                ds.source.clone(),
                ds.retrieved.clone(),
                ds.titles.len() as u32,
            ),
            None => (
                FIXED_DISCLAIMER.to_string(),
                false,
                "unconfigured".to_string(),
                "none".to_string(),
                0,
            ),
        };

    Ok(D2dReport {
        disclaimer,
        dataset_configured,
        dataset_source,
        dataset_retrieved,
        dataset_title_count,
        market: market.into(),
        game_pass_loaded: game_pass.is_some(),
        xbox_library_checked: played_history.is_some(),
        store_enriched_count,
        counts,
        returned: rows.len() as u32,
        truncated,
        rows,
    })
}

fn match_dataset_one(query: &str, dataset: &Dataset) -> D2dRow {
    let mut hits: Vec<(Confidence, &DatasetTitle)> = dataset
        .titles
        .iter()
        .filter_map(|title| compare(query, &title.name).map(|conf| (conf, title)))
        .collect();
    hits.sort_by(|left, right| right.0.cmp(&left.0).then(left.1.name.cmp(&right.1.name)));

    let high: Vec<_> = hits
        .iter()
        .filter(|(conf, _)| *conf == Confidence::High)
        .collect();
    if high.len() == 1 {
        return row_from_hit(query, high[0].1, Confidence::High);
    }
    if high.len() > 1 {
        // Multiple edition entries (e.g. X1 and Series X) with identical verdict agree!
        let first_verdict = high[0].1.normalized_verdict();
        if high
            .iter()
            .all(|(_, t)| t.normalized_verdict() == first_verdict)
        {
            return row_from_hit(query, high[0].1, Confidence::High);
        }
        return D2dRow {
            query: query.to_string(),
            d2d_status: "edition_dependent".into(),
            dataset_title: Some(high[0].1.name.clone()),
            match_confidence: Some("high".into()),
            play_anywhere: high.iter().find_map(|(_, t)| t.play_anywhere),
            pc_playable_if_converted: None,
            in_pc_game_pass: None,
            in_console_game_pass: None,
            played_on_xbox: None,
            xbox_product_id: None,
            xbox_store_title: None,
            platforms: Vec::new(),
            console_generations: Vec::new(),
            disc_generation_supported: None,
            notes: Some(
                "multiple Xbox disc editions in dataset have different conversion verdicts".into(),
            ),
        };
    }

    let medium: Vec<_> = hits
        .iter()
        .filter(|(conf, _)| *conf == Confidence::Medium)
        .collect();
    if medium.len() == 1 {
        return row_from_hit(query, medium[0].1, Confidence::Medium);
    }
    if !hits.is_empty() {
        return D2dRow {
            query: query.to_string(),
            d2d_status: "ambiguous".into(),
            dataset_title: None,
            match_confidence: None,
            play_anywhere: None,
            pc_playable_if_converted: None,
            in_pc_game_pass: None,
            in_console_game_pass: None,
            played_on_xbox: None,
            xbox_product_id: None,
            xbox_store_title: None,
            platforms: Vec::new(),
            console_generations: Vec::new(),
            disc_generation_supported: None,
            notes: Some("multiple dataset titles matched; specify full edition name".into()),
        };
    }

    D2dRow {
        query: query.to_string(),
        d2d_status: "not_in_dataset".into(),
        dataset_title: None,
        match_confidence: None,
        play_anywhere: None,
        pc_playable_if_converted: None,
        in_pc_game_pass: None,
        in_console_game_pass: None,
        played_on_xbox: None,
        xbox_product_id: None,
        xbox_store_title: None,
        platforms: Vec::new(),
        console_generations: Vec::new(),
        disc_generation_supported: None,
        notes: None,
    }
}

fn row_from_hit(query: &str, hit: &DatasetTitle, conf: Confidence) -> D2dRow {
    let status = hit.normalized_verdict();
    D2dRow {
        query: query.to_string(),
        d2d_status: status.into(),
        dataset_title: Some(hit.name.clone()),
        match_confidence: Some(conf.as_str().into()),
        play_anywhere: hit.play_anywhere,
        pc_playable_if_converted: match (status, hit.play_anywhere) {
            ("converts", Some(xpa)) => Some(xpa),
            ("does_not_convert", _) => Some(false),
            _ => None,
        },
        in_pc_game_pass: None,
        in_console_game_pass: None,
        played_on_xbox: None,
        xbox_product_id: None,
        xbox_store_title: None,
        platforms: Vec::new(),
        console_generations: Vec::new(),
        disc_generation_supported: None,
        notes: hit.notes.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_dataset() -> Dataset {
        Dataset {
            source: "user-supplied".into(),
            retrieved: "2026-11-21".into(),
            disclaimer: String::new(),
            titles: vec![
                DatasetTitle {
                    name: "Hot Wheels Monster Trucks: Stunt Mayhem".into(),
                    verdict: "converts".into(),
                    play_anywhere: Some(true),
                    publisher: None,
                    notes: None,
                },
                DatasetTitle {
                    name: "Alan Wake 2".into(),
                    verdict: "converts".into(),
                    play_anywhere: Some(false),
                    publisher: None,
                    notes: None,
                },
                DatasetTitle {
                    name: "Armored Core VI: Fires of Rubicon".into(),
                    verdict: "does_not_convert".into(),
                    play_anywhere: Some(false),
                    publisher: None,
                    notes: None,
                },
            ],
        }
    }

    #[tokio::test]
    async fn ranks_converts_and_play_anywhere_first() {
        let titles = vec![
            "Armored Core VI: Fires of Rubicon".to_string(),
            "Unknown Indie".to_string(),
            "Alan Wake 2".to_string(),
            "Hot Wheels Monster Trucks: Stunt Mayhem".to_string(),
        ];
        let report = evaluate_d2d(
            &titles,
            Some(&sample_dataset()),
            None,
            None,
            None,
            "US",
            "en-US",
        )
        .await
        .unwrap();
        assert_eq!(report.counts.converts, 2);
        assert_eq!(report.counts.converts_and_play_anywhere, 1);
        assert_eq!(report.counts.does_not_convert, 1);
        assert_eq!(report.counts.not_in_dataset, 1);
        assert_eq!(
            report.rows[0].query,
            "Hot Wheels Monster Trucks: Stunt Mayhem"
        );
        assert_eq!(report.rows[0].pc_playable_if_converted, Some(true));
        assert_eq!(report.rows[1].query, "Alan Wake 2");
        assert_eq!(report.rows[1].pc_playable_if_converted, Some(false));
        assert!(report.disclaimer.contains("Not an official Microsoft"));
    }

    #[tokio::test]
    async fn conflicting_editions_report_edition_dependent() {
        let ds = Dataset {
            source: "user-supplied".into(),
            retrieved: "2026-11-21".into(),
            disclaimer: String::new(),
            titles: vec![
                DatasetTitle {
                    name: "Example Game (X1)".into(),
                    verdict: "converts".into(),
                    play_anywhere: None,
                    publisher: None,
                    notes: None,
                },
                DatasetTitle {
                    name: "Example Game (Xbox Series X|S)".into(),
                    verdict: "does_not_convert".into(),
                    play_anywhere: None,
                    publisher: None,
                    notes: None,
                },
            ],
        };
        let report = evaluate_d2d(
            &["Example Game".into()],
            Some(&ds),
            None,
            None,
            None,
            "US",
            "en-US",
        )
        .await
        .unwrap();
        assert_eq!(report.rows[0].d2d_status, "edition_dependent");
        assert_eq!(report.counts.edition_dependent, 1);
    }
}
