//! Subscription writes that name another NGSI-LD edition (ETSI GS CIM 009 V1.9.1 clauses 4.4,
//! 5.8.1.4, 5.8.2.4, 5.8.6, 4.3.6.8, 5.5.6; Table 5.2.12-1), for Create and Update Subscription
//! and their Context Source Registration counterparts: another edition's core context as the
//! notification @context is refused, not replaced; the current core context, custom contexts and
//! look-alike URLs keep working; a refused write stores nothing; records stored before the check
//! are left as they are. Synthetic apiaries; contexts from the in-memory loader, endpoints
//! `*.capture.invalid` (no socket, no request).

use crate::config::Limits;
use crate::ld::{CORE_CONTEXT_URL, Ld};
use crate::state::AppState;
use crate::store::memory::MemoryStore;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const ETSI: &str = "https://uri.etsi.org/ngsi-ld/v1/ngsi-ld-core-context";
const APIARY: &str = "https://contexts.example.invalid/apiary.jsonld";
const LOOKALIKE_HOST: &str = "https://contexts.example.invalid/ngsi-ld/v1/ngsi-ld-core-context-v1.8.jsonld";
const LOOKALIKE_NAME: &str = "https://uri.etsi.org/ngsi-ld/v1/ngsi-ld-core-context-v1.8-apiary.jsonld";
const PROTECTED_CLASH: &str = "https://contexts.example.invalid/clash.jsonld";
const ABSENT: &str = "https://contexts.example.invalid/absent.jsonld";
const SUBS: &str = "/ngsi-ld/v1/subscriptions";
const CSUBS: &str = "/ngsi-ld/v1/csourceSubscriptions";
const LD: &str = "application/ld+json";
const JSON: &str = "application/json";

fn edition(version: &str) -> String {
    format!("{ETSI}-v{version}.jsonld")
}

fn state() -> AppState {
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    let apiary = json!({"Hive": "https://vocab.example.invalid/apiary#Hive",
        "honeyKg": "https://vocab.example.invalid/apiary#honeyKg"});
    for url in [APIARY, LOOKALIKE_HOST, LOOKALIKE_NAME] {
        ld.loader().insert(url, json!({"@context": apiary}));
    }
    ld.loader().insert(
        PROTECTED_CLASH,
        json!({"@context": {"@version": 1.1, "@protected": true,
        "type": "https://vocab.example.invalid/apiary#type"}}),
    );
    AppState::new(ld, Arc::new(MemoryStore::in_memory()), "http://localhost".into(), Limits::default(), false)
}

