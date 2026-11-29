//! Scratch-only generator of a pre-upgrade SQLite file, written by main at 389bae7 itself. Copy it
//! to `src/upgrade_generator.rs` of a scratch copy of 389bae7, add
//! `#[cfg(test)] mod upgrade_generator;` to that copy's `src/lib.rs`, and run
//! `ANTARES_UPGRADE_FIXTURE=/path/old.db cargo test --lib upgrade_generator -- --ignored`.
//! It writes the database and, next to it, `old.json`: the temporal evolution and the default
//! instance's totalCount as 389bae7 served them. The ignored test
//! `a_file_written_by_389bae7_keeps_its_history_after_the_upgrade` reads both.
//! The context and the writes match `write_old_history` in src/http/write_intent_upgrade_tests.rs.

use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::{SqliteStore, sqlite::SqliteOptions};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Map, Value, json};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const CONTEXT: &str = "https://contexts.example.invalid/intent.jsonld";
const LIDAR: &str = "urn:ngsi-ld:Dataset:lidar";
const SODAR: &str = "urn:ngsi-ld:Dataset:sodar";
const ID: &str = "urn:ngsi-ld:Mast:upgrade1";

async fn call(app: &crate::http::App, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let link = format!(r#"<{CONTEXT}>; rel="http://www.w3.org/ns/json-ld#context"; type="application/ld+json""#);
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

fn wind(dataset: Option<&str>, value: f64, hour: u32) -> Value {
    let mut i = json!({"type": "Property", "value": value, "observedAt": format!("2026-06-01T{hour:02}:00:00Z")});
    if let Some(d) = dataset {
        i["datasetId"] = json!(d);
    }
    i
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "generator: needs ANTARES_UPGRADE_FIXTURE"]
async fn generate_pre_upgrade_fixture() {
    let path = std::path::PathBuf::from(std::env::var("ANTARES_UPGRADE_FIXTURE").expect("ANTARES_UPGRADE_FIXTURE"));
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
    let options = SqliteOptions { fsync: true, cache_mib: 4, readers: 2, query_timeout: Duration::from_secs(30) };
    let store = Arc::new(SqliteStore::open(&path, options).unwrap());
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    let context: Map<String, Value> = ["Mast", "windSpeed", "heading"]
        .iter()
        .map(|t| (t.to_string(), json!(format!("https://vocab.example.invalid/intent#{t}"))))
        .collect();
    ld.loader().insert(CONTEXT, json!({"@context": context}));
    let app = crate::http::app(AppState::new(ld, store, "http://localhost".into(), Limits::default(), true));
    let entity = json!({"id": ID, "type": "Mast",
        "windSpeed": [wind(None, 10.0, 6), wind(Some(LIDAR), 7.0, 6), wind(Some(SODAR), 8.0, 6)]});
    assert_eq!(call(&app, "POST", "/ngsi-ld/v1/entities", Some(entity)).await.0, StatusCode::CREATED);
    let update = json!({"windSpeed": wind(Some(LIDAR), 9.0, 7)});
    assert_eq!(call(&app, "PATCH", &format!("/ngsi-ld/v1/entities/{ID}/attrs"), Some(update)).await.0, StatusCode::NO_CONTENT);
    let delete = format!("/ngsi-ld/v1/entities/{ID}/attrs/windSpeed?datasetId={SODAR}");
    assert_eq!(call(&app, "DELETE", &delete, None).await.0, StatusCode::NO_CONTENT);
    let (_, evolution) = call(&app, "GET", &format!("/ngsi-ld/v1/temporal/entities/{ID}?options=sysAttrs"), None).await;
    let aggr = format!(
        "/ngsi-ld/v1/temporal/entities/{ID}?attrs=windSpeed&options=aggregatedValues&aggrMethods=totalCount\
         &timerel=between&timeAt=2026-06-01T00:00:00Z&endTimeAt=2026-06-02T00:00:00Z"
    );
    let (_, counts) = call(&app, "GET", &aggr, None).await;
    let objects = match &counts["windSpeed"] {
        Value::Array(items) => items.clone(),
        one => vec![one.clone()],
    };
    let default = objects.iter().find(|o| o.get("datasetId").is_none()).unwrap()["totalCount"][0][0].clone();
    let served = json!({"id": ID, "commit": "389bae7", "evolution": evolution, "defaultTotalCount": default});
    std::fs::write(path.with_extension("json"), serde_json::to_string_pretty(&served).unwrap()).unwrap();
    drop(app);
}
