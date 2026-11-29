//! `expandValues` (clauses 4.9, 5.5.7, 5.7.2.4; Tables 5.2.12-1, 5.2.23-1, 6.4.3.2-1) through
//! the GET and POST query bindings and subscriptions. Synthetic transit stops and made-up
//! vocabularies under example.invalid; two user @contexts map the same term differently.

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

pub(super) const TRANSIT: &str = "https://contexts.example.invalid/transit.jsonld";
const LEGACY: &str = "https://contexts.example.invalid/legacy.jsonld";
const ELSEWHERE: &str = "https://contexts.example.invalid/elsewhere.jsonld";
pub(super) const TRAM: &str = "https://vocab.example.invalid/modes#Tram";
const FERRY: &str = "https://vocab.example.invalid/modes#Ferry";
const TRAMWAY: &str = "https://vocab.example.invalid/legacy#Tramway";
const DEFAULT_CABLECAR: &str = "https://uri.etsi.org/ngsi-ld/default-context/cablecar";

pub(super) fn transit() -> Value {
    json!({
        "Stop": "https://vocab.example.invalid/transit#Stop",
        "travelMode": "https://vocab.example.invalid/transit#travelMode",
        "label": "https://vocab.example.invalid/transit#label",
        "level": "https://vocab.example.invalid/transit#level",
        "operator": "https://vocab.example.invalid/transit#operator",
        "tram": TRAM,
        "bus": "https://vocab.example.invalid/modes#Bus",
        "md": "https://vocab.example.invalid/modes#",
        "op": "urn:ngsi-ld:Operator:"
    })
}

/// The same attribute names, but `tram` means something else.
fn legacy() -> Value {
    let mut context = transit();
    context["tram"] = json!(TRAMWAY);
    context
}

pub(super) fn ld() -> Ld {
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    ld.loader().insert(TRANSIT, json!({"@context": transit()}));
    ld.loader().insert(LEGACY, json!({"@context": legacy()}));
    let mut elsewhere = transit();
    elsewhere["@vocab"] = json!("https://vocab.example.invalid/elsewhere/");
    ld.loader().insert(ELSEWHERE, json!({"@context": elsewhere}));
    ld
}

fn app() -> crate::http::App {
    let state =
        AppState::new(ld(), Arc::new(MemoryStore::in_memory()), "http://localhost".into(), Limits::default(), false);
    crate::http::app(state)
}

