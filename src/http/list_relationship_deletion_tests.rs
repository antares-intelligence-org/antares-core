//! Deleting a ListRelationship attribute (Delete Attribute, ETSI GS CIM 009 V1.9.1 clause 5.6.5)
//! and its temporal tombstone: "an array consisting of a single NGSI-LD Null" encodes a deleted
//! ListRelationship "in temporal evolutions" (clause 4.5.22.2), recorded with deletedAt set
//! (clauses 4.5.7, 4.5.8). Synthetic delivery routes under a made-up vocabulary, with controls:
//! a dataset instance deleted by datasetId, an untouched sibling ListRelationship, an ordinary
//! Relationship and a Property, a repeated delete and a delete of an attribute that is not there.

use super::csubscription_tests::{next, receiver};
use super::list_relationship_tests::{call, create, ld, objects, read, route, stops};
use crate::config::Limits;
use crate::state::AppState;
use crate::store::{SqliteStore, sqlite::SqliteOptions};
use axum::http::StatusCode;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const NULL: &str = "urn:ngsi-ld:null";
const NIGHT: &str = "urn:ngsi-ld:Dataset:night";

/// An app over a fresh SQLite file that records the temporal evolution of ordinary updates.
fn app() -> (crate::http::App, PathBuf) {
    let path = std::env::temp_dir().join(format!("antares-lrdel-{}.db", uuid::Uuid::new_v4()));
    let options =
        SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: std::time::Duration::from_secs(30) };
    let store = Arc::new(SqliteStore::open(&path, options).unwrap());
    (crate::http::app(AppState::new(ld(), store, "http://localhost".into(), Limits::default(), true)), path)
}

