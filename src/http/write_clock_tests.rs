//! The time of a core API write: the broker reads its clock once per write, after taking the write
//! gate, and that one reading stamps the written instances, the entity's modifiedAt, and the
//! history. Reading it before the gate lets two writes be stamped in one order and applied in the
//! other; reading it twice lets the instances and the history disagree. A scripted clock
//! (`AppState::with_clock`) counts its readings and notes whether the gate was held at each one.
//! Synthetic wind masts; in-process SQLite, no socket.

use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::{SqliteStore, sqlite::SqliteOptions};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Map, Value, json};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tower::ServiceExt;

pub(super) const MAST: &str = "https://contexts.example.invalid/mast.jsonld";
pub(super) const ID: &str = "urn:ngsi-ld:Mast:m1";
pub(super) const LIDAR: &str = "urn:ngsi-ld:Dataset:lidar";

pub(super) struct Db(PathBuf);
impl Drop for Db {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
        }
    }
}

/// A broker on a fresh SQLite file whose clock is `clock`.
pub(super) fn app_with(clock: impl Fn(&AppState) -> Box<dyn Fn() -> String + Send + Sync>) -> (crate::http::App, Db) {
    let db = Db(std::env::temp_dir().join(format!("antares-write-clock-{}.db", uuid::Uuid::new_v4())));
    let options = SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: Duration::from_secs(30) };
    let store = Arc::new(SqliteStore::open(&db.0, options).unwrap());
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    let context: Map<String, Value> = ["Mast", "windSpeed", "heading"]
        .iter()
        .map(|t| (t.to_string(), json!(format!("https://vocab.example.invalid/mast#{t}"))))
        .collect();
    ld.loader().insert(MAST, json!({"@context": context}));
    let state = AppState::new(ld, store, "http://localhost".into(), Limits::default(), true);
    let read = clock(&state);
    (crate::http::app(state.with_clock(read)), db)
}

