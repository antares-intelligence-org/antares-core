//! Purge Entities (clause 5.6.21) and type=* through the HTTP API. Synthetic entities only.

use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::memory::MemoryStore;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;

async fn app() -> crate::http::App {
    let ld = Ld::new(false, std::time::Duration::from_secs(1), 2).unwrap();
    let state =
        AppState::new(ld, Arc::new(MemoryStore::in_memory()), "http://localhost".into(), Limits::default(), false);
    let app = crate::http::app(state);
    for (id, kind) in [("urn:ngsi-ld:Ward:1", "Ward"), ("urn:ngsi-ld:Ward:2", "Ward"), ("urn:ngsi-ld:Bed:1", "Bed")] {
        let entity = json!({"id": id, "type": kind,
            "name": {"type": "Property", "value": id},
            "beds": {"type": "Property", "value": 4},
            "floor": {"type": "Property", "value": 2}});
        let (status, _) = call(&app, "POST", "/ngsi-ld/v1/entities", Some(entity)).await;
        assert_eq!(status, StatusCode::CREATED);
    }
    app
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

async fn ids(app: &crate::http::App) -> Vec<String> {
    let (_, list) = call(app, "GET", "/ngsi-ld/v1/entities?type=*", None).await;
    let mut ids: Vec<String> = list.as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap().into()).collect();
    ids.sort();
    ids
}

#[tokio::test(flavor = "multi_thread")]
async fn purge_deletes_the_matching_entities() {
    let app = app().await;
    let (status, body) = call(&app, "DELETE", "/ngsi-ld/v1/entities?type=Ward", None).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert_eq!(ids(&app).await, ["urn:ngsi-ld:Bed:1"]);
    let (status, _) = call(&app, "DELETE", "/ngsi-ld/v1/entities?local=true", None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(ids(&app).await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn purge_drops_or_keeps_attributes() {
    let app = app().await;
    let (status, _) = call(&app, "DELETE", "/ngsi-ld/v1/entities?type=Ward&drop=beds", None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, ward) = call(&app, "GET", "/ngsi-ld/v1/entities/urn:ngsi-ld:Ward:1", None).await;
    assert!(ward.get("beds").is_none() && ward.get("floor").is_some(), "{ward}");
    let (_, bed) = call(&app, "GET", "/ngsi-ld/v1/entities/urn:ngsi-ld:Bed:1", None).await;
    assert!(bed.get("beds").is_some(), "other types are untouched");

    let (status, _) = call(&app, "DELETE", "/ngsi-ld/v1/entities?id=urn:ngsi-ld:Bed:1&keep=name", None).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "keep narrows a purge enough");
    let (_, bed) = call(&app, "GET", "/ngsi-ld/v1/entities/urn:ngsi-ld:Bed:1", None).await;
    assert_eq!(bed["name"]["value"], "urn:ngsi-ld:Bed:1");
    assert!(bed.get("beds").is_none() && bed.get("floor").is_none(), "{bed}");
    assert_eq!(ids(&app).await.len(), 3, "keep and drop never delete entities");
}

#[tokio::test(flavor = "multi_thread")]
async fn purge_refuses_wide_or_contradictory_requests() {
    let app = app().await;
    for uri in [
        "/ngsi-ld/v1/entities",
        "/ngsi-ld/v1/entities?id=urn:ngsi-ld:Ward:1",
        "/ngsi-ld/v1/entities?type=Ward&keep=name&drop=beds",
        "/ngsi-ld/v1/entities?type=*&local=false",
        "/ngsi-ld/v1/entities?type=Ward&attrs=name",
    ] {
        let (status, body) = call(&app, "DELETE", uri, None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}: {body}");
    }
    assert_eq!(ids(&app).await.len(), 3);
}
