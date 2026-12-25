use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::FreshRssClient;

pub const LABEL_PREFIX: &str = "user/-/label/";

#[derive(Serialize, JsonSchema)]
pub struct Taxonomy {
    pub categories: Vec<Taxon>,
    pub article_labels: Vec<Taxon>,
}

#[derive(Serialize, JsonSchema)]
pub struct Taxon {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Copy)]
pub(super) enum TaxonKind {
    Category,
    Label,
}

#[derive(Deserialize)]
struct TagList {
    tags: Vec<Tag>,
}

#[derive(Deserialize)]
struct Tag {
    id: String,
    #[serde(rename = "type")]
    kind: Option<String>,
}

impl FreshRssClient {
    pub async fn taxonomy(&self) -> Result<Taxonomy, String> {
        let TagList { tags } = self.get(&["tag", "list"]).await?;
        let mut taxonomy = Taxonomy {
            categories: Vec::new(),
            article_labels: Vec::new(),
        };
        for Tag { id, kind } in tags {
            let Some(name) = id
                .strip_prefix(LABEL_PREFIX)
                .filter(|name| !name.is_empty())
            else {
                continue;
            };
            let list = match kind.as_deref() {
                Some("folder") => &mut taxonomy.categories,
                Some("tag") => &mut taxonomy.article_labels,
                _ => continue,
            };
            list.push(Taxon {
                name: name.to_owned(),
                id,
            });
        }
        Ok(taxonomy)
    }
}

impl Taxonomy {
    pub(super) fn exists(&self, kind: TaxonKind, name: &str) -> bool {
        self.find(kind, name).is_some()
    }

    fn find(&self, kind: TaxonKind, name: &str) -> Option<&Taxon> {
        match kind {
            TaxonKind::Category => &self.categories,
            TaxonKind::Label => &self.article_labels,
        }
        .iter()
        .find(|item| item.name == name)
    }

    pub(super) fn stream_id(&self, kind: TaxonKind, name: &str) -> Result<&str, String> {
        if matches!(kind, TaxonKind::Label) && self.exists(TaxonKind::Category, name) {
            return Err(
                "a category shares that label's name; FreshRSS cannot distinguish the streams"
                    .into(),
            );
        }
        self.find(kind, name)
            .map(|item| item.id.as_str())
            .ok_or_else(|| match kind {
                TaxonKind::Category => {
                    "category not found; use a name from freshrss_list_taxonomy".into()
                }
                TaxonKind::Label => {
                    "article label not found; use a name from freshrss_list_taxonomy".into()
                }
            })
    }
}
