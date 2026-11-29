//! Context Source notification work: its place in the notification queue, the subscription its
//! outcome is recorded on, and the instant it is judged at.
//!
//! - Work for a Context Source subscription or registration change takes a place in the bounded
//!   notification queue before it copies anything; past the bound it is dropped and counted, as a
//!   change event is (`/health` reports both).
//! - The outcome of a delivery is recorded only on the subscription it was made for, not on a
//!   later one created with the same id. Work queued before a DELETE or PATCH is still delivered,
//!   as the subscription was at the commit that queued it.
//! - Expiry is judged at the commit of the write, so a registration and a subscription give the
//!   same notification whichever was written first.
//!
//! Nothing here waits for time to pass. The tests hold the notifier's queued work while the
//! writes are made, move the notifier's clock instead of sleeping, and before asserting that
//! something did not happen wait for the witness that it could no longer happen: every place in
//! the queue given back (`Notifier::drained`), which is after each delivery was answered and its
//! outcome settled. The receiver here records a notification before it answers it, so a
//! notification that was sent has been recorded by then. Memory store and in-process SQLite;
//! receivers on 127.0.0.1 only; no context is fetched.

use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::memory::MemoryStore;
use crate::store::{SqliteStore, sqlite::SqliteOptions};
use crate::subs::Outcome;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tower::ServiceExt;

const STORES: [bool; 2] = [false, true];
const CSUBS: &str = "/ngsi-ld/v1/csourceSubscriptions";
const CSRS: &str = "/ngsi-ld/v1/csourceRegistrations";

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

fn store_name(sqlite: bool) -> &'static str {
    if sqlite { "sqlite" } else { "memory" }
}

/// A broker on the memory store or on a new SQLite file, with a notification queue of `queue`.
fn state(sqlite: bool, queue: usize) -> (AppState, TempDb) {
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    let limits = Limits { notify_queue: queue, ..Limits::default() };
    if !sqlite {
        let store = Arc::new(MemoryStore::in_memory());
        return (AppState::new(ld, store, "http://localhost".into(), limits, false), TempDb(None));
    }
    let path = std::env::temp_dir().join(format!("antares-notify-admission-{}.db", uuid::Uuid::new_v4()));
    let options = SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: Duration::from_secs(30) };
    let store = Arc::new(SqliteStore::open(&path, options).unwrap());
    (AppState::new(ld, store, "http://localhost".into(), limits, false), TempDb(Some(path)))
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

async fn created(app: &crate::http::App, uri: &str, body: Value, what: &str) {
    let (status, answer) = call(app, "POST", uri, Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{what}: {answer}");
}

/// A receiver on 127.0.0.1 that records each notification before answering it 204.
async fn receiver() -> (u16, mpsc::UnboundedReceiver<Value>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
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
            let _ = tx.send(serde_json::from_str(&body).unwrap_or(Value::Null));
            let _ =
                socket.write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
        }
    });
    (port, rx)
}

/// Waits for the witness that all notification work has ended (see the module comment).
async fn drained(state: &AppState) {
    tokio::time::timeout(Duration::from_secs(20), state.notifier.drained()).await.expect("notification work drained");
}

/// The notifications a receiver recorded, read after `drained`: then nothing more can arrive.
fn received(rx: &mut mpsc::UnboundedReceiver<Value>) -> Vec<Value> {
    std::iter::from_fn(|| rx.try_recv().ok()).collect()
}

fn registration(id: &str, ward_type: &str) -> Value {
    json!({"id": id, "type": "ContextSourceRegistration", "information": [{"entities": [{"type": ward_type}]}],
        "endpoint": "http://wards.example.invalid:1026"})
}

fn subscription(id: &str, ward_type: &str, port: u16) -> Value {
    json!({"id": id, "type": "Subscription", "entities": [{"type": ward_type}],
        "notification": {"endpoint": {"uri": format!("http://127.0.0.1:{port}/n")}}})
}

/// The registrations each notification is about.
fn about(notes: &[Value]) -> Vec<Vec<String>> {
    notes
        .iter()
        .map(|n| n["data"].as_array().unwrap().iter().filter_map(|r| r["id"].as_str().map(str::to_string)).collect())
        .collect()
}

