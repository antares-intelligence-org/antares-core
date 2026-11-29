//! The `id` of an EntitySelector is a URI or an array of URIs (ETSI GS CIM 009 V1.9.1 Table
//! 5.2.33-1) in subscriptions, Context Source subscriptions and the temporal POST query, as in the
//! POST query. A request with another shape is BadRequestData; a stored subscription holding one
//! still loads and can still be updated by a fragment that does not send `entities`. Synthetic
//! hives; notifications go to a receiver on 127.0.0.1 only; no context is fetched.

use super::csubscription_tests::{next, nothing, receiver};
use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::memory::MemoryStore;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;

fn hive(n: u32) -> String {
    format!("urn:ngsi-ld:Hive:{n}")
}

fn state() -> AppState {
    let ld = Ld::new(false, std::time::Duration::from_secs(1), 2).unwrap();
    AppState::new(ld, Arc::new(MemoryStore::in_memory()), "http://localhost".into(), Limits::default(), false)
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

async fn create_hive(app: &crate::http::App, n: u32) {
    let e = json!({"id": hive(n), "type": "Hive", "weight": {"type": "Property", "value": n}});
    assert_eq!(call(app, "POST", "/ngsi-ld/v1/entities", Some(e)).await.0, StatusCode::CREATED);
}

fn notified(notification: &Value) -> Vec<String> {
    notification["data"].as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap().to_string()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subscription_with_an_array_of_ids_notifies_for_those_entities_only() {
    let app = crate::http::app(state());
    let (port, mut rx) = receiver().await;
    let sub = json!({"type": "Subscription", "entities": [{"type": "Hive", "id": [hive(1), hive(3)]}],
        "notification": {"endpoint": {"uri": format!("http://127.0.0.1:{port}/n")}}});
    let (status, body) = call(&app, "POST", "/ngsi-ld/v1/subscriptions", Some(sub)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    for n in 1..=4 {
        create_hive(&app, n).await;
        match n {
            1 | 3 => assert_eq!(notified(&next(&mut rx).await), [hive(n)]),
            _ => nothing(&mut rx).await,
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn other_id_shapes_are_refused_when_a_subscription_is_written() {
    let app = crate::http::app(state());
    let endpoint = json!({"endpoint": {"uri": "http://127.0.0.1:1/n"}});
    for id in [json!(5), json!([]), json!([hive(1), 5]), json!({"id": hive(1)})] {
        for (path, kind) in
            [("/ngsi-ld/v1/subscriptions", "Subscription"), ("/ngsi-ld/v1/csourceSubscriptions", "Subscription")]
        {
            let sub = json!({"type": kind, "entities": [{"type": "Hive", "id": id}], "notification": endpoint});
            let (status, body) = call(&app, "POST", path, Some(sub)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{path} {id}: {body}");
        }
    }
    // A valid subscription, then an update that sends a bad selector.
    let sub = json!({"type": "Subscription", "id": "urn:ngsi-ld:Subscription:s1", "entities": [{"type": "Hive"}],
        "notification": endpoint});
    assert_eq!(call(&app, "POST", "/ngsi-ld/v1/subscriptions", Some(sub)).await.0, StatusCode::CREATED);
    let fragment = json!({"entities": [{"type": "Hive", "id": []}]});
    let uri = "/ngsi-ld/v1/subscriptions/urn:ngsi-ld:Subscription:s1";
    assert_eq!(call(&app, "PATCH", uri, Some(fragment)).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stored_subscription_with_another_id_shape_still_loads_and_can_be_updated() {
    let state = state();
    let app = crate::http::app(state.clone());
    let (port, mut rx) = receiver().await;
    let id = "urn:ngsi-ld:Subscription:legacy";
    let sub = json!({"type": "Subscription", "id": id, "entities": [{"type": "Hive"}],
        "notification": {"endpoint": {"uri": format!("http://127.0.0.1:{port}/n")}}});
    assert_eq!(call(&app, "POST", "/ngsi-ld/v1/subscriptions", Some(sub)).await.0, StatusCode::CREATED);
    // As a record written before the check: an id that is neither a URI nor an array of them.
    let mut stored = state.store.sub_get("", id).unwrap().unwrap().as_ref().clone();
    stored["entities"][0]["id"] = json!(5);
    state.store.sub_put("", id, stored).unwrap();
    // It still evaluates, read as no identifier (as before), so it notifies for any hive...
    create_hive(&app, 7).await;
    assert_eq!(notified(&next(&mut rx).await), [hive(7)]);
    // ...and an update that does not send entities is accepted and leaves that member as stored.
    let uri = format!("/ngsi-ld/v1/subscriptions/{id}");
    let (status, body) = call(&app, "PATCH", &uri, Some(json!({"q": "weight>0"}))).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert_eq!(state.store.sub_get("", id).unwrap().unwrap()["entities"][0]["id"], json!(5));
}
