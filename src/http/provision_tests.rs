//! Distributed Create Entity, Append Attributes, Delete Attribute and Delete Entity (clause
//! 4.3.6) through the HTTP API: a synthetic hospital broker keeps patient records and an
//! exclusive registration sends the heart rate to a bedside-monitor gateway.

use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::memory::MemoryStore;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::response::IntoResponse;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

const CONTEXT: &str = "https://example.org/hospital-context.jsonld";
const P1: &str = "urn:ngsi-ld:Patient:p1";

fn context() -> Value {
    json!({"Patient": "https://example.org/hospital#Patient", "fullName": "https://example.org/hospital#fullName",
        "heartRate": "https://example.org/hospital#heartRate", "ward": "https://example.org/hospital#ward"})
}

fn app() -> crate::http::App {
    let ld = Ld::new(false, std::time::Duration::from_secs(1), 2).unwrap();
    ld.loader().insert(CONTEXT, json!({"@context": context()}));
    let state = AppState::new(
        ld,
        Arc::new(MemoryStore::in_memory()),
        "http://antares.test:1026".into(),
        Limits::default(),
        false,
    );
    crate::http::app(state)
}

type Log = Arc<Mutex<Vec<(String, Value)>>>;

/// A gateway that accepts every write (and refuses those on patient p9) and records them.
async fn gateway() -> (String, Log) {
    let log: Log = Arc::default();
    let seen = log.clone();
    let router = axum::Router::new().fallback(
        move |method: axum::http::Method, uri: axum::http::Uri, headers: HeaderMap, body: axum::body::Bytes| {
            let seen = seen.clone();
            async move {
                let via = headers.get("Via").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
                let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                let refused =
                    uri.path().contains("Patient:p9") || body.get("id") == Some(&json!("urn:ngsi-ld:Patient:p9"));
                seen.lock().unwrap().push((format!("{method} {} via={via}", uri.path()), body));
                if refused {
                    return StatusCode::INTERNAL_SERVER_ERROR.into_response();
                }
                // Patient p4 is unknown to the gateway; p7's attributes are only partly taken.
                if uri.path().contains("Patient:p4") {
                    return StatusCode::NOT_FOUND.into_response();
                }
                if uri.path().contains("Patient:p7/attrs") {
                    return StatusCode::MULTI_STATUS.into_response();
                }
                match method {
                    axum::http::Method::POST if uri.path() == "/ngsi-ld/v1/entities" => {
                        StatusCode::CREATED.into_response()
                    }
                    _ => StatusCode::NO_CONTENT.into_response(),
                }
            }
        },
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (url, log)
}

async fn call(
    app: &crate::http::App,
    method: &str,
    uri: &str,
    body: Option<Value>,
    via: Option<&str>,
) -> (StatusCode, Value) {
    let mut request = Request::builder().method(method).uri(uri).header("Accept", "application/json");
    request = match body {
        Some(_) => request.header("Content-Type", "application/ld+json"),
        None => request.header(
            "Link",
            format!("<{CONTEXT}>; rel=\"http://www.w3.org/ns/json-ld#context\"; type=\"application/ld+json\""),
        ),
    };
    if let Some(via) = via {
        request = request.header("Via", via);
    }
    let response = app
        .clone()
        .oneshot(request.body(Body::from(body.map(|b| b.to_string()).unwrap_or_default())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn register(app: &crate::http::App, n: u32, entity: &str, endpoint: &str, operations: Value) {
    let information = json!([{"entities": [{"id": entity, "type": "Patient"}], "propertyNames": ["heartRate"]}]);
    register_as(app, n, information, "exclusive", endpoint, operations).await;
}

async fn register_as(
    app: &crate::http::App,
    n: u32,
    information: Value,
    mode: &str,
    endpoint: &str,
    operations: Value,
) {
    let registration = json!({"id": format!("urn:ngsi-ld:ContextSourceRegistration:r{n}"), "type": "ContextSourceRegistration",
        "information": information, "mode": mode, "operations": operations, "endpoint": endpoint, "@context": context()});
    let (status, body) = call(app, "POST", "/ngsi-ld/v1/csourceRegistrations", Some(registration), None).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

fn patient(id: &str, attrs: Value) -> Value {
    let mut p = json!({"id": id, "type": "Patient", "@context": context()});
    p.as_object_mut().unwrap().extend(attrs.as_object().cloned().unwrap_or_default());
    p
}

fn taken(log: &Log) -> Vec<(String, Value)> {
    std::mem::take(&mut *log.lock().unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn exclusive_attributes_live_at_the_registered_source() {
    let app = app();
    let (endpoint, log) = gateway().await;
    register(&app, 1, P1, &endpoint, json!(["redirectionOps"])).await;
    let rate = json!({"type": "Property", "value": 72});
    let name = json!({"type": "Property", "value": "Synthetic Patient One"});

    let (status, body) = call(
        &app,
        "POST",
        "/ngsi-ld/v1/entities",
        Some(patient(P1, json!({"fullName": name, "heartRate": rate}))),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let sent = taken(&log);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].0, "POST /ngsi-ld/v1/entities via=1.1 antares.test:1026");
    assert_eq!(sent[0].1["heartRate"]["value"], 72);
    assert!(sent[0].1.get("fullName").is_none(), "only the claimed attribute is forwarded");
    let (_, local) = call(&app, "GET", &format!("/ngsi-ld/v1/entities/{P1}?local=true"), None, None).await;
    assert_eq!(local["fullName"]["value"], "Synthetic Patient One");
    assert!(local.get("heartRate").is_none(), "the broker holds no data an exclusive registration claims");

    let fragment = json!({"heartRate": {"type": "Property", "value": 80}, "ward": {"type": "Property", "value": "W2"},
        "@context": context()});
    assert_eq!(
        call(&app, "POST", &format!("/ngsi-ld/v1/entities/{P1}/attrs"), Some(fragment), None).await.0,
        StatusCode::NO_CONTENT
    );
    let sent = taken(&log);
    assert_eq!(sent[0].0, format!("POST /ngsi-ld/v1/entities/{P1}/attrs via=1.1 antares.test:1026"));
    assert!(sent[0].1.get("ward").is_none());
    let (_, local) = call(&app, "GET", &format!("/ngsi-ld/v1/entities/{P1}?local=true"), None, None).await;
    assert_eq!(local["ward"]["value"], "W2");

    let attr = format!("/ngsi-ld/v1/entities/{P1}/attrs/heartRate");
    assert_eq!(call(&app, "DELETE", &attr, None, None).await.0, StatusCode::NO_CONTENT);
    assert_eq!(taken(&log)[0].0, format!("DELETE /ngsi-ld/v1/entities/{P1}/attrs/heartRate via=1.1 antares.test:1026"));

    // A request that comes back through this broker is a loop (clause 6.3.17).
    let (status, body) =
        call(&app, "DELETE", &format!("/ngsi-ld/v1/entities/{P1}"), None, Some("1.1 antares.test:1026")).await;
    assert_eq!(status, StatusCode::LOOP_DETECTED, "{body}");
    assert_eq!(body["type"], "about:blank");

    assert_eq!(call(&app, "DELETE", &format!("/ngsi-ld/v1/entities/{P1}"), None, None).await.0, StatusCode::NO_CONTENT);
    assert_eq!(taken(&log)[0].0, format!("DELETE /ngsi-ld/v1/entities/{P1} via=1.1 antares.test:1026"));
    let (status, _) = call(&app, "GET", &format!("/ngsi-ld/v1/entities/{P1}?local=true"), None, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread")]
async fn refused_and_failed_parts_are_reported() {
    let app = app();
    let (endpoint, log) = gateway().await;
    // A registration that claims the heart rate but takes no writes: the create conflicts.
    register(&app, 1, "urn:ngsi-ld:Patient:p2", &endpoint, json!(["retrieveOps"])).await;
    let rate = json!({"type": "Property", "value": 70});
    let (status, body) = call(
        &app,
        "POST",
        "/ngsi-ld/v1/entities",
        Some(patient("urn:ngsi-ld:Patient:p2", json!({"heartRate": rate}))),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["type"], "https://uri.etsi.org/ngsi-ld/errors/Conflict");
    assert!(taken(&log).is_empty());

    // The source fails, the local part succeeds: 207 with a BatchOperationResult.
    register(&app, 2, "urn:ngsi-ld:Patient:p9", &endpoint, json!(["redirectionOps"])).await;
    let name = json!({"type": "Property", "value": "Synthetic Patient Nine"});
    let (status, body) = call(
        &app,
        "POST",
        "/ngsi-ld/v1/entities",
        Some(patient("urn:ngsi-ld:Patient:p9", json!({"fullName": name, "heartRate": rate}))),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::MULTI_STATUS, "{body}");
    assert_eq!(body["success"], json!(["urn:ngsi-ld:Patient:p9"]));
    assert_eq!(body["errors"][0]["registrationId"], "urn:ngsi-ld:ContextSourceRegistration:r2");
    assert_eq!(body["errors"][0]["error"]["status"], 502);

    // local=true keeps a write local.
    let (status, _) = call(
        &app,
        "POST",
        "/ngsi-ld/v1/entities?local=true",
        Some(patient("urn:ngsi-ld:Patient:p2", json!({"heartRate": rate}))),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
}

#[tokio::test(flavor = "multi_thread")]
async fn updates_go_to_the_source_that_holds_the_attribute() {
    let app = app();
    let (endpoint, log) = gateway().await;
    register(&app, 1, P1, &endpoint, json!(["updateOps", "mergeEntity"])).await;
    let name = json!({"type": "Property", "value": "Synthetic Patient One"});
    let (status, body) =
        call(&app, "POST", "/ngsi-ld/v1/entities?local=true", Some(patient(P1, json!({"fullName": name}))), None).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let via = "via=1.1 antares.test:1026";

    // Update Entity: the heart rate goes to the gateway, the ward stays local.
    let fragment = json!({"heartRate": {"type": "Property", "value": 81}, "fullName": {"type": "Property", "value": "Renamed"},
        "@context": context()});
    let (status, body) = call(&app, "PATCH", &format!("/ngsi-ld/v1/entities/{P1}/attrs"), Some(fragment), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let sent = taken(&log);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].0, format!("PATCH /ngsi-ld/v1/entities/{P1}/attrs {via}"));
    assert_eq!(sent[0].1, json!({"heartRate": {"type": "Property", "value": 81}}));
    let (_, local) = call(&app, "GET", &format!("/ngsi-ld/v1/entities/{P1}?local=true"), None, None).await;
    assert_eq!(local["fullName"]["value"], "Renamed");

    // Merge Entity.
    let fragment = json!({"heartRate": {"type": "Property", "value": 82}, "@context": context()});
    assert_eq!(
        call(&app, "PATCH", &format!("/ngsi-ld/v1/entities/{P1}"), Some(fragment), None).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(taken(&log)[0].0, format!("PATCH /ngsi-ld/v1/entities/{P1} {via}"));

    // Update Attribute and Replace Attribute send the payload unchanged.
    let attr = format!("/ngsi-ld/v1/entities/{P1}/attrs/heartRate");
    let value = json!({"type": "Property", "value": 83, "@context": context()});
    assert_eq!(call(&app, "PATCH", &attr, Some(value.clone()), None).await.0, StatusCode::NO_CONTENT);
    let sent = taken(&log);
    assert_eq!(sent[0].0, format!("PATCH {attr} {via}"));
    assert_eq!(sent[0].1, json!({"type": "Property", "value": 83}));
    assert_eq!(call(&app, "PUT", &attr, Some(value), None).await.0, StatusCode::NO_CONTENT);
    assert_eq!(taken(&log)[0].0, format!("PUT {attr} {via}"));

    // Replace Entity: the claimed attribute goes to the gateway, the rest replaces the local entity.
    let replacement = patient(
        P1,
        json!({"heartRate": {"type": "Property", "value": 84}, "ward": {"type": "Property", "value": "W3"}}),
    );
    let (status, body) = call(&app, "PUT", &format!("/ngsi-ld/v1/entities/{P1}"), Some(replacement), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let sent = taken(&log);
    assert_eq!(sent[0].0, format!("PUT /ngsi-ld/v1/entities/{P1} {via}"));
    assert!(sent[0].1.get("ward").is_none());
    let (_, local) = call(&app, "GET", &format!("/ngsi-ld/v1/entities/{P1}?local=true"), None, None).await;
    assert_eq!(local["ward"]["value"], "W3");
    assert!(local.get("fullName").is_none(), "replaced");
    assert!(local.get("heartRate").is_none());

    // A failing source makes the update partial: 207 with the attribute not updated.
    register(&app, 2, "urn:ngsi-ld:Patient:p9", &endpoint, json!(["updateOps"])).await;
    let p9 = patient("urn:ngsi-ld:Patient:p9", json!({"fullName": name}));
    assert_eq!(call(&app, "POST", "/ngsi-ld/v1/entities?local=true", Some(p9), None).await.0, StatusCode::CREATED);
    let fragment = json!({"heartRate": {"type": "Property", "value": 90}, "fullName": {"type": "Property", "value": "Nine"},
        "@context": context()});
    let (status, body) =
        call(&app, "PATCH", "/ngsi-ld/v1/entities/urn:ngsi-ld:Patient:p9/attrs", Some(fragment), None).await;
    assert_eq!(status, StatusCode::MULTI_STATUS, "{body}");
    assert_eq!(body["updated"], json!(["https://example.org/hospital#fullName"]));
    assert_eq!(body["notUpdated"][0]["attributeName"], "https://example.org/hospital#heartRate");
}

#[tokio::test(flavor = "multi_thread")]
async fn batches_go_to_each_source_once() {
    let app = app();
    let (endpoint, log) = gateway().await;
    let p2 = "urn:ngsi-ld:Patient:p2";
    // The first gateway registration takes batches; the second only single-entity operations.
    register(&app, 1, P1, &endpoint, json!(["createBatch", "updateBatch", "deleteBatch"])).await;
    register(&app, 2, p2, &endpoint, json!(["redirectionOps"])).await;
    let via = "via=1.1 antares.test:1026";
    let rate = json!({"type": "Property", "value": 70});
    let name = json!({"type": "Property", "value": "Synthetic Patient"});

    let batch = json!([
        patient(P1, json!({"fullName": name, "heartRate": rate})),
        patient(p2, json!({"fullName": name, "heartRate": rate}))
    ]);
    let (status, body) = call(&app, "POST", "/ngsi-ld/v1/entityOperations/create", Some(batch), None).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body, json!([P1, p2]));
    let sent = taken(&log);
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert_eq!(sent[0].0, format!("POST /ngsi-ld/v1/entityOperations/create {via}"));
    assert_eq!(sent[0].1, json!([{"id": P1, "type": "Patient", "heartRate": rate}]));
    assert_eq!(sent[1].0, format!("POST /ngsi-ld/v1/entities {via}"));
    let (_, local) = call(&app, "GET", &format!("/ngsi-ld/v1/entities/{p2}?local=true"), None, None).await;
    assert_eq!(local["fullName"]["value"], "Synthetic Patient");
    assert!(local.get("heartRate").is_none());

    let batch = json!([patient(P1, json!({"heartRate": rate})), patient(p2, json!({"heartRate": rate}))]);
    let (status, body) = call(&app, "POST", "/ngsi-ld/v1/entityOperations/update", Some(batch), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let sent = taken(&log);
    assert_eq!(sent[0].0, format!("POST /ngsi-ld/v1/entityOperations/update {via}"));
    assert_eq!(sent[1].0, format!("PATCH /ngsi-ld/v1/entities/{p2}/attrs {via}"));
    assert_eq!(sent[1].1, json!({"heartRate": rate}));

    let (status, body) = call(&app, "POST", "/ngsi-ld/v1/entityOperations/delete", Some(json!([P1, p2])), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let sent = taken(&log);
    assert_eq!(sent[0], (format!("POST /ngsi-ld/v1/entityOperations/delete {via}"), json!([P1])));
    assert_eq!(sent[1].0, format!("DELETE /ngsi-ld/v1/entities/{p2} {via}"));
    let (status, _) = call(&app, "GET", &format!("/ngsi-ld/v1/entities/{p2}?local=true"), None, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // A failing source: 207, its error names the registration, the local part succeeds.
    register(&app, 3, "urn:ngsi-ld:Patient:p9", &endpoint, json!(["redirectionOps"])).await;
    let batch = json!([patient("urn:ngsi-ld:Patient:p9", json!({"fullName": name, "heartRate": rate}))]);
    let (status, body) = call(&app, "POST", "/ngsi-ld/v1/entityOperations/create", Some(batch), None).await;
    assert_eq!(status, StatusCode::MULTI_STATUS, "{body}");
    assert_eq!(body["success"], json!(["urn:ngsi-ld:Patient:p9"]));
    assert_eq!(body["errors"][0]["registrationId"], "urn:ngsi-ld:ContextSourceRegistration:r3");
    assert_eq!(body["errors"][0]["error"]["status"], 502);
}

#[tokio::test(flavor = "multi_thread")]
async fn inclusive_sources_report_every_part() {
    let app = app();
    let (endpoint, _log) = gateway().await;
    let whole = |id: &str| json!([{"entities": [{"id": id, "type": "Patient"}]}]);
    let ops = json!(["redirectionOps"]);
    let name = json!({"type": "Property", "value": "Synthetic Patient"});

    // Deleted at the gateway, absent here: the local part failed.
    register_as(&app, 1, whole("urn:ngsi-ld:Patient:p5"), "inclusive", &endpoint, ops.clone()).await;
    let (status, body) = call(&app, "DELETE", "/ngsi-ld/v1/entities/urn:ngsi-ld:Patient:p5", None, None).await;
    assert_eq!(status, StatusCode::MULTI_STATUS, "{body}");
    assert_eq!(body["errors"].as_array().unwrap().len(), 1);
    assert_eq!(body["errors"][0]["error"]["status"], 404);

    // Deleted here, unknown to the gateway: the gateway part failed.
    let p4 = "urn:ngsi-ld:Patient:p4";
    register_as(&app, 2, whole(p4), "inclusive", &endpoint, ops.clone()).await;
    let created =
        call(&app, "POST", "/ngsi-ld/v1/entities?local=true", Some(patient(p4, json!({"fullName": name}))), None).await;
    assert_eq!(created.0, StatusCode::CREATED);
    let (status, body) = call(&app, "DELETE", &format!("/ngsi-ld/v1/entities/{p4}"), None, None).await;
    assert_eq!(status, StatusCode::MULTI_STATUS, "{body}");
    assert_eq!(body["errors"][0]["registrationId"], "urn:ngsi-ld:ContextSourceRegistration:r2");
    assert_eq!(body["errors"][0]["error"]["status"], 404);

    // A gateway that takes only part of an append answers 207: the claimed attribute is not updated.
    let p7 = "urn:ngsi-ld:Patient:p7";
    register(&app, 3, p7, &endpoint, ops).await;
    let created =
        call(&app, "POST", "/ngsi-ld/v1/entities?local=true", Some(patient(p7, json!({"fullName": name}))), None).await;
    assert_eq!(created.0, StatusCode::CREATED);
    let fragment = json!({"heartRate": {"type": "Property", "value": 77}, "ward": {"type": "Property", "value": "W1"},
        "@context": context()});
    let (status, body) = call(&app, "POST", &format!("/ngsi-ld/v1/entities/{p7}/attrs"), Some(fragment), None).await;
    assert_eq!(status, StatusCode::MULTI_STATUS, "{body}");
    assert_eq!(body["updated"], json!(["https://example.org/hospital#ward"]));
    assert_eq!(body["notUpdated"][0]["attributeName"], "https://example.org/hospital#heartRate");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_purge_goes_to_the_matching_sources() {
    let app = app();
    let (endpoint, log) = gateway().await;
    register(&app, 1, P1, &endpoint, json!(["redirectionOps"])).await;
    let name = json!({"type": "Property", "value": "Synthetic Patient"});
    let created = call(&app, "POST", "/ngsi-ld/v1/entities", Some(patient(P1, json!({"fullName": name}))), None).await;
    assert_eq!(created.0, StatusCode::CREATED);
    taken(&log);

    let (status, body) = call(&app, "DELETE", &format!("/ngsi-ld/v1/entities?type=Patient&id={P1}"), None, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let sent = taken(&log);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].0, "DELETE /ngsi-ld/v1/entities via=1.1 antares.test:1026");
    let (status, _) = call(&app, "GET", &format!("/ngsi-ld/v1/entities/{P1}?local=true"), None, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // An exclusive registration that does not accept purgeEntity: its part fails.
    register(&app, 2, P1, &endpoint, json!(["retrieveOps"])).await;
    let (status, body) = call(&app, "DELETE", &format!("/ngsi-ld/v1/entities?type=Patient&id={P1}"), None, None).await;
    assert_eq!(status, StatusCode::MULTI_STATUS, "{body}");
    assert_eq!(body["errors"][0]["registrationId"], "urn:ngsi-ld:ContextSourceRegistration:r2");
    assert_eq!(body["errors"][0]["error"]["status"], 409);
    assert_eq!(taken(&log).len(), 1, "the registration that accepts purgeEntity still receives it");

    // local=true keeps it local.
    let (status, _) =
        call(&app, "DELETE", &format!("/ngsi-ld/v1/entities?type=Patient&id={P1}&local=true"), None, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(taken(&log).is_empty());
}