/// An instant `seconds` from now on the system clock, as NGSI-LD writes it.
fn in_seconds(seconds: i64) -> String {
    (chrono::Utc::now() + chrono::Duration::seconds(seconds)).format("%Y-%m-%dT%H:%M:%S%.6fZ").to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn context_source_work_takes_a_place_in_the_queue_and_is_counted_when_dropped() {
    for sqlite in STORES {
        let store = store_name(sqlite);
        let (state, _db) = state(sqlite, 3);
        let app = crate::http::app(state.clone());
        let (port, mut rx) = receiver().await;
        let held = state.notifier.hold.write().await;
        created(&app, CSUBS, subscription("urn:ngsi-ld:Subscription:q", "Ward", port), store).await;
        for n in 1..=5 {
            created(&app, CSRS, registration(&format!("urn:ngsi-ld:ContextSourceRegistration:q{n}"), "Ward"), store)
                .await;
        }
        // The subscription and the first two registrations fill the queue of 3; the other three
        // are dropped and counted, and nothing more was kept for them.
        assert_eq!((state.notifier.pending(), state.notifier.dropped()), (3, 3), "{store}");
        let (_, health) = call(&app, "GET", "/health", None).await;
        assert_eq!(health["notifications"], json!({"pending": 3, "dropped": 3}), "{store}: {health}");
        drop(held);
        drained(&state).await;
        let ids = |n: u32| vec![format!("urn:ngsi-ld:ContextSourceRegistration:q{n}")];
        assert_eq!(about(&received(&mut rx)), [ids(1), ids(2)], "{store}");
        assert_eq!(state.notifier.pending(), 0, "{store}: every place is given back");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_delivery_is_recorded_on_the_subscription_it_was_made_for_only() {
    for sqlite in STORES {
        let store = store_name(sqlite);
        let (state, _db) = state(sqlite, 100);
        let app = crate::http::app(state.clone());
        let (old_port, mut old_rx) = receiver().await;
        let (new_port, mut new_rx) = receiver().await;
        let (kept_port, mut kept_rx) = receiver().await;
        let (id, kept) = ("urn:ngsi-ld:Subscription:g", "urn:ngsi-ld:Subscription:k");
        let uri = format!("{CSUBS}/{id}");
        let held = state.notifier.hold.write().await;
        created(&app, CSUBS, subscription(id, "Ward", old_port), store).await;
        created(&app, CSUBS, subscription(kept, "Ward", kept_port), store).await;
        created(&app, CSRS, registration("urn:ngsi-ld:ContextSourceRegistration:g", "Ward"), store).await;
        // Replaced, under the same id, before the queued notification for the first one is sent.
        assert_eq!(call(&app, "DELETE", &uri, None).await.0, StatusCode::NO_CONTENT, "{store}");
        created(&app, CSUBS, subscription(id, "Bed", new_port), store).await;
        drop(held);
        drained(&state).await;
        // Both subscriptions existed when the registration was committed, so both are notified.
        let reg = vec!["urn:ngsi-ld:ContextSourceRegistration:g".to_string()];
        assert_eq!(about(&received(&mut old_rx)), std::slice::from_ref(&reg), "{store}");
        assert_eq!(about(&received(&mut kept_rx)), [reg], "{store}");
        assert!(received(&mut new_rx).is_empty(), "{store}");
        // The bookkeeping ran for both deliveries: recorded on the one kept, declined for the one
        // replaced.
        let mut outcomes = state.notifier.outcomes();
        outcomes.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(outcomes, [(id.to_string(), Outcome::Replaced), (kept.to_string(), Outcome::Recorded)], "{store}");
        let (status, stored) = call(&app, "GET", &uri, None).await;
        assert_eq!(status, StatusCode::OK, "{store}");
        for key in ["timesSent", "lastNotification", "lastSuccess", "status"] {
            assert!(stored["notification"].get(key).is_none(), "{store}: the second records no delivery: {stored}");
        }
        let (_, kept_stored) = call(&app, "GET", &format!("{CSUBS}/{kept}"), None).await;
        assert_eq!(kept_stored["notification"]["timesSent"], json!(1), "{store}: {kept_stored}");
    }
}

/// Work queued at a commit is delivered as the subscription was then, after a later DELETE or
/// PATCH; the outcome of a delivery made before a PATCH counts on the patched subscription (the
/// same one), and that of one made before a DELETE counts nowhere. The PATCH itself queues the
/// notification an update sends (clause 5.11.7), to the endpoint it set.
#[tokio::test(flavor = "multi_thread")]
async fn work_queued_before_a_delete_or_patch_is_delivered_as_the_subscription_was_at_its_commit() {
    for sqlite in STORES {
        let store = store_name(sqlite);
        let (state, _db) = state(sqlite, 100);
        let app = crate::http::app(state.clone());
        let (deleted_port, mut deleted_rx) = receiver().await;
        let (patched_port, mut patched_rx) = receiver().await;
        let (moved_port, mut moved_rx) = receiver().await;
        let (deleted, patched) = ("urn:ngsi-ld:Subscription:d", "urn:ngsi-ld:Subscription:p");
        let held = state.notifier.hold.write().await;
        created(&app, CSUBS, subscription(deleted, "Ward", deleted_port), store).await;
        created(&app, CSUBS, subscription(patched, "Ward", patched_port), store).await;
        created(&app, CSRS, registration("urn:ngsi-ld:ContextSourceRegistration:p", "Ward"), store).await;
        assert_eq!(call(&app, "DELETE", &format!("{CSUBS}/{deleted}"), None).await.0, StatusCode::NO_CONTENT);
        let moved = json!({"notification": {"endpoint": {"uri": format!("http://127.0.0.1:{moved_port}/n")}}});
        assert_eq!(call(&app, "PATCH", &format!("{CSUBS}/{patched}"), Some(moved)).await.0, StatusCode::NO_CONTENT);
        drop(held);
        drained(&state).await;
        let reg = vec!["urn:ngsi-ld:ContextSourceRegistration:p".to_string()];
        assert_eq!(
            about(&received(&mut deleted_rx)),
            std::slice::from_ref(&reg),
            "{store}: delivered after the DELETE"
        );
        assert_eq!(
            about(&received(&mut patched_rx)),
            std::slice::from_ref(&reg),
            "{store}: where it pointed at the commit"
        );
        assert_eq!(about(&received(&mut moved_rx)), [reg], "{store}: the PATCH's own notification");
        let mut outcomes = state.notifier.outcomes();
        outcomes.sort_by(|a, b| a.0.cmp(&b.0));
        let expected = [
            (deleted.to_string(), Outcome::Gone),
            (patched.to_string(), Outcome::Recorded),
            (patched.to_string(), Outcome::Recorded),
        ];
        assert_eq!(outcomes, expected, "{store}");
        let (_, stored) = call(&app, "GET", &format!("{CSUBS}/{patched}"), None).await;
        assert_eq!(stored["notification"]["timesSent"], json!(2), "{store}: {stored}");
        assert_eq!(stored["notification"]["endpoint"]["uri"], json!(format!("http://127.0.0.1:{moved_port}/n")));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_generation_is_set_by_the_broker_and_never_shown() {
    for sqlite in STORES {
        let store = store_name(sqlite);
        let (state, _db) = state(sqlite, 100);
        let app = crate::http::app(state);
        let (port, _rx) = receiver().await;
        for (collection, mut body) in [
            ("csourceSubscriptions", subscription("urn:ngsi-ld:Subscription:h1", "Ward", port)),
            (
                "subscriptions",
                json!({"id": "urn:ngsi-ld:Subscription:h2", "type": "Subscription", "entities": [{"type": "Ward"}],
                    "notification": {"endpoint": {"uri": format!("http://127.0.0.1:{port}/n")}}}),
            ),
        ] {
            body["_generation"] = json!("chosen-by-the-client");
            let id = body["id"].as_str().unwrap().to_string();
            created(&app, &format!("/ngsi-ld/v1/{collection}"), body, store).await;
            let uri = format!("/ngsi-ld/v1/{collection}/{id}");
            let patch = json!({"_generation": "again", "isActive": true});
            assert_eq!(call(&app, "PATCH", &uri, Some(patch)).await.0, StatusCode::NO_CONTENT, "{store}");
            for path in [uri.clone(), format!("/ngsi-ld/v1/{collection}")] {
                let (_, shown) = call(&app, "GET", &path, None).await;
                assert!(!shown.to_string().contains("_generation"), "{store} {path}: {shown}");
            }
        }
    }
}

/// A registration and a subscription, one of which expires, written in either order, with the
/// notifier's clock moved past the expiry either after both commits (they coexisted unexpired at
/// the second commit: one notification) or between them (expired at the second commit: none).
/// Judged at the commit, the answer does not depend on the order or on when the work runs.
#[tokio::test(flavor = "multi_thread")]
async fn expiry_is_judged_at_the_commit_whichever_was_written_first() {
    for sqlite in STORES {
        for registration_expires in [true, false] {
            for subscription_first in [true, false] {
                for expired_before_second in [false, true] {
                    let what = format!(
                        "{} registration_expires={registration_expires} subscription_first={subscription_first} \
                         expired_before_second={expired_before_second}",
                        store_name(sqlite)
                    );
                    let (state, _db) = state(sqlite, 100);
                    let app = crate::http::app(state.clone());
                    let (port, mut rx) = receiver().await;
                    let mut sub = subscription("urn:ngsi-ld:Subscription:x", "Ward", port);
                    let mut reg = registration("urn:ngsi-ld:ContextSourceRegistration:x", "Ward");
                    let expiring = if registration_expires { &mut reg } else { &mut sub };
                    expiring["expiresAt"] = json!(in_seconds(3600));
                    let writes = [(CSUBS, sub), (CSRS, reg)];
                    let [first, second] = if subscription_first { [0, 1] } else { [1, 0] };
                    let past_expiry = Duration::from_secs(2 * 3600);
                    let held = state.notifier.hold.write().await;
                    created(&app, writes[first].0, writes[first].1.clone(), &what).await;
                    if expired_before_second {
                        state.notifier.advance_clock(past_expiry);
                    }
                    created(&app, writes[second].0, writes[second].1.clone(), &what).await;
                    if !expired_before_second {
                        // Both were committed unexpired; the expiry passes before the work runs.
                        state.notifier.advance_clock(past_expiry);
                    }
                    drop(held);
                    drained(&state).await;
                    let expected = if expired_before_second {
                        vec![]
                    } else {
                        vec![vec!["urn:ngsi-ld:ContextSourceRegistration:x".to_string()]]
                    };
                    assert_eq!(about(&received(&mut rx)), expected, "{what}");
                }
            }
        }
    }
}
