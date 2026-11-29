//! A float that changes when its entity is stored is still found by the value the broker returns
//! for it (the case of the quality review of `b906ff8`, Q1). serde_json reads JSON numbers
//! without `float_roundtrip`, so `56798680755436037e-24` is kept and returned as
//! `5.6798680755436063e-8`; a query for the returned value must find the entity, as it does on a
//! scan. Memory store and in-process SQLite; no context is fetched.

use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::memory::MemoryStore;
use crate::store::{SqliteStore, sqlite::SqliteOptions};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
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

fn app(sqlite: bool) -> (crate::http::App, TempDb) {
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    let (store, db): (Arc<dyn crate::store::EntityStore>, TempDb) = if sqlite {
        let path = std::env::temp_dir().join(format!("antares-stored-float-{}.db", uuid::Uuid::new_v4()));
        let options = SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: Duration::from_secs(30) };
        (Arc::new(SqliteStore::open(&path, options).unwrap()), TempDb(Some(path)))
    } else {
        (Arc::new(MemoryStore::in_memory()), TempDb(None))
    };
    (crate::http::app(AppState::new(ld, store, "http://localhost".into(), Limits::default(), false)), db)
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

fn encoded(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

async fn found(app: &crate::http::App, q: &str) -> Vec<String> {
    let (status, body) = call(app, "GET", &format!("/ngsi-ld/v1/entities?type=Probe&q={}", encoded(q)), None).await;
    assert_eq!(status, StatusCode::OK, "{q}: {body}");
    body.as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap().to_string()).collect()
}

#[tokio::test]
async fn a_float_is_found_by_the_value_the_broker_returns_for_it_after_writes_and_deletes() {
    for sqlite in [false, true] {
        let (app, _db) = app(sqlite);
        let id = "urn:ngsi-ld:Probe:1";
        // The number exactly as the reviewer sent it, then an append that writes the body again.
        let create = r#"{"id":"urn:ngsi-ld:Probe:1","type":"Probe","reading":{"type":"Property","value":56798680755436037e-24}}"#;
        let request = Request::builder()
            .method("POST")
            .uri("/ngsi-ld/v1/entities")
            .header("Content-Type", "application/json")
            .body(Body::from(create))
            .unwrap();
        assert_eq!(app.clone().oneshot(request).await.unwrap().status(), StatusCode::CREATED);
        for (n, note) in ["x", "y"].iter().enumerate() {
            let append = json!({"note": {"type": "Property", "value": note}});
            let uri = format!("/ngsi-ld/v1/entities/{id}/attrs");
            assert_eq!(call(&app, "POST", &uri, Some(append)).await.0, StatusCode::NO_CONTENT);
            let (_, e) =
                call(&app, "GET", &format!("/ngsi-ld/v1/entities/{id}?options=keyValues&attrs=reading"), None).await;
            let v = e["reading"].to_string();
            for q in [format!("reading=={v}"), format!("reading>={v};reading<={v}"), format!("reading=={v}..{v}")] {
                assert_eq!(found(&app, &q).await, [id], "sqlite={sqlite} after append {n}: {q}");
            }
            // A value just below it still finds it with >=, as the scan does.
            assert_eq!(found(&app, "reading>=5.6798680755436e-8").await, [id], "sqlite={sqlite}");
        }
        assert_eq!(call(&app, "DELETE", &format!("/ngsi-ld/v1/entities/{id}"), None).await.0, StatusCode::NO_CONTENT);
        assert!(found(&app, "reading>=0").await.is_empty(), "sqlite={sqlite}: deleted");
    }
}
