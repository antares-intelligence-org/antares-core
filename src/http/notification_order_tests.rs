//! Notification order and Context Source notification uniqueness, as a subscriber sees them.
//!
//! - Changes to one entity reach a subscriber in the order they were committed, one delivery at a
//!   time (ETSI GS CIM 009 V1.9.1 clause 5.8.6 notifies each change; a subscriber that applies
//!   them in arrival order must end at the entity's state).
//! - A Context Source subscription without `timeInterval` and a matching registration, created in
//!   either order, give at most one initial notification about that registration (clause 5.11.7:
//!   on subscription for those that match then, `newlyMatching` for those that start matching
//!   later); here the work is admitted and the receiver answers, so exactly one arrives.
//!
//! The tests hold the notifier's queued work while the writes are made, so every change is
//! already committed when its notification work starts: that is the case in which the order and
//! the snapshot matter, and it does not depend on timing. Memory store and in-process SQLite;
//! notifications go to a receiver on 127.0.0.1 only; no context is fetched.

use super::csubscription_tests::{next, nothing, receiver};
use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::memory::MemoryStore;
use crate::store::{SqliteStore, sqlite::SqliteOptions};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tower::ServiceExt;

struct TempDb(Option<std::path::PathBuf>);

impl Drop for TempDb {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            for suffix in ["", "-wal", "-shm"] {
                let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
            }
        }
    }
}

/// A broker on the memory store or on a new SQLite file.
fn state(sqlite: bool) -> (AppState, TempDb) {
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    if !sqlite {
        let store = Arc::new(MemoryStore::in_memory());
        return (AppState::new(ld, store, "http://localhost".into(), Limits::default(), false), TempDb(None));
    }
    let path = std::env::temp_dir().join(format!("antares-notify-order-{}.db", uuid::Uuid::new_v4()));
    let options = SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: Duration::from_secs(30) };
    let store = Arc::new(SqliteStore::open(&path, options).unwrap());
    (AppState::new(ld, store, "http://localhost".into(), Limits::default(), false), TempDb(Some(path)))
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

/// One delivery as the receiver saw it: its body and when it arrived and was answered.
struct Seen {
    body: Value,
    arrived: Instant,
    answered: Instant,
}

/// A receiver on 127.0.0.1 that answers each notification after `hold`, so that a delivery
/// started before the previous one was answered would be seen overlapping it.
async fn slow_receiver(hold: Duration) -> (u16, mpsc::UnboundedReceiver<Seen>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let tx = tx.clone();
            tokio::spawn(async move {
                let mut raw = Vec::new();
                let mut buf = [0u8; 8192];
                let body = loop {
                    let text = String::from_utf8_lossy(&raw).to_string();
                    if let Some((head, body)) = text.split_once("\r\n\r\n") {
                        let length = head
                            .lines()
                            .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length: ").map(str::to_string))
                            .and_then(|v| v.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        if body.len() >= length {
                            break body.to_string();
                        }
                    }
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        break String::new();
                    }
                    raw.extend_from_slice(&buf[..n]);
                };
                let arrived = Instant::now();
                tokio::time::sleep(hold).await;
                let answered = Instant::now();
                let _ = socket
                    .write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await;
                let _ = tx.send(Seen { body: serde_json::from_str(&body).unwrap_or(Value::Null), arrived, answered });
            });
        }
    });
    (port, rx)
}

