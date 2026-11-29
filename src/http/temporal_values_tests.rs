//! The simplified temporal representation (`format=temporalValues`, clause 4.5.9 of ETSI GS CIM
//! 009 V1.9.1) of one entity holding a Property with observedAt, a GeoProperty with observedAt and
//! a Property without it, recorded two ways: provisioned through the temporal API with explicit
//! times, and recorded from live core API writes. Prompted by ScorpioBroker/ScorpioBroker#654 (a
//! lead, not an oracle). These tests pin current behaviour, including the readings that clause
//! 4.5.9 and 5.7.3.4 leave open (docs/REGRESSION_LEADS.md). Synthetic hive sensors; in-process
//! SQLite, no socket.

use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::{SqliteStore, sqlite::SqliteOptions};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use tower::ServiceExt;

const HIVE: &str = "https://contexts.example.invalid/hive.jsonld";
const ANY: &str = "timerel=after&timeAt=2000-01-01T00:00:00Z";

struct Db(PathBuf);

impl Drop for Db {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
        }
    }
}

fn app() -> (crate::http::App, Db) {
    let db = Db(std::env::temp_dir().join(format!("antares-tvalues-{}.db", uuid::Uuid::new_v4())));
    let options =
        SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: std::time::Duration::from_secs(30) };
    let store = Arc::new(SqliteStore::open(&db.0, options).unwrap());
    let ld = Ld::new(false, std::time::Duration::from_secs(1), 2).unwrap();
    let context: serde_json::Map<String, Value> = ["Sensor", "pulse", "mode"]
        .iter()
        .map(|t| (t.to_string(), json!(format!("https://vocab.example.invalid/hive#{t}"))))
        .collect();
    ld.loader().insert(HIVE, json!({"@context": context}));
    (crate::http::app(AppState::new(ld, store, "http://localhost".into(), Limits::default(), true)), db)
}

