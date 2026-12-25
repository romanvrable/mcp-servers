use std::{collections::HashMap, time::Duration};

pub mod taxonomy;
pub mod write;

use mcp_common::text::truncate;
use reqwest::{
    Client, RequestBuilder, Response, StatusCode,
    header::{AUTHORIZATION, HeaderValue},
    redirect::Policy,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::sync::Mutex;
use url::Url;

use self::taxonomy::TaxonKind;

const READER: &[&str] = &["reader", "api", "0"];
const READ_STATE: &str = "user/-/state/com.google/read";
const STARRED_STATE: &str = "user/-/state/com.google/starred";
const ITEM_PREFIX: &str = "tag:google.com,2005:reader/item/";
const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
const MAX_CONTENT_CHARS: usize = 16_000;

pub struct FreshRssClient {
    http: Client,
    api_url: Url,
    username: String,
    api_password: String,
    default_category: String,
    authorization: Mutex<Option<HeaderValue>>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
pub struct Subscriptions {
    pub subscriptions: Vec<Subscription>,
}

#[derive(Clone, Deserialize, Serialize, JsonSchema)]
pub struct Subscription {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub categories: Vec<Category>,
    #[serde(default, rename = "url", skip_serializing)]
    #[schemars(skip)]
    source_url: Option<String>,
}

#[derive(Clone, Deserialize, Serialize, JsonSchema)]
pub struct Category {
    pub id: String,
    pub label: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
pub struct UnreadCounts {
    #[serde(alias = "max")]
    pub total: u64,
    #[serde(alias = "unreadcounts")]
    pub counts: Vec<UnreadCount>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
pub struct UnreadCount {
    pub id: String,
    pub count: u64,
}

#[derive(Default, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ArticleFilter {
    #[default]
    All,
    Unread,
    Starred,
}

#[derive(Deserialize, JsonSchema)]
pub struct ArticleQuery {
    /// Exact feed ID such as feed/42. Do not combine with category or label.
    pub feed_id: Option<String>,
    /// Exact feed category name from freshrss_list_taxonomy.
    pub category: Option<String>,
    /// Exact article label name from freshrss_list_taxonomy.
    pub label: Option<String>,
    /// Article state to include. Defaults to all.
    #[serde(default)]
    pub filter: ArticleFilter,
    /// Number of articles per page. Defaults to 20.
    #[schemars(range(min = 1, max = 100))]
    pub limit: Option<u16>,
    /// Pass the previous page's continuation with the same filter and scope.
    pub continuation: Option<String>,
}

#[derive(Serialize, JsonSchema)]
pub struct ArticlePage {
    pub articles: Vec<Article>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub continuation: Option<String>,
}

#[derive(Serialize, JsonSchema)]
pub struct Article {
    pub id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// Unix timestamp in seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub published: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub feed_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub feed_title: Option<String>,
    pub read: bool,
    pub starred: bool,
}

#[derive(Serialize, JsonSchema)]
pub struct ArticleDetail {
    #[serde(flatten)]
    pub article: Article,
    /// Untrusted HTML already stored by FreshRSS; this can be an excerpt.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_html: Option<String>,
    pub content_truncated: bool,
}

#[derive(Deserialize)]
struct Stream {
    items: Vec<Entry>,
    continuation: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ItemRefs {
    item_refs: Vec<ItemRef>,
    continuation: Option<String>,
}

#[derive(Deserialize)]
struct ItemRef {
    id: String,
}

#[derive(Deserialize)]
struct Entry {
    id: String,
    #[serde(default)]
    title: String,
    author: Option<String>,
    published: Option<i64>,
    origin: Option<Origin>,
    #[serde(default)]
    alternate: Vec<Link>,
    #[serde(default)]
    canonical: Vec<Link>,
    #[serde(default)]
    categories: Vec<String>,
    summary: Option<Content>,
    content: Option<Content>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Origin {
    stream_id: Option<String>,
    title: Option<String>,
}

#[derive(Deserialize)]
struct Link {
    href: String,
}

#[derive(Deserialize)]
struct Content {
    content: String,
}

impl Entry {
    fn into_article(self) -> Article {
        let Origin {
            stream_id: feed_id,
            title: feed_title,
        } = self.origin.unwrap_or(Origin {
            stream_id: None,
            title: None,
        });
        let url = self
            .alternate
            .into_iter()
            .chain(self.canonical)
            .map(|link| link.href)
            .find(|href| {
                Url::parse(href).is_ok_and(|url| {
                    matches!(url.scheme(), "https" | "http")
                        && url.username().is_empty()
                        && url.password().is_none()
                })
            });
        Article {
            id: self.id,
            title: self.title,
            url,
            author: self.author,
            published: self.published,
            feed_id,
            feed_title,
            read: self.categories.iter().any(|tag| tag == READ_STATE),
            starred: self.categories.iter().any(|tag| tag == STARRED_STATE),
        }
    }

    fn into_detail(mut self) -> ArticleDetail {
        let content = self.summary.take().or(self.content.take());
        let content_truncated = content
            .as_ref()
            .is_some_and(|content| content.content.chars().nth(MAX_CONTENT_CHARS).is_some());
        ArticleDetail {
            article: self.into_article(),
            content_html: content.map(|content| {
                if content_truncated {
                    truncate(&content.content, MAX_CONTENT_CHARS)
                } else {
                    content.content
                }
            }),
            content_truncated,
        }
    }
}

impl FreshRssClient {
    pub fn new(
        api_url: Url,
        username: String,
        api_password: String,
        default_category: String,
    ) -> anyhow::Result<Self> {
        let http = Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(25))
            .redirect(Policy::none())
            .user_agent(concat!("freshrss-mcp/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self {
            http,
            api_url,
            username,
            api_password,
            default_category,
            authorization: Mutex::new(None),
        })
    }

    pub async fn subscriptions(&self) -> Result<Subscriptions, String> {
        self.get(&["subscription", "list"]).await
    }

    pub async fn unread_counts(&self) -> Result<UnreadCounts, String> {
        self.get(&["unread-count"]).await
    }

    pub async fn articles(&self, query: ArticleQuery) -> Result<ArticlePage, String> {
        let limit = query.limit.unwrap_or(20);
        if !(1..=100).contains(&limit) {
            return Err("limit must be between 1 and 100".into());
        }
        if let Some(token) = query.continuation.as_deref()
            && parse_decimal_id(token).is_none()
        {
            return Err("continuation must be a token from a previous page".into());
        }
        let taxon = match (&query.feed_id, &query.category, &query.label) {
            (None, Some(name), None) => Some((TaxonKind::Category, name)),
            (None, None, Some(name)) => Some((TaxonKind::Label, name)),
            (_, None, None) => None,
            _ => return Err("choose only one of feed_id, category, or label".into()),
        };
        let mut url = self.reader_endpoint(if taxon.is_some() {
            &["stream", "items", "ids"]
        } else {
            &["stream", "contents"]
        });
        let stream_id = if let Some((kind, name)) = taxon {
            Some(self.taxonomy().await?.stream_id(kind, name)?.to_owned())
        } else {
            let mut segments = url.path_segments_mut().expect("HTTP URL");
            if let Some(feed) = query.feed_id.as_deref() {
                segments.extend(["feed", feed_id_segment(feed)?]);
            } else {
                segments.extend(["user", "-", "state", "com.google", "reading-list"]);
            }
            None
        };
        {
            let mut params = url.query_pairs_mut();
            params.append_pair("n", &limit.to_string());
            if let Some(stream_id) = stream_id.as_deref() {
                params.append_pair("s", stream_id);
            }
            match query.filter {
                ArticleFilter::All => {}
                ArticleFilter::Unread => {
                    params.append_pair("xt", READ_STATE);
                }
                ArticleFilter::Starred => {
                    params.append_pair("it", STARRED_STATE);
                }
            }
            if let Some(continuation) = query.continuation.as_deref() {
                params.append_pair("c", continuation);
            }
        }
        if stream_id.is_some() {
            let page: ItemRefs = self.get_json(|| self.http.get(url.clone())).await?;
            let ids: Vec<_> = page
                .item_refs
                .into_iter()
                .take(usize::from(limit))
                .map(|item| {
                    parse_decimal_id(&item.id).ok_or("FreshRSS returned an invalid article ID")
                })
                .collect::<Result<_, _>>()?;
            let mut entries = self.entries_by_ids(&ids).await?;
            return Ok(ArticlePage {
                articles: ids
                    .into_iter()
                    .filter_map(|id| entries.remove(&id))
                    .map(Entry::into_article)
                    .collect(),
                continuation: page.continuation.filter(|token| !token.is_empty()),
            });
        }
        let stream: Stream = self.get_json(|| self.http.get(url.clone())).await?;
        Ok(ArticlePage {
            articles: stream.items.into_iter().map(Entry::into_article).collect(),
            continuation: stream.continuation.filter(|token| !token.is_empty()),
        })
    }

    pub async fn article(&self, id: &str) -> Result<ArticleDetail, String> {
        if parse_article_id(id).is_none() {
            return Err("article_id must be an ID from freshrss_list_articles".into());
        }
        let url = self.reader_endpoint(&["stream", "items", "contents"]);
        let stream: Stream = self
            .get_json(|| self.http.post(url.clone()).form(&[("i", id)]))
            .await?;
        stream
            .items
            .into_iter()
            .next()
            .map(Entry::into_detail)
            .ok_or_else(|| "FreshRSS did not find that article".into())
    }

    async fn entries_by_ids(&self, ids: &[i64]) -> Result<HashMap<i64, Entry>, String> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let fields: Vec<_> = ids.iter().map(|id| ("i", id.to_string())).collect();
        let url = self.reader_endpoint(&["stream", "items", "contents"]);
        let stream: Stream = self
            .get_json(|| self.http.post(url.clone()).form(&fields))
            .await?;
        stream
            .items
            .into_iter()
            .map(|item| {
                let id =
                    parse_article_id(&item.id).ok_or("FreshRSS returned an invalid article ID")?;
                Ok((id, item))
            })
            .collect()
    }

    fn endpoint<'a>(&self, segments: impl IntoIterator<Item = &'a str>) -> Url {
        let mut url = self.api_url.clone();
        url.path_segments_mut().expect("HTTP URL").extend(segments);
        url
    }

    fn reader_endpoint(&self, segments: &[&str]) -> Url {
        self.endpoint(READER.iter().chain(segments).copied())
    }

    async fn get<T: DeserializeOwned>(&self, segments: &[&str]) -> Result<T, String> {
        let url = self.reader_endpoint(segments);
        self.get_json(|| self.http.get(url.clone()).query(&[("output", "json")]))
            .await
    }

    async fn authorization(&self) -> Result<HeaderValue, String> {
        let mut authorization = self.authorization.lock().await;
        if let Some(header) = authorization.as_ref() {
            return Ok(header.clone());
        }
        let response = send(
            self.http
                .post(self.endpoint(["accounts", "ClientLogin"]))
                .form(&[
                    ("Email", self.username.as_str()),
                    ("Passwd", self.api_password.as_str()),
                ]),
        )
        .await?;
        let bytes = read_limited(check_status(response)?, 16 * 1024).await?;
        let value = std::str::from_utf8(&bytes)
            .ok()
            .and_then(|body| body.lines().find_map(|line| line.strip_prefix("Auth=")))
            .filter(|auth| !auth.is_empty() && !auth.chars().any(char::is_whitespace))
            .and_then(|token| HeaderValue::from_str(&format!("GoogleLogin auth={token}")).ok())
            .ok_or("FreshRSS did not return a valid Google Reader token; check FRESHRSS_URL")?;
        let mut header = value;
        header.set_sensitive(true);
        *authorization = Some(header.clone());
        Ok(header)
    }

    async fn get_json<T: DeserializeOwned>(
        &self,
        request: impl Fn() -> RequestBuilder,
    ) -> Result<T, String> {
        let response = self.get_authenticated(request).await?;
        let bytes = read_limited(response, MAX_RESPONSE_BYTES).await?;
        serde_json::from_slice(&bytes)
            .map_err(|_| "FreshRSS returned an unexpected API response; check FRESHRSS_URL".into())
    }

    // Used only by semantically read-only requests. Writes are not replayed.
    async fn get_authenticated(
        &self,
        request: impl Fn() -> RequestBuilder,
    ) -> Result<Response, String> {
        let header = self.authorization().await?;
        let mut response = send(request().header(AUTHORIZATION, header.clone())).await?;
        if response.status() == StatusCode::UNAUTHORIZED {
            drop(response);
            {
                let mut cached = self.authorization.lock().await;
                if cached.as_ref() == Some(&header) {
                    *cached = None;
                }
            }
            response = send(request().header(AUTHORIZATION, self.authorization().await?)).await?;
        }
        check_status(response)
    }
}

fn parse_decimal_id(value: &str) -> Option<i64> {
    if value.is_empty() || value.len() > 19 || value.starts_with('0') {
        return None;
    }
    if !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse::<i64>().ok()
}

fn parse_article_id(value: &str) -> Option<i64> {
    if let Some(hex) = value.strip_prefix(ITEM_PREFIX) {
        if hex.len() > 16 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        i64::from_str_radix(hex, 16).ok().filter(|id| *id > 0)
    } else {
        parse_decimal_id(value)
    }
}

fn feed_id_segment(feed: &str) -> Result<&str, String> {
    feed.strip_prefix("feed/")
        .filter(|id| parse_decimal_id(id).is_some())
        .ok_or_else(|| {
            "feed_id must be an ID from freshrss_list_subscriptions, such as feed/42".into()
        })
}

async fn send(request: RequestBuilder) -> Result<Response, String> {
    request.send().await.map_err(|error| {
        if error.is_timeout() {
            "FreshRSS request timed out".into()
        } else {
            "could not connect to FreshRSS; check the URL, network and TLS certificate".into()
        }
    })
}

fn check_status(response: Response) -> Result<Response, String> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    if status.is_redirection() {
        return Err("FreshRSS redirected the API request; use a direct API URL without a browser login gateway".into());
    }
    Err(match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            "FreshRSS rejected API access; check the username, API password and API access setting"
                .into()
        }
        StatusCode::NOT_FOUND => {
            "FreshRSS API path not found; check the base URL or /api/greader.php endpoint".into()
        }
        StatusCode::SERVICE_UNAVAILABLE => {
            "FreshRSS API is unavailable; check that API access is enabled".into()
        }
        _ => format!("FreshRSS API returned HTTP {}", status.as_u16()),
    })
}

async fn read_limited(mut response: Response, limit: usize) -> Result<Vec<u8>, String> {
    let oversized = || "FreshRSS response is too large; try a smaller article page".to_owned();
    if response.content_length().is_some_and(|n| n > limit as u64) {
        return Err(oversized());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "could not read the FreshRSS API response")?
    {
        if chunk.len() > limit - body.len() {
            return Err(oversized());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}
