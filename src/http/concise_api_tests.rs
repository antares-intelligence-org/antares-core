//! The concise representation through the API (clauses 4.5.2.3 to 4.5.24.3, 4.7.3, Tables
//! 6.3.7-1 and 5.2.14-1): concise payloads for every write, concise retrieval, query and
//! notifications, and round trips between the two representations. Synthetic vital-sign
//! observations only.

use super::csubscription_tests::{next, receiver};
use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::memory::MemoryStore;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Map, Value, json};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const O1: &str = "urn:ngsi-ld:Observation:o1";
const O2: &str = "urn:ngsi-ld:Observation:o2";
const CONTEXT_URL: &str = "https://example.org/vitals-context.jsonld";
const MONITOR: &str = "urn:ngsi-ld:Dataset:monitor";

fn context() -> Value {
    let iri = |t: &str| json!(format!("https://example.org/vitals#{t}"));
    let mut terms = Map::new();
    for t in ["Observation", "VitalSign", "code", "pulse", "reading", "flags", "components", "typed", "notGeo", "area"]
    {
        terms.insert(t.into(), iri(t));
    }
    for t in ["subject", "verifiedBy", "performers", "series", "status", "note", "device", "interpretation"] {
        terms.insert(t.into(), iri(t));
    }
    terms.insert("assessedAt".into(), iri("assessedAt"));
    Value::Object(terms)
}

fn app() -> crate::http::App {
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    ld.loader().insert(CONTEXT_URL, json!({"@context": context()}));
    let state =
        AppState::new(ld, Arc::new(MemoryStore::in_memory()), "http://localhost".into(), Limits::default(), false);
    crate::http::app(state)
}