async fn call(app: &crate::http::App, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let link = format!(r#"<{HIVE}>; rel="http://www.w3.org/ns/json-ld#context"; type="application/ld+json""#);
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

async fn evolution(app: &crate::http::App, id: &str, query: &str) -> Value {
    let (status, body) = call(app, "GET", &format!("/ngsi-ld/v1/temporal/entities/{id}?{query}"), None).await;
    assert_eq!(status, StatusCode::OK, "{query}: {body}");
    body
}

fn at(minute: u32) -> String {
    format!("2026-05-04T08:0{minute}:00Z")
}

fn point(x: f64) -> Value {
    json!({"type": "Point", "coordinates": [x, 52.5]})
}

/// Each data point's time (the second element) of an attribute in the simplified form.
fn times(body: &Value, attr: &str, member: &str) -> Vec<Value> {
    body[attr][member].as_array().unwrap().iter().map(|p| p[1].clone()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn provisioned_history_in_the_simplified_form() {
    let (app, _db) = app();
    // A pulse that repeats 41 at two times, a location that repeats one point, a mode with no
    // observedAt at all.
    let evolution_body = json!({"id": "urn:ngsi-ld:Sensor:p1", "type": "Sensor",
        "pulse": [{"type": "Property", "value": 40, "observedAt": at(1)},
            {"type": "Property", "value": 41, "observedAt": at(2)},
            {"type": "Property", "value": 41, "observedAt": at(3)}],
        "location": [{"type": "GeoProperty", "value": point(13.1), "observedAt": at(1)},
            {"type": "GeoProperty", "value": point(13.1), "observedAt": at(3)}],
        "mode": [{"type": "Property", "value": "rest"}, {"type": "Property", "value": "forage"}]});
    let (status, body) = call(&app, "POST", "/ngsi-ld/v1/temporal/entities", Some(evolution_body)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let id = "urn:ngsi-ld:Sensor:p1";

    // No temporal query: every instance, value first, paired with observedAt (the default).
    let body = evolution(&app, id, "format=temporalValues").await;
    assert_eq!(body["pulse"], json!({"type": "Property", "values": [[40, at(1)], [41, at(2)], [41, at(3)]]}));
    assert_eq!(
        body["location"],
        json!({"type": "GeoProperty", "values": [[point(13.1), at(1)], [point(13.1), at(3)]]}),
        "a GeoProperty has the values shape of clause 4.5.9, not the normalized one"
    );
    // Open reading: an instance without the temporal property keeps its place, paired with null.
    assert_eq!(body["mode"], json!({"type": "Property", "values": [["rest", null], ["forage", null]]}));
    assert_eq!(evolution(&app, id, "options=temporalValues").await, body, "options and format agree");

    // A temporal query on observedAt selects by it; the mode has no observedAt and drops out.
    let body =
        evolution(&app, id, &format!("format=temporalValues&timerel=after&timeAt={}", "2026-05-04T08:01:30Z")).await;
    assert_eq!(times(&body, "pulse", "values"), vec![json!(at(2)), json!(at(3))]);
    assert_eq!(times(&body, "location", "values"), vec![json!(at(3))]);
    assert!(body.get("mode").is_none(), "{body}");

    // lastN keeps the last n by observedAt, listed oldest first.
    let body = evolution(&app, id, "format=temporalValues&lastN=2").await;
    assert_eq!(body["pulse"]["values"], json!([[41, at(2)], [41, at(3)]]));

    // timeproperty=modifiedAt pairs each value with when it was recorded: one request provisioned
    // all of them, so they share that time, and every attribute, mode included, is present.
    let body = evolution(&app, id, &format!("format=temporalValues&timeproperty=modifiedAt&{ANY}")).await;
    for (attr, n) in [("pulse", 3), ("location", 2), ("mode", 2)] {
        let t = times(&body, attr, "values");
        assert_eq!(t.len(), n, "{attr}: {body}");
        assert!(t.iter().all(|x| x.is_string() && *x == t[0]), "{attr}: {body}");
    }

    // Negative control: a window holding no data is ResourceNotFound for Retrieve.
    let uri =
        format!("/ngsi-ld/v1/temporal/entities/{id}?format=temporalValues&timerel=before&timeAt=2000-01-01T00:00:00Z");
    assert_eq!(call(&app, "GET", &uri, None).await.0, StatusCode::NOT_FOUND);

    // The normalized form keeps instances as objects, observedAt where they have it.
    let body = evolution(&app, id, "").await;
    assert_eq!(body["location"][1]["value"], point(13.1));
    assert_eq!(body["location"][1]["observedAt"], json!(at(3)));
    assert!(body["mode"][0].get("observedAt").is_none(), "{body}");
}

#[tokio::test(flavor = "multi_thread")]
async fn live_writes_in_the_simplified_form() {
    let (app, _db) = app();
    let entity = json!({"id": "urn:ngsi-ld:Sensor:w1", "type": "Sensor",
        "pulse": {"type": "Property", "value": 50, "observedAt": at(1)},
        "location": {"type": "GeoProperty", "value": point(14.0), "observedAt": at(1)},
        "mode": {"type": "Property", "value": "rest"}});
    assert_eq!(call(&app, "POST", "/ngsi-ld/v1/entities", Some(entity)).await.0, StatusCode::CREATED);
    let attrs = "/ngsi-ld/v1/entities/urn:ngsi-ld:Sensor:w1/attrs";
    // The same pulse and location at a new observedAt; the mode changes.
    let update = json!({"pulse": {"type": "Property", "value": 50, "observedAt": at(2)},
        "location": {"type": "GeoProperty", "value": point(14.0), "observedAt": at(2)},
        "mode": {"type": "Property", "value": "forage"}});
    assert_eq!(call(&app, "PATCH", attrs, Some(update)).await.0, StatusCode::NO_CONTENT);
    let id = "urn:ngsi-ld:Sensor:w1";

    let body = evolution(&app, id, "format=temporalValues").await;
    assert_eq!(body["pulse"]["values"], json!([[50, at(1)], [50, at(2)]]), "a repeated value is a data point");
    assert_eq!(
        body["location"],
        json!({"type": "GeoProperty", "values": [[point(14.0), at(1)], [point(14.0), at(2)]]})
    );
    assert_eq!(body["mode"]["values"], json!([["rest", null], ["forage", null]]));

    // lastN=1: the latest by observedAt; for the mode, without observedAt, the latest recorded.
    let body = evolution(&app, id, "format=temporalValues&lastN=1").await;
    assert_eq!(body["pulse"]["values"], json!([[50, at(2)]]));
    assert_eq!(body["mode"]["values"], json!([["forage", null]]));

    // Live writes are recorded at their own times: modifiedAt differs between the two writes.
    let body = evolution(&app, id, &format!("format=temporalValues&timeproperty=modifiedAt&{ANY}")).await;
    for attr in ["pulse", "location", "mode"] {
        let t = times(&body, attr, "values");
        assert_eq!(t.len(), 2, "{attr}: {body}");
        assert!(t[0].as_str() < t[1].as_str() && t[0].is_string(), "{attr}: {body}");
    }
    let body = evolution(&app, id, &format!("format=temporalValues&timeproperty=observedAt&{ANY}")).await;
    assert!(body.get("mode").is_none(), "{body}");
    assert_eq!(times(&body, "pulse", "values"), vec![json!(at(1)), json!(at(2))]);
}