fn link(context: &str) -> String {
    format!(r#"<{context}>; rel="http://www.w3.org/ns/json-ld#context"; type="application/ld+json""#)
}

async fn call(
    app: &crate::http::App,
    method: &str,
    uri: &str,
    context: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("Content-Type", "application/json")
        .header("Link", link(context))
        .body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn stop(n: u32, mode: Value) -> Value {
    json!({"id": format!("urn:ngsi-ld:Stop:{n}"), "type": "Stop", "travelMode": {"type": "VocabProperty", "vocab": mode}})
}

/// Stop 1: a tram stop whose label is the literal "tram", level 3, run by operator north.
/// Stop 2: bus and ferry. Stop 3: a term no context defines (core @vocab). Stop 4: written
/// with the legacy context, where `tram` is another IRI.
async fn stops(app: &crate::http::App) {
    let mut first = stop(1, json!("tram"));
    first["label"] = json!({"type": "Property", "value": "tram"});
    first["level"] = json!({"type": "Property", "value": 3});
    first["operator"] = json!({"type": "Relationship", "object": "urn:ngsi-ld:Operator:north"});
    for (entity, context) in [
        (first, TRANSIT),
        (stop(2, json!(["bus", "md:Ferry"])), TRANSIT),
        (stop(3, json!("cablecar")), TRANSIT),
        (stop(4, json!("tram")), LEGACY),
    ] {
        let (status, body) = call(app, "POST", "/ngsi-ld/v1/entities", context, Some(entity)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    }
}

fn enc(q: &str) -> String {
    q.replace('%', "%25")
        .replace('"', "%22")
        .replace('#', "%23")
        .replace(' ', "%20")
        .replace(';', "%3B")
        .replace('|', "%7C")
        .replace('<', "%3C")
        .replace('>', "%3E")
}

async fn found(app: &crate::http::App, q: &str, expand: Option<&str>, context: &str) -> Vec<String> {
    let mut uri = format!("/ngsi-ld/v1/entities?type=Stop&q={}", enc(q));
    if let Some(e) = expand {
        uri.push_str(&format!("&expandValues={e}"));
    }
    let (status, body) = call(app, "GET", &uri, context, None).await;
    assert_eq!(status, StatusCode::OK, "{q} {expand:?}: {body}");
    let mut ids: Vec<String> = body
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["id"].as_str().unwrap().rsplit(':').next().unwrap().to_string())
        .collect();
    ids.sort();
    ids
}

#[tokio::test(flavor = "multi_thread")]
async fn a_listed_vocab_property_is_compared_after_expansion() {
    let app = app();
    stops(&app).await;
    // The stored value is the IRI; the term alone does not equal it (unchanged behaviour).
    assert!(found(&app, r#"travelMode=="tram""#, None, TRANSIT).await.is_empty());
    assert_eq!(found(&app, r#"travelMode=="tram""#, Some("travelMode"), TRANSIT).await, ["1"]);
    // An absolute IRI is the same with and without expansion.
    assert_eq!(found(&app, &format!(r#"travelMode=="{TRAM}""#), None, TRANSIT).await, ["1"]);
    assert_eq!(found(&app, &format!(r#"travelMode=="{TRAM}""#), Some("travelMode"), TRANSIT).await, ["1"]);
    // A compact IRI, quoted or written as an unquoted URI.
    assert_eq!(found(&app, r#"travelMode=="md:Ferry""#, Some("travelMode"), TRANSIT).await, ["2"]);
    assert_eq!(found(&app, "travelMode==md:Ferry", Some("travelMode"), TRANSIT).await, ["2"]);
    assert!(found(&app, "travelMode==md:Ferry", None, TRANSIT).await.is_empty());
    assert_eq!(found(&app, &format!(r#"travelMode=="{FERRY}""#), None, TRANSIT).await, ["2"]);
    // A term no context defines expands with the core @vocab, as it did when stop 3 was written.
    assert_eq!(found(&app, r#"travelMode=="cablecar""#, Some("travelMode"), TRANSIT).await, ["3"]);
    assert_eq!(found(&app, &format!(r#"travelMode=="{DEFAULT_CABLECAR}""#), None, TRANSIT).await, ["3"]);
    // Lists, inequality (an array target holding the value does not match) and the full name.
    assert_eq!(found(&app, r#"travelMode=="tram","bus""#, Some("travelMode"), TRANSIT).await, ["1", "2"]);
    assert_eq!(found(&app, r#"travelMode!="bus""#, Some("travelMode"), TRANSIT).await, ["1", "3", "4"]);
    let full = "https://vocab.example.invalid/transit%23travelMode";
    assert_eq!(found(&app, r#"travelMode=="tram""#, Some(full), TRANSIT).await, ["1"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_request_context_decides_what_a_value_means() {
    let app = app();
    stops(&app).await;
    // The legacy context maps `tram` to another IRI: stop 4, not stop 1 (clause 5.5.7).
    assert_eq!(found(&app, r#"travelMode=="tram""#, Some("travelMode"), LEGACY).await, ["4"]);
    assert_eq!(found(&app, &format!(r#"travelMode=="{TRAMWAY}""#), None, TRANSIT).await, ["4"]);
    // A user @vocab does not displace the core @context's (clause 4.4): `cablecar` still
    // expands into the default context, as it did when stop 3 was written.
    assert_eq!(found(&app, r#"travelMode=="cablecar""#, Some("travelMode"), ELSEWHERE).await, ["3"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_listed_attributes_and_coercible_members_are_expanded() {
    let app = app();
    stops(&app).await;
    // An unlisted attribute keeps the literal comparison next to a listed one.
    assert_eq!(found(&app, r#"travelMode=="tram";label=="tram""#, Some("travelMode"), TRANSIT).await, ["1"]);
    // A Property's string value is a literal, which the core @context does not coerce: listing
    // the attribute does not turn "tram" into an IRI for it (clause 5.5.7).
    assert_eq!(found(&app, r#"label=="tram""#, Some("label,travelMode"), TRANSIT).await, ["1"]);
    // Numbers are not strings; patterns are not values.
    assert_eq!(found(&app, "level==3", Some("level"), TRANSIT).await, ["1"]);
    assert!(found(&app, r#"travelMode~=^tram$"#, Some("travelMode"), TRANSIT).await.is_empty());
    assert_eq!(found(&app, "travelMode~=Tram$", Some("travelMode"), TRANSIT).await, ["1"]);
    // A Relationship object is coerced like `object` (@id): a compact IRI expands, a bare term
    // does not become a vocabulary IRI.
    assert_eq!(found(&app, r#"operator=="op:north""#, Some("operator"), TRANSIT).await, ["1"]);
    assert!(found(&app, r#"operator=="op:north""#, None, TRANSIT).await.is_empty());
    assert!(found(&app, r#"operator=="north""#, Some("operator"), TRANSIT).await.is_empty());
    // An attribute listed but not queried changes nothing; so does expandValues without q.
    assert_eq!(found(&app, r#"label=="tram""#, Some("operator"), TRANSIT).await, ["1"]);
    let (status, body) =
        call(&app, "GET", "/ngsi-ld/v1/entities?type=Stop&expandValues=travelMode", TRANSIT, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body.as_array().unwrap().len(), 4);
}

#[tokio::test(flavor = "multi_thread")]
async fn invalid_expand_values_is_bad_request_data() {
    let app = app();
    stops(&app).await;
    for expand in ["", "travelMode,", "travelMode,,label", "9mode", "mo%20de"] {
        let uri = format!("/ngsi-ld/v1/entities?type=Stop&q=travelMode==%22tram%22&expandValues={expand}");
        let (status, body) = call(&app, "GET", &uri, TRANSIT, None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{expand:?}: {body}");
    }
    // Both expanded and kept as JSON is contradictory.
    let uri =
        "/ngsi-ld/v1/entities?type=Stop&q=travelMode==%22tram%22&expandValues=travelMode&jsonKeys=label,travelMode";
    let (status, body) = call(&app, "GET", uri, TRANSIT, None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    // The grammar needs quotes around a term (clause 4.9), expandValues or not.
    let (status, _) =
        call(&app, "GET", "/ngsi-ld/v1/entities?type=Stop&q=travelMode==tram&expandValues=travelMode", TRANSIT, None)
            .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // The Query body member is a String (Table 5.2.23-1).
    let query = json!({"type": "Query", "entities": [{"type": "Stop"}], "q": "travelMode==\"tram\"", "expandValues": ["travelMode"]});
    let (status, _) = call(&app, "POST", "/ngsi-ld/v1/entityOperations/query", TRANSIT, Some(query)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_post_query_reads_expand_values_from_the_body() {
    let app = app();
    stops(&app).await;
    let query = json!({"type": "Query", "entities": [{"type": "Stop"}], "q": "travelMode==\"tram\",\"md:Ferry\"",
        "expandValues": "travelMode"});
    let (status, body) = call(&app, "POST", "/ngsi-ld/v1/entityOperations/query", TRANSIT, Some(query.clone())).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut ids: Vec<&str> = body.as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap()).collect();
    ids.sort();
    assert_eq!(ids, ["urn:ngsi-ld:Stop:1", "urn:ngsi-ld:Stop:2"]);
    // The @context in an application/ld+json body is the one used (clause 5.5.7).
    let mut in_body = query;
    in_body["@context"] = json!(LEGACY);
    in_body["q"] = json!("travelMode==\"tram\"");
    let request = Request::builder()
        .method("POST")
        .uri("/ngsi-ld/v1/entityOperations/query")
        .header("Content-Type", "application/ld+json")
        .body(Body::from(in_body.to_string()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value =
        serde_json::from_slice(&axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap()).unwrap();
    assert_eq!(
        body.as_array().unwrap().iter().map(|e| e["id"].clone()).collect::<Vec<_>>(),
        [json!("urn:ngsi-ld:Stop:4")]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subscription_expands_its_values_with_its_own_context() {
    let app = app();
    let (port, mut rx) = receiver().await;
    let sub = |expand: Value| {
        let mut s = json!({"type": "Subscription", "entities": [{"type": "Stop"}], "q": "travelMode==\"tram\"",
            "notification": {"endpoint": {"uri": format!("http://127.0.0.1:{port}/n")}}});
        if !expand.is_null() {
            s["expandValues"] = expand;
        }
        s
    };
    let (status, body) = call(&app, "POST", "/ngsi-ld/v1/subscriptions", TRANSIT, Some(sub(json!("travelMode")))).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    // A bus stop does not match; a tram stop does, though the entity is written with another
    // context in which the tram IRI is spelled out.
    let mut written = stop(10, json!("bus"));
    assert_eq!(call(&app, "POST", "/ngsi-ld/v1/entities", TRANSIT, Some(written.clone())).await.0, StatusCode::CREATED);
    nothing(&mut rx).await;
    written = stop(11, json!(TRAM));
    assert_eq!(call(&app, "POST", "/ngsi-ld/v1/entities", LEGACY, Some(written)).await.0, StatusCode::CREATED);
    let notification = next(&mut rx).await;
    assert_eq!(notification["data"][0]["id"], "urn:ngsi-ld:Stop:11", "{notification}");
    // The member is validated at creation and on update (Table 5.2.12-1).
    let (status, _) = call(&app, "POST", "/ngsi-ld/v1/subscriptions", TRANSIT, Some(sub(json!(["travelMode"])))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = call(&app, "POST", "/ngsi-ld/v1/subscriptions", TRANSIT, Some(sub(json!("travelMode,")))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, created) = call(&app, "POST", "/ngsi-ld/v1/subscriptions", TRANSIT, Some(sub(Value::Null))).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let (_, list) = call(&app, "GET", "/ngsi-ld/v1/subscriptions", TRANSIT, None).await;
    let plain = list.as_array().unwrap().iter().find(|s| s.get("expandValues").is_none()).unwrap()["id"].clone();
    let uri = format!("/ngsi-ld/v1/subscriptions/{}", plain.as_str().unwrap());
    let (status, _) = call(&app, "PATCH", &uri, TRANSIT, Some(json!({"expandValues": 5}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = call(&app, "PATCH", &uri, TRANSIT, Some(json!({"expandValues": "travelMode"}))).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, read) = call(&app, "GET", &uri, TRANSIT, None).await;
    assert_eq!(read["expandValues"], "travelMode");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_registration_subscription_refuses_expand_values() {
    let app = app();
    let sub = json!({"type": "Subscription", "entities": [{"type": "Stop"}], "q": "travelMode", "expandValues": "travelMode",
        "notification": {"endpoint": {"uri": "http://127.0.0.1:9/n"}}});
    let (status, body) = call(&app, "POST", "/ngsi-ld/v1/csourceSubscriptions", TRANSIT, Some(sub)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
}

#[tokio::test(flavor = "multi_thread")]
async fn temporal_queries_expand_listed_values_in_both_forms() {
    use crate::store::{SqliteStore, sqlite::SqliteOptions};
    let path = std::env::temp_dir().join(format!("antares-expand-{}.db", uuid::Uuid::new_v4()));
    let options =
        SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: std::time::Duration::from_secs(30) };
    let store = Arc::new(SqliteStore::open(&path, options).unwrap());
    let app = crate::http::app(AppState::new(ld(), store, "http://localhost".into(), Limits::default(), false));
    // The stop ran trams in the morning and buses in the afternoon.
    let at = |hm: &str| format!("2026-04-01T{hm}:00Z");
    let evolution = json!({"id": "urn:ngsi-ld:Stop:20", "type": "Stop", "travelMode": [
        {"type": "VocabProperty", "vocab": "tram", "observedAt": at("08:00")},
        {"type": "VocabProperty", "vocab": "bus", "observedAt": at("14:00")}]});
    let (status, body) = call(&app, "POST", "/ngsi-ld/v1/temporal/entities", TRANSIT, Some(evolution)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let get = |q: &str, expand: &str, window: String| {
        format!("/ngsi-ld/v1/temporal/entities?type=Stop&q={}{expand}&{window}", enc(q))
    };
    let morning = format!("timerel=before&timeAt={}", at("12:00"));
    let afternoon = format!("timerel=after&timeAt={}", at("12:00"));
    for (uri, expected) in [
        (get(r#"travelMode=="tram""#, "&expandValues=travelMode", morning.clone()), 1),
        (get(r#"travelMode=="tram""#, "&expandValues=travelMode", afternoon.clone()), 0),
        (get(r#"travelMode=="tram""#, "", morning.clone()), 0),
        (get(r#"travelMode=="bus""#, "&expandValues=travelMode", afternoon), 1),
    ] {
        let (status, body) = call(&app, "GET", &uri, TRANSIT, None).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
        assert_eq!(body.as_array().unwrap().len(), expected, "{uri}: {body}");
    }
    let query = json!({"type": "Query", "entities": [{"type": "Stop"}], "q": "travelMode==\"tram\"",
        "expandValues": "travelMode", "temporalQ": {"timerel": "before", "timeAt": at("12:00")}});
    let (status, body) = call(&app, "POST", "/ngsi-ld/v1/temporal/entityOperations/query", TRANSIT, Some(query)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body.as_array().unwrap().len(), 1, "{body}");
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}
