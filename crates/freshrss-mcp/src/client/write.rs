use std::{collections::HashSet, str};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use url::{Host, Url};

use super::{
    Entry, FreshRssClient, ITEM_PREFIX, READ_STATE, STARRED_STATE, Subscription, check_status,
    feed_id_segment, parse_article_id, read_limited, send,
    taxonomy::{LABEL_PREFIX, TaxonKind, Taxonomy},
};
use reqwest::header::AUTHORIZATION;

const MAX_ARTICLES: usize = 25;
const MAX_NAME_BYTES: usize = 191;
const ACTION_RESPONSE_LIMIT: usize = 16 * 1024;
const SUBSCRIBE: &[&str] = &["subscription", "quickadd"];
const EDIT_SUBSCRIPTION: &[&str] = &["subscription", "edit"];

#[derive(Deserialize, JsonSchema)]
pub struct SubscribeArgs {
    /// An explicit public HTTP(S) feed URL without embedded credentials.
    pub feed_url: String,
    /// Optional custom feed title.
    pub title: Option<String>,
    /// Optional exact category name. Otherwise FreshRSS uses its default category.
    pub category: Option<String>,
    /// Allow creating the named category if it does not already exist. Defaults to false.
    #[serde(default)]
    pub create_if_missing: bool,
}

#[derive(Deserialize, JsonSchema)]
pub struct MoveFeedArgs {
    /// Exact subscription ID, such as feed/42.
    pub feed_id: String,
    /// Exact destination category name.
    pub category: String,
    /// Allow creating the destination category if it does not already exist. Defaults to false.
    #[serde(default)]
    pub create_if_missing: bool,
}

