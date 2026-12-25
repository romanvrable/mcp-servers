use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
};

use axum::{
    Router,
    body::to_bytes,
    extract::Request,
    http::{Method, StatusCode, header},
    response::IntoResponse,
};
use serde_json::{Value, json};
use tokio::task::JoinHandle;

use super::{ITEM, TEST_PASSWORD, fixture_client, start};
use crate::client::{
    FreshRssClient,
    write::{
        ArticleLabelArgs, ArticleStateArgs, MoveFeedArgs, RenameCategoryArgs, RenameFeedArgs,
        SubscribeArgs,
    },
};

const READER: &str = "/api/greader.php/reader/api/0/";
const TOKEN: &str = "fixtureToken";
const SUBSCRIBE: &str = "subscription/quickadd";
const SUBSCRIPTIONS: &str = "subscription/list";
const EDIT: &str = "subscription/edit";
const TAXONOMY: &str = "tag/list";
const ITEMS: &str = "stream/items/contents";
const READ: &str = "user/-/state/com.google/read";
const STAR: &str = "user/-/state/com.google/starred";
const FEED_URL: &str = "https://feeds.example.com/news?key=fixture-private";

type StepQueues = HashMap<&'static str, VecDeque<Step>>;
type Steps = Arc<Mutex<StepQueues>>;

struct Step {
    fields: Option<Vec<(&'static str, &'static str)>>,
    status: StatusCode,
    body: String,
}

fn get(path: &'static str, body: Value) -> (&'static str, Step) {
    response(path, None, StatusCode::OK, body.to_string())
}

fn post(
    path: &'static str,
    fields: &[(&'static str, &'static str)],
    body: impl Into<String>,
) -> (&'static str, Step) {
    response(path, Some(fields.to_vec()), StatusCode::OK, body)
}

fn response(
    path: &'static str,
    fields: Option<Vec<(&'static str, &'static str)>>,
    status: StatusCode,
    body: impl Into<String>,
) -> (&'static str, Step) {
    (
        path,
        Step {
            fields,
            status,
            body: body.into(),
        },
    )
}

