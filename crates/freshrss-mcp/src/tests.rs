use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{
    Form, Json, Router,
    extract::{Query, Request, State},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Value, json};
use tokio::{net::TcpListener, task::JoinHandle};
use tokio_util::sync::CancellationToken;

use crate::{FreshRssClient, FreshRssMcp, config::api_url, router};

mod organization;

const ITEM: &str = "tag:google.com,2005:reader/item/0000000000000042";
const TEST_PASSWORD: &str = "test & + password";
const FOLDER: &str = "News / R&D caf\u{00e9}";

#[test]
fn normalizes_base_and_api_urls() {
    for value in [
        "https://rss.example.com/news%20feeds/",
        "https://rss.example.com/news%20feeds/api",
        "https://rss.example.com/news%20feeds/api/",
        "\nhttps://rss.example.com/news%20feeds/api/greader.php/\r\n",
    ] {
        assert_eq!(
            api_url(value, false).unwrap().as_str(),
            "https://rss.example.com/news%20feeds/api/greader.php"
        );
    }
}

#[test]
fn rejects_unsafe_or_malformed_api_urls() {
    for value in [
        "https://user:secret@rss.example.com",
        "https://rss.example.com/?token=secret",
        "https://rss.example.com/api/greader.php%0A%0A",
        "https://rss.example.com/api/\ngreader.php",
        "https://rss.example.com/api/fever.php",
        "https://rss.example.com/api/greader.php/accounts/ClientLogin",
        "http://rss.example.com",
    ] {
        assert!(api_url(value, false).is_err());
    }
    assert!(api_url("http://rss.example.com", true).is_ok());
}

async fn start(app: Router) -> (String, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), task)
}

fn fixture_client(base_url: &str) -> FreshRssClient {
    FreshRssClient::new(
        api_url(base_url, false).unwrap(),
        "test-reader".into(),
        TEST_PASSWORD.into(),
        "Uncategorized".into(),
    )
    .unwrap()
}

fn entry(summary: String) -> Value {
    json!({
        "id": ITEM,
        "title": "Weekly news",
        "published": 1720000000,
        "categories": ["user/-/state/com.google/starred"],
        "origin": {"streamId": "feed/42", "title": "Example feed"},
        "alternate": [{"href": "https://news.example.com/story"}],
        "summary": {"content": summary}
    })
}

async fn login(
    State(logins): State<Arc<AtomicUsize>>,
    Form(fields): Form<HashMap<String, String>>,
) -> String {
    assert_eq!(fields["Email"], "test-reader");
    assert_eq!(fields["Passwd"], TEST_PASSWORD);
    let login = logins.fetch_add(1, Ordering::SeqCst) + 1;
    format!("SID=test-reader/{login}\r\nAuth=test-reader/{login}\r\n")
}

async fn authorized(request: Request, next: Next) -> Response {
    if request
        .headers()
        .get(header::AUTHORIZATION)
        .map(|v| v.as_bytes())
        == Some(b"GoogleLogin auth=test-reader/2")
    {
        next.run(request).await
    } else {
        StatusCode::UNAUTHORIZED.into_response()
    }
}

fn fresh_rss_fixture(logins: Arc<AtomicUsize>) -> Router {
    let reader = Router::new()
        .route(
            "/subscription/list",
            get(|Query(query): Query<HashMap<String, String>>| async move {
                assert_eq!(query["output"], "json");
                Json(json!({
                    "subscriptions": [
                        {
                            "id": "feed/42",
                            "title": "Example feed",
                            "url": "https://feeds.example.com/xml",
                            "categories": [{"id": "user/-/label/News", "label": "News"}]
                        }
                    ]
                }))
            }),
        )
        .route(
            "/unread-count",
            get(|| async {
                Json(json!({"max": 6, "unreadcounts": [{"id": "feed/42", "count": 6}]}))
            }),
        )
        .route(
            "/tag/list",
            get(|| async {
                Json(json!({"tags":[
                    {"id": format!("user/-/label/{FOLDER}"), "type":"folder"},
                    {"id": "user/-/label/Empty", "type":"folder"},
                    {"id": "user/-/label/Topic", "type":"tag"},
                    {"id": "user/-/state/com.google/starred"}
                ]}))
            }),
        )
        .route(
            "/stream/items/ids",
            get(|Query(query): Query<HashMap<String, String>>| async move {
                assert_eq!(query["s"], format!("user/-/label/{FOLDER}"));
                assert_eq!(query["n"], "1");
                assert_eq!(query["c"], "456");
                assert_eq!(query["xt"], "user/-/state/com.google/read");
                Json(json!({"itemRefs":[{"id":"66"}],"continuation":"991"}))
            }),
        )
        .route(
            "/stream/contents/feed/42",
            get(|Query(query): Query<HashMap<String, String>>| async move {
                assert_eq!(query["n"], "3");
                assert_eq!(query["xt"], "user/-/state/com.google/read");
                assert_eq!(query["c"], "456");
                Json(json!({"items": [entry("<p>Stored content</p>".into())], "continuation": "789"}))
            }),
        )
        .route(
            "/stream/contents/user/-/state/com.google/reading-list",
            get(|Query(query): Query<HashMap<String, String>>| async move {
                assert_eq!(query["n"], "20");
                assert_eq!(query["it"], "user/-/state/com.google/starred");
                Json(json!({"items": []}))
            }),
        )
        .route(
            "/stream/items/contents",
            post(|Form(fields): Form<HashMap<String, String>>| async move {
                assert!(matches!(fields["i"].as_str(), ITEM | "66"));
                Json(json!({"items": [entry("\u{00e9}".repeat(16_001))]}))
            }),
        )
        .layer(middleware::from_fn(authorized));
    Router::new().nest(
        "/news/api/greader.php",
        Router::new()
            .route("/accounts/ClientLogin", post(login))
            .with_state(logins)
            .nest("/reader/api/0", reader),
    )
}

