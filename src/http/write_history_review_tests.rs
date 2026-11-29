//! Independent review fixtures for the write-time and write-history changes (8b02baf, 32754ca),
//! written without reading their own tests. The contract is docs/STORAGE.md, "Temporal
//! evolution": "a write that was acknowledged is in the history"; "A write of an attribute counts
//! even when it repeats the current value: it is recorded as an instance, while subscribers are
//! not notified of it, since clause 5.8.6 notifies only a value "different than the existing
//! one". The history follows writes; notifications follow changes." The rule that a write records
//! the untouched sibling instances of the attribute it wrote again (docs/COMPATIBILITY.md) is not
//! exercised: every attribute here holds one instance. Notification order across deliveries is not
//! asserted, only counts and contents. A cold-chain freezer with generated ids, SQLite store with
//! history on, a scripted clock, notifications captured in process; no socket.

use crate::config::Limits;
use crate::delivery_capture;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::{SqliteStore, sqlite::SqliteOptions};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tower::ServiceExt;

const V: &str = "https://vocab.example.invalid/coldchain#";
/// The one time every write in a same-tick case is stamped with.
const TICK: &str = "2026-07-14T03:21:09.417263Z";
const READ_AT: &str = "2026-07-14T03:20:00Z";

struct TempDb(std::path::PathBuf);

impl Drop for TempDb {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
        }
    }
}

fn state() -> (AppState, TempDb) {
    let path = std::env::temp_dir().join(format!("antares-write-review-{}.db", uuid::Uuid::new_v4()));
    let options = SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: Duration::from_secs(30) };
    let store = Arc::new(SqliteStore::open(&path, options).unwrap());
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    (AppState::new(ld, store, "http://localhost".into(), Limits::default(), true), TempDb(path))
}

fn iri(term: &str) -> String {
    format!("{V}{term}")
}

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

async fn call(app: &crate::http::App, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let mut request = Request::builder().method(method).uri(uri);
    if body.is_some() {
        request = request.header("Content-Type", "application/json");
    }
    let body = body.map(|b| b.to_string()).unwrap_or_default();
    let response = app.clone().oneshot(request.body(Body::from(body)).unwrap()).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 22).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn reading(v: i64) -> Value {
    json!({"type": "Property", "value": v, "observedAt": READ_AT})
}

fn freezer(id: &str, setpoint: i64, door: bool) -> Value {
    json!({"id": id, "type": iri("Freezer"), iri("setpoint"): reading(setpoint),
        iri("doorOpen"): {"type": "Property", "value": door}})
}