async fn fixture(
    steps: impl IntoIterator<Item = (&'static str, Step)>,
) -> (FreshRssClient, Steps, JoinHandle<()>) {
    let mut queues = StepQueues::new();
    for (path, step) in steps {
        queues.entry(path).or_default().push_back(step);
    }
    let steps = Arc::new(Mutex::new(queues));
    let pending = steps.clone();
    let (addr, task) = start(Router::new().fallback(move |req: Request| {
        let pending = pending.clone();
        async move {
            let (parts, body) = req.into_parts();
            let bytes = to_bytes(body, 200_000).await.unwrap();
            let actual: Vec<_> = url::form_urlencoded::parse(&bytes).collect();
            if parts.uri.path() == "/api/greader.php/accounts/ClientLogin" {
                assert_eq!(parts.method, Method::POST);
                assert_eq!(
                    actual,
                    [
                        ("Email".into(), "test-reader".into()),
                        ("Passwd".into(), TEST_PASSWORD.into())
                    ]
                );
                return "Auth=test-reader/verified-token\n".into_response();
            }
            assert_eq!(
                parts.headers[header::AUTHORIZATION],
                "GoogleLogin auth=test-reader/verified-token"
            );
            let path = parts.uri.path().strip_prefix(READER).unwrap();
            let step = pending
                .lock()
                .unwrap()
                .get_mut(path)
                .and_then(VecDeque::pop_front)
                .unwrap_or_else(|| panic!("unexpected FreshRSS request to {path}"));
            if let Some(expected) = step.fields {
                assert_eq!(parts.method, Method::POST);
                let actual: Vec<_> = actual
                    .iter()
                    .map(|(key, value)| (key.as_ref(), value.as_ref()))
                    .collect();
                assert_eq!(actual, expected);
            } else {
                assert_eq!(parts.method, Method::GET);
            }
            (step.status, step.body).into_response()
        }
    }))
    .await;
    (fixture_client(&addr), steps, task)
}

fn subscriptions(title: &str, folder: &str) -> Value {
    json!({"subscriptions":[{"id":"feed/42", "url": FEED_URL, "title": title,
        "categories":[{"id":format!("user/-/label/{folder}"), "label":folder}]}]})
}

fn folders(names: &[&str]) -> Value {
    let mut tags = vec![
        json!({"id":"user/-/label/Uncategorized", "type":"folder"}),
        json!({"id":"user/-/label/Topic", "type":"tag"}),
    ];
    tags.extend(
        names
            .iter()
            .map(|name| json!({"id":format!("user/-/label/{name}"), "type":"folder"})),
    );
    json!({"tags":tags})
}

#[tokio::test]
async fn verifies_feed_organization_and_reports_partial_subscription_without_replaying() {
    let (client, steps, task) = fixture([
        get(SUBSCRIPTIONS, json!({"subscriptions":[]})),
        get(TAXONOMY, folders(&[])),
        post(
            SUBSCRIBE,
            &[("quickadd", FEED_URL)],
            r#"{"numResults":1,"streamId":"feed/42"}"#,
        ),
        get(SUBSCRIPTIONS, subscriptions("Fixture", "Uncategorized")),
        response(
            EDIT,
            Some(vec![
                ("ac", "edit"),
                ("s", "feed/42"),
                ("a", "user/-/label/News"),
            ]),
            StatusCode::INTERNAL_SERVER_ERROR,
            TEST_PASSWORD,
        ),
        get(SUBSCRIPTIONS, subscriptions("Fixture", "Uncategorized")),
        get(SUBSCRIPTIONS, subscriptions("Fixture", "Uncategorized")),
        get(SUBSCRIPTIONS, subscriptions("Fixture", "Uncategorized")),
        get(TAXONOMY, folders(&[])),
        get(SUBSCRIPTIONS, subscriptions("Fixture", "Uncategorized")),
        get(TAXONOMY, folders(&[])),
        post(
            EDIT,
            &[("ac", "edit"), ("s", "feed/42"), ("a", "user/-/label/News")],
            "OK",
        ),
        get(SUBSCRIPTIONS, subscriptions("Fixture", "News")),
        get(SUBSCRIPTIONS, subscriptions("Fixture", "News")),
        post(
            EDIT,
            &[("ac", "edit"), ("s", "feed/42"), ("t", "R&D")],
            "OK",
        ),
        get(SUBSCRIPTIONS, subscriptions("R\u{ff06}D", "News")),
        get(TAXONOMY, folders(&["News"])),
        get(SUBSCRIPTIONS, subscriptions("R\u{ff06}D", "News")),
        response("token", None, StatusCode::OK, format!("{TOKEN}\n")),
        post(
            "rename-tag",
            &[
                ("T", TOKEN),
                ("s", "user/-/label/News"),
                ("dest", "user/-/label/Reading"),
            ],
            "OK",
        ),
        get(TAXONOMY, folders(&["Reading"])),
        get(SUBSCRIPTIONS, subscriptions("R\u{ff06}D", "Reading")),
        get(TAXONOMY, folders(&["Reading"])),
    ])
    .await;

    for bad_url in [
        "file:///tmp/test",
        "http://127.0.0.1/feed",
        "https://a:b@feeds.example.com/",
    ] {
        assert!(
            client
                .subscribe(SubscribeArgs {
                    feed_url: bad_url.into(),
                    category: None,
                    title: None,
                    create_if_missing: false,
                })
                .await
                .is_err()
        );
    }
    let add = SubscribeArgs {
        feed_url: FEED_URL.into(),
        category: Some("News".into()),
        title: None,
        create_if_missing: true,
    };
    let partial = json!(client.subscribe(add).await.unwrap());
    assert_eq!(partial["status"], "partial");
    assert_eq!(partial["feed_id"], "feed/42");
    let serialized = partial.to_string();
    assert!(!serialized.contains(TEST_PASSWORD) && !serialized.contains("fixture-private"));
    let duplicate = json!(
        client
            .subscribe(SubscribeArgs {
                feed_url: FEED_URL.into(),
                category: Some("Different".into()),
                title: Some("Different".into()),
                create_if_missing: true,
            })
            .await
            .unwrap()
    );
    assert_eq!(duplicate["status"], "already_subscribed");
    let collision = client
        .move_feed(MoveFeedArgs {
            feed_id: "feed/42".into(),
            category: "Topic".into(),
            create_if_missing: true,
        })
        .await;
    assert!(collision.is_err());
    let moved = json!(
        client
            .move_feed(MoveFeedArgs {
                feed_id: "feed/42".into(),
                category: "News".into(),
                create_if_missing: true,
            })
            .await
            .unwrap()
    );
    assert_eq!(moved["status"], "updated");
    assert_eq!(moved["subscription"]["categories"][0]["label"], "News");
    let renamed = json!(
        client
            .rename_feed(RenameFeedArgs {
                feed_id: "feed/42".into(),
                title: "R&D".into(),
            })
            .await
            .unwrap()
    );
    assert_eq!(renamed["status"], "updated");
    let category = json!(
        client
            .rename_category(RenameCategoryArgs {
                category: "News".into(),
                new_name: "Reading".into(),
            })
            .await
            .unwrap()
    );
    assert_eq!(category["status"], "updated");
    assert!(
        client
            .rename_category(RenameCategoryArgs {
                category: "Uncategorized".into(),
                new_name: "Renamed default".into(),
            })
            .await
            .is_err()
    );
    assert!(steps.lock().unwrap().values().all(VecDeque::is_empty));
    task.abort();
}

const SECOND: &str = "tag:google.com,2005:reader/item/0000000000000043";
const TOPIC: &str = "user/-/label/Topic";

fn article(id: &str, categories: &[&str]) -> Value {
    json!({"id": id, "title":"Fixture", "categories":categories})
}

fn item_read(fields: &[(&'static str, &'static str)], items: &[Value]) -> (&'static str, Step) {
    post(ITEMS, fields, json!({"items":items}).to_string())
}

#[tokio::test]
async fn writes_only_requested_tags_and_reports_per_article_read_back() {
    let (client, steps, task) = fixture([
        item_read(
            &[("i", "66"), ("i", "67"), ("i", "68")],
            &[article(ITEM, &[]), article(SECOND, &[])],
        ),
        response("token", None, StatusCode::OK, TOKEN),
        post(
            "edit-tag",
            &[
                ("T", TOKEN),
                ("i", "66"),
                ("i", "67"),
                ("a", READ),
                ("a", STAR),
            ],
            "OK",
        ),
        item_read(
            &[("i", "66"), ("i", "67")],
            &[article(ITEM, &[READ, STAR]), article(SECOND, &[READ])],
        ),
        item_read(&[("i", "66")], &[article(ITEM, &[READ, STAR])]),
        response("token", None, StatusCode::OK, TOKEN),
        post(
            "edit-tag",
            &[("T", TOKEN), ("i", "66"), ("r", READ), ("r", STAR)],
            "OK",
        ),
        item_read(&[("i", "66")], &[article(ITEM, &[])]),
        get(TAXONOMY, folders(&[])),
        item_read(&[("i", "66")], &[article(ITEM, &[])]),
        response("token", None, StatusCode::OK, TOKEN),
        post("edit-tag", &[("T", TOKEN), ("i", "66"), ("a", TOPIC)], "OK"),
        item_read(&[("i", "66")], &[article(ITEM, &[TOPIC])]),
        get(TAXONOMY, folders(&[])),
        item_read(&[("i", "66")], &[article(ITEM, &[TOPIC])]),
        response("token", None, StatusCode::OK, TOKEN),
        post("edit-tag", &[("T", TOKEN), ("i", "66"), ("r", TOPIC)], "OK"),
        item_read(&[("i", "66")], &[article(ITEM, &[])]),
    ])
    .await;

    assert!(
        client
            .set_article_state(ArticleStateArgs {
                article_ids: vec![ITEM.into(), "66".into()],
                read: Some(true),
                starred: None,
            })
            .await
            .is_err()
    );
    let result = json!(
        client
            .set_article_state(ArticleStateArgs {
                article_ids: vec![ITEM.into(), SECOND.into(), "68".into()],
                read: Some(true),
                starred: Some(true),
            })
            .await
            .unwrap()
    );
    assert_eq!(result["articles"][0]["status"], "updated");
    assert_eq!(result["articles"][0]["starred"], true);
    assert_eq!(result["articles"][1]["status"], "not_applied");
    assert_eq!(result["articles"][2]["status"], "not_found");
    let clear = json!(
        client
            .set_article_state(ArticleStateArgs {
                article_ids: vec!["66".into()],
                read: Some(false),
                starred: Some(false),
            })
            .await
            .unwrap()
    );
    assert_eq!(clear["articles"][0]["read"], false);
    assert_eq!(clear["articles"][0]["starred"], false);
    for applied in [true, false] {
        let label = json!(
            client
                .set_article_label(ArticleLabelArgs {
                    article_ids: vec![ITEM.into()],
                    label: "Topic".into(),
                    applied,
                    create_if_missing: false,
                })
                .await
                .unwrap()
        );
        assert_eq!(label["articles"][0]["status"], "updated");
        assert_eq!(label["articles"][0]["label_applied"], applied);
    }
    assert!(steps.lock().unwrap().values().all(VecDeque::is_empty));
    task.abort();
}