/// A request with a JSON-LD body (its context inside), or with the context as a Link header.
async fn call(
    app: &crate::http::App,
    method: &str,
    uri: &str,
    body: Option<Value>,
    accept: &str,
) -> (StatusCode, Value) {
    let request = Request::builder().method(method).uri(uri).header("Accept", accept);
    let request = match body {
        Some(_) => request.header("Content-Type", "application/ld+json"),
        None => request.header(
            "Link",
            format!("<{CONTEXT_URL}>; rel=\"http://www.w3.org/ns/json-ld#context\"; type=\"application/ld+json\""),
        ),
    };
    let body = Body::from(body.map(|b| b.to_string()).unwrap_or_default());
    let response = app.clone().oneshot(request.body(body).unwrap()).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn send(app: &crate::http::App, method: &str, uri: &str, body: Value) -> StatusCode {
    let (status, answer) = call(app, method, uri, Some(body), "application/json").await;
    assert!(status.is_success() || status.is_client_error(), "{method} {uri}: {status} {answer}");
    status
}

async fn get(app: &crate::http::App, uri: &str) -> Value {
    let (status, body) = call(app, "GET", uri, None, "application/json").await;
    assert_eq!(status, StatusCode::OK, "{uri}: {body}");
    body
}

fn with_context(mut payload: Value, context: Value) -> Value {
    payload["@context"] = context;
    payload
}

/// One observation with every attribute kind, sub-attributes, a datasetId instance and values
/// that must not be read back as something else, in the normalized representation.
fn normalized(id: &str) -> Value {
    json!({
        "id": id, "type": ["Observation", "VitalSign"],
        "code": {"type": "Property", "value": "8867-4"},
        "pulse": [
            {"type": "Property", "value": 72, "unitCode": "/min", "observedAt": "2026-11-19T08:00:00Z"},
            {"type": "Property", "value": 75, "datasetId": MONITOR}
        ],
        "reading": {"type": "Property", "value": {"systolic": 120, "diastolic": 80}},
        "flags": {"type": "Property", "value": ["fasting", "seated"]},
        "components": {"type": "Property", "value": [{"code": "a"}, {"code": "b"}]},
        "typed": {"type": "Property", "value": {"type": "Note", "text": "kept"}},
        "notGeo": {"type": "Property", "value": {"type": "Point", "coordinates": [4.35, 50.85]}},
        "location": {"type": "GeoProperty", "value": {"type": "Point", "coordinates": [4.35, 50.85]}},
        "area": {"type": "GeoProperty", "value": {"type": "Point", "coordinates": [4.4, 50.9]},
            "observedAt": "2026-11-19T08:00:00Z"},
        "subject": {"type": "Relationship", "object": "urn:ngsi-ld:Patient:p1",
            "verifiedBy": {"type": "Relationship", "object": "urn:ngsi-ld:Practitioner:d1"}},
        "performers": {"type": "ListRelationship",
            "objectList": [{"object": "urn:ngsi-ld:Practitioner:d1"}, {"object": "urn:ngsi-ld:Practitioner:d2"}]},
        "series": {"type": "ListProperty", "valueList": [72, 74, 75], "unitCode": "/min"},
        "status": {"type": "VocabProperty", "vocab": "final"},
        "note": {"type": "LanguageProperty", "languageMap": {"en": "at rest", "fr": "au repos"}},
        "device": {"type": "JsonProperty", "json": {"type": "monitor", "id": "m-1"}},
        "interpretation": {"type": "Property", "value": "normal",
            "assessedAt": {"type": "Property", "value": "2026-11-19T08:05:00Z"}}
    })
}

/// The same observation in the concise representation, written by hand from the clauses.
fn concise(id: &str) -> Value {
    json!({
        "id": id, "type": ["Observation", "VitalSign"],
        "code": "8867-4",
        "pulse": [
            {"value": 72, "unitCode": "/min", "observedAt": "2026-11-19T08:00:00Z"},
            {"value": 75, "datasetId": MONITOR}
        ],
        "reading": {"systolic": 120, "diastolic": 80},
        "flags": ["fasting", "seated"],
        "components": {"value": [{"code": "a"}, {"code": "b"}]},
        "typed": {"value": {"type": "Note", "text": "kept"}},
        "notGeo": {"type": "Property", "value": {"type": "Point", "coordinates": [4.35, 50.85]}},
        "location": {"type": "Point", "coordinates": [4.35, 50.85]},
        "area": {"value": {"type": "Point", "coordinates": [4.4, 50.9]}, "observedAt": "2026-11-19T08:00:00Z"},
        "subject": {"object": "urn:ngsi-ld:Patient:p1", "verifiedBy": {"object": "urn:ngsi-ld:Practitioner:d1"}},
        "performers": {"objectList": ["urn:ngsi-ld:Practitioner:d1", "urn:ngsi-ld:Practitioner:d2"]},
        "series": {"valueList": [72, 74, 75], "unitCode": "/min"},
        "status": {"vocab": "final"},
        "note": {"languageMap": {"en": "at rest", "fr": "au repos"}},
        "device": {"json": {"type": "monitor", "id": "m-1"}},
        "interpretation": {"value": "normal", "assessedAt": "2026-11-19T08:05:00Z"}
    })
}

fn without_id(mut entity: Value) -> Value {
    entity.as_object_mut().unwrap().remove("id");
    entity
}

#[tokio::test(flavor = "multi_thread")]
async fn concise_and_normalized_payloads_store_the_same_entity() {
    let app = app();
    assert_eq!(
        send(&app, "POST", "/ngsi-ld/v1/entities", with_context(normalized(O1), context())).await,
        StatusCode::CREATED
    );
    assert_eq!(
        send(&app, "POST", "/ngsi-ld/v1/entities", with_context(concise(O2), context())).await,
        StatusCode::CREATED
    );
    let one = get(&app, &format!("/ngsi-ld/v1/entities/{O1}")).await;
    let two = get(&app, &format!("/ngsi-ld/v1/entities/{O2}")).await;
    assert_eq!(without_id(two), without_id(one.clone()));
    // Normalized retrieval is the normalized payload as sent.
    assert_eq!(one, normalized(O1));
}

#[tokio::test(flavor = "multi_thread")]
async fn retrieval_and_query_return_the_concise_representation() {
    let app = app();
    send(&app, "POST", "/ngsi-ld/v1/entities", with_context(normalized(O1), context())).await;
    for query in ["format=concise", "options=concise", "options=normalized&format=concise"] {
        assert_eq!(get(&app, &format!("/ngsi-ld/v1/entities/{O1}?{query}")).await, concise(O1), "{query}");
    }
    let listed = get(&app, "/ngsi-ld/v1/entities?type=Observation&format=concise").await;
    assert_eq!(listed, json!([concise(O1)]));
    // format takes precedence over options (Table 6.3.7-1).
    assert_eq!(
        get(&app, &format!("/ngsi-ld/v1/entities/{O1}?options=concise&format=normalized")).await,
        normalized(O1)
    );

    // Dataset selection, attribute projection and system attributes keep the concise form.
    let one = get(&app, &format!("/ngsi-ld/v1/entities/{O1}?format=concise&attrs=pulse&datasetId={MONITOR}")).await;
    assert_eq!(one["pulse"], json!({"value": 75, "datasetId": MONITOR}));
    let timed = get(&app, &format!("/ngsi-ld/v1/entities/{O1}?format=concise&options=sysAttrs&attrs=code")).await;
    assert_eq!(timed["code"]["value"], "8867-4");
    assert!(timed["code"]["createdAt"].is_string(), "{timed}");
    assert!(timed["code"].get("type").is_none());

    // With JSON-LD, the context comes with it.
    let (status, ld) =
        call(&app, "GET", &format!("/ngsi-ld/v1/entities/{O1}?format=concise"), None, "application/ld+json").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(without_context(ld), concise(O1));
}

fn without_context(mut entity: Value) -> Value {
    assert!(entity.as_object_mut().unwrap().remove("@context").is_some(), "{entity}");
    entity
}

#[tokio::test(flavor = "multi_thread")]
async fn concise_output_written_back_is_the_same_entity() {
    let app = app();
    send(&app, "POST", "/ngsi-ld/v1/entities", with_context(normalized(O1), context())).await;
    let mut out = get(&app, &format!("/ngsi-ld/v1/entities/{O1}?format=concise")).await;
    out["id"] = json!(O2);
    assert_eq!(send(&app, "POST", "/ngsi-ld/v1/entities", with_context(out, context())).await, StatusCode::CREATED);
    let one = get(&app, &format!("/ngsi-ld/v1/entities/{O1}")).await;
    let two = get(&app, &format!("/ngsi-ld/v1/entities/{O2}")).await;
    assert_eq!(without_id(two), without_id(one));

    // With only the core context, the terms expand to the default vocabulary and still round trip.
    let core = json!({"id": "urn:ngsi-ld:Observation:o3", "type": "Observation", "pulse": {"value": 70, "unitCode": "/min"},
        "subject": {"object": "urn:ngsi-ld:Patient:p2"}, "position": {"type": "Point", "coordinates": [1.0, 2.0]}});
    let (status, body) = call(&app, "POST", "/ngsi-ld/v1/entities", Some(core.clone()), "application/json").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "an application/ld+json body needs its context: {body}");
    let request = Request::builder()
        .method("POST")
        .uri("/ngsi-ld/v1/entities")
        .header("Content-Type", "application/json")
        .body(Body::from(core.to_string()))
        .unwrap();
    assert_eq!(app.clone().oneshot(request).await.unwrap().status(), StatusCode::CREATED);
    let request = Request::builder()
        .uri("/ngsi-ld/v1/entities/urn:ngsi-ld:Observation:o3?format=concise")
        .body(Body::empty())
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), core);
}

