//! The @context of notifications (Table 5.2.12-1 jsonldContext, clauses 5.8.1, 5.8.6, 4.4, 6.3.8):
//! which context compacts the entity and what the subscriber is told, for a custom context that
//! maps a term to a made-up IRI and for the core context of this and another edition.
//! Notifications go to `*.capture.invalid` endpoints and are captured in process
//! (crate::delivery_capture): no socket is opened.

use crate::config::Limits;
use crate::delivery_capture;
use crate::ld::Ld;
use crate::ld::core_version_check::{CORE_V18, core_v18};
use crate::state::AppState;
use crate::store::memory::MemoryStore;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const CORE_V19: &str = crate::ld::CORE_CONTEXT_URL;
const MADE_UP: &str = "https://vocab.example.invalid/terms#reading";
const CUSTOM: &str = "https://contexts.example.invalid/custom.jsonld";
const WRAP_V18: &str = "https://contexts.example.invalid/wrap-v18.jsonld";
const WRAP_V19: &str = "https://contexts.example.invalid/wrap-v19.jsonld";
const DEVICE: &str = "urn:ngsi-ld:Device:d1";

fn state() -> AppState {
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    let custom = json!({"Device": "https://vocab.example.invalid/terms#Device", "label": MADE_UP});
    ld.loader().insert(CORE_V18, core_v18());
    ld.loader().insert(CUSTOM, json!({"@context": custom}));
    ld.loader().insert(WRAP_V18, json!({"@context": [custom, CORE_V18]}));
    ld.loader().insert(WRAP_V19, json!({"@context": [custom, CORE_V19]}));
    AppState::new(ld, Arc::new(MemoryStore::in_memory()), "http://localhost".into(), Limits::default(), false)
}

async fn post(app: &crate::http::App, uri: &str, body: Value) -> (StatusCode, Value) {
    let request = Request::builder().method("POST").uri(uri).header("Content-Type", "application/ld+json");
    let response = app.clone().oneshot(request.body(Body::from(body.to_string())).unwrap()).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn endpoint() -> String {
    format!("http://notify-{}.capture.invalid/n", uuid::Uuid::new_v4().simple())
}

async fn first_delivery(endpoint: &str) -> Value {
    for _ in 0..200 {
        if let Some(delivery) = delivery_capture::take(endpoint).into_iter().next() {
            return delivery.body;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("no notification to {endpoint}");
}

fn writer() -> Value {
    json!({"Device": "https://vocab.example.invalid/terms#Device", "reading": MADE_UP})
}

async fn write_device(app: &crate::http::App) {
    let device =
        json!({"id": DEVICE, "type": "Device", "reading": {"type": "Property", "value": 7}, "@context": writer()});
    assert_eq!(post(app, "/ngsi-ld/v1/entities", device).await.0, StatusCode::CREATED);
}

/// Subscribes with `jsonld_context`, creates a device whose attribute is written with another
/// term for the made-up IRI, and returns the subscription status and the delivered entity, or the
/// refusal.
async fn delivered(jsonld_context: &str) -> (StatusCode, Value) {
    let app = crate::http::app(state());
    let to = endpoint();
    let sub = json!({"type": "Subscription", "entities": [{"type": "Device"}], "jsonldContext": jsonld_context,
        "notification": {"endpoint": {"uri": to, "accept": "application/ld+json"}}, "@context": writer()});
    let (status, body) = post(&app, "/ngsi-ld/v1/subscriptions", sub).await;
    if status != StatusCode::CREATED {
        return (status, body);
    }
    write_device(&app).await;
    (status, first_delivery(&to).await["data"][0].clone())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_custom_jsonld_context_compacts_and_is_kept_with_the_core_context_last() {
    // jsonldContext is the @context to be used (Table 5.2.12-1, clause 5.8.6), the core context
    // is implicit and last (clause 4.4): the made-up IRI comes back as the jsonldContext's term,
    // not the subscription's, and the subscriber's context is kept in front of the core context.
    let (status, entity) = delivered(CUSTOM).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(entity["label"], json!({"type": "Property", "value": 7}), "{entity}");
    assert!(entity.get("reading").is_none());
    assert_eq!(entity["@context"], json!([CUSTOM, CORE_V19]));
    // A wrapper that already ends with the core context is sent back alone (Annex C.8).
    let (_, entity) = delivered(WRAP_V19).await;
    assert_eq!(entity["label"]["value"], 7);
    assert_eq!(entity["@context"], json!([WRAP_V19]));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_brokers_core_context_compacts_and_is_reported() {
    let (status, entity) = delivered(CORE_V19).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(entity[MADE_UP]["value"], 7, "no user term maps the IRI: {entity}");
    assert_eq!(entity["@context"], json!([CORE_V19]));
}

#[tokio::test(flavor = "multi_thread")]
async fn another_editions_core_jsonld_context_is_refused_not_substituted() {
    // Earlier the v1.8 core context was replaced by v1.9 without a word (the 046_20 review,
    // docs/DECISION_046_20.md). Now creation is BadRequestData and nothing is stored.
    let app = crate::http::app(state());
    let sub = json!({"id": "urn:ngsi-ld:Subscription:v18", "type": "Subscription", "entities": [{"type": "Device"}],
        "jsonldContext": CORE_V18,
        "notification": {"endpoint": {"uri": endpoint(), "accept": "application/ld+json"}}, "@context": writer()});
    let (status, body) = post(&app, "/ngsi-ld/v1/subscriptions", sub).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["type"], "https://uri.etsi.org/ngsi-ld/errors/BadRequestData");
    assert!(body["detail"].as_str().unwrap().contains("edition 1.8"), "{body}");
    let request =
        Request::builder().uri("/ngsi-ld/v1/subscriptions/urn:ngsi-ld:Subscription:v18").body(Body::empty()).unwrap();
    assert_eq!(app.clone().oneshot(request).await.unwrap().status(), StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subscription_stored_before_the_check_keeps_its_behaviour() {
    // Records are neither rewritten nor purged: one stored by an earlier build with the v1.8 core
    // context as jsonldContext still notifies with the v1.9 core context, as before, until its
    // jsonldContext is patched (docs/DECISION_046_20.md, "Stored subscriptions").
    let state = state();
    let app = crate::http::app(state.clone());
    let to = endpoint();
    let id = "urn:ngsi-ld:Subscription:stored-v18";
    let sub = json!({"id": id, "type": "Subscription", "entities": [{"type": "Device"}],
        "notification": {"endpoint": {"uri": to, "accept": "application/ld+json"}}, "@context": writer()});
    assert_eq!(post(&app, "/ngsi-ld/v1/subscriptions", sub).await.0, StatusCode::CREATED);
    let mut stored: Value = (*state.store.sub_get("", id).unwrap().unwrap()).clone();
    stored["jsonldContext"] = json!(CORE_V18);
    state.store.sub_put("", id, stored.clone()).unwrap();
    write_device(&app).await;
    assert_eq!(first_delivery(&to).await["data"][0]["@context"], json!([CORE_V19]));
    assert_eq!(state.store.sub_get("", id).unwrap().unwrap()["jsonldContext"], json!(CORE_V18), "kept");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_jsonld_context_that_embeds_another_core_version_is_refused() {
    // [custom, v1.8 core] is a valid context on its own, but with the v1.9 core context in the
    // last position (clause 4.4) it redefines protected terms, so notifications could not be
    // produced: BadRequestData when the subscription is created (clause 5.8.1.4). This is found by
    // processing the document, not by its URL.
    let (status, body) = delivered(WRAP_V18).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body["detail"].as_str().unwrap().contains("Protected term redefinition"));
}