#[derive(Deserialize, JsonSchema)]
pub struct RenameFeedArgs {
    /// Exact subscription ID, such as feed/42.
    pub feed_id: String,
    pub title: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct RenameCategoryArgs {
    /// Exact category name from freshrss_list_taxonomy.
    pub category: String,
    pub new_name: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct ArticleStateArgs {
    /// Exact article IDs from freshrss_list_articles. Unknown IDs are reported and skipped.
    #[schemars(length(min = 1, max = 25))]
    pub article_ids: Vec<String>,
    /// Set true to mark read or false to mark unread. Omit to leave unchanged.
    pub read: Option<bool>,
    /// Set true to star or false to unstar. Omit to leave unchanged.
    pub starred: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ArticleLabelArgs {
    /// Exact article IDs from freshrss_list_articles. Unknown IDs are reported and skipped.
    #[schemars(length(min = 1, max = 25))]
    pub article_ids: Vec<String>,
    pub label: String,
    /// True applies the label; false removes it from these articles only.
    pub applied: bool,
    /// Allow creating a new label when applying it. Defaults to false.
    #[serde(default)]
    pub create_if_missing: bool,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ChangeStatus {
    Updated,
    Unchanged,
    NotFound,
    NotApplied,
    Unverified,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FeedStatus {
    Added,
    AlreadySubscribed,
    Updated,
    Unchanged,
    Partial,
    Unverified,
}

#[derive(Serialize, JsonSchema)]
pub struct FeedChange {
    pub status: FeedStatus,
    pub feed_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subscription: Option<Subscription>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

#[derive(Serialize, JsonSchema)]
pub struct CategoryChange {
    pub status: ChangeStatus,
    pub category: String,
    pub new_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

#[derive(Serialize, JsonSchema)]
pub struct ArticleChanges {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub articles: Vec<ArticleChange>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

#[derive(Serialize, JsonSchema)]
pub struct ArticleChange {
    pub article_id: String,
    pub status: ChangeStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub starred: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label_applied: Option<bool>,
}

struct TagChange<'a> {
    tag: &'a str,
    applied: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct QuickAdd {
    num_results: u8,
    stream_id: Option<String>,
}

impl FreshRssClient {
    pub async fn subscribe(&self, args: SubscribeArgs) -> Result<FeedChange, String> {
        let url = feed_url(&args.feed_url)?;
        let category = args.category.as_deref().map(write_name).transpose()?;
        let title = args.title.as_deref().map(write_name).transpose()?;
        if args.create_if_missing && category.is_none() {
            return Err("provide a category when using create_if_missing".into());
        }
        let subscriptions = self.subscriptions().await?.subscriptions;
        if let Some(feed) = by_url(subscriptions.iter(), &url) {
            return Ok(existing_feed(feed));
        }
        if let Some(title) = title {
            ensure_feed_title_available(&subscriptions, None, title)?;
        }
        if let Some(category) = category {
            check_destination(&self.taxonomy().await?, category, args.create_if_missing)?;
        }

        let response = self
            .post_write(SUBSCRIBE, &[("quickadd", url.as_str())])
            .await;
        let feed_id = response
            .as_ref()
            .ok()
            .and_then(|bytes| serde_json::from_slice::<QuickAdd>(bytes).ok())
            .filter(|result| result.num_results == 1)
            .and_then(|result| result.stream_id)
            .filter(|id| feed_id_segment(id).is_ok());
        let Some(feed_id) = feed_id else {
            if let Ok(subscriptions) = self.subscriptions().await
                && let Some(feed) = by_url(subscriptions.subscriptions.iter(), &url)
            {
                let mut existing = existing_feed(feed);
                existing.warning = Some("The add was not confirmed, but the feed is now present. No follow-up edit was attempted.".into());
                return Ok(existing);
            }
            let reason = response.err().unwrap_or_else(|| {
                "FreshRSS did not confirm a new subscription; the URL may be invalid or already subscribed".into()
            });
            return Err(format!("{reason}. Check subscriptions before retrying."));
        };

        let before = match self.find_feed(&feed_id).await {
            Ok(Some(feed)) => feed,
            _ => {
                return Ok(FeedChange {
                    status: FeedStatus::Unverified,
                    feed_id,
                    subscription: None,
                    warning: Some("FreshRSS returned a new feed ID, but the subscription could not be read back. No follow-up edit was attempted.".into()),
                });
            }
        };
        let mut change = self.edit_feed(before, category, title).await;
        change.status = match change.status {
            FeedStatus::Updated | FeedStatus::Unchanged => FeedStatus::Added,
            _ => FeedStatus::Partial,
        };
        Ok(change)
    }

    pub async fn move_feed(&self, args: MoveFeedArgs) -> Result<FeedChange, String> {
        feed_id_segment(&args.feed_id)?;
        let category = write_name(&args.category)?;
        let before = self
            .find_feed(&args.feed_id)
            .await?
            .ok_or("subscription not found")?;
        check_destination(&self.taxonomy().await?, category, args.create_if_missing)?;
        Ok(self.edit_feed(before, Some(category), None).await)
    }

    pub async fn rename_feed(&self, args: RenameFeedArgs) -> Result<FeedChange, String> {
        feed_id_segment(&args.feed_id)?;
        let title = write_name(&args.title)?;
        let subscriptions = self.subscriptions().await?.subscriptions;
        let before = subscriptions
            .iter()
            .find(|feed| feed.id == args.feed_id)
            .ok_or("subscription not found")?;
        if !title_matches(&before.title, title) {
            ensure_feed_title_available(&subscriptions, Some(&args.feed_id), title)?;
        }
        let before = subscriptions
            .into_iter()
            .find(|feed| feed.id == args.feed_id)
            .expect("feed checked above");
        Ok(self.edit_feed(before, None, Some(title)).await)
    }

    pub async fn rename_category(
        &self,
        args: RenameCategoryArgs,
    ) -> Result<CategoryChange, String> {
        let category = write_name(&args.category)?;
        let new_name = write_name(&args.new_name)?;
        let default = write_name(&self.default_category).map_err(
            |_| "set FRESHRSS_MCP_DEFAULT_CATEGORY to the default category's displayed name",
        )?;
        let taxonomy = self.taxonomy().await?;
        if !taxonomy.exists(TaxonKind::Category, default) {
            return Err("cannot identify the default category; set FRESHRSS_MCP_DEFAULT_CATEGORY to its displayed name".into());
        }
        if [category, new_name]
            .iter()
            .any(|name| [default, "Uncategorized"].contains(name))
        {
            return Err("the default category cannot be renamed or used as a new name".into());
        }
        let stream = taxonomy.stream_id(TaxonKind::Category, category)?;
        if taxonomy.exists(TaxonKind::Label, category) {
            return Err("an article label shares the source category name".into());
        }
        let result = |status, warning| CategoryChange {
            status,
            category: category.to_owned(),
            new_name: new_name.to_owned(),
            warning,
        };
        if category == new_name {
            return Ok(result(ChangeStatus::Unchanged, None));
        }
        if taxonomy.exists(TaxonKind::Category, new_name)
            || taxonomy.exists(TaxonKind::Label, new_name)
        {
            return Err("a category or article label already has the new name".into());
        }
        let before = self.subscriptions().await?;
        let destination = format!("{LABEL_PREFIX}{new_name}");
        let token = self.action_token().await?;
        let warning = self
            .post_ok(
                &["rename-tag"],
                &[("T", &token), ("s", stream), ("dest", &destination)],
            )
            .await
            .err();
        match tokio::try_join!(self.taxonomy(), self.subscriptions()) {
            Ok((after, subscriptions))
                if !after.exists(TaxonKind::Category, category)
                    && after.exists(TaxonKind::Category, new_name)
                    && members(&before.subscriptions, category)
                        == members(&subscriptions.subscriptions, new_name) =>
            {
                Ok(result(ChangeStatus::Updated, warning))
            }
            _ => Ok(result(
                ChangeStatus::Unverified,
                Some(warning.unwrap_or_else(|| {
                    "FreshRSS did not confirm the new name and existing visible feed membership"
                        .into()
                })),
            )),
        }
    }

    pub async fn set_article_state(
        &self,
        args: ArticleStateArgs,
    ) -> Result<ArticleChanges, String> {
        let ids = article_ids(&args.article_ids)?;
        let changes: Vec<_> = [(READ_STATE, args.read), (STARRED_STATE, args.starred)]
            .into_iter()
            .filter_map(|(tag, state)| state.map(|applied| TagChange { tag, applied }))
            .collect();
        if changes.is_empty() {
            return Err("provide read, starred, or both".into());
        }
        self.change_article_tags(ids, &changes, None).await
    }

    pub async fn set_article_label(
        &self,
        args: ArticleLabelArgs,
    ) -> Result<ArticleChanges, String> {
        let ids = article_ids(&args.article_ids)?;
        let name = write_name(&args.label)?;
        if args.create_if_missing && !args.applied {
            return Err("create_if_missing is only valid when applying a label".into());
        }
        let taxonomy = self.taxonomy().await?;
        if taxonomy.exists(TaxonKind::Category, name) {
            return Err(
                "a feed category shares that name; choose an unambiguous article label".into(),
            );
        }
        if !taxonomy.exists(TaxonKind::Label, name) && !args.create_if_missing {
            return Err(
                "article label not found; use create_if_missing when applying a new label".into(),
            );
        }
        let tag = format!("{LABEL_PREFIX}{name}");
        self.change_article_tags(
            ids,
            &[TagChange {
                tag: &tag,
                applied: args.applied,
            }],
            Some(name),
        )
        .await
    }

    async fn find_feed(&self, id: &str) -> Result<Option<Subscription>, String> {
        Ok(self
            .subscriptions()
            .await?
            .subscriptions
            .into_iter()
            .find(|feed| feed.id == id))
    }

    async fn edit_feed(
        &self,
        before: Subscription,
        category: Option<&str>,
        title: Option<&str>,
    ) -> FeedChange {
        let id = before.id.clone();
        let needs_category = category.filter(|name| !is_in_category(&before, name));
        let needs_title = title.filter(|name| !title_matches(&before.title, name));
        if needs_category.is_none() && needs_title.is_none() {
            return FeedChange {
                status: FeedStatus::Unchanged,
                feed_id: id,
                subscription: Some(before),
                warning: None,
            };
        }
        let label = needs_category.map(|name| format!("{LABEL_PREFIX}{name}"));
        let mut fields = vec![("ac", "edit"), ("s", id.as_str())];
        fields.extend(label.as_deref().map(|name| ("a", name)));
        fields.extend(needs_title.map(|name| ("t", name)));
        let warning = self.post_ok(EDIT_SUBSCRIPTION, &fields).await.err();
        let after = self.find_feed(&id).await.ok().flatten();
        let verified = after.as_ref().is_some_and(|feed| {
            category.map_or_else(
                || {
                    feed.categories
                        .iter()
                        .map(|c| &c.id)
                        .eq(before.categories.iter().map(|c| &c.id))
                },
                |name| is_in_category(feed, name),
            ) && title.map_or_else(
                || feed.title == before.title,
                |name| title_matches(&feed.title, name),
            )
        });
        FeedChange {
            status: if verified {
                FeedStatus::Updated
            } else {
                FeedStatus::Unverified
            },
            feed_id: id,
            subscription: after,
            warning: if verified {
                warning
            } else {
                Some(warning.unwrap_or_else(|| {
                    "FreshRSS did not confirm the requested subscription change".into()
                }))
            },
        }
    }

    async fn change_article_tags(
        &self,
        ids: Vec<i64>,
        changes: &[TagChange<'_>],
        label: Option<&str>,
    ) -> Result<ArticleChanges, String> {
        let matches = |entry: &Entry| {
            changes
                .iter()
                .all(|change| has_tag(entry, change.tag) == change.applied)
        };
        let before = self.entries_by_ids(&ids).await?;
        let targets: Vec<_> = ids
            .iter()
            .copied()
            .filter(|id| before.get(id).is_some_and(|entry| !matches(entry)))
            .collect();
        let mut warning = None;
        let mut after = None;
        if !targets.is_empty() {
            let token = self.action_token().await?;
            let decimal: Vec<_> = targets.iter().map(i64::to_string).collect();
            let mut fields = vec![("T", token.as_str())];
            fields.extend(decimal.iter().map(|id| ("i", id.as_str())));
            fields.extend(
                changes
                    .iter()
                    .map(|change| (if change.applied { "a" } else { "r" }, change.tag)),
            );
            warning = self.post_ok(&["edit-tag"], &fields).await.err();
            match self.entries_by_ids(&targets).await {
                Ok(entries) => after = Some(entries),
                Err(_) => {
                    warning.get_or_insert_with(|| {
                        "FreshRSS article state could not be read back".into()
                    });
                }
            }
        }
        let label_id = label.map(|name| format!("{LABEL_PREFIX}{name}"));
        let articles = ids
            .into_iter()
            .map(|id| {
                let (status, entry) = match before.get(&id) {
                    None => (ChangeStatus::NotFound, None),
                    Some(entry) if matches(entry) => (ChangeStatus::Unchanged, Some(entry)),
                    Some(_) => match after.as_ref().and_then(|after| after.get(&id)) {
                        Some(entry) if matches(entry) => (ChangeStatus::Updated, Some(entry)),
                        Some(entry) => (ChangeStatus::NotApplied, Some(entry)),
                        None => (ChangeStatus::Unverified, None),
                    },
                };
                ArticleChange {
                    article_id: format!("{ITEM_PREFIX}{id:016x}"),
                    status,
                    read: entry.map(|entry| has_tag(entry, READ_STATE)),
                    starred: entry.map(|entry| has_tag(entry, STARRED_STATE)),
                    label_applied: entry
                        .zip(label_id.as_deref())
                        .map(|(entry, tag)| has_tag(entry, tag)),
                }
            })
            .collect();
        Ok(ArticleChanges {
            label: label.map(str::to_owned),
            articles,
            warning,
        })
    }

    async fn action_token(&self) -> Result<String, String> {
        let url = self.reader_endpoint(&["token"]);
        let response = self
            .get_authenticated(|| self.http.get(url.clone()))
            .await?;
        let bytes = read_limited(response, ACTION_RESPONSE_LIMIT).await?;
        let token = str::from_utf8(&bytes).unwrap_or_default().trim();
        if !(1..=128).contains(&token.len())
            || !token.bytes().all(|byte| byte.is_ascii_alphanumeric())
        {
            return Err("FreshRSS did not return a valid action token".into());
        }
        Ok(token.to_owned())
    }

    async fn post_ok(&self, path: &[&str], fields: &[(&str, &str)]) -> Result<(), String> {
        let body = self.post_write(path, fields).await?;
        if str::from_utf8(&body).is_ok_and(|body| body.trim() == "OK") {
            Ok(())
        } else {
            Err("FreshRSS did not acknowledge the write; check the resulting state".into())
        }
    }

    async fn post_write(&self, path: &[&str], fields: &[(&str, &str)]) -> Result<Vec<u8>, String> {
        let header = self.authorization().await?;
        let response = send(
            self.http
                .post(self.reader_endpoint(path))
                .header(AUTHORIZATION, header)
                .form(fields),
        )
        .await
        .map_err(|error| format!("{error}; the write was not retried"))?;
        read_limited(check_status(response)?, ACTION_RESPONSE_LIMIT).await
    }
}

fn feed_url(value: &str) -> Result<Url, String> {
    let value = value.trim();
    let message =
        "feed_url must be a public HTTP(S) URL without embedded credentials or a fragment";
    if value.len() > 4096 || value.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(message.into());
    }
    let url = Url::parse(value).map_err(|_| message)?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(message.into());
    }
    // FreshRSS enforces destination and redirect safety when it resolves and retrieves the feed.
    let Some(Host::Domain(host)) = url.host() else {
        return Err(message.into());
    };
    let host = host.trim_end_matches('.');
    if !host.contains('.')
        || [".localhost", ".local", ".internal", ".lan", ".home.arpa"]
            .iter()
            .any(|suffix| host.ends_with(suffix))
    {
        return Err(message.into());
    }
    Ok(url)
}

fn write_name(name: &str) -> Result<&str, String> {
    let name = name.trim();
    let encoded_len: usize = name
        .chars()
        .map(|c| match c {
            '&' => 5,
            '<' | '>' => 4,
            '"' => 6,
            _ => c.len_utf8(),
        })
        .sum();
    if name.is_empty() || encoded_len > MAX_NAME_BYTES || name.chars().any(char::is_control) {
        return Err("names and titles must be nonempty, fit FreshRSS's 191-byte limit, and contain no control characters".into());
    }
    Ok(name)
}

fn title_matches(observed: &str, requested: &str) -> bool {
    if observed == requested {
        return true;
    }
    // Google Reader subscription listings replace some punctuation for compatibility.
    requested
        .chars()
        .map(|c| match c {
            '&' | '<' | '>' | '"' | '^' | '?' | '\\' | '/' | ',' | ';' => {
                char::from_u32(u32::from(c) + 0xfee0).expect("valid fullwidth character")
            }
            '\'' => '\u{2019}',
            other => other,
        })
        .eq(observed.chars())
}

fn ensure_feed_title_available(
    feeds: &[Subscription],
    id: Option<&str>,
    title: &str,
) -> Result<(), String> {
    if feeds
        .iter()
        .any(|feed| Some(feed.id.as_str()) != id && title_matches(&feed.title, title))
    {
        return Err("another subscription already has that title".into());
    }
    Ok(())
}

fn check_destination(taxonomy: &Taxonomy, name: &str, create: bool) -> Result<(), String> {
    if taxonomy.exists(TaxonKind::Label, name) {
        return Err("an article label shares that name; choose an unambiguous category".into());
    }
    if !create && !taxonomy.exists(TaxonKind::Category, name) {
        return Err("category not found; use create_if_missing to create it".into());
    }
    Ok(())
}

fn is_in_category(feed: &Subscription, name: &str) -> bool {
    matches!(feed.categories.as_slice(), [category] if category.label == name)
}

fn members<'a>(feeds: &'a [Subscription], name: &str) -> HashSet<&'a str> {
    feeds
        .iter()
        .filter(|feed| is_in_category(feed, name))
        .map(|feed| feed.id.as_str())
        .collect()
}

fn by_url<'a>(
    mut feeds: impl Iterator<Item = &'a Subscription>,
    url: &Url,
) -> Option<&'a Subscription> {
    feeds.find(|feed| {
        feed.source_url
            .as_deref()
            .and_then(|url| Url::parse(url).ok())
            .as_ref()
            == Some(url)
    })
}

fn existing_feed(feed: &Subscription) -> FeedChange {
    FeedChange {
        status: FeedStatus::AlreadySubscribed,
        feed_id: feed.id.clone(),
        subscription: Some(feed.clone()),
        warning: None,
    }
}

fn article_ids(values: &[String]) -> Result<Vec<i64>, String> {
    if !(1..=MAX_ARTICLES).contains(&values.len()) {
        return Err("provide between 1 and 25 article IDs".into());
    }
    let mut seen = HashSet::new();
    let mut ids = Vec::with_capacity(values.len());
    for value in values {
        let id =
            parse_article_id(value).ok_or("article_ids must be IDs from freshrss_list_articles")?;
        if !seen.insert(id) {
            return Err("article IDs must be distinct".into());
        }
        ids.push(id);
    }
    Ok(ids)
}

fn has_tag(entry: &Entry, tag: &str) -> bool {
    entry.categories.iter().any(|category| category == tag)
}
