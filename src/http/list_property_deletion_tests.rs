//! Deleting a ListProperty attribute and its temporal record: "an array consisting of a single
//! NGSI-LD Null" encodes a deleted ListProperty "in temporal evolutions", and a ListProperty never
//! has "value" (ETSI GS CIM 009 V1.9.1 clause 4.5.21.2); the record carries deletedAt (clause
//! 4.5.7). Synthetic beehives under a made-up vocabulary, read back through Retrieve and Query
//! Temporal Evolution (GET and POST). Controls: an ordered history with a repeated value, a
//! dataset instance, an untouched sibling ListProperty, an ordinary Property, a ListRelationship,
//! an empty list (not a deletion), Merge Entity with the one-Null array, repeated, missing and
//! unknown-dataset deletes.

use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::{SqliteStore, sqlite::SqliteOptions};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const APIARY: &str = "https://contexts.example.invalid/apiary.jsonld";
const NULL: &str = "urn:ngsi-ld:null";
const WINTER: &str = "urn:ngsi-ld:Dataset:winter";
const AFTER: &str = "timerel=after&timeAt=2000-01-01T00:00:00Z";

fn ld() -> Ld {
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    let vocab = |term: &str| format!("https://vocab.example.invalid/apiary#{term}");
    let context: serde_json::Map<String, Value> = ["Hive", "frames", "queens", "weight", "forages", "keeper", "notes"]
        .iter()
        .map(|t| (t.to_string(), Value::String(vocab(t))))
        .collect();
    ld.loader().insert(APIARY, json!({"@context": context}));
    ld
}

/// An app over a fresh SQLite file that records the temporal evolution of ordinary updates.
fn app() -> (crate::http::App, PathBuf) {
    let path = std::env::temp_dir().join(format!("antares-lpdel-{}.db", uuid::Uuid::new_v4()));
    let options = SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: Duration::from_secs(30) };
    let store = Arc::new(SqliteStore::open(&path, options).unwrap());
    (crate::http::app(AppState::new(ld(), store, "http://localhost".into(), Limits::default(), true)), path)
}

