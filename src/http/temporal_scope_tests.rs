//! The temporal evolution of Scopes and the temporal Scope query (clauses 4.5.6, 4.18, 4.19,
//! 5.7.3, 5.7.4.4, Annex C.5.16) over the SQLite store: Scopes recorded from the temporal API with
//! explicit times and from core API writes, several Scopes at once, additions and removals,
//! membership over time against current membership, and a restart. Synthetic beds and wards only.

use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::{SqliteStore, sqlite::SqliteOptions};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tower::ServiceExt;

struct TempDb(PathBuf);

impl Drop for TempDb {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
        }
    }
}

fn open(path: &Path) -> crate::http::App {
    let options =
        SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: std::time::Duration::from_secs(30) };
    let store = Arc::new(SqliteStore::open(path, options).unwrap());
    let ld = Ld::new(false, std::time::Duration::from_secs(1), 2).unwrap();
    crate::http::app(AppState::new(ld, store, "http://localhost".into(), Limits::default(), true))
}

fn temp_db() -> TempDb {
    TempDb(std::env::temp_dir().join(format!("antares-tscope-{}.db", uuid::Uuid::new_v4())))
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

fn scope(value: Value, at: &str) -> Value {
    json!({"type": "Property", "value": value, "observedAt": at})
}

fn removal(at: &str) -> Value {
    json!({"type": "Property", "value": "urn:ngsi-ld:null", "observedAt": at, "deletedAt": at})
}

fn reading(v: u32, at: &str) -> Value {
    json!({"type": "Property", "value": v, "observedAt": at})
}

/// Three beds, after Annex C.5.16: bed 1 was in /Ward/East before the window and stayed; bed 2
/// moved from /Ward/West into /Ward/East and /Unit/A at 12:10; bed 3 left /Ward/East at 11:00.
async fn beds(app: &crate::http::App) {
    let t = |hm: &str| format!("2026-03-01T{hm}:00Z");
    let entities = [
        json!({"id": "urn:ngsi-ld:Bed:1", "type": "Bed",
            "scope": [scope(json!("/Ward/East"), &t("08:00"))],
            "occupancy": [reading(1, &t("12:03")), reading(2, &t("12:05")), reading(3, &t("12:07"))]}),
        json!({"id": "urn:ngsi-ld:Bed:2", "type": "Bed",
            "scope": [scope(json!("/Ward/West"), &t("08:00")), scope(json!(["/Ward/East", "/Unit/A"]), &t("12:10"))],
            "occupancy": [reading(4, &t("12:02")), reading(5, &t("12:12")), reading(6, &t("12:14"))]}),
        json!({"id": "urn:ngsi-ld:Bed:3", "type": "Bed",
            "scope": [scope(json!("/Ward/East"), &t("08:00")), removal(&t("11:00"))],
            "occupancy": [reading(7, &t("09:00")), reading(8, &t("12:05"))]}),
    ];
    for bed in entities {
        let (status, body) = call(app, "POST", "/ngsi-ld/v1/temporal/entities", Some(bed)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    }
}

const NOON_HOUR: &str = "timerel=between&timeAt=2026-03-01T12:00:00Z&endTimeAt=2026-03-01T13:00:00Z";
const MORNING: &str = "timerel=between&timeAt=2026-03-01T08:30:00Z&endTimeAt=2026-03-01T11:30:00Z";

async fn query(app: &crate::http::App, rest: &str) -> Vec<Value> {
    let uri = format!("/ngsi-ld/v1/temporal/entities?type=Bed&{rest}");
    let (status, body) = call(app, "GET", &uri, None).await;
    assert_eq!(status, StatusCode::OK, "{rest}: {body}");
    body.as_array().unwrap().clone()
}

fn ids(entities: &[Value]) -> Vec<&str> {
    entities.iter().map(|e| e["id"].as_str().unwrap()).collect()
}

fn values(entity: &Value, attr: &str) -> Vec<Value> {
    entity[attr]["values"].as_array().map(|v| v.to_vec()).unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scope_query_matches_the_scopes_held_during_the_interval() {
    let db = temp_db();
    let app = open(&db.0);
    beds(&app).await;
    let at_noon = |q: &str| format!("scopeQ={q}&{NOON_HOUR}");
    assert_eq!(ids(&query(&app, &at_noon("/Ward/East")).await), ["urn:ngsi-ld:Bed:1", "urn:ngsi-ld:Bed:2"]);
    assert_eq!(ids(&query(&app, &at_noon("/Ward/West")).await), ["urn:ngsi-ld:Bed:2"]);
    assert_eq!(ids(&query(&app, &at_noon("(/Ward/East;/Unit/A)")).await), ["urn:ngsi-ld:Bed:2"]);
    assert_eq!(ids(&query(&app, &at_noon("/Unit/%2B")).await), ["urn:ngsi-ld:Bed:2"]);
    assert_eq!(ids(&query(&app, &at_noon("/Ward/%23")).await), ["urn:ngsi-ld:Bed:1", "urn:ngsi-ld:Bed:2"]);
    assert!(query(&app, &at_noon("/Ward/North")).await.is_empty());
    // In the morning bed 3 was still in /Ward/East. Bed 1 was too, but has no instance in that
    // interval, so the temporal query leaves it out before the Scope query (set S1, 5.7.4.4).
    let morning = query(&app, &format!("scopeQ=/Ward/East&{MORNING}")).await;
    assert_eq!(ids(&morning), ["urn:ngsi-ld:Bed:3"]);
    // Bed 3's reading at 09:00 was taken while it was in /Ward/East.
    let bed3 = morning.iter().find(|e| e["id"] == "urn:ngsi-ld:Bed:3").unwrap();
    assert_eq!(bed3["occupancy"][0]["value"], 7, "{bed3}");
    // Its Scope in force since 08:00 is shown, then the removal at 11:00 (Annex C.5.16).
    let shown: Vec<&Value> = bed3["scope"].as_array().unwrap().iter().map(|i| &i["value"]).collect();
    assert_eq!(shown, [&json!("/Ward/East"), &json!("urn:ngsi-ld:null")]);
    // The POST query form reads scopeQ from the Query body (clause 5.2.23).
    let body = json!({"type": "Query", "entities": [{"type": "Bed"}], "scopeQ": "(/Ward/East;/Unit/A)",
        "temporalQ": {"timerel": "between", "timeAt": "2026-03-01T12:00:00Z", "endTimeAt": "2026-03-01T13:00:00Z"}});
    let (status, found) = call(&app, "POST", "/ngsi-ld/v1/temporal/entityOperations/query", Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{found}");
    assert_eq!(ids(found.as_array().unwrap()), ["urn:ngsi-ld:Bed:2"]);
    // An invalid Scope query is BadRequestData (clause 4.19).
    let (status, _) =
        call(&app, "GET", &format!("/ngsi-ld/v1/temporal/entities?type=Bed&scopeQ=Ward&{NOON_HOUR}"), None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test(flavor = "multi_thread")]
async fn values_are_those_observed_while_the_matching_scope_held() {
    let db = temp_db();
    let app = open(&db.0);
    beds(&app).await;
    let found =
        query(&app, &format!("attrs=occupancy,scope&scopeQ=/Ward/East&{NOON_HOUR}&format=temporalValues")).await;
    let bed = |n: u32| found.iter().find(|e| e["id"] == format!("urn:ngsi-ld:Bed:{n}")).unwrap();
    // Bed 1 was in /Ward/East before the window: its Scope from 08:00 and every reading.
    assert_eq!(values(bed(1), "scope"), [json!(["/Ward/East", "2026-03-01T08:00:00Z"])]);
    let readings: Vec<Value> = values(bed(1), "occupancy").iter().map(|p| p[0].clone()).collect();
    assert_eq!(readings, [json!(1), json!(2), json!(3)]);
    // Bed 2 entered at 12:10: the 12:02 reading, taken in /Ward/West, is left out (Annex C.5.16).
    assert_eq!(values(bed(2), "scope"), [json!([["/Ward/East", "/Unit/A"], "2026-03-01T12:10:00Z"])]);
    let readings: Vec<Value> = values(bed(2), "occupancy").iter().map(|p| p[0].clone()).collect();
    assert_eq!(readings, [json!(5), json!(6)]);
    // Without a Scope query the temporal query is the plain interval of clause 4.11: the Scope
    // instance from 08:00 is outside it, the 12:02 reading inside it.
    let plain = query(&app, &format!("attrs=occupancy,scope&{NOON_HOUR}&format=temporalValues")).await;
    let bed2 = plain.iter().find(|e| e["id"] == "urn:ngsi-ld:Bed:2").unwrap();
    assert_eq!(values(bed2, "scope"), [json!([["/Ward/East", "/Unit/A"], "2026-03-01T12:10:00Z"])]);
    assert_eq!(values(bed2, "occupancy").len(), 3);
    let bed1 = plain.iter().find(|e| e["id"] == "urn:ngsi-ld:Bed:1").unwrap();
    assert!(bed1.get("scope").is_none(), "{bed1}");
    // attrs without scope leaves the Scope out.
    let only = query(&app, &format!("attrs=occupancy&scopeQ=/Ward/East&{NOON_HOUR}")).await;
    assert!(only.iter().all(|e| e.get("scope").is_none()));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_scope_history_is_reified_in_the_normalized_representation() {
    let db = temp_db();
    let app = open(&db.0);
    beds(&app).await;
    let (status, bed) = call(&app, "GET", "/ngsi-ld/v1/temporal/entities/urn:ngsi-ld:Bed:3?attrs=scope", None).await;
    assert_eq!(status, StatusCode::OK, "{bed}");
    let instances = bed["scope"].as_array().unwrap();
    assert_eq!(instances.len(), 2, "{bed}");
    assert_eq!(instances[0]["type"], "Property");
    assert_eq!(instances[0]["value"], "/Ward/East");
    assert_eq!(instances[0]["observedAt"], "2026-03-01T08:00:00Z");
    assert!(instances[0]["instanceId"].as_str().unwrap().starts_with("urn:ngsi-ld:instance:"));
    assert_eq!(instances[1]["value"], "urn:ngsi-ld:null");
    // A Scope instance can only carry Temporal Properties (clause 4.5.6).
    let bad = json!({"id": "urn:ngsi-ld:Bed:9", "type": "Bed",
        "scope": {"type": "Property", "value": "/Ward/East", "observedAt": "2026-03-01T08:00:00Z",
                  "note": {"type": "Property", "value": "x"}}});
    let (status, _) = call(&app, "POST", "/ngsi-ld/v1/temporal/entities", Some(bad)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // Appending to the evolution adds a Scope change like any instance (clause 5.6.12).
    let later = json!({"scope": scope(json!("/Ward/West"), "2026-03-01T15:00:00Z")});
    let (status, body) = call(&app, "POST", "/ngsi-ld/v1/temporal/entities/urn:ngsi-ld:Bed:3/attrs", Some(later)).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let evening = "timerel=after&timeAt=2026-03-01T14:00:00Z";
    assert!(query(&app, &format!("scopeQ=/Ward/East&{evening}")).await.is_empty());
    let west = query(&app, &format!("scopeQ=/Ward/West&{evening}")).await;
    assert_eq!(ids(&west), ["urn:ngsi-ld:Bed:3"]);
    // ...with that Scope in force since 15:00 but no reading since then.
    assert_eq!(west[0]["scope"][0]["value"], "/Ward/West", "{west:?}");
    assert!(west[0].get("occupancy").is_none());
}

/// Times of the Scope instances recorded for an entity, oldest first.
async fn scope_history(app: &crate::http::App, id: &str) -> Vec<Value> {
    let uri = format!("/ngsi-ld/v1/temporal/entities/{id}?attrs=scope&options=sysAttrs");
    let (status, body) = call(app, "GET", &uri, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    match &body["scope"] {
        Value::Array(items) => items.clone(),
        other => vec![other.clone()],
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn core_api_writes_record_scope_changes_and_queries_see_history_not_just_membership() {
    let db = temp_db();
    let app = open(&db.0);
    let bed = json!({"id": "urn:ngsi-ld:Bed:c1", "type": "Bed", "scope": ["/Ward/East", "/Unit/A"],
        "occupancy": {"type": "Property", "value": 1}});
    assert_eq!(call(&app, "POST", "/ngsi-ld/v1/entities", Some(bed)).await.0, StatusCode::CREATED);
    // An attribute update leaves the Scopes alone, so no Scope instance is added.
    let patch = json!({"occupancy": {"type": "Property", "value": 2}});
    let (status, _) = call(&app, "PATCH", "/ngsi-ld/v1/entities/urn:ngsi-ld:Bed:c1/attrs", Some(patch)).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(scope_history(&app, "urn:ngsi-ld:Bed:c1").await.len(), 1);
    // Moving the bed: a merge replaces the Scopes; then they are removed with NGSI-LD Null.
    for scope in [json!("/Ward/West"), json!("urn:ngsi-ld:null")] {
        let (status, body) =
            call(&app, "PATCH", "/ngsi-ld/v1/entities/urn:ngsi-ld:Bed:c1", Some(json!({"scope": scope}))).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    }
    let history = scope_history(&app, "urn:ngsi-ld:Bed:c1").await;
    let shown: Vec<&Value> = history.iter().map(|i| &i["value"]).collect();
    assert_eq!(shown, [&json!(["/Ward/East", "/Unit/A"]), &json!("/Ward/West"), &json!("urn:ngsi-ld:null")]);
    for instance in &history {
        // observedAt is a copy of modifiedAt for a core API change (clause 4.5.6).
        assert_eq!(instance["observedAt"], instance["modifiedAt"], "{instance}");
    }
    assert_eq!(history[2]["deletedAt"], history[2]["observedAt"]);
    // A reading taken while the bed has no Scope.
    let patch = json!({"occupancy": {"type": "Property", "value": 3}});
    let (status, _) = call(&app, "PATCH", "/ngsi-ld/v1/entities/urn:ngsi-ld:Bed:c1/attrs", Some(patch)).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    // Current membership: no Scope now.
    let (_, now) = call(&app, "GET", "/ngsi-ld/v1/entities?type=Bed&scopeQ=/Ward/%23", None).await;
    assert_eq!(now, json!([]));
    // Membership over time: it was in /Ward/East, and the values recorded meanwhile come back.
    // Core API values here carry no observedAt, so the query runs on modifiedAt (clause 4.11).
    let ever = "timerel=after&timeAt=2020-01-01T00:00:00Z&timeproperty=modifiedAt";
    let found = query(&app, &format!("scopeQ=/Ward/East&{ever}&attrs=occupancy,scope")).await;
    assert_eq!(ids(&found), ["urn:ngsi-ld:Bed:c1"]);
    let kept: Vec<&Value> = found[0]["occupancy"].as_array().unwrap().iter().map(|i| &i["value"]).collect();
    assert_eq!(kept, [&json!(1), &json!(2)], "{found:?}");
    let west = query(&app, &format!("scopeQ=/Ward/West&{ever}&attrs=occupancy")).await;
    assert!(west[0].get("occupancy").is_none(), "no value was recorded while in /Ward/West: {west:?}");
    // Since the Scopes were removed, the bed has a value in the interval but no Scope.
    let removed_at = history[2]["observedAt"].as_str().unwrap();
    let since = format!("timerel=after&timeAt={removed_at}&timeproperty=modifiedAt");
    assert_eq!(query(&app, &format!("{since}&attrs=occupancy")).await.len(), 1);
    assert!(query(&app, &format!("scopeQ=/%23&{since}")).await.is_empty());
    // Deleting the entity ends the validity of the Scopes it has (clause 4.18).
    let (status, _) =
        call(&app, "PATCH", "/ngsi-ld/v1/entities/urn:ngsi-ld:Bed:c1", Some(json!({"scope": "/Ward/North"}))).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(call(&app, "DELETE", "/ngsi-ld/v1/entities/urn:ngsi-ld:Bed:c1", None).await.0, StatusCode::NO_CONTENT);
    let history = scope_history(&app, "urn:ngsi-ld:Bed:c1").await;
    assert_eq!(history.len(), 5);
    assert_eq!(history[4]["value"], "urn:ngsi-ld:null");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_scope_history_survives_a_restart() {
    let db = temp_db();
    let before = {
        let app = open(&db.0);
        beds(&app).await;
        query(&app, &format!("attrs=occupancy,scope&scopeQ=/Ward/East&{NOON_HOUR}")).await
    };
    let app = open(&db.0);
    let after = query(&app, &format!("attrs=occupancy,scope&scopeQ=/Ward/East&{NOON_HOUR}")).await;
    assert_eq!(ids(&after), ["urn:ngsi-ld:Bed:1", "urn:ngsi-ld:Bed:2"]);
    assert_eq!(before, after);
}