pub(super) async fn call(app: &crate::http::App, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let link = format!(r#"<{MAST}>; rel="http://www.w3.org/ns/json-ld#context"; type="application/ld+json""#);
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("Content-Type", "application/json")
        .header("Link", link)
        .body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

pub(super) fn wind(dataset: Option<&str>, value: f64) -> Value {
    let mut i = json!({"type": "Property", "value": value, "observedAt": "2026-06-01T01:00:00Z"});
    if let Some(d) = dataset {
        i["datasetId"] = json!(d);
    }
    i
}

pub(super) fn mast(id: &str) -> Value {
    json!({"id": id, "type": "Mast", "windSpeed": [wind(None, 10.0), wind(Some(LIDAR), 7.0)],
           "heading": {"type": "Property", "value": 90}})
}

/// Each reading of the scripted clock: the time it returned and whether the gate was held.
#[derive(Default)]
struct Readings {
    count: AtomicUsize,
    outside_gate: Mutex<Vec<usize>>,
}

fn time(n: usize) -> String {
    format!("2026-06-01T12:00:{:02}.{:06}Z", n / 1_000_000, n % 1_000_000)
}

#[tokio::test]
async fn every_core_write_reads_the_clock_once_while_holding_the_gate() {
    let readings = Arc::new(Readings::default());
    let r = readings.clone();
    let (app, _db) = app_with(move |state| {
        let (r, gate) = (r.clone(), state.write_gate.clone());
        Box::new(move || {
            let n = r.count.fetch_add(1, Ordering::SeqCst) + 1;
            if gate.try_lock().is_ok() {
                r.outside_gate.lock().unwrap().push(n);
            }
            time(n)
        })
    });
    let e = format!("/ngsi-ld/v1/entities/{ID}");
    let one = |v: f64| json!({"windSpeed": wind(Some(LIDAR), v)});
    let batch = |v: f64| json!([{"id": ID, "type": "Mast", "windSpeed": wind(Some(LIDAR), v)}]);
    let writes: Vec<(&str, &str, String, Option<Value>, StatusCode)> = vec![
        ("create", "POST", "/ngsi-ld/v1/entities".into(), Some(mast(ID)), StatusCode::CREATED),
        ("update attributes", "PATCH", format!("{e}/attrs"), Some(one(8.0)), StatusCode::NO_CONTENT),
        ("append attributes", "POST", format!("{e}/attrs"), Some(one(9.0)), StatusCode::NO_CONTENT),
        ("merge entity", "PATCH", e.clone(), Some(one(10.0)), StatusCode::NO_CONTENT),
        (
            "partial attribute update",
            "PATCH",
            format!("{e}/attrs/windSpeed"),
            Some(wind(Some(LIDAR), 11.0)),
            StatusCode::NO_CONTENT,
        ),
        (
            "replace attribute",
            "PUT",
            format!("{e}/attrs/windSpeed"),
            Some(wind(Some(LIDAR), 12.0)),
            StatusCode::NO_CONTENT,
        ),
        (
            "batch upsert",
            "POST",
            "/ngsi-ld/v1/entityOperations/upsert?options=update".into(),
            Some(batch(13.0)),
            StatusCode::NO_CONTENT,
        ),
        (
            "batch update",
            "POST",
            "/ngsi-ld/v1/entityOperations/update".into(),
            Some(batch(14.0)),
            StatusCode::NO_CONTENT,
        ),
        ("batch merge", "POST", "/ngsi-ld/v1/entityOperations/merge".into(), Some(batch(15.0)), StatusCode::NO_CONTENT),
        ("replace entity", "PUT", e.clone(), Some(mast(ID)), StatusCode::NO_CONTENT),
        ("delete attribute", "DELETE", format!("{e}/attrs/windSpeed?datasetId={LIDAR}"), None, StatusCode::NO_CONTENT),
        (
            "purge with drop",
            "DELETE",
            "/ngsi-ld/v1/entities?type=Mast&drop=heading".into(),
            None,
            StatusCode::NO_CONTENT,
        ),
        ("delete entity", "DELETE", e.clone(), None, StatusCode::NO_CONTENT),
    ];
    for (n, (name, method, uri, body, want)) in writes.into_iter().enumerate() {
        let (status, out) = call(&app, method, &uri, body).await;
        assert_eq!(status, want, "{name}: {out}");
        assert_eq!(readings.count.load(Ordering::SeqCst), n + 1, "{name}: one clock reading per write");
        if name == "delete entity" {
            break;
        }
        let (_, entity) = call(&app, "GET", &format!("{e}?options=sysAttrs"), None).await;
        assert_eq!(entity["modifiedAt"], json!(time(n + 1)), "{name}: the entity carries the write's one time");
    }
    assert_eq!(*readings.outside_gate.lock().unwrap(), Vec::<usize>::new(), "readings taken without the gate");
}

#[tokio::test]
async fn the_written_instance_and_its_history_record_carry_the_same_time() {
    let n = Arc::new(AtomicUsize::new(0));
    let (app, _db) = app_with(move |_| {
        let n = n.clone();
        Box::new(move || time(n.fetch_add(1, Ordering::SeqCst) + 1))
    });
    assert_eq!(call(&app, "POST", "/ngsi-ld/v1/entities", Some(mast(ID))).await.0, StatusCode::CREATED);
    let patch = json!({"windSpeed": wind(Some(LIDAR), 8.0)});
    let (status, _) = call(&app, "PATCH", &format!("/ngsi-ld/v1/entities/{ID}/attrs"), Some(patch)).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, entity) = call(&app, "GET", &format!("/ngsi-ld/v1/entities/{ID}?options=sysAttrs"), None).await;
    let lidar = entity["windSpeed"].as_array().unwrap().iter().find(|i| i["datasetId"] == json!(LIDAR)).unwrap();
    assert_eq!(lidar["modifiedAt"], json!(time(2)), "the instance is stamped with the second write's reading");
    assert_eq!(entity["modifiedAt"], json!(time(2)));
    let (_, history) =
        call(&app, "GET", &format!("/ngsi-ld/v1/temporal/entities/{ID}?options=sysAttrs&attrs=windSpeed"), None).await;
    let last = history["windSpeed"].as_array().unwrap().iter().rfind(|i| i["datasetId"] == json!(LIDAR)).cloned();
    assert_eq!(last.unwrap()["modifiedAt"], json!(time(2)));
    let (_, evolution) = call(&app, "GET", &format!("/ngsi-ld/v1/temporal/entities/{ID}?options=sysAttrs"), None).await;
    assert_eq!(evolution["modifiedAt"], json!(time(2)), "the evolution is stamped with the same reading");
}