/// Recorded instances per attribute IRI, from the temporal evolution.
async fn history(app: &crate::http::App, id: &str) -> BTreeMap<String, Vec<Value>> {
    let (status, body) = call(app, "GET", &format!("/ngsi-ld/v1/temporal/entities/{}", enc(id)), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body.as_object()
        .unwrap()
        .iter()
        .filter(|(k, _)| k.starts_with(V))
        .map(|(k, v)| {
            let items = match v {
                Value::Array(a) => a.clone(),
                one => vec![one.clone()],
            };
            (k.clone(), items)
        })
        .collect()
}

fn counts(h: &BTreeMap<String, Vec<Value>>) -> (usize, usize, usize) {
    let n = |t: &str| h.get(&iri(t)).map_or(0, Vec::len);
    (n("setpoint"), n("doorOpen"), n("humidity"))
}

async fn current(app: &crate::http::App, id: &str, term: &str) -> Value {
    let (status, body) = call(app, "GET", &format!("/ngsi-ld/v1/entities/{}", enc(id)), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body[iri(term)]["value"].clone()
}

async fn subscribe(app: &crate::http::App, host: &str) {
    let sub = json!({"type": "Subscription", "entities": [{"type": iri("Freezer")}],
        "notification": {"endpoint": {"uri": format!("http://{host}/n"), "accept": "application/json"}}});
    let (status, body) = call(app, "POST", "/ngsi-ld/v1/subscriptions", Some(sub)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

/// Everything captured for `host` until `n` have arrived, plus a settling wait.
async fn notified(host: &str, n: usize) -> Vec<Value> {
    let prefix = format!("http://{host}");
    let mut got = Vec::new();
    for _ in 0..80 {
        got.extend(delivery_capture::take(&prefix).into_iter().map(|d| d.body));
        if got.len() >= n {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
    got.extend(delivery_capture::take(&prefix).into_iter().map(|d| d.body));
    got
}

/// 8b02baf: each core write reads the clock once, while it holds the write gate.
#[tokio::test(flavor = "multi_thread")]
async fn each_core_write_reads_the_clock_once_inside_the_gate() {
    let (state, _db) = state();
    let gate = state.write_gate.clone();
    let reads = Arc::new(AtomicUsize::new(0));
    let outside = Arc::new(Mutex::new(Vec::<usize>::new()));
    let (r, o) = (reads.clone(), outside.clone());
    let state = state.with_clock(move || {
        let n = r.fetch_add(1, Ordering::SeqCst);
        if gate.try_lock().is_ok() {
            o.lock().unwrap().push(n);
        }
        format!("2026-07-14T03:21:{:02}.000001Z", n % 60)
    });
    let app = crate::http::app(state);
    let id = "urn:ngsi-ld:Freezer:clock-a";
    let attrs = format!("/ngsi-ld/v1/entities/{}/attrs", enc(id));
    let one = format!("{attrs}/{}", enc(&iri("setpoint")));
    let writes: Vec<(&str, String, Option<Value>, StatusCode)> = vec![
        ("POST", "/ngsi-ld/v1/entities".into(), Some(freezer(id, 4, false)), StatusCode::CREATED),
        ("PATCH", attrs.clone(), Some(json!({iri("setpoint"): reading(5)})), StatusCode::NO_CONTENT),
        ("POST", attrs.clone(), Some(json!({iri("humidity"): reading(30)})), StatusCode::NO_CONTENT),
        ("PATCH", one.clone(), Some(reading(6)), StatusCode::NO_CONTENT),
        ("PUT", one.clone(), Some(reading(7)), StatusCode::NO_CONTENT),
        (
            "PATCH",
            format!("/ngsi-ld/v1/entities/{}", enc(id)),
            Some(json!({iri("setpoint"): reading(8)})),
            StatusCode::NO_CONTENT,
        ),
        ("PUT", format!("/ngsi-ld/v1/entities/{}", enc(id)), Some(freezer(id, 9, true)), StatusCode::NO_CONTENT),
        (
            "POST",
            "/ngsi-ld/v1/entityOperations/upsert?options=update".into(),
            Some(json!([freezer(id, 3, true)])),
            StatusCode::NO_CONTENT,
        ),
        ("DELETE", format!("{attrs}/{}", enc(&iri("doorOpen"))), None, StatusCode::NO_CONTENT),
        ("DELETE", format!("/ngsi-ld/v1/entities/{}", enc(id)), None, StatusCode::NO_CONTENT),
    ];
    for (method, uri, body, expected) in writes {
        let before = reads.load(Ordering::SeqCst);
        let (status, problem) = call(&app, method, &uri, body).await;
        assert_eq!(status, expected, "{method} {uri}: {problem}");
        assert_eq!(reads.load(Ordering::SeqCst) - before, 1, "{method} {uri}: one clock reading per write");
    }
    assert!(outside.lock().unwrap().is_empty(), "readings taken without the gate: {:?}", outside.lock().unwrap());
}

/// 32754ca: a rewrite of the current value stamped at the same instant as the state it replaces,
/// including a plain client retry, is acknowledged and so recorded once per write and per attribute
/// written, through every core write that can carry it; no subscriber is notified, since nothing
/// changed. A different value at the same instant is recorded and notified.
#[tokio::test(flavor = "multi_thread")]
async fn a_same_tick_rewrite_is_recorded_and_not_notified() {
    let (state, _db) = state();
    let app = crate::http::app(state.with_clock(|| TICK.to_string()));
    let host = "coldchain-same-tick.capture.invalid";
    subscribe(&app, host).await;
    let id = "urn:ngsi-ld:Freezer:tick-b";
    let (status, body) = call(&app, "POST", "/ngsi-ld/v1/entities", Some(freezer(id, 4, false))).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(notified(host, 1).await.len(), 1, "creation is a change");
    assert_eq!(counts(&history(&app, id).await), (1, 1, 0));

    let entity = format!("/ngsi-ld/v1/entities/{}", enc(id));
    let attrs = format!("{entity}/attrs");
    let one = format!("{attrs}/{}", enc(&iri("setpoint")));
    let fragment = json!({iri("setpoint"): reading(4)});
    let mut tagged = freezer(id, 4, false);
    tagged.as_object_mut().unwrap().remove("id");
    // (what, method, uri, body, setpoint records added, doorOpen records added)
    let rewrites: Vec<(&str, &str, String, Value, usize, usize)> = vec![
        ("update", "PATCH", attrs.clone(), fragment.clone(), 1, 0),
        ("update retried", "PATCH", attrs.clone(), fragment.clone(), 1, 0),
        ("partial attribute update", "PATCH", one.clone(), reading(4), 1, 0),
        ("replace attribute", "PUT", one.clone(), reading(4), 1, 0),
        ("append", "POST", attrs.clone(), fragment.clone(), 1, 0),
        ("merge", "PATCH", entity.clone(), fragment.clone(), 1, 0),
        ("replace entity", "PUT", entity.clone(), tagged, 1, 1),
        (
            "batch upsert, update",
            "POST",
            "/ngsi-ld/v1/entityOperations/upsert?options=update".into(),
            json!([{"id": id, "type": iri("Freezer"), iri("setpoint"): reading(4)}]),
            1,
            0,
        ),
        (
            "batch upsert, replace",
            "POST",
            "/ngsi-ld/v1/entityOperations/upsert?options=replace".into(),
            json!([freezer(id, 4, false)]),
            1,
            1,
        ),
        (
            "batch update",
            "POST",
            "/ngsi-ld/v1/entityOperations/update".into(),
            json!([{"id": id, "type": iri("Freezer"), iri("setpoint"): reading(4)}]),
            1,
            0,
        ),
    ];
    for (what, method, uri, body, sp, door) in rewrites {
        let before = counts(&history(&app, id).await);
        let (status, problem) = call(&app, method, &uri, Some(body)).await;
        assert!(status.is_success() && status != StatusCode::MULTI_STATUS, "{what}: {status} {problem}");
        let after = history(&app, id).await;
        assert_eq!(counts(&after), (before.0 + sp, before.1 + door, 0), "{what}: one record per attribute written");
        let last = after[&iri("setpoint")].last().unwrap();
        assert_eq!((&last["value"], &last["observedAt"]), (&json!(4), &json!(READ_AT)), "{what}");
        assert_eq!(current(&app, id, "setpoint").await, json!(4), "{what}");
    }
    assert!(notified(host, 0).await.is_empty(), "no value changed, so no subscriber is notified");

    // A different value in the same instant is a change: recorded and notified.
    let (status, _) = call(&app, "PATCH", &attrs, Some(json!({iri("setpoint"): reading(-18)}))).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let got = notified(host, 1).await;
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0]["data"][0][iri("setpoint")]["value"], json!(-18));
    assert_eq!(history(&app, id).await[&iri("setpoint")].last().unwrap()["value"], json!(-18));
}

/// An append with noOverwrite that writes nothing is not a write: nothing is recorded and nobody
/// is notified. One that skips an existing attribute and adds a new one records and notifies only
/// the new one. Run at one fixed instant and, for the skip, also with a moving clock.
#[tokio::test(flavor = "multi_thread")]
async fn a_skipped_no_overwrite_append_records_and_notifies_nothing() {
    for (label, fixed) in [("same instant", true), ("moving clock", false)] {
        let (state, _db) = state();
        let ticks = Arc::new(AtomicUsize::new(0));
        let state = state.with_clock(move || match fixed {
            true => TICK.to_string(),
            false => format!("2026-07-14T04:00:{:02}.000000Z", ticks.fetch_add(1, Ordering::SeqCst) % 60),
        });
        let app = crate::http::app(state);
        let host = format!("coldchain-skip-{}.capture.invalid", if fixed { "a" } else { "b" });
        subscribe(&app, &host).await;
        let id = format!("urn:ngsi-ld:Freezer:skip-{}", if fixed { "a" } else { "b" });
        assert_eq!(
            call(&app, "POST", "/ngsi-ld/v1/entities", Some(freezer(&id, 4, false))).await.0,
            StatusCode::CREATED
        );
        assert_eq!(notified(&host, 1).await.len(), 1, "{label}: creation");
        let attrs = format!("/ngsi-ld/v1/entities/{}/attrs?options=noOverwrite", enc(&id));

        let before = history(&app, &id).await;
        let (status, result) = call(&app, "POST", &attrs, Some(json!({iri("setpoint"): reading(9)}))).await;
        assert_eq!(status, StatusCode::MULTI_STATUS, "{label}: {result}");
        assert_eq!(result["updated"], json!([]), "{label}: {result}");
        assert_eq!(history(&app, &id).await, before, "{label}: a skipped append records nothing");
        assert_eq!(current(&app, &id, "setpoint").await, json!(4), "{label}");
        assert!(notified(&host, 0).await.is_empty(), "{label}: and notifies nobody");

        let (status, result) =
            call(&app, "POST", &attrs, Some(json!({iri("setpoint"): reading(9), iri("humidity"): reading(31)}))).await;
        assert_eq!(status, StatusCode::MULTI_STATUS, "{label}: {result}");
        let after = history(&app, &id).await;
        assert_eq!(
            after.get(&iri("setpoint")),
            before.get(&iri("setpoint")),
            "{label}: the skipped attribute is not recorded"
        );
        assert_eq!(
            after.get(&iri("doorOpen")),
            before.get(&iri("doorOpen")),
            "{label}: nor an attribute not in the request"
        );
        assert_eq!(counts(&after).2, 1, "{label}: the new attribute is recorded once");
        let got = notified(&host, 1).await;
        assert_eq!(got.len(), 1, "{label}: {got:?}");
        assert_eq!(got[0]["data"][0][iri("humidity")]["value"], json!(31), "{label}");
        assert_ne!(got[0]["data"][0][iri("setpoint")]["value"], json!(9), "{label}: the skipped value is not reported");
    }
}
