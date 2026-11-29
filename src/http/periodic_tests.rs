//! Periodic notifications (timeInterval, clause 5.11) and throttling through the HTTP API: a
//! synthetic hospital dashboard receives the bed occupancy of its wards.

use super::csubscription_tests::{next, nothing, receiver};
use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::memory::MemoryStore;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

fn context() -> Value {
    json!({"Ward": "https://example.org/hospital#Ward", "beds": "https://example.org/hospital#beds"})
}

fn app() -> crate::http::App {
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    let state =
        AppState::new(ld, Arc::new(MemoryStore::in_memory()), "http://localhost".into(), Limits::default(), false);
    crate::periodic::start(state.notifier.clone(), 100);
    crate::http::app(state)
}

async fn call(app: &crate::http::App, method: &str, uri: &str, body: Value) -> StatusCode {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("Content-Type", "application/ld+json")
        .body(Body::from(body.to_string()))
        .unwrap();
    app.clone().oneshot(request).await.unwrap().status()
}

fn ward(id: &str, beds: u32) -> Value {
    json!({"id": id, "type": "Ward", "beds": {"type": "Property", "value": beds}, "@context": context()})
}

fn subscription(port: u16, extra: Value) -> Value {
    let mut sub = json!({"id": "urn:ngsi-ld:Subscription:occupancy", "type": "Subscription",
        "entities": [{"type": "Ward"}],
        "notification": {"endpoint": {"uri": format!("http://127.0.0.1:{port}/notify"), "accept": "application/json"}},
        "@context": context()});
    sub.as_object_mut().unwrap().extend(extra.as_object().cloned().unwrap_or_default());
    sub
}

#[tokio::test(flavor = "multi_thread")]
async fn a_time_interval_notifies_every_matching_entity_periodically() {
    let app = app();
    let (port, mut rx) = receiver().await;
    let created = call(&app, "POST", "/ngsi-ld/v1/subscriptions", subscription(port, json!({"timeInterval": 1}))).await;
    assert_eq!(created, StatusCode::CREATED);
    // No matching entity: no notification.
    nothing(&mut rx).await;

    assert_eq!(
        call(&app, "POST", "/ngsi-ld/v1/entities", ward("urn:ngsi-ld:Ward:north", 12)).await,
        StatusCode::CREATED
    );
    assert_eq!(
        call(&app, "POST", "/ngsi-ld/v1/entities", ward("urn:ngsi-ld:Ward:south", 8)).await,
        StatusCode::CREATED
    );
    // A tick may fall between the two creations; within a few intervals both wards are notified.
    let ids = |n: &Value| -> Vec<String> {
        let mut ids: Vec<String> =
            n["data"].as_array().unwrap().iter().filter_map(|e| e["id"].as_str().map(str::to_string)).collect();
        ids.sort();
        ids
    };
    let mut seen = ids(&next(&mut rx).await);
    for _ in 0..2 {
        if seen.len() == 2 {
            break;
        }
        seen = ids(&next(&mut rx).await);
    }
    assert_eq!(seen, vec!["urn:ngsi-ld:Ward:north", "urn:ngsi-ld:Ward:south"]);
    // Again one interval later, without any change.
    assert_eq!(ids(&next(&mut rx).await).len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn throttling_holds_back_notifications_within_its_period() {
    let app = app();
    let (port, mut rx) = receiver().await;
    let sub = subscription(port, json!({"throttling": 30}));
    assert_eq!(call(&app, "POST", "/ngsi-ld/v1/subscriptions", sub).await, StatusCode::CREATED);
    assert_eq!(call(&app, "POST", "/ngsi-ld/v1/entities", ward("urn:ngsi-ld:Ward:east", 4)).await, StatusCode::CREATED);
    next(&mut rx).await;
    let fragment = json!({"beds": {"type": "Property", "value": 5}, "@context": context()});
    let updated = call(&app, "PATCH", "/ngsi-ld/v1/entities/urn:ngsi-ld:Ward:east/attrs", fragment).await;
    assert_eq!(updated, StatusCode::NO_CONTENT);
    nothing(&mut rx).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn json_ld_notifications_carry_the_context_in_each_entity() {
    let app = app();
    let (port, mut rx) = receiver().await;
    let mut sub = subscription(port, json!({}));
    sub["notification"]["endpoint"]["accept"] = json!("application/ld+json");
    assert_eq!(call(&app, "POST", "/ngsi-ld/v1/subscriptions", sub).await, StatusCode::CREATED);
    assert_eq!(call(&app, "POST", "/ngsi-ld/v1/entities", ward("urn:ngsi-ld:Ward:west", 6)).await, StatusCode::CREATED);
    let notification = next(&mut rx).await;
    assert!(notification.get("@context").is_some(), "{notification}");
    assert_eq!(notification["data"][0]["@context"], notification["@context"], "clause 5.2.3");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_dataset_instance_stays_in_the_simplified_dataset_map() {
    let app = app();
    let (port, mut rx) = receiver().await;
    let mut sub =
        subscription(port, json!({"watchedAttributes": ["beds"], "notificationTrigger": ["attributeDeleted"]}));
    sub["notification"]["format"] = json!("keyValues");
    assert_eq!(call(&app, "POST", "/ngsi-ld/v1/subscriptions", sub).await, StatusCode::CREATED);
    let ward = json!({"id": "urn:ngsi-ld:Ward:icu", "type": "Ward", "beds": [
        {"type": "Property", "value": 10},
        {"type": "Property", "value": 9, "datasetId": "urn:ngsi-ld:Dataset:census"},
        {"type": "Property", "value": 11, "datasetId": "urn:ngsi-ld:Dataset:roster"}],
        "@context": context()});
    assert_eq!(call(&app, "POST", "/ngsi-ld/v1/entities", ward).await, StatusCode::CREATED);
    let request = Request::builder()
        .method("DELETE")
        .uri("/ngsi-ld/v1/entities/urn:ngsi-ld:Ward:icu/attrs/https%3A%2F%2Fexample.org%2Fhospital%23beds?datasetId=urn:ngsi-ld:Dataset:census")
        .body(Body::empty())
        .unwrap();
    assert_eq!(app.clone().oneshot(request).await.unwrap().status(), StatusCode::NO_CONTENT);
    let notification = next(&mut rx).await;
    assert_eq!(
        notification["data"][0]["beds"],
        json!({"dataset": {"@none": 10, "urn:ngsi-ld:Dataset:roster": 11, "urn:ngsi-ld:Dataset:census": "urn:ngsi-ld:null"}}),
        "{notification}"
    );
}