fn remove(path: &Path) {
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

async fn call(app: &crate::http::App, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let link = format!(r#"<{APIARY}>; rel="http://www.w3.org/ns/json-ld#context"; type="application/ld+json""#);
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

fn at(hm: &str) -> String {
    format!("2026-04-03T{hm}:00Z")
}

/// Hive `n`: a default frame list that repeats a value and a winter list in its own dataset, a
/// sibling list of queens, a weight, a ListRelationship of fields it forages and a keeper.
async fn hive(app: &crate::http::App, n: u32) {
    let entity = json!({"id": format!("urn:ngsi-ld:Hive:{n}"), "type": "Hive",
        "frames": [
            {"type": "ListProperty", "valueList": ["brood", "honey", "brood"], "observedAt": at("06:00")},
            {"type": "ListProperty", "valueList": [9, 4], "datasetId": WINTER, "observedAt": at("06:00")}],
        "queens": {"type": "ListProperty", "valueList": ["Q-2025"], "observedAt": at("06:00")},
        "weight": {"type": "Property", "value": 31.5, "observedAt": at("06:00")},
        "forages": {"type": "ListRelationship", "objectList": [{"object": "urn:ngsi-ld:Field:clover"}]},
        "keeper": {"type": "Relationship", "object": "urn:ngsi-ld:Person:k3"}});
    let (status, body) = call(app, "POST", "/ngsi-ld/v1/entities", Some(entity)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

async fn delete(app: &crate::http::App, n: u32, attr: &str, query: &str) -> StatusCode {
    let uri = format!("/ngsi-ld/v1/entities/urn:ngsi-ld:Hive:{n}/attrs/{attr}{query}");
    call(app, "DELETE", &uri, None).await.0
}

async fn evolution(app: &crate::http::App, n: u32, query: &str) -> Value {
    let uri = format!("/ngsi-ld/v1/temporal/entities/urn:ngsi-ld:Hive:{n}?{query}");
    let (status, body) = call(app, "GET", &uri, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

fn instances(body: &Value, attr: &str) -> Vec<Value> {
    match &body[attr] {
        Value::Array(items) => items.clone(),
        Value::Null => Vec::new(),
        one => vec![one.clone()],
    }
}

fn tombstones(body: &Value, attr: &str) -> Vec<Value> {
    instances(body, attr).into_iter().filter(|i| i.get("deletedAt").is_some()).collect()
}

fn default_instances(body: &Value, attr: &str) -> Vec<Value> {
    instances(body, attr).into_iter().filter(|i| i.get("datasetId").is_none()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_a_list_property_records_a_null_value_list() {
    let (app, path) = app();
    hive(&app, 1).await;
    // A second data point; an empty list is a value, not a deletion.
    let attr = "/ngsi-ld/v1/entities/urn:ngsi-ld:Hive:1/attrs/frames";
    let patch = json!({"type": "ListProperty", "valueList": ["honey", "empty"], "observedAt": at("09:00")});
    assert_eq!(call(&app, "PATCH", attr, Some(patch)).await.0, StatusCode::NO_CONTENT);
    let attr = "/ngsi-ld/v1/entities/urn:ngsi-ld:Hive:1/attrs/queens";
    let patch = json!({"type": "ListProperty", "valueList": [], "observedAt": at("09:00")});
    assert_eq!(call(&app, "PATCH", attr, Some(patch)).await.0, StatusCode::NO_CONTENT);

    // Explicit dataset selection removes the winter list only; then the default list goes.
    assert_eq!(delete(&app, 1, "frames", &format!("?datasetId={WINTER}")).await, StatusCode::NO_CONTENT);
    assert_eq!(delete(&app, 1, "frames", "?datasetId=urn:ngsi-ld:Dataset:spring").await, StatusCode::NOT_FOUND);
    assert_eq!(delete(&app, 1, "frames", "").await, StatusCode::NO_CONTENT);
    assert_eq!(delete(&app, 1, "frames", "").await, StatusCode::NOT_FOUND);
    assert_eq!(delete(&app, 1, "notes", "").await, StatusCode::NOT_FOUND);
    let (_, now) = call(&app, "GET", "/ngsi-ld/v1/entities/urn:ngsi-ld:Hive:1", None).await;
    assert!(now.get("frames").is_none(), "{now}");
    assert_eq!(now["queens"]["valueList"], json!([]), "{now}");

    let body = evolution(&app, 1, "options=sysAttrs").await;
    let dead: Vec<Value> = tombstones(&body, "frames").into_iter().filter(|i| i.get("datasetId").is_none()).collect();
    assert_eq!(dead.len(), 1, "{body}");
    assert_eq!(dead[0]["type"], "ListProperty", "{body}");
    assert_eq!(dead[0]["valueList"], json!([NULL]), "{body}");
    assert!(dead[0].get("value").is_none(), "a ListProperty never has value (4.5.21.2): {body}");
    assert!(dead[0]["deletedAt"].is_string() && dead[0]["instanceId"].is_string(), "{body}");
    // The data points before the deletion keep their order, the repeated value and its place.
    let lists: Vec<Value> = default_instances(&body, "frames")
        .into_iter()
        .filter(|i| i.get("deletedAt").is_none())
        .map(|i| i["valueList"].clone())
        .collect();
    // When siblings are copied (`CopySiblings`, the earlier behaviour), a third is the
    // surviving list recorded again when the winter instance was deleted.
    let (first, second) = (json!(["brood", "honey", "brood"]), json!(["honey", "empty"]));
    let copied = crate::intent::SIBLING_POLICY == crate::intent::SiblingPolicy::CopySiblings;
    let expected = if copied { vec![first, second.clone(), second] } else { vec![first, second] };
    assert_eq!(lists, expected, "{body}");
    // The emptied sibling, the Property, the ListRelationship and the Relationship have no record.
    for attr in ["queens", "weight", "forages", "keeper"] {
        assert!(tombstones(&body, attr).is_empty(), "{attr}: {body}");
    }
    assert!(instances(&body, "queens").iter().any(|i| i["valueList"] == json!([])), "{body}");

    // The winter instance, deleted while the default one survived, has its own deletion record
    // in its dataset (clauses 4.5.5, 4.5.7; src/http/instance_deletion_history_tests.rs).
    let winter: Vec<Value> = tombstones(&body, "frames").into_iter().filter(|i| i["datasetId"] == WINTER).collect();
    assert_eq!(winter.len(), 1, "{body}");
    assert_eq!(winter[0]["valueList"], json!([NULL]), "{body}");

    // A temporal query on deletedAt returns the two records, normalized and simplified, by GET...
    let only = evolution(&app, 1, &format!("timeproperty=deletedAt&{AFTER}")).await;
    let normalized = json!([
        {"type": "ListProperty", "valueList": [NULL], "datasetId": WINTER, "instanceId": winter[0]["instanceId"]},
        {"type": "ListProperty", "valueList": [NULL], "instanceId": dead[0]["instanceId"]}]);
    assert_eq!(only["frames"], normalized, "{only}");
    assert!(only.get("queens").is_none() && only.get("weight").is_none(), "{only}");
    let simple = json!([
        {"type": "ListProperty", "valueLists": [[[NULL], winter[0]["deletedAt"]]], "datasetId": WINTER},
        {"type": "ListProperty", "valueLists": [[[NULL], dead[0]["deletedAt"]]]}]);
    let only = evolution(&app, 1, &format!("timeproperty=deletedAt&{AFTER}&options=temporalValues")).await;
    assert_eq!(only["frames"], simple, "{only}");
    // ... and by POST.
    let query = json!({"type": "Query", "entities": [{"type": "Hive"}], "attrs": ["frames"],
        "temporalQ": {"timeproperty": "deletedAt", "timerel": "after", "timeAt": "2000-01-01T00:00:00Z"}});
    let uri = "/ngsi-ld/v1/temporal/entityOperations/query";
    let (status, found) = call(&app, "POST", uri, Some(query.clone())).await;
    assert_eq!(status, StatusCode::OK, "{found}");
    assert_eq!(found[0]["frames"], normalized, "{found}");
    let (_, found) = call(&app, "POST", &format!("{uri}?format=temporalValues"), Some(query)).await;
    assert_eq!(found[0]["frames"], simple, "{found}");
    remove(&path);
}

#[tokio::test(flavor = "multi_thread")]
async fn merge_with_the_null_list_records_the_same_deletion() {
    let (app, path) = app();
    hive(&app, 2).await;
    let merge = json!({"queens": {"type": "ListProperty", "valueList": [NULL]}});
    let (status, body) = call(&app, "PATCH", "/ngsi-ld/v1/entities/urn:ngsi-ld:Hive:2", Some(merge)).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let body = evolution(&app, 2, "options=sysAttrs").await;
    let dead = tombstones(&body, "queens");
    assert_eq!(dead.len(), 1, "{body}");
    assert_eq!((&dead[0]["type"], &dead[0]["valueList"]), (&json!("ListProperty"), &json!([NULL])), "{body}");
    assert!(dead[0].get("value").is_none(), "{body}");
    assert!(tombstones(&body, "frames").is_empty(), "{body}");
    remove(&path);
}

#[tokio::test(flavor = "multi_thread")]
async fn other_deletion_records_are_unchanged() {
    let (app, path) = app();
    hive(&app, 3).await;
    for attr in ["weight", "forages", "keeper"] {
        assert_eq!(delete(&app, 3, attr, "").await, StatusCode::NO_CONTENT, "{attr}");
    }
    let body = evolution(&app, 3, "options=sysAttrs").await;
    let weight = tombstones(&body, "weight");
    assert_eq!(
        (weight.len(), &weight[0]["type"], &weight[0]["value"]),
        (1, &json!("Property"), &json!(NULL)),
        "{body}"
    );
    let forages = tombstones(&body, "forages");
    assert_eq!(forages.len(), 1, "{body}");
    assert_eq!(forages[0]["objectList"], json!([NULL]), "{body}");
    let keeper = tombstones(&body, "keeper");
    assert_eq!((keeper.len(), &keeper[0]["object"]), (1, &json!(NULL)), "{body}");
    for attr in ["frames", "queens"] {
        assert!(tombstones(&body, attr).is_empty(), "{attr}: {body}");
    }
    let simple = evolution(&app, 3, &format!("timeproperty=deletedAt&{AFTER}&options=temporalValues")).await;
    assert_eq!(simple["weight"]["values"][0][0], NULL, "{simple}");
    remove(&path);
}