async fn call(
    app: &crate::http::App,
    method: &str,
    uri: &str,
    media: &str,
    link: Option<&str>,
    body: Value,
) -> (StatusCode, Value) {
    let mut request = Request::builder().method(method).uri(uri).header("Content-Type", media);
    if let Some(link) = link {
        request = request.header(
            "Link",
            format!(r#"<{link}>; rel="http://www.w3.org/ns/json-ld#context"; type="application/ld+json""#),
        );
    }
    let body = match body {
        Value::Null => Body::empty(),
        other => Body::from(other.to_string()),
    };
    let response = app.clone().oneshot(request.body(body).unwrap()).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// A subscription to hives with `extra` members (ld+json bodies also carry their @context there).
fn hive_sub(id: &str, extra: Value) -> Value {
    let mut sub = json!({"id": id, "type": "Subscription", "entities": [{"type": "Hive"}],
        "notification": {"endpoint": {"uri": "http://apiary-edition.capture.invalid/n"}}});
    sub.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    sub
}

fn kind(body: &Value) -> &str {
    body["type"].as_str().unwrap_or_default().rsplit('/').next().unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread")]
async fn creation_refuses_another_core_edition_in_every_form_and_stores_nothing() {
    let state = state();
    let app = crate::http::app(state.clone());
    let v18 = edition("1.8");
    let v17 = edition("1.7");
    for (n, (media, link, extra, why)) in [
        (LD, None, json!({"jsonldContext": v18, "@context": APIARY}), "jsonldContext, edition 1.8"),
        (LD, None, json!({"jsonldContext": v17, "@context": APIARY}), "jsonldContext, edition 1.7"),
        (LD, None, json!({"@context": v18}), "@context as a string"),
        (LD, None, json!({"@context": [APIARY, v18]}), "@context list with a custom context"),
        (LD, None, json!({"@context": [{"Hive": "https://vocab.example.invalid/apiary#Hive"}, v18]}), "inline + core"),
        (JSON, Some(v18.as_str()), json!({}), "Link header"),
        (LD, None, json!({"jsonldContext": [CORE_CONTEXT_URL], "@context": APIARY}), "jsonldContext as a list"),
    ]
    .into_iter()
    .enumerate()
    {
        let body = hive_sub(&format!("urn:ngsi-ld:Subscription:refused-{n}"), extra);
        let (status, answer) = call(&app, "POST", SUBS, media, link, body).await;
        assert_eq!((status, kind(&answer)), (StatusCode::BAD_REQUEST, "BadRequestData"), "{why}: {answer}");
    }
    assert!(state.store.sub_list("").unwrap().is_empty(), "a refused create stores nothing");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_current_core_custom_contexts_and_look_alikes_are_accepted() {
    let state = state();
    let app = crate::http::app(state.clone());
    for (n, (media, link, extra, why)) in [
        (LD, None, json!({"jsonldContext": CORE_CONTEXT_URL, "@context": APIARY}), "the v1.9 core context"),
        (LD, None, json!({"jsonldContext": LOOKALIKE_HOST, "@context": APIARY}), "same file name, other host"),
        (LD, None, json!({"jsonldContext": LOOKALIKE_NAME, "@context": APIARY}), "ETSI host, not a core name"),
        (LD, None, json!({"@context": [APIARY, CORE_CONTEXT_URL]}), "custom then the current core"),
        (JSON, Some(APIARY), json!({}), "custom Link header"),
        (JSON, None, json!({"entities": [{"type": "https://vocab.example.invalid/apiary#Hive"}]}), "no context"),
        // With jsonldContext set, the request @context only names terms, read as any request's is.
        (LD, None, json!({"jsonldContext": APIARY, "@context": [APIARY, edition("1.8")]}), "names only"),
        // The unversioned name names no edition; it stays the core context (not decided here).
        (LD, None, json!({"jsonldContext": format!("{ETSI}.jsonld"), "@context": APIARY}), "unversioned"),
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("urn:ngsi-ld:Subscription:accepted-{n}");
        let (status, answer) = call(&app, "POST", SUBS, media, link, hive_sub(&id, extra.clone())).await;
        assert_eq!(status, StatusCode::CREATED, "{why}: {answer}");
        if let Some(sent) = extra.get("jsonldContext") {
            let stored = state.store.sub_get("", &id).unwrap().unwrap();
            assert_eq!(&stored["jsonldContext"], sent, "{why}: kept as sent");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_patch_checks_what_it_sets_before_anything_is_stored() {
    let state = state();
    let app = crate::http::app(state.clone());
    let id = "urn:ngsi-ld:Subscription:hive-watch";
    let uri = format!("{SUBS}/{id}");
    let created =
        call(&app, "POST", SUBS, LD, None, hive_sub(id, json!({"jsonldContext": APIARY, "@context": APIARY})));
    assert_eq!(created.await.0, StatusCode::CREATED);
    let before = state.store.sub_get("", id).unwrap().unwrap();
    for (fragment, expected, why) in [
        (json!({"jsonldContext": edition("1.8")}), (StatusCode::BAD_REQUEST, "BadRequestData"), "edition 1.8"),
        (
            json!({"isActive": false, "jsonldContext": edition("1.6")}),
            (StatusCode::BAD_REQUEST, "BadRequestData"),
            "with another member",
        ),
        (json!({"jsonldContext": ABSENT}), (StatusCode::GATEWAY_TIMEOUT, "LdContextNotAvailable"), "cannot be loaded"),
        (
            json!({"jsonldContext": PROTECTED_CLASH}),
            (StatusCode::BAD_REQUEST, "BadRequestData"),
            "invalid with the core",
        ),
    ] {
        let (status, answer) = call(&app, "PATCH", &uri, JSON, None, fragment).await;
        assert_eq!((status, kind(&answer)), expected, "{why}: {answer}");
        assert_eq!(state.store.sub_get("", id).unwrap().unwrap(), before, "{why}: the record is unchanged");
    }
    let none = format!("{SUBS}/urn:ngsi-ld:Subscription:none");
    let unknown = call(&app, "PATCH", &none, JSON, None, json!({"jsonldContext": edition("1.8")}));
    assert_eq!(unknown.await.0, StatusCode::NOT_FOUND, "an unknown target comes first (clause 5.8.2.4)");

    let unrelated = call(&app, "PATCH", &uri, JSON, None, json!({"isActive": false})).await;
    assert_eq!(unrelated.0, StatusCode::NO_CONTENT);
    // A request @context names the fragment's terms and is not stored: an older core edition there
    // is read as in any other request.
    let names = call(&app, "PATCH", &uri, JSON, Some(edition("1.8").as_str()), json!({"isActive": true})).await;
    assert_eq!(names.0, StatusCode::NO_CONTENT, "{}", names.1);
    let to_core = call(&app, "PATCH", &uri, JSON, None, json!({"jsonldContext": CORE_CONTEXT_URL})).await;
    assert_eq!(to_core.0, StatusCode::NO_CONTENT);
    let after = state.store.sub_get("", id).unwrap().unwrap();
    assert_eq!(after["jsonldContext"], json!(CORE_CONTEXT_URL));
    assert_eq!(after["isActive"], json!(true));
    assert_eq!(after["_context"], before["_context"], "the stored @context is never changed by a patch");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_record_stored_before_the_check_is_left_as_it_is() {
    let state = state();
    let app = crate::http::app(state.clone());
    let id = "urn:ngsi-ld:Subscription:older-build";
    let uri = format!("{SUBS}/{id}");
    assert_eq!(
        call(&app, "POST", SUBS, LD, None, hive_sub(id, json!({"@context": APIARY}))).await.0,
        StatusCode::CREATED
    );
    // As an earlier build stored it: another edition's core context and conformance 1.8.
    let mut older: Value = (*state.store.sub_get("", id).unwrap().unwrap()).clone();
    older["jsonldContext"] = json!(edition("1.8"));
    older["ngsildConformance"] = json!("1.8");
    state.store.sub_put("", id, older).unwrap();
    let unrelated = call(&app, "PATCH", &uri, JSON, None, json!({"isActive": false})).await;
    assert_eq!(unrelated.0, StatusCode::NO_CONTENT, "{}", unrelated.1);
    let kept = state.store.sub_get("", id).unwrap().unwrap();
    assert_eq!((&kept["jsonldContext"], &kept["ngsildConformance"]), (&json!(edition("1.8")), &json!("1.8")));
    let (status, shown) = call(&app, "GET", &uri, JSON, None, Value::Null).await;
    assert_eq!((status, &shown["jsonldContext"]), (StatusCode::OK, &json!(edition("1.8"))), "shown as stored");
    let moved =
        call(&app, "PATCH", &uri, JSON, None, json!({"jsonldContext": CORE_CONTEXT_URL, "ngsildConformance": "1.9"}));
    assert_eq!(moved.await.0, StatusCode::NO_CONTENT);
    let moved = state.store.sub_get("", id).unwrap().unwrap();
    assert_eq!((&moved["jsonldContext"], &moved["ngsildConformance"]), (&json!(CORE_CONTEXT_URL), &json!("1.9")));
}

#[tokio::test(flavor = "multi_thread")]
async fn ngsild_conformance_is_the_current_edition_or_refused() {
    let state = state();
    let app = crate::http::app(state.clone());
    for (n, (value, expected)) in [
        (json!("1.9"), (StatusCode::CREATED, "")),
        (json!("1.8"), (StatusCode::UNPROCESSABLE_ENTITY, "OperationNotSupported")),
        (json!("1.11"), (StatusCode::UNPROCESSABLE_ENTITY, "OperationNotSupported")),
        (json!("1.8.0"), (StatusCode::BAD_REQUEST, "BadRequestData")),
        (json!(1.8), (StatusCode::BAD_REQUEST, "BadRequestData")),
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("urn:ngsi-ld:Subscription:conformance-{n}");
        let body = hive_sub(&id, json!({"ngsildConformance": value, "@context": APIARY}));
        let (status, answer) = call(&app, "POST", SUBS, LD, None, body).await;
        assert_eq!((status, kind(&answer)), expected, "{value}: {answer}");
        assert_eq!(state.store.sub_get("", &id).unwrap().is_some(), status == StatusCode::CREATED, "{value}");
    }
    let uri = format!("{SUBS}/urn:ngsi-ld:Subscription:conformance-0");
    let before = state.store.sub_get("", "urn:ngsi-ld:Subscription:conformance-0").unwrap().unwrap();
    let older = call(&app, "PATCH", &uri, JSON, None, json!({"ngsildConformance": "1.7"})).await;
    assert_eq!((older.0, kind(&older.1)), (StatusCode::UNPROCESSABLE_ENTITY, "OperationNotSupported"));
    assert_eq!(state.store.sub_get("", "urn:ngsi-ld:Subscription:conformance-0").unwrap().unwrap(), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn context_source_registration_subscriptions_share_the_check() {
    let state = state();
    let app = crate::http::app(state.clone());
    let key = crate::csub::store_key("");
    let refused =
        hive_sub("urn:ngsi-ld:Subscription:csr-refused", json!({"jsonldContext": edition("1.8"), "@context": APIARY}));
    let (status, answer) = call(&app, "POST", CSUBS, LD, None, refused).await;
    assert_eq!((status, kind(&answer)), (StatusCode::BAD_REQUEST, "BadRequestData"), "{answer}");
    let (status, answer) = call(
        &app,
        "POST",
        CSUBS,
        JSON,
        Some(edition("1.8").as_str()),
        hive_sub("urn:ngsi-ld:Subscription:csr-link", json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "Link header without jsonldContext: {answer}");
    let id = "urn:ngsi-ld:Subscription:csr-watch";
    let (status, answer) = call(
        &app,
        "POST",
        CSUBS,
        LD,
        None,
        hive_sub(id, json!({"jsonldContext": CORE_CONTEXT_URL, "@context": APIARY})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{answer}");
    let before = state.store.sub_get(&key, id).unwrap().unwrap();
    let uri = format!("{CSUBS}/{id}");
    for (fragment, expected) in [
        (json!({"jsonldContext": edition("1.8")}), StatusCode::BAD_REQUEST),
        (json!({"ngsildConformance": "1.8"}), StatusCode::UNPROCESSABLE_ENTITY),
        (json!({"jsonldContext": ABSENT}), StatusCode::GATEWAY_TIMEOUT),
    ] {
        let (status, answer) = call(&app, "PATCH", &uri, JSON, None, fragment.clone()).await;
        assert_eq!(status, expected, "{fragment}: {answer}");
        assert_eq!(state.store.sub_get(&key, id).unwrap().unwrap(), before, "{fragment}: unchanged");
    }
}