async fn mcp_json(response: reqwest::Response) -> Value {
    let response = response.error_for_status().unwrap();
    let content_type = response.headers()[header::CONTENT_TYPE]
        .to_str()
        .unwrap()
        .to_owned();
    let body = response.text().await.unwrap();
    let [message]: [String; 1] = mcp_common::proxy::json_messages(&content_type, &body)
        .try_into()
        .expect("one MCP response");
    serde_json::from_str(&message).unwrap()
}

#[tokio::test]
async fn serves_read_only_tools_with_freshrss_auth_filters_and_pagination() {
    let logins = Arc::new(AtomicUsize::new(0));
    let (fixture, fixture_task) = start(fresh_rss_fixture(logins.clone())).await;
    let cancellation = CancellationToken::new();
    let (mcp, mcp_task) = start(router(
        FreshRssMcp::new(fixture_client(&format!("{fixture}/news/")), false),
        vec!["127.0.0.1".into()],
        &cancellation,
    ))
    .await;
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let post = || {
        http.post(format!("{mcp}/mcp"))
            .header(header::ACCEPT, "application/json, text/event-stream")
    };
    let init = post()
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": {"name": "test", "version": "1"}
            }
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let session = init.headers()["mcp-session-id"].clone();
    let init = mcp_json(init).await;
    assert_eq!(init["result"]["serverInfo"]["name"], "freshrss-mcp");
    let protocol = init["result"]["protocolVersion"].as_str().unwrap();
    let session_post = || {
        post()
            .header("mcp-session-id", session.clone())
            .header("mcp-protocol-version", protocol)
    };
    session_post()
        .json(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();

    let list = mcp_json(
        session_post()
            .json(&json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 5);
    assert!(
        tools
            .iter()
            .all(|tool| tool["annotations"]["readOnlyHint"] == true)
    );

    let call = |id, name, args| {
        session_post().json(&json!({
            "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": {"name": name, "arguments": args}
        }))
    };
    let mut results = Vec::new();
    for (id, name, args) in [
        (3, "freshrss_list_subscriptions", json!({})),
        (4, "freshrss_unread_counts", json!({})),
        (
            5,
            "freshrss_list_articles",
            json!({
                "feed_id": "feed/42", "filter": "unread", "limit": 3, "continuation": "456"
            }),
        ),
        (6, "freshrss_list_articles", json!({"filter": "starred"})),
        (7, "freshrss_get_article", json!({"article_id": ITEM})),
        (8, "freshrss_list_taxonomy", json!({})),
        (
            9,
            "freshrss_list_articles",
            json!({"category": FOLDER, "filter": "unread", "limit": 1, "continuation": "456"}),
        ),
    ] {
        let result = mcp_json(call(id, name, args).send().await.unwrap()).await;
        assert!(
            result["result"]["structuredContent"].is_object(),
            "{result}"
        );
        results.push(result["result"]["structuredContent"].clone());
    }
    assert_eq!(
        results[0]["subscriptions"][0]["categories"][0]["label"],
        "News"
    );
    assert_eq!(results[1]["total"], 6);
    assert_eq!(results[1]["counts"][0]["id"], "feed/42");
    assert_eq!(results[2]["articles"][0]["id"], ITEM);
    assert_eq!(results[2]["articles"][0]["feed_id"], "feed/42");
    assert_eq!(results[2]["articles"][0]["read"], false);
    assert_eq!(results[2]["articles"][0]["starred"], true);
    assert!(results[2]["articles"][0].get("content_html").is_none());
    assert_eq!(results[2]["continuation"], "789");
    assert_eq!(results[3]["articles"], json!([]));
    assert_eq!(
        results[4]["content_html"].as_str().unwrap().chars().count(),
        16_000
    );
    assert_eq!(results[4]["content_truncated"], true);
    assert!(results[0]["subscriptions"][0].get("url").is_none());
    assert_eq!(results[5]["categories"][1]["name"], "Empty");
    assert_eq!(results[5]["article_labels"][0]["name"], "Topic");
    assert_eq!(results[6]["articles"][0]["id"], ITEM);
    assert_eq!(results[6]["continuation"], "991");
    assert_eq!(logins.load(Ordering::SeqCst), 2);

    let result = mcp_json(
        call(10, "freshrss_list_articles", json!({"limit": 101}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(result["result"]["isError"], true);
    let denied = mcp_json(
        call(
            11,
            "freshrss_set_article_state",
            json!({"article_ids": [ITEM], "read": true}),
        )
        .send()
        .await
        .unwrap(),
    )
    .await;
    assert!(denied["error"].is_object() || denied["result"]["isError"] == true);

    cancellation.cancel();
    mcp_task.abort();
    fixture_task.abort();
}

#[tokio::test]
async fn refuses_to_forward_credentials_to_an_interactive_login() {
    let redirects = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route(
            "/api/greader.php/accounts/ClientLogin",
            post(|| async {
                (
                    StatusCode::TEMPORARY_REDIRECT,
                    [(header::LOCATION, "/sign-in")],
                )
            }),
        )
        .route(
            "/sign-in",
            post(|State(hits): State<Arc<AtomicUsize>>| async move {
                hits.fetch_add(1, Ordering::SeqCst);
                StatusCode::OK
            }),
        )
        .with_state(redirects.clone());
    let (base, task) = start(app).await;
    let error = fixture_client(&base).subscriptions().await.err().unwrap();
    assert!(error.contains("browser login gateway"));
    assert!(!error.contains(TEST_PASSWORD));
    assert_eq!(redirects.load(Ordering::SeqCst), 0);
    task.abort();
}