async fn take(rx: &mut mpsc::UnboundedReceiver<Seen>, n: usize) -> Vec<Seen> {
    let mut out = Vec::new();
    while out.len() < n {
        let got = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await;
        out.push(got.unwrap_or_else(|_| panic!("{} of {n} notifications", out.len())).unwrap());
    }
    // Nothing else arrives.
    assert!(tokio::time::timeout(Duration::from_millis(400), rx.recv()).await.is_err(), "an extra notification");
    out.sort_by_key(|s| s.arrived);
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn changes_to_one_entity_are_notified_in_commit_order_one_at_a_time() {
    for sqlite in [false, true] {
        let (state, _db) = state(sqlite);
        let app = crate::http::app(state.clone());
        let (port, mut rx) = slow_receiver(Duration::from_millis(60)).await;
        let sub = json!({"type": "Subscription", "entities": [{"type": "Valve"}], "watchedAttributes": ["level"],
            "notification": {"format": "keyValues", "attributes": ["level"],
                "endpoint": {"uri": format!("http://127.0.0.1:{port}/n")}}});
        assert_eq!(call(&app, "POST", "/ngsi-ld/v1/subscriptions", Some(sub)).await.0, StatusCode::CREATED);

        // Every change commits before any of its notification work starts.
        let held = state.notifier.hold.write().await;
        let id = "urn:ngsi-ld:Valve:v1";
        let entity = json!({"id": id, "type": "Valve", "level": {"type": "Property", "value": 0}});
        assert_eq!(call(&app, "POST", "/ngsi-ld/v1/entities", Some(entity)).await.0, StatusCode::CREATED);
        let levels = [7, 3, 9, 1, 4, 8, 2];
        for level in levels {
            let patch = json!({"level": {"type": "Property", "value": level}});
            let uri = format!("/ngsi-ld/v1/entities/{id}/attrs");
            assert_eq!(call(&app, "PATCH", &uri, Some(patch)).await.0, StatusCode::NO_CONTENT);
        }
        drop(held);

        let seen = take(&mut rx, levels.len() + 1).await;
        let order: Vec<i64> = seen.iter().map(|s| s.body["data"][0]["level"].as_i64().unwrap()).collect();
        let committed: Vec<i64> = std::iter::once(0).chain(levels).collect();
        assert_eq!(order, committed, "sqlite={sqlite}: arrival order is commit order");
        for pair in seen.windows(2) {
            assert!(pair[1].arrived >= pair[0].answered, "sqlite={sqlite}: a delivery overlapped the previous one");
        }
        // The subscription counted every delivery.
        let (_, stored) = call(&app, "GET", "/ngsi-ld/v1/subscriptions", None).await;
        assert_eq!(stored[0]["notification"]["timesSent"], json!(levels.len() + 1), "sqlite={sqlite}: {stored}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn changes_to_different_entities_still_go_out_concurrently() {
    let (state, _db) = state(false);
    let app = crate::http::app(state.clone());
    let (port, mut rx) = slow_receiver(Duration::from_millis(400)).await;
    let sub = json!({"type": "Subscription", "entities": [{"type": "Valve"}],
        "notification": {"format": "keyValues", "endpoint": {"uri": format!("http://127.0.0.1:{port}/n")}}});
    assert_eq!(call(&app, "POST", "/ngsi-ld/v1/subscriptions", Some(sub)).await.0, StatusCode::CREATED);
    let held = state.notifier.hold.write().await;
    for n in 0..4 {
        let entity = json!({"id": format!("urn:ngsi-ld:Valve:c{n}"), "type": "Valve", "level": {"type": "Property", "value": n}});
        assert_eq!(call(&app, "POST", "/ngsi-ld/v1/entities", Some(entity)).await.0, StatusCode::CREATED);
    }
    drop(held);
    let seen = take(&mut rx, 4).await;
    // Four entities, four lanes: the last delivery arrived before the first was answered.
    assert!(seen[3].arrived < seen[0].answered, "different entities were delivered one after another");
}

/// Creates a Context Source subscription to Ward entities and a registration for one Ward, in the
/// order given, while notification work is held; returns the notifications that follow.
async fn subscription_and_registration(sqlite: bool, subscription_first: bool) -> Vec<Value> {
    let (state, _db) = state(sqlite);
    let app = crate::http::app(state.clone());
    let (port, mut rx) = receiver().await;
    let sub = json!({"type": "Subscription", "entities": [{"type": "Ward"}],
        "notification": {"endpoint": {"uri": format!("http://127.0.0.1:{port}/n")}}});
    let reg = json!({"id": "urn:ngsi-ld:ContextSourceRegistration:w1", "type": "ContextSourceRegistration",
        "information": [{"entities": [{"type": "Ward", "id": "urn:ngsi-ld:Ward:a"}]}],
        "endpoint": "http://wards.example.invalid:1026"});
    let held = state.notifier.hold.write().await;
    let writes = [("/ngsi-ld/v1/csourceSubscriptions", sub), ("/ngsi-ld/v1/csourceRegistrations", reg)];
    let order = if subscription_first { [0, 1] } else { [1, 0] };
    for k in order {
        let (status, body) = call(&app, "POST", writes[k].0, Some(writes[k].1.clone())).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    }
    drop(held);
    let first = next(&mut rx).await;
    nothing(&mut rx).await;
    vec![first]
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subscription_and_a_registration_made_in_either_order_give_one_notification() {
    for sqlite in [false, true] {
        for subscription_first in [true, false] {
            let what = format!("sqlite={sqlite} subscription_first={subscription_first}");
            let notes = subscription_and_registration(sqlite, subscription_first).await;
            assert_eq!(notes.len(), 1, "{what}: {notes:?}");
            let note = &notes[0];
            assert_eq!(note["type"], "ContextSourceNotification", "{what}");
            assert_eq!(note["triggerReason"], "newlyMatching", "{what}");
            let ids: Vec<&str> = note["data"].as_array().unwrap().iter().filter_map(|r| r["id"].as_str()).collect();
            assert_eq!(ids, ["urn:ngsi-ld:ContextSourceRegistration:w1"], "{what}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn registration_changes_reach_a_context_source_subscriber_in_commit_order() {
    for sqlite in [false, true] {
        let (state, _db) = state(sqlite);
        let app = crate::http::app(state.clone());
        let (port, mut rx) = receiver().await;
        let sub = json!({"type": "Subscription", "entities": [{"type": "Ward"}],
            "notification": {"endpoint": {"uri": format!("http://127.0.0.1:{port}/n")}}});
        assert_eq!(call(&app, "POST", "/ngsi-ld/v1/csourceSubscriptions", Some(sub)).await.0, StatusCode::CREATED);
        nothing(&mut rx).await;
        let id = "urn:ngsi-ld:ContextSourceRegistration:w2";
        let held = state.notifier.hold.write().await;
        let reg = json!({"id": id, "type": "ContextSourceRegistration",
            "information": [{"entities": [{"type": "Ward"}]}], "endpoint": "http://wards.example.invalid:1026"});
        assert_eq!(call(&app, "POST", "/ngsi-ld/v1/csourceRegistrations", Some(reg)).await.0, StatusCode::CREATED);
        let uri = format!("/ngsi-ld/v1/csourceRegistrations/{id}");
        let patch = json!({"endpoint": "http://wards-2.example.invalid:1026"});
        assert_eq!(call(&app, "PATCH", &uri, Some(patch)).await.0, StatusCode::NO_CONTENT);
        assert_eq!(call(&app, "DELETE", &uri, None).await.0, StatusCode::NO_CONTENT);
        drop(held);
        let reasons: Vec<Value> = [next(&mut rx).await, next(&mut rx).await, next(&mut rx).await]
            .iter()
            .map(|n| n["triggerReason"].clone())
            .collect();
        nothing(&mut rx).await;
        assert_eq!(reasons, [json!("newlyMatching"), json!("updated"), json!("noLongerMatching")], "sqlite={sqlite}");
    }
}