fn remove(path: &Path) {
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

/// Route 70: a default list of stops that doubles back, a night list in its own dataset, a
/// sibling list of detours, an approver (ordinary Relationship) and a check count (Property).
async fn night_route(app: &crate::http::App) {
    let mut entity = route(70);
    entity["stops"] = json!([stops(&["west", "east", "west"]),
        {"type": "ListRelationship", "objectList": objects(&["north"]), "datasetId": NIGHT}]);
    entity["detours"] = stops(&["south", "harbour"]);
    entity["approvedBy"] = json!({"type": "Relationship", "object": "urn:ngsi-ld:Person:p7"});
    entity["checkedOn"] = json!({"type": "Property", "value": 4});
    create(app, entity).await;
}

async fn delete(app: &crate::http::App, attr: &str, query: &str) -> StatusCode {
    let uri = format!("/ngsi-ld/v1/entities/urn:ngsi-ld:Route:70/attrs/{attr}{query}");
    call(app, "DELETE", &uri, None).await.0
}

async fn evolution(app: &crate::http::App, query: &str) -> Value {
    let uri = format!("/ngsi-ld/v1/temporal/entities/urn:ngsi-ld:Route:70{query}");
    let (status, body) = call(app, "GET", &uri, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

/// The instances of `attr` in a temporal representation, as an array either way.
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

#[tokio::test(flavor = "multi_thread")]
async fn deleting_the_default_list_records_a_null_object_list() {
    let (app, path) = app();
    night_route(&app).await;
    // Explicit dataset selection removes only the night instance (clause 5.6.5.4).
    assert_eq!(delete(&app, "stops", &format!("?datasetId={NIGHT}")).await, StatusCode::NO_CONTENT);
    let after = read(&app, 70, "").await;
    assert_eq!(after["stops"]["objectList"], objects(&["west", "east", "west"]), "{after}");
    assert!(after["stops"].get("datasetId").is_none(), "{after}");
    // No datasetId: the default instance goes, and with it the attribute.
    assert_eq!(delete(&app, "stops", "").await, StatusCode::NO_CONTENT);
    let after = read(&app, 70, "").await;
    assert!(after.get("stops").is_none(), "{after}");
    assert_eq!(after["detours"]["objectList"], objects(&["south", "harbour"]), "{after}");
    assert_eq!(after["approvedBy"]["object"], "urn:ngsi-ld:Person:p7", "{after}");
    assert_eq!(after["checkedOn"]["value"], 4, "{after}");
    // A repeat, and an attribute the entity never had, are ResourceNotFound.
    assert_eq!(delete(&app, "stops", "").await, StatusCode::NOT_FOUND);
    assert_eq!(delete(&app, "zones", "").await, StatusCode::NOT_FOUND);
    assert_eq!(delete(&app, "stops", &format!("?datasetId={NIGHT}")).await, StatusCode::NOT_FOUND);

    let body = evolution(&app, "?options=sysAttrs").await;
    let dead: Vec<Value> = tombstones(&body, "stops").into_iter().filter(|i| i.get("datasetId").is_none()).collect();
    assert_eq!(dead.len(), 1, "{body}");
    assert_eq!(dead[0]["type"], "ListRelationship", "{body}");
    assert_eq!(dead[0]["objectList"], json!([NULL]), "{body}");
    assert!(dead[0].get("value").is_none() && dead[0].get("object").is_none(), "{body}");
    assert!(dead[0]["instanceId"].is_string(), "{body}");
    // The live instances keep their Relationship Objects, in order and with the repeated stop.
    let live =
        instances(&body, "stops").into_iter().find(|i| i.get("deletedAt").is_none() && i.get("datasetId").is_none());
    assert_eq!(live.unwrap()["objectList"], objects(&["west", "east", "west"]), "{body}");
    // The untouched sibling, the Relationship and the Property have no tombstone.
    for attr in ["detours", "approvedBy", "checkedOn"] {
        assert!(tombstones(&body, attr).is_empty(), "{attr}: {body}");
    }
    assert_eq!(instances(&body, "detours")[0]["objectList"], objects(&["south", "harbour"]), "{body}");

    // The night instance, deleted while the default one survived, has its own deletion record in
    // its dataset (clauses 4.5.5, 4.5.8; src/http/instance_deletion_history_tests.rs).
    let night: Vec<Value> = tombstones(&body, "stops").into_iter().filter(|i| i["datasetId"] == NIGHT).collect();
    assert_eq!(night.len(), 1, "{body}");
    assert_eq!(night[0]["objectList"], json!([NULL]), "{body}");

    // Simplified, with a temporal query on deletedAt: each deleted instant holds the list of
    // NGSI-LD Null, paired with its deletedAt (clause 4.5.9, timeproperty of clause 4.11).
    let body =
        evolution(&app, "?options=temporalValues&timeproperty=deletedAt&timerel=after&timeAt=2000-01-01T00:00:00Z")
            .await;
    let (night_at, default_at) = (night[0]["deletedAt"].clone(), dead[0]["deletedAt"].clone());
    let expected = json!([
        {"type": "ListRelationship", "objectLists": [[[NULL], night_at]], "datasetId": NIGHT},
        {"type": "ListRelationship", "objectLists": [[[NULL], default_at]]}]);
    assert_eq!(body["stops"], expected, "{body}");
    assert!(body.get("detours").is_none() && body.get("approvedBy").is_none(), "{body}");
    remove(&path);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_relationship_keeps_its_null_object() {
    let (app, path) = app();
    night_route(&app).await;
    assert_eq!(delete(&app, "approvedBy", "").await, StatusCode::NO_CONTENT);
    assert_eq!(delete(&app, "checkedOn", "").await, StatusCode::NO_CONTENT);
    let body = evolution(&app, "?options=sysAttrs").await;
    let relationship = tombstones(&body, "approvedBy");
    assert_eq!(relationship.len(), 1, "{body}");
    assert_eq!(relationship[0]["type"], "Relationship", "{body}");
    assert_eq!(relationship[0]["object"], NULL, "{body}");
    assert!(relationship[0].get("objectList").is_none(), "{body}");
    let property = tombstones(&body, "checkedOn");
    assert_eq!(property.len(), 1, "{body}");
    assert_eq!(property[0]["value"], NULL, "{body}");
    assert!(tombstones(&body, "stops").is_empty() && tombstones(&body, "detours").is_empty(), "{body}");
    remove(&path);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_deletion_notification_is_unchanged() {
    let (app, path) = app();
    let (port, mut rx) = receiver().await;
    let sub = json!({"type": "Subscription", "entities": [{"type": "Route"}], "watchedAttributes": ["stops"],
        "notificationTrigger": ["attributeDeleted"],
        "notification": {"endpoint": {"uri": format!("http://127.0.0.1:{port}/n")}}});
    let (status, body) = call(&app, "POST", "/ngsi-ld/v1/subscriptions", Some(sub)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    night_route(&app).await;
    assert_eq!(delete(&app, "stops", &format!("?datasetId={NIGHT}")).await, StatusCode::NO_CONTENT);
    // Clause 5.8.6, as before this change (046_48 stays open): the night instance is deleted while
    // the default one survives, so the key holds the survivor and the deleted instance as an
    // object with its datasetId; the whole attribute deleted is the bare name with NGSI-LD Null.
    let first = next(&mut rx).await;
    let night_null = json!({"type": "ListRelationship", "objectList": [NULL], "datasetId": NIGHT});
    assert_eq!(first["data"][0]["stops"], json!([stops(&["west", "east", "west"]), night_null]), "{first}");
    // The second delete waits for the first notification: deliveries are not ordered.
    assert_eq!(delete(&app, "stops", "").await, StatusCode::NO_CONTENT);
    let second = next(&mut rx).await;
    assert_eq!(second["data"][0]["stops"], NULL, "{second}");
    remove(&path);
}