#[tokio::test(flavor = "multi_thread")]
async fn every_write_takes_concise_attributes() {
    let app = app();
    send(&app, "POST", "/ngsi-ld/v1/entities", with_context(normalized(O1), context())).await;
    let entity = |app: &crate::http::App| {
        let app = app.clone();
        async move { get(&app, &format!("/ngsi-ld/v1/entities/{O1}?format=concise")).await }
    };

    // Append Attributes.
    let fragment = json!({"reading": {"systolic": 118, "diastolic": 79}, "flags": {"value": ["standing", "after exercise"],
        "observedAt": "2026-11-19T09:00:00Z"}});
    let status =
        send(&app, "POST", &format!("/ngsi-ld/v1/entities/{O1}/attrs"), with_context(fragment, context())).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let now = entity(&app).await;
    assert_eq!(now["reading"], json!({"systolic": 118, "diastolic": 79}));
    assert_eq!(now["flags"], json!({"value": ["standing", "after exercise"], "observedAt": "2026-11-19T09:00:00Z"}));

    // Update Attributes: a Relationship and a ListRelationship.
    let fragment = json!({"subject": {"object": "urn:ngsi-ld:Patient:p2"}, "performers": {"objectList": ["urn:ngsi-ld:Practitioner:d3"]}});
    let status =
        send(&app, "PATCH", &format!("/ngsi-ld/v1/entities/{O1}/attrs"), with_context(fragment, context())).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let now = entity(&app).await;
    assert_eq!(now["subject"], json!({"object": "urn:ngsi-ld:Patient:p2"}));
    assert_eq!(now["performers"], json!({"objectList": ["urn:ngsi-ld:Practitioner:d3"]}));

    // Partial Attribute Update: a concise sub-attribute.
    let fragment = json!({"value": "abnormal", "assessedBy": {"object": "urn:ngsi-ld:Practitioner:d2"}});
    let mut c = context();
    c["assessedBy"] = json!("https://example.org/vitals#assessedBy");
    let status = send(
        &app,
        "PATCH",
        &format!("/ngsi-ld/v1/entities/{O1}/attrs/interpretation"),
        with_context(fragment, c.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, now) =
        call(&app, "GET", &format!("/ngsi-ld/v1/entities/{O1}?attrs=interpretation"), None, "application/json").await;
    assert_eq!(now["interpretation"]["value"], "abnormal");
    assert_eq!(now["interpretation"]["assessedAt"]["type"], "Property");
    assert_eq!(now["interpretation"]["https://example.org/vitals#assessedBy"]["type"], "Relationship", "{now}");

    // Replace Attribute: the concise payload is the whole new attribute.
    let attribute = json!({"value": "borderline", "reviewedBy": {"object": "urn:ngsi-ld:Practitioner:d3"}});
    let mut c = context();
    c["reviewedBy"] = json!("https://example.org/vitals#reviewedBy");
    let status =
        send(&app, "PUT", &format!("/ngsi-ld/v1/entities/{O1}/attrs/interpretation"), with_context(attribute, c)).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, now) =
        call(&app, "GET", &format!("/ngsi-ld/v1/entities/{O1}?attrs=interpretation"), None, "application/json").await;
    assert_eq!(
        now["interpretation"],
        json!({"type": "Property", "value": "borderline",
            "https://example.org/vitals#reviewedBy": {"type": "Relationship", "object": "urn:ngsi-ld:Practitioner:d3"}})
    );

    // Merge Entity: a bare NGSI-LD Null deletes, a concise value replaces.
    let patch = json!({"code": "8867-5", "status": "urn:ngsi-ld:null", "subject": "urn:ngsi-ld:null"});
    assert_eq!(
        send(&app, "PATCH", &format!("/ngsi-ld/v1/entities/{O1}"), with_context(patch, context())).await,
        StatusCode::NO_CONTENT
    );
    let now = entity(&app).await;
    assert_eq!(now["code"], "8867-5");
    assert!(now.get("status").is_none() && now.get("subject").is_none(), "{now}");

    // Replace Entity.
    let replacement =
        json!({"id": O1, "type": "Observation", "code": "8867-4", "pulse": [{"value": 80, "datasetId": MONITOR}]});
    assert_eq!(
        send(&app, "PUT", &format!("/ngsi-ld/v1/entities/{O1}"), with_context(replacement, context())).await,
        StatusCode::NO_CONTENT
    );
    let now = entity(&app).await;
    assert_eq!(
        without_id(now),
        json!({"type": "Observation", "code": "8867-4", "pulse": {"value": 80, "datasetId": MONITOR}})
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn batch_operations_take_concise_entities() {
    let app = app();
    let batch = json!([with_context(concise(O1), context()), with_context(concise(O2), context())]);
    assert_eq!(send(&app, "POST", "/ngsi-ld/v1/entityOperations/create", batch).await, StatusCode::CREATED);
    assert_eq!(get(&app, &format!("/ngsi-ld/v1/entities/{O2}")).await, normalized(O2));

    let upsert = json!([with_context(json!({"id": O1, "type": "Observation", "code": "1-1"}), context())]);
    let status = send(&app, "POST", "/ngsi-ld/v1/entityOperations/upsert?options=update", upsert).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let update = json!([with_context(
        json!({"id": O2, "type": "Observation", "subject": {"object": "urn:ngsi-ld:Patient:p9"}}),
        context()
    )]);
    assert_eq!(send(&app, "POST", "/ngsi-ld/v1/entityOperations/update", update).await, StatusCode::NO_CONTENT);
    let merge =
        json!([with_context(json!({"id": O2, "type": "Observation", "series": {"valueList": [1, 2]}}), context())]);
    assert_eq!(send(&app, "POST", "/ngsi-ld/v1/entityOperations/merge", merge).await, StatusCode::NO_CONTENT);
    assert_eq!(get(&app, &format!("/ngsi-ld/v1/entities/{O1}?format=concise&attrs=code")).await["code"], "1-1");
    let two = get(&app, &format!("/ngsi-ld/v1/entities/{O2}?format=concise")).await;
    assert_eq!(two["subject"], json!({"object": "urn:ngsi-ld:Patient:p9"}));
    assert_eq!(two["series"], json!({"valueList": [1, 2], "unitCode": "/min"}));
}

#[tokio::test(flavor = "multi_thread")]
async fn payloads_that_are_neither_representation_are_rejected() {
    let app = app();
    for attribute in [json!({"value": 1, "object": "urn:x"}), json!([]), json!({"type": "Property"})] {
        let entity = json!({"id": O1, "type": "Observation", "code": attribute, "@context": context()});
        assert_eq!(send(&app, "POST", "/ngsi-ld/v1/entities", entity).await, StatusCode::BAD_REQUEST, "{attribute}");
    }
    // A JSON null member is removed by JSON-LD expansion (clause 4.5.0), in either representation.
    let entity = json!({"id": O1, "type": "Observation", "code": null, "pulse": 70, "@context": context()});
    assert_eq!(send(&app, "POST", "/ngsi-ld/v1/entities", entity).await, StatusCode::CREATED);
    assert_eq!(
        without_id(get(&app, &format!("/ngsi-ld/v1/entities/{O1}?format=concise")).await),
        json!({"type": "Observation", "pulse": 70})
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn notifications_in_the_concise_format() {
    let app = app();
    let (port, mut rx) = receiver().await;
    let subscription = json!({"type": "Subscription", "entities": [{"type": "Observation"}],
        "notification": {"endpoint": {"uri": format!("http://127.0.0.1:{port}/n"), "accept": "application/json"},
            "format": "concise", "showChanges": true},
        "notificationTrigger": ["entityCreated", "attributeUpdated", "attributeDeleted"], "@context": context()});
    assert_eq!(send(&app, "POST", "/ngsi-ld/v1/subscriptions", subscription).await, StatusCode::CREATED);
    send(&app, "POST", "/ngsi-ld/v1/entities", with_context(normalized(O1), context())).await;
    assert_eq!(next(&mut rx).await["data"][0], concise(O1));

    let fragment = json!({"code": "8867-5", "subject": {"object": "urn:ngsi-ld:Patient:p2"}});
    send(&app, "PATCH", &format!("/ngsi-ld/v1/entities/{O1}/attrs"), with_context(fragment, context())).await;
    let data = &next(&mut rx).await["data"][0];
    assert_eq!(data["code"], json!({"value": "8867-5", "previousValue": "8867-4"}));
    assert_eq!(data["subject"]["object"], "urn:ngsi-ld:Patient:p2");
    assert_eq!(data["subject"]["previousObject"], "urn:ngsi-ld:Patient:p1");
    assert!(data["subject"].get("type").is_none());

    let status =
        call(&app, "DELETE", &format!("/ngsi-ld/v1/entities/{O1}/attrs/note"), None, "application/json").await.0;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let data = &next(&mut rx).await["data"][0];
    assert_eq!(
        data["note"],
        json!({"languageMap": {"@none": "urn:ngsi-ld:null"}, "previousLanguageMap": {"en": "at rest", "fr": "au repos"}})
    );
    assert_eq!(data["pulse"][1], json!({"value": 75, "datasetId": MONITOR}));
}

#[tokio::test(flavor = "multi_thread")]
async fn entity_members_are_not_attributes() {
    let app = app();
    let entity =
        with_context(json!({"id": O1, "type": "Observation", "scope": "/Ward/East", "code": "8867-4"}), context());
    assert_eq!(send(&app, "POST", "/ngsi-ld/v1/entities", entity).await, StatusCode::CREATED);
    for (method, member) in [("PUT", "scope"), ("PATCH", "scope"), ("PUT", "createdAt")] {
        let body = with_context(json!({member: "/Ward/West"}), context());
        let uri = format!("/ngsi-ld/v1/entities/{O1}/attrs/{member}");
        assert_eq!(send(&app, method, &uri, body).await, StatusCode::BAD_REQUEST, "{method} {member}");
    }
    assert_eq!(get(&app, &format!("/ngsi-ld/v1/entities/{O1}")).await["scope"], "/Ward/East");
}
