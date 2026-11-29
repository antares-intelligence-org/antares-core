//! The order of Query Subscriptions (ETSI GS CIM 009 V1.9.1 clause 5.8.4.4: "list all the existing
//! subscriptions up to the limit", with the pagination of clause 5.5.9). Neither clause names an
//! order, so Antares Core keeps one that pagination can rely on: subscriptions are listed in
//! identifier order, on both stores and across a restart of the SQLite store, so the pages of an
//! unchanged set are disjoint and together list every subscription once. Generated identifiers,
//! created in an order unrelated to their identifiers; no notification is sent.

use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::memory::MemoryStore;
use crate::store::{EntityStore, SqliteStore, sqlite::SqliteOptions};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use tower::ServiceExt;

fn generated(seed: u64, n: usize) -> Vec<u64> {
    let mut x = seed.wrapping_mul(1_181_783_497_276_652_981).wrapping_add(7_046_029_254_386_353_131);
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        })
        .collect()
}

fn sqlite(path: &Path) -> Arc<dyn EntityStore> {
    let options =
        SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: std::time::Duration::from_secs(30) };
    Arc::new(SqliteStore::open(path, options).unwrap())
}

fn app(store: Arc<dyn EntityStore>) -> crate::http::App {
    let ld = Ld::new(false, std::time::Duration::from_secs(1), 2).unwrap();
    crate::http::app(AppState::new(ld, store, "http://localhost".into(), Limits::default(), false))
}

async fn call(app: &crate::http::App, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("Content-Type", "application/json")
        .body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn listed(app: &crate::http::App, query: &str) -> Vec<String> {
    let (status, body) = call(app, "GET", &format!("/ngsi-ld/v1/subscriptions?{query}"), None).await;
    assert_eq!(status, StatusCode::OK, "{query}: {body}");
    body.as_array().unwrap().iter().map(|s| s["id"].as_str().unwrap().to_string()).collect()
}

/// Creates `n` subscriptions with generated identifiers in generated order; returns them sorted.
async fn create(app: &crate::http::App, seed: u64, n: usize) -> Vec<String> {
    let ids: Vec<String> = generated(seed, n).iter().map(|x| format!("urn:ngsi-ld:Subscription:{:016x}", x)).collect();
    for id in &ids {
        let sub = json!({"id": id, "type": "Subscription", "entities": [{"type": "Hive"}],
            "notification": {"endpoint": {"uri": "http://127.0.0.1:1/n"}}});
        assert_eq!(call(app, "POST", "/ngsi-ld/v1/subscriptions", Some(sub)).await.0, StatusCode::CREATED);
    }
    let mut sorted = ids.clone();
    sorted.sort();
    assert_ne!(sorted, ids, "the creation order differs from the identifier order");
    sorted
}

async fn check_pages(app: &crate::http::App, expected: &[String], what: &str) {
    assert_eq!(listed(app, "limit=1000").await, expected, "{what}: the order");
    for limit in 1..=4 {
        let mut paged = Vec::new();
        for offset in (0..expected.len()).step_by(limit) {
            paged.extend(listed(app, &format!("limit={limit}&offset={offset}")).await);
        }
        assert_eq!(paged, expected, "{what}: pages of {limit}");
    }
}

#[tokio::test]
async fn subscriptions_are_listed_in_identifier_order_and_pages_are_stable() {
    for seed in [3_u64, 19, 101] {
        let memory = app(Arc::new(MemoryStore::in_memory()));
        let expected = create(&memory, seed, 9).await;
        check_pages(&memory, &expected, &format!("memory seed={seed}")).await;

        let path = std::env::temp_dir().join(format!("antares-sub-order-{}.db", uuid::Uuid::new_v4()));
        let first = app(sqlite(&path));
        assert_eq!(create(&first, seed, 9).await, expected);
        check_pages(&first, &expected, &format!("sqlite seed={seed}")).await;
        drop(first);
        let reopened = app(sqlite(&path));
        check_pages(&reopened, &expected, &format!("sqlite reopened seed={seed}")).await;
        drop(reopened);
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
        }
    }
}
