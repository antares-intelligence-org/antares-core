//! Distributed Retrieve Entity and Query Entities (clause 4.3.6) through the HTTP API: a
//! synthetic hospital broker holds patient records and registers a bedside-monitor gateway as a
//! Context Source for the vital signs.

use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::memory::MemoryStore;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

const CONTEXT: &str = "https://example.org/hospital-context.jsonld";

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

type Log = Arc<Mutex<Vec<String>>>;

/// A bedside-monitor gateway: answers with the heart rate of patient 1 (and of patient 2, whom
/// the broker does not hold), and records every request with its Via header.
async fn gateway() -> (String, Log) {
    use axum::extract::{OriginalUri, Path};
    use axum::routing::{get, post};
    let log: Log = Arc::default();
    let reading = |id: &str, rate: f64| {
        json!({"id": id, "type": "Patient", "heartRate": {"type": "Property", "value": rate,
            "observedAt": "2026-03-01T08:00:00Z"}})
    };
    let record = |log: &Log, method: &str, uri: &OriginalUri, headers: &HeaderMap| {
        let via = headers.get("Via").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
        log.lock().unwrap().push(format!("{method} {} via={via}", uri.0));
    };
    let (l1, l2, l3) = (log.clone(), log.clone(), log.clone());
    let router = axum::Router::new()
        .route(
            "/ngsi-ld/v1/entities/{id}",
            get(move |Path(id): Path<String>, uri: OriginalUri, headers: HeaderMap| {
                record(&l1, "GET", &uri, &headers);
                async move {
                    match id.as_str() {
                        "urn:ngsi-ld:Patient:p1" => axum::Json(reading(&id, 72.0)).into_response(),
                        _ => StatusCode::NOT_FOUND.into_response(),
                    }
                }
            }),
        )
        .route(
            "/ngsi-ld/v1/entities",
            get(move |uri: OriginalUri, headers: HeaderMap| {
                record(&l2, "GET", &uri, &headers);
                async move {
                    axum::Json(json!([
                        reading("urn:ngsi-ld:Patient:p1", 72.0),
                        reading("urn:ngsi-ld:Patient:p2", 64.0)
                    ]))
                }
            }),
        )
        .route(
            "/ngsi-ld/v1/entityOperations/query",
            post(move |uri: OriginalUri, headers: HeaderMap| {
                record(&l3, "POST", &uri, &headers);
                async move { axum::Json(json!([reading("urn:ngsi-ld:Patient:p1", 75.0)])) }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (url, log)
}

use axum::response::IntoResponse;

async fn call(
    app: &crate::http::App,
    method: &str,
    uri: &str,
    body: Option<Value>,
    via: Option<&str>,
) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(uri)
        .header("Content-Type", "application/ld+json")
        .header("Accept", "application/json");
    if body.is_none() {
        let link = format!("<{CONTEXT}>; rel=\"http://www.w3.org/ns/json-ld#context\"; type=\"application/ld+json\"");
        request = request.header("Link", link);
    }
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

async fn setup(app: &crate::http::App, endpoint: &str, extra: Value) {
    let patient = json!({"id": "urn:ngsi-ld:Patient:p1", "type": "Patient",
        "fullName": {"type": "Property", "value": "Synthetic Patient One"}, "@context": context()});
    let (status, body) = call(app, "POST", "/ngsi-ld/v1/entities", Some(patient), None).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let mut registration = json!({"id": "urn:ngsi-ld:ContextSourceRegistration:monitors", "type": "ContextSourceRegistration",
        "information": [{"entities": [{"type": "Patient"}], "propertyNames": ["heartRate"]}],
        "endpoint": endpoint, "contextSourceAlias": "bedside-gateway", "@context": context()});
    registration.as_object_mut().unwrap().extend(extra.as_object().cloned().unwrap_or_default());
    assert_eq!(
        call(app, "POST", "/ngsi-ld/v1/csourceRegistrations", Some(registration), None).await.0,
        StatusCode::CREATED
    );
}

fn requests(log: &Log) -> Vec<String> {
    std::mem::take(&mut *log.lock().unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_retrieval_merges_what_the_registered_source_holds() {
    let app = app();
    let (endpoint, log) = gateway().await;
    setup(&app, &endpoint, json!({})).await;

    let (status, patient) = call(&app, "GET", "/ngsi-ld/v1/entities/urn:ngsi-ld:Patient:p1", None, None).await;
    assert_eq!(status, StatusCode::OK, "{patient}");
    assert_eq!(patient["fullName"]["value"], "Synthetic Patient One");
    assert_eq!(patient["heartRate"]["value"], 72.0);
    let sent = requests(&log);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].starts_with("GET /ngsi-ld/v1/entities/urn:ngsi-ld:Patient:p1?attrs=heartRate"), "{sent:?}");
    assert!(sent[0].ends_with("via=1.1 antares.test:1026"), "the broker names itself in Via: {sent:?}");

    // local=true keeps the request on local data (clause 5.5.13).
    let (_, local) = call(&app, "GET", "/ngsi-ld/v1/entities/urn:ngsi-ld:Patient:p1?local=true", None, None).await;
    assert!(local.get("heartRate").is_none());
    assert!(requests(&log).is_empty());

    // An entity held only by the source is found there; one held nowhere is not found.
    let (status, only_remote) = call(&app, "GET", "/ngsi-ld/v1/entities/urn:ngsi-ld:Patient:p3", None, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{only_remote}");

    // A request that already passed through the gateway is not sent back to it (clause 5.12).
    let (_, looped) =
        call(&app, "GET", "/ngsi-ld/v1/entities/urn:ngsi-ld:Patient:p1", None, Some("1.1 bedside-gateway")).await;
    assert!(looped.get("heartRate").is_none());
    assert_eq!(requests(&log).len(), 1, "only the 404 probe for p3 reached the gateway");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_query_merges_local_and_remote_entities() {
    let app = app();
    let (endpoint, log) = gateway().await;
    setup(&app, &endpoint, json!({})).await;

    let (status, found) = call(&app, "GET", "/ngsi-ld/v1/entities?type=Patient", None, None).await;
    assert_eq!(status, StatusCode::OK, "{found}");
    let found = found.as_array().unwrap();
    assert_eq!(found.len(), 2);
    assert_eq!(found[0]["id"], "urn:ngsi-ld:Patient:p1");
    assert_eq!(found[0]["fullName"]["value"], "Synthetic Patient One");
    assert_eq!(found[0]["heartRate"]["value"], 72.0);
    assert_eq!(found[1]["id"], "urn:ngsi-ld:Patient:p2", "an entity only the source holds is added");
    let sent = requests(&log);
    assert!(sent[0].starts_with("GET /ngsi-ld/v1/entities?type=Patient&attrs=heartRate&limit=50"), "{sent:?}");

    // An attribute the registration does not offer is not asked of the source.
    let (_, names) = call(&app, "GET", "/ngsi-ld/v1/entities?type=Patient&attrs=fullName", None, None).await;
    assert_eq!(names.as_array().unwrap().len(), 1);
    assert!(requests(&log).is_empty());

    let (_, counted) = call(&app, "GET", "/ngsi-ld/v1/entities?type=Patient&limit=1&count=true", None, None).await;
    assert_eq!(counted.as_array().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn sources_are_asked_by_the_operation_they_accept() {
    let app = app();
    let (endpoint, log) = gateway().await;
    setup(&app, &endpoint, json!({"operations": ["queryBatch"]})).await;
    let (_, patient) = call(&app, "GET", "/ngsi-ld/v1/entities/urn:ngsi-ld:Patient:p1", None, None).await;
    assert_eq!(patient["heartRate"]["value"], 75.0, "retrieved through a batch query");
    let sent = requests(&log);
    assert_eq!(sent.len(), 1);
    assert!(sent[0].starts_with("POST /ngsi-ld/v1/entityOperations/query"), "{sent:?}");
}

/// A source that fails every request with `status`, or answers something that is not NGSI-LD.
async fn failing(status: Option<StatusCode>) -> String {
    let router = axum::Router::new().fallback(move || async move {
        match status {
            Some(status) => status.into_response(),
            None => axum::Json(json!(["not an entity"])).into_response(),
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    url
}

async fn warning_of(app: &crate::http::App, uri: &str) -> (StatusCode, Option<String>) {
    let link = format!("<{CONTEXT}>; rel=\"http://www.w3.org/ns/json-ld#context\"; type=\"application/ld+json\"");
    let request = Request::builder().uri(uri).header("Accept", "application/json").header("Link", link);
    let response = app.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
    let warning = response.headers().get("NGSILD-Warning").map(|v| v.to_str().unwrap().to_string());
    (response.status(), warning)
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_sources_are_named_in_a_warning() {
    let app = app();
    let (endpoint, _log) = gateway().await;
    setup(&app, &endpoint, json!({})).await;
    let (status, warning) = warning_of(&app, "/ngsi-ld/v1/entities/urn:ngsi-ld:Patient:p1").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(warning, None, "a healthy source raises no warning");

    let register = |n: u32, endpoint: String| {
        let app = app.clone();
        async move {
            let registration = json!({"id": format!("urn:ngsi-ld:ContextSourceRegistration:w{n}"),
                "type": "ContextSourceRegistration", "endpoint": endpoint, "@context": context(),
                "information": [{"entities": [{"type": "Patient"}], "propertyNames": ["heartRate"]}]});
            let (status, _) = call(&app, "POST", "/ngsi-ld/v1/csourceRegistrations", Some(registration), None).await;
            assert_eq!(status, StatusCode::CREATED);
        }
    };
    register(1, failing(Some(StatusCode::SERVICE_UNAVAILABLE)).await).await;
    register(2, failing(None).await).await;
    let (status, warning) = warning_of(&app, "/ngsi-ld/v1/entities/urn:ngsi-ld:Patient:p1").await;
    assert_eq!(status, StatusCode::OK, "the healthy parts are still answered");
    let warning = warning.expect("an NGSILD-Warning header");
    assert!(
        warning.contains("299 antares.test:1026 \"registration urn:ngsi-ld:ContextSourceRegistration:w1"),
        "{warning}"
    );
    assert!(
        warning.contains("111 antares.test:1026 \"registration urn:ngsi-ld:ContextSourceRegistration:w2"),
        "{warning}"
    );

    let (status, warning) = warning_of(&app, "/ngsi-ld/v1/entities?type=Patient").await;
    assert_eq!(status, StatusCode::OK);
    assert!(warning.is_some_and(|w| w.contains("299 ") && w.contains("111 ")));

    // A source the request already passed through is not asked again: warning 199.
    let link = format!("<{CONTEXT}>; rel=\"http://www.w3.org/ns/json-ld#context\"; type=\"application/ld+json\"");
    let request = Request::builder()
        .uri("/ngsi-ld/v1/entities/urn:ngsi-ld:Patient:p1")
        .header("Link", link)
        .header("Via", "1.1 bedside-gateway");
    let response = app.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
    let warning = response.headers().get("NGSILD-Warning").map(|v| v.to_str().unwrap().to_string()).unwrap_or_default();
    assert!(
        warning.contains(
            "199 antares.test:1026 \"registration urn:ngsi-ld:ContextSourceRegistration:monitors: registration loop"
        ),
        "{warning}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn expand_values_travels_with_the_forwarded_q() {
    // The source evaluates q itself, so it gets the attributes whose values it must expand, with
    // the same @context (clause 4.9, 5.5.7).
    let app = app();
    let (endpoint, log) = gateway().await;
    setup(&app, &endpoint, json!({})).await;
    let uri = "/ngsi-ld/v1/entities?type=Patient&q=heartRate%3E50&expandValues=heartRate";
    let (status, found) = call(&app, "GET", uri, None, None).await;
    assert_eq!(status, StatusCode::OK, "{found}");
    let sent = requests(&log);
    assert!(sent.iter().any(|r| r.contains("q=heartRate%3E50") && r.contains("expandValues=heartRate")), "{sent:?}");
    // Without expandValues nothing is added.
    let _ = call(&app, "GET", "/ngsi-ld/v1/entities?type=Patient&q=heartRate%3E50", None, None).await;
    assert!(requests(&log).iter().all(|r| !r.contains("expandValues")));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_forwarded_query_carries_the_identifiers_and_id_pattern_the_way_its_selector_applies_them() {
    let app = app();
    let (endpoint, log) = gateway().await;
    setup(&app, &endpoint, json!({})).await;
    let pattern = "^urn:ngsi-ld:Patient:p2$";
    // GET: `id` and `idPattern` both apply (clause 5.7.2.4), so both are forwarded.
    let encoded = "%5Eurn%3Angsi-ld%3APatient%3Ap2%24";
    let uri = format!("/ngsi-ld/v1/entities?type=Patient&id=urn:ngsi-ld:Patient:p1&idPattern={encoded}");
    let (status, found) = call(&app, "GET", &uri, None, None).await;
    assert_eq!(status, StatusCode::OK, "{found}");
    let sent = requests(&log);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].contains("id=urn") && sent[0].contains(&format!("idPattern={encoded}")), "{sent:?}");
    // POST: the EntitySelector's identifiers take precedence over its idPattern (Table 5.2.33-1),
    // so the request is forwarded with the identifiers alone.
    let query = json!({"type": "Query", "entities": [{"type": "Patient", "id": "urn:ngsi-ld:Patient:p1",
        "idPattern": pattern}], "@context": context()});
    let (status, found) = call(&app, "POST", "/ngsi-ld/v1/entityOperations/query", Some(query), None).await;
    assert_eq!(status, StatusCode::OK, "{found}");
    let sent = requests(&log);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].contains("id=urn") && !sent[0].contains("idPattern"), "{sent:?}");
    assert_eq!(found[0]["id"], "urn:ngsi-ld:Patient:p1", "{found}");
}
