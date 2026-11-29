//! Write failures end to end, through the router (`docs/WRITE_ATOMICITY.md`, gaps 1 to 5). Each
//! fault is a real SQLite failure made with TEMP objects on the writer connection
//! (`crate::store::sqlite::faults`): a COMMIT rejected by a deferred foreign key, or a statement
//! aborted by a trigger. The product code runs unchanged. After the fault is removed, the test
//! reads what the broker serves and what the file holds. No socket is opened.

use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::sqlite::{SqliteOptions, SqliteStore, faults};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

pub(super) struct Broker {
    pub app: crate::http::App,
    pub store: Arc<SqliteStore>,
}

fn temp_db(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("antares-write-failure-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("antares.db")
}

/// A broker on a fresh SQLite file that records history.
pub(super) fn broker(name: &str) -> Broker {
    let options = SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: Duration::from_secs(30) };
    let store = Arc::new(SqliteStore::open(&temp_db(name), options).unwrap());
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    let state = AppState::new(ld, store.clone(), "http://localhost".into(), Limits::default(), true);
    Broker { app: crate::http::app(state), store }
}

pub(super) async fn send(app: &crate::http::App, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let mut request = Request::builder().method(method).uri(uri);
    if body.is_some() {
        request = request.header("Content-Type", "application/json");
    }
    let body = body.map(|b| Body::from(b.to_string())).unwrap_or_else(Body::empty);
    let response = app.clone().oneshot(request.body(body).unwrap()).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// A row count read on the writer connection, outside any transaction.
pub(super) fn count(store: &SqliteStore, sql: &str) -> i64 {
    store.with_writer_connection(|c| c.query_row(sql, [], |r| r.get(0)).unwrap())
}

pub(super) fn vehicle(id: &str, speed: f64) -> Value {
    json!({"id": id, "type": "Vehicle", "speed": {"type": "Property", "value": speed}})
}

#[tokio::test]
async fn a_request_whose_commit_fails_is_answered_500_and_leaves_nothing() {
    let b = broker("commit");
    faults::fail_commit_after(&b.store, "entities");
    let (status, body) =
        send(&b.app, "POST", "/ngsi-ld/v1/entities", Some(vehicle("urn:ngsi-ld:Vehicle:c1", 1.0))).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert!(body["detail"].as_str().unwrap_or_default().contains("FOREIGN KEY constraint failed"), "{body}");
    faults::clear(&b.store);
    let (status, _) = send(&b.app, "GET", "/ngsi-ld/v1/entities/urn:ngsi-ld:Vehicle:c1", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(count(&b.store, "SELECT COUNT(*) FROM main.entities"), 0);
    assert_eq!(count(&b.store, "SELECT COUNT(*) FROM main.temporal_instances"), 0);
    // The broker keeps working after the failed COMMIT.
    let (status, _) = send(&b.app, "POST", "/ngsi-ld/v1/entities", Some(vehicle("urn:ngsi-ld:Vehicle:c1", 2.0))).await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, entity) = send(&b.app, "GET", "/ngsi-ld/v1/entities/urn:ngsi-ld:Vehicle:c1", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(entity["speed"]["value"], 2.0);
}

const V: &str = "urn:ngsi-ld:Vehicle:g1";

async fn speed(b: &Broker) -> (StatusCode, Value) {
    let (status, entity) = send(&b.app, "GET", &format!("/ngsi-ld/v1/entities/{V}"), None).await;
    (status, entity["speed"]["value"].clone())
}

/// The instances of `speed` in the entity's temporal evolution, by instanceId.
async fn history(b: &Broker) -> Vec<String> {
    let (status, evolution) = send(&b.app, "GET", &format!("/ngsi-ld/v1/temporal/entities/{V}"), None).await;
    assert_eq!(status, StatusCode::OK, "{evolution}");
    let instances = match &evolution["speed"] {
        Value::Array(list) => list.clone(),
        Value::Object(_) => vec![evolution["speed"].clone()],
        _ => Vec::new(),
    };
    instances.iter().filter_map(|i| i["instanceId"].as_str().map(str::to_string)).collect()
}

// Gap 1: a later store call of the same operation fails after an earlier one wrote.

#[tokio::test]
async fn a_create_whose_history_write_fails_leaves_no_entity() {
    let b = broker("gap1-create");
    faults::fail_statement(&b.store, "INSERT", "temporal_instances");
    let (status, body) = send(&b.app, "POST", "/ngsi-ld/v1/entities", Some(vehicle(V, 1.0))).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    faults::clear(&b.store);
    assert_eq!(speed(&b).await.0, StatusCode::NOT_FOUND, "the entity row was not kept");
    assert_eq!(count(&b.store, "SELECT COUNT(*) FROM main.entities"), 0);
    assert_eq!(count(&b.store, "SELECT COUNT(*) FROM main.census_types"), 0, "no census count either");
}

#[tokio::test]
async fn an_update_whose_history_write_fails_leaves_the_entity_unchanged() {
    let b = broker("gap1-update");
    assert_eq!(send(&b.app, "POST", "/ngsi-ld/v1/entities", Some(vehicle(V, 1.0))).await.0, StatusCode::CREATED);
    faults::fail_statement(&b.store, "INSERT", "temporal_instances");
    let patch = json!({"speed": {"type": "Property", "value": 9.0}});
    let (status, body) = send(&b.app, "PATCH", &format!("/ngsi-ld/v1/entities/{V}/attrs"), Some(patch)).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    faults::clear(&b.store);
    assert_eq!(speed(&b).await, (StatusCode::OK, json!(1.0)));
}

#[tokio::test]
async fn a_delete_whose_history_write_fails_leaves_the_entity() {
    let b = broker("gap1-delete");
    assert_eq!(send(&b.app, "POST", "/ngsi-ld/v1/entities", Some(vehicle(V, 1.0))).await.0, StatusCode::CREATED);
    faults::fail_statement(&b.store, "UPDATE", "temporal_entities");
    let (status, body) = send(&b.app, "DELETE", &format!("/ngsi-ld/v1/entities/{V}"), None).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    faults::clear(&b.store);
    assert_eq!(speed(&b).await, (StatusCode::OK, json!(1.0)));
    assert_eq!(count(&b.store, "SELECT COUNT(*) FROM main.entity_types"), 1, "its index rows are kept");
}

// Gap 4: the temporal instance operations wrote in steps that took the writer lock separately.

#[tokio::test]
async fn a_temporal_instance_delete_whose_last_step_fails_leaves_the_instance() {
    let b = broker("gap4-instance");
    assert_eq!(send(&b.app, "POST", "/ngsi-ld/v1/entities", Some(vehicle(V, 1.0))).await.0, StatusCode::CREATED);
    let before = history(&b).await;
    assert_eq!(before.len(), 1);
    faults::fail_statement(&b.store, "UPDATE", "temporal_entities");
    let uri = format!("/ngsi-ld/v1/temporal/entities/{V}/attrs/speed/{}", before[0]);
    let (status, body) = send(&b.app, "DELETE", &uri, None).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    faults::clear(&b.store);
    assert_eq!(history(&b).await, before, "the instance was not deleted");
}

#[tokio::test]
async fn a_temporal_attribute_delete_whose_last_step_fails_leaves_the_attribute() {
    let b = broker("gap4-attribute");
    assert_eq!(send(&b.app, "POST", "/ngsi-ld/v1/entities", Some(vehicle(V, 1.0))).await.0, StatusCode::CREATED);
    let before = history(&b).await;
    faults::fail_statement(&b.store, "UPDATE", "temporal_entities");
    let uri = format!("/ngsi-ld/v1/temporal/entities/{V}/attrs/speed");
    let (status, body) = send(&b.app, "DELETE", &uri, None).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    faults::clear(&b.store);
    assert_eq!(history(&b).await, before);
}

// Gap 3: in-memory state and outgoing notifications ran ahead of the COMMIT.

const SUB: &str = "urn:ngsi-ld:Subscription:g3";

fn subscription(endpoint: &str) -> Value {
    json!({"id": SUB, "type": "Subscription", "entities": [{"type": "Vehicle"}],
        "notification": {"endpoint": {"uri": endpoint, "accept": "application/json"}}})
}

#[tokio::test]
async fn a_subscription_whose_commit_fails_is_not_served() {
    let b = broker("gap3-sub-create");
    faults::fail_commit_after(&b.store, "subscriptions");
    let (status, body) =
        send(&b.app, "POST", "/ngsi-ld/v1/subscriptions", Some(subscription("http://x.capture.invalid/n"))).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    faults::clear(&b.store);
    let (status, _) = send(&b.app, "GET", &format!("/ngsi-ld/v1/subscriptions/{SUB}"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "the mirror does not serve a subscription the file lacks");
    let (_, list) = send(&b.app, "GET", "/ngsi-ld/v1/subscriptions", None).await;
    assert_eq!(list, json!([]));
}

#[tokio::test]
async fn a_subscription_delete_whose_commit_fails_keeps_it_served() {
    let b = broker("gap3-sub-delete");
    let created =
        send(&b.app, "POST", "/ngsi-ld/v1/subscriptions", Some(subscription("http://x.capture.invalid/n"))).await;
    assert_eq!(created.0, StatusCode::CREATED, "{}", created.1);
    faults::fail_commit_after(&b.store, "subscriptions");
    let (status, body) = send(&b.app, "DELETE", &format!("/ngsi-ld/v1/subscriptions/{SUB}"), None).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    faults::clear(&b.store);
    let (status, _) = send(&b.app, "GET", &format!("/ngsi-ld/v1/subscriptions/{SUB}"), None).await;
    assert_eq!(status, StatusCode::OK, "the subscription is still in the file, so it is still served");
}

#[tokio::test]
async fn a_hosted_context_whose_commit_fails_is_not_served() {
    let b = broker("gap3-context");
    let hosted = |list: &Value| list.as_array().map(Vec::len).unwrap_or_default();
    let (_, before) = send(&b.app, "GET", "/ngsi-ld/v1/jsonldContexts?kind=Hosted", None).await;
    faults::fail_commit_after(&b.store, "subscriptions");
    let doc = json!({"@context": {"speed": "https://vocab.example.invalid/speed"}});
    let (status, body) = send(&b.app, "POST", "/ngsi-ld/v1/jsonldContexts", Some(doc)).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    faults::clear(&b.store);
    let (_, after) = send(&b.app, "GET", "/ngsi-ld/v1/jsonldContexts?kind=Hosted", None).await;
    assert_eq!(hosted(&after), hosted(&before), "the loader does not serve a context the file lacks: {after}");
}

#[tokio::test]
async fn a_write_whose_commit_fails_notifies_nobody() {
    let b = broker("gap3-notify");
    let endpoint = format!("http://g3-{}.capture.invalid/n", uuid::Uuid::new_v4().simple());
    let created = send(&b.app, "POST", "/ngsi-ld/v1/subscriptions", Some(subscription(&endpoint))).await;
    assert_eq!(created.0, StatusCode::CREATED, "{}", created.1);
    faults::fail_commit_after(&b.store, "entities");
    let (status, body) =
        send(&b.app, "POST", "/ngsi-ld/v1/entities", Some(vehicle("urn:ngsi-ld:Vehicle:lost", 1.0))).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    faults::clear(&b.store);
    // A later write that commits is notified; by then the lost one would have been too.
    let (status, _) =
        send(&b.app, "POST", "/ngsi-ld/v1/entities", Some(vehicle("urn:ngsi-ld:Vehicle:kept", 2.0))).await;
    assert_eq!(status, StatusCode::CREATED);
    let mut ids = Vec::new();
    for _ in 0..200 {
        for d in crate::delivery_capture::take(&endpoint) {
            ids.extend(
                d.body["data"].as_array().into_iter().flatten().filter_map(|e| e["id"].as_str().map(str::to_string)),
            );
        }
        if ids.iter().any(|i| i.ends_with(":kept")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    for d in crate::delivery_capture::take(&endpoint) {
        ids.extend(
            d.body["data"].as_array().into_iter().flatten().filter_map(|e| e["id"].as_str().map(str::to_string)),
        );
    }
    assert!(ids.iter().any(|i| i.ends_with(":kept")), "{ids:?}");
    assert!(!ids.iter().any(|i| i.ends_with(":lost")), "a write that was rolled back was notified: {ids:?}");
}

// Gap 5: Purge Entities answered an error after committing the entities it had already changed.

async fn wards(b: &Broker) {
    for n in 1..=3 {
        let ward = json!({"id": format!("urn:ngsi-ld:Ward:{n}"), "type": "Ward",
            "beds": {"type": "Property", "value": n}, "floor": {"type": "Property", "value": 2}});
        assert_eq!(send(&b.app, "POST", "/ngsi-ld/v1/entities", Some(ward)).await.0, StatusCode::CREATED);
    }
}

async fn ward(b: &Broker, n: u32) -> (StatusCode, Value) {
    send(&b.app, "GET", &format!("/ngsi-ld/v1/entities/urn:ngsi-ld:Ward:{n}"), None).await
}

#[tokio::test]
async fn a_purge_that_fails_part_way_deletes_nothing() {
    let b = broker("gap5-delete");
    wards(&b).await;
    // The second ward cannot be deleted; the first is deleted before it, in creation order.
    let id = "'urn:ngsi-ld:Ward:2'";
    faults::fail_statement_where(&b.store, "ward2", "DELETE", "entities", &format!("OLD.id = {id}"));
    let (status, body) = send(&b.app, "DELETE", "/ngsi-ld/v1/entities?type=Ward&local=true", None).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    faults::clear(&b.store);
    for n in 1..=3 {
        assert_eq!(ward(&b, n).await.0, StatusCode::OK, "Ward:{n} is still there after the failed purge");
    }
    assert_eq!(count(&b.store, "SELECT COUNT(*) FROM main.temporal_entities WHERE deleted IS NOT NULL"), 0);
}

#[tokio::test]
async fn a_purge_of_attributes_that_fails_part_way_changes_nothing() {
    let b = broker("gap5-drop");
    wards(&b).await;
    let id = "'urn:ngsi-ld:Ward:2'";
    faults::fail_statement_where(&b.store, "ward2", "UPDATE", "entities", &format!("OLD.id = {id}"));
    let (status, body) = send(&b.app, "DELETE", "/ngsi-ld/v1/entities?type=Ward&drop=beds&local=true", None).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    faults::clear(&b.store);
    for n in 1..=3 {
        let (status, entity) = ward(&b, n).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(entity["beds"]["value"], json!(n), "Ward:{n} keeps beds after the failed purge");
    }
}

#[tokio::test]
async fn a_purge_that_succeeds_is_unchanged() {
    let b = broker("gap5-ok");
    wards(&b).await;
    let (status, body) = send(&b.app, "DELETE", "/ngsi-ld/v1/entities?type=Ward&drop=beds&local=true", None).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    for n in 1..=3 {
        let (_, entity) = ward(&b, n).await;
        assert!(entity.get("beds").is_none() && entity["floor"]["value"] == json!(2), "{entity}");
    }
    let (status, _) = send(&b.app, "DELETE", "/ngsi-ld/v1/entities?type=Ward&local=true", None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    for n in 1..=3 {
        assert_eq!(ward(&b, n).await.0, StatusCode::NOT_FOUND);
    }
}
