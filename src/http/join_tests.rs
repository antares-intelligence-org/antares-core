//! Linked Entity retrieval (join, joinLevel; clause 4.5.23) through the HTTP API, with synthetic
//! entities: an observation made by a device that sits in a ward, which sits in a hospital that
//! points back at the ward (a loop).

use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::memory::MemoryStore;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;

const OBS: &str = "urn:ngsi-ld:Observation:o1";
const DEVICE: &str = "urn:ngsi-ld:Device:d1";
const WARD: &str = "urn:ngsi-ld:Ward:w1";
const SITE: &str = "urn:ngsi-ld:Site:s1";

fn rel(object: &str) -> Value {
    json!({"type": "Relationship", "object": object})
}

async fn app() -> crate::http::App {
    let ld = Ld::new(false, std::time::Duration::from_secs(1), 2).unwrap();
    let state =
        AppState::new(ld, Arc::new(MemoryStore::in_memory()), "http://localhost".into(), Limits::default(), false);
    let app = crate::http::app(state);
    for entity in [
        json!({"id": OBS, "type": "Observation", "value": {"type": "Property", "value": 128},
            "madeBy": rel(DEVICE), "subject": rel("urn:ngsi-ld:Patient:elsewhere")}),
        json!({"id": DEVICE, "type": "Device", "name": {"type": "Property", "value": "cuff"}, "locatedIn": rel(WARD)}),
        json!({"id": WARD, "type": "Ward", "name": {"type": "Property", "value": "ward 3"}, "partOf": rel(SITE)}),
        json!({"id": SITE, "type": "Site", "name": {"type": "Property", "value": "site"}, "hasWard": rel(WARD),
            "teams": {"type": "ListRelationship", "objectList": [{"object": DEVICE}, {"object": WARD}]}}),
    ] {
        let (status, body) = call(&app, "POST", "/ngsi-ld/v1/entities", Some(entity)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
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

async fn get(app: &crate::http::App, uri: &str) -> Value {
    let (status, body) = call(app, "GET", uri, None).await;
    assert_eq!(status, StatusCode::OK, "{uri}: {body}");
    body
}

fn ids(list: &Value) -> Vec<&str> {
    list.as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn inline_adds_the_linked_entity_to_its_relationship() {
    let app = app().await;
    let body = get(&app, &format!("/ngsi-ld/v1/entities/{OBS}?join=inline")).await;
    assert_eq!(body["madeBy"]["object"], DEVICE);
    assert_eq!(body["madeBy"]["entity"]["id"], DEVICE);
    assert_eq!(body["madeBy"]["entity"]["name"]["value"], "cuff");
    // One level only: the device's own relationship is not followed.
    assert!(body["madeBy"]["entity"]["locatedIn"].get("entity").is_none());
    // An object that is not stored here is left as it is.
    assert!(body["subject"].get("entity").is_none());

    let kv = get(&app, &format!("/ngsi-ld/v1/entities/{OBS}?join=inline&options=keyValues")).await;
    assert_eq!(kv["madeBy"], json!({"id": DEVICE, "type": "Device", "name": "cuff", "locatedIn": WARD}));
    assert_eq!(kv["subject"], "urn:ngsi-ld:Patient:elsewhere");
}

#[tokio::test(flavor = "multi_thread")]
async fn join_level_follows_deeper_and_stops_at_loops() {
    let app = app().await;
    let body = get(&app, &format!("/ngsi-ld/v1/entities/{OBS}?join=inline&joinLevel=3&options=keyValues")).await;
    let ward = &body["madeBy"]["locatedIn"];
    assert_eq!(ward["id"], WARD);
    let site = &ward["partOf"];
    assert_eq!(site["id"], SITE);
    // The site points back at the ward, which is already on the path: it stays a URI.
    assert_eq!(site["hasWard"], WARD);
    assert_eq!(site["teams"], json!([DEVICE, WARD]));

    let normalized = get(&app, &format!("/ngsi-ld/v1/entities/{SITE}?join=inline")).await;
    let list = normalized["teams"]["entityList"].as_array().unwrap();
    assert_eq!(list.iter().map(|e| e["id"].as_str().unwrap()).collect::<Vec<_>>(), [DEVICE, WARD]);
    assert_eq!(normalized["hasWard"]["entity"]["id"], WARD);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_relationship_with_several_objects_links_each() {
    let app = app().await;
    let both = json!({"id": "urn:ngsi-ld:Round:r1", "type": "Round",
        "visits": {"type": "Relationship", "object": [WARD, SITE]}});
    call(&app, "POST", "/ngsi-ld/v1/entities", Some(both)).await;
    let inline = get(&app, "/ngsi-ld/v1/entities/urn:ngsi-ld:Round:r1?join=inline").await;
    assert_eq!(inline["visits"]["object"], json!([WARD, SITE]));
    assert_eq!(ids(&inline["visits"]["entity"]), [WARD, SITE]);
    let kv = get(&app, "/ngsi-ld/v1/entities/urn:ngsi-ld:Round:r1?join=inline&options=keyValues").await;
    assert_eq!(ids(&kv["visits"]), [WARD, SITE]);
    let flat = get(&app, "/ngsi-ld/v1/entities/urn:ngsi-ld:Round:r1?join=flat").await;
    assert_eq!(ids(&flat), ["urn:ngsi-ld:Round:r1", WARD, SITE]);
    // Flat is always an array (clause 4.5.23.3), even when nothing is linked locally.
    let alone = get(&app, "/ngsi-ld/v1/entities/urn:ngsi-ld:Device:d1?join=flat&pick=id,name").await;
    assert_eq!(ids(&alone), [DEVICE]);
}

#[tokio::test(flavor = "multi_thread")]
async fn flat_appends_each_linked_entity_once() {
    let app = app().await;
    let one = get(&app, &format!("/ngsi-ld/v1/entities/{OBS}?join=flat&options=keyValues")).await;
    assert_eq!(ids(&one), [OBS, DEVICE]);
    assert_eq!(one[0]["madeBy"], DEVICE, "flat leaves the linking entity as it is");

    let deep = get(&app, &format!("/ngsi-ld/v1/entities/{OBS}?join=flat&joinLevel=5")).await;
    assert_eq!(ids(&deep), [OBS, DEVICE, WARD, SITE]);

    let query = get(&app, "/ngsi-ld/v1/entities?type=Site,Ward&join=flat").await;
    let mut found = ids(&query);
    found.sort();
    assert_eq!(found, [DEVICE, SITE, WARD], "the ward is linked and matched, but listed once");
}

#[tokio::test(flavor = "multi_thread")]
async fn nested_pick_and_omit_shape_the_linked_entities() {
    let app = app().await;
    let body = get(&app, &format!("/ngsi-ld/v1/entities/{OBS}?join=inline&pick=id,madeBy%7Bid,name%7D")).await;
    assert_eq!(body["id"], OBS);
    assert!(body.get("value").is_none());
    assert_eq!(body["madeBy"]["entity"], json!({"id": DEVICE, "name": {"type": "Property", "value": "cuff"}}));

    let omitted = get(&app, &format!("/ngsi-ld/v1/entities/{OBS}?join=inline&omit=madeBy%7BlocatedIn%7D")).await;
    let device = &omitted["madeBy"]["entity"];
    assert_eq!(device["id"], DEVICE);
    assert!(device.get("locatedIn").is_none());
    assert!(omitted.get("value").is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn post_query_and_invalid_parameters() {
    let app = app().await;
    let (status, body) = call(
        &app,
        "POST",
        "/ngsi-ld/v1/entityOperations/query",
        Some(json!({"type": "Query", "entities": [{"type": "Observation"}], "join": "inline", "joinLevel": 2})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body[0]["madeBy"]["entity"]["locatedIn"]["entity"]["id"], WARD);

    for query in ["join=deep", "join=inline&joinLevel=0", "join=flat&joinLevel=x", "pick=madeBy%7Bname%7D"] {
        let (status, body) = call(&app, "GET", &format!("/ngsi-ld/v1/entities/{OBS}?{query}"), None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}: {body}");
    }
    let none = get(&app, &format!("/ngsi-ld/v1/entities/{OBS}?join=@none&joinLevel=4")).await;
    assert!(none["madeBy"].get("entity").is_none());
    let (status, _) = call(&app, "GET", &format!("/ngsi-ld/v1/entities/{OBS}?containedBy={DEVICE}"), None).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "containedBy is still not supported");
}

#[tokio::test(flavor = "multi_thread")]
async fn subscriptions_check_join_at_creation() {
    let app = app().await;
    let sub = |notification: Value| {
        json!({"type": "Subscription", "entities": [{"type": "Observation"}],
            "notification": notification})
    };
    let endpoint = json!({"uri": "http://127.0.0.1:1/notify"});
    for bad in
        [json!({"endpoint": endpoint, "join": "deep"}), json!({"endpoint": endpoint, "join": "flat", "joinLevel": 0})]
    {
        let (status, body) = call(&app, "POST", "/ngsi-ld/v1/subscriptions", Some(sub(bad))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    }
    let good = json!({"endpoint": endpoint, "join": "inline", "joinLevel": 2, "pick": ["madeBy{name}"]});
    let (status, body) = call(&app, "POST", "/ngsi-ld/v1/subscriptions", Some(sub(good))).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}
