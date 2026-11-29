//! Distributed provision respects the entity types each registration offers (clause 4.3.6.1):
//! a synthetic hospital broker forwards parts of a patient enrolled in a study to a bedside
//! monitor registered for Patient, a trial system registered for ResearchSubject, and a records
//! system registered without an entity restriction. Each destination is a real in-memory broker,
//! so what it received and what it then holds are both checked, and so is the local entity.

use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::memory::MemoryStore;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

const CONTEXT: &str = "https://example.org/enrolment-context.jsonld";
const S1: &str = "urn:ngsi-ld:Patient:s1";
const S2: &str = "urn:ngsi-ld:Patient:s2";
const OTHER: &str = "urn:ngsi-ld:Patient:elsewhere";
const VIA: &str = "via=1.1 antares.test:1026";

fn context() -> Value {
    let iri = |t: &str| format!("https://example.org/enrolment#{t}");
    let terms = ["Patient", "ResearchSubject", "Device", "fullName", "heartRate", "studyArm", "battery", "careNote"];
    Value::Object(terms.iter().map(|t| (t.to_string(), json!(iri(t)))).collect())
}

fn broker(base: &str) -> crate::http::App {
    let ld = Ld::new(false, std::time::Duration::from_secs(1), 2).unwrap();
    ld.loader().insert(CONTEXT, json!({"@context": context()}));
    let state = AppState::new(ld, Arc::new(MemoryStore::in_memory()), base.into(), Limits::default(), false);
    crate::http::app(state)
}

type Log = Arc<Mutex<Vec<(String, Value)>>>;

/// A destination: a broker of its own, served over HTTP, that records each request it receives.
async fn destination() -> (String, crate::http::App, Log) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let inner = broker(&url);
    let log: Log = Arc::default();
    let (app, seen) = (inner.clone(), log.clone());
    let router = axum::Router::new().fallback(move |request: Request<Body>| {
        let (app, seen) = (app.clone(), seen.clone());
        async move {
            let (parts, body) = request.into_parts();
            let bytes = axum::body::to_bytes(body, 1 << 20).await.unwrap();
            let via = parts.headers.get("Via").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
            let payload = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            seen.lock().unwrap().push((format!("{} {} via={via}", parts.method, parts.uri.path()), payload));
            app.oneshot(Request::from_parts(parts, Body::from(bytes))).await.unwrap()
        }
    });
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (url, inner, log)
}

async fn call(app: &crate::http::App, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let request = Request::builder().method(method).uri(uri).header("Accept", "application/json");
    let request = match body {
        Some(_) => request.header("Content-Type", "application/ld+json"),
        None => request.header(
            "Link",
            format!("<{CONTEXT}>; rel=\"http://www.w3.org/ns/json-ld#context\"; type=\"application/ld+json\""),
        ),
    };
    let body = Body::from(body.map(|b| b.to_string()).unwrap_or_default());
    let response = app.clone().oneshot(request.body(body).unwrap()).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn register(app: &crate::http::App, n: u32, information: Value, mode: &str, endpoint: &str, ops: Value) {
    let registration = json!({"id": format!("urn:ngsi-ld:ContextSourceRegistration:t{n}"),
        "type": "ContextSourceRegistration", "information": information, "mode": mode, "operations": ops,
        "endpoint": endpoint, "@context": CONTEXT});
    let (status, body) = call(app, "POST", "/ngsi-ld/v1/csourceRegistrations", Some(registration)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

fn property(value: Value) -> Value {
    json!({"type": "Property", "value": value})
}

/// An enrolled patient with an attribute for each destination, one nobody registers for this
/// entity (battery, registered only for Device) and one only the broker holds.
fn enrolled(id: &str, rate: i64, arm: &str) -> Value {
    json!({"id": id, "type": ["Patient", "ResearchSubject"], "fullName": property(json!("Synthetic Subject")),
        "heartRate": property(json!(rate)), "studyArm": property(json!(arm)), "battery": property(json!(80)),
        "careNote": property(json!("synthetic note")), "@context": CONTEXT})
}

fn taken(log: &Log) -> Vec<(String, Value)> {
    std::mem::take(&mut *log.lock().unwrap())
}

fn names(entity: &Value) -> Vec<&str> {
    let mut names: Vec<&str> =
        entity.as_object().unwrap().keys().map(String::as_str).filter(|k| !matches!(*k, "id" | "type")).collect();
    names.sort_unstable();
    names
}

struct Hospital {
    broker: crate::http::App,
    monitor: (crate::http::App, Log),
    trial: (crate::http::App, Log),
    records: (crate::http::App, Log),
}

/// The broker and its three destinations: the monitor (exclusive, Patient: heartRate, takes
/// batches), the trial system (exclusive; ResearchSubject: studyArm, in a RegistrationInfo that
/// also offers studyArm of one other Patient, plus a second RegistrationInfo offering battery of
/// Device entities; single-entity operations only) and the records system (inclusive, careNote,
/// no entity restriction).
async fn hospital() -> Hospital {
    let broker = broker("http://antares.test:1026");
    let (monitor_url, monitor, monitor_log) = destination().await;
    let (trial_url, trial, trial_log) = destination().await;
    let (records_url, records, records_log) = destination().await;
    let monitor_info = json!([{"entities": [{"type": "Patient"}], "propertyNames": ["heartRate"]}]);
    let ops = json!(["redirectionOps", "createBatch", "upsertBatch", "updateBatch", "mergeBatch"]);
    register(&broker, 1, monitor_info, "exclusive", &monitor_url, ops).await;
    let trial_info = json!([
        {"entities": [{"id": OTHER, "type": "Patient"}, {"type": "ResearchSubject"}], "propertyNames": ["studyArm"]},
        {"entities": [{"type": "Device"}], "propertyNames": ["battery"]}
    ]);
    register(&broker, 2, trial_info, "exclusive", &trial_url, json!(["redirectionOps"])).await;
    let records_info = json!([{"propertyNames": ["careNote"]}]);
    register(&broker, 3, records_info, "inclusive", &records_url, json!(["redirectionOps"])).await;
    Hospital { broker, monitor: (monitor, monitor_log), trial: (trial, trial_log), records: (records, records_log) }
}

async fn held(app: &crate::http::App, id: &str) -> Value {
    let (status, entity) = call(app, "GET", &format!("/ngsi-ld/v1/entities/{id}?local=true"), None).await;
    assert_eq!(status, StatusCode::OK, "{entity}");
    entity
}

/// What each destination and the broker hold of `id` after a write.
async fn assert_split(h: &Hospital, id: &str, rate: i64, arm: &str) {
    let monitor = held(&h.monitor.0, id).await;
    assert_eq!(monitor["type"], "Patient", "{monitor}");
    assert_eq!(names(&monitor), ["heartRate"], "{monitor}");
    assert_eq!(monitor["heartRate"]["value"], rate);
    let trial = held(&h.trial.0, id).await;
    assert_eq!(trial["type"], "ResearchSubject", "{trial}");
    assert_eq!(names(&trial), ["studyArm"], "{trial}");
    assert_eq!(trial["studyArm"]["value"], arm);
    let records = held(&h.records.0, id).await;
    assert_eq!(records["type"], json!(["Patient", "ResearchSubject"]), "{records}");
    assert_eq!(names(&records), ["careNote"], "{records}");
    let local = held(&h.broker, id).await;
    assert_eq!(local["type"], json!(["Patient", "ResearchSubject"]), "{local}");
    assert_eq!(names(&local), ["battery", "careNote", "fullName"], "{local}");
}

#[tokio::test(flavor = "multi_thread")]
async fn each_destination_receives_only_the_types_it_is_registered_for() {
    let h = hospital().await;

    let (status, body) = call(&h.broker, "POST", "/ngsi-ld/v1/entities", Some(enrolled(S1, 72, "A"))).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let sent = taken(&h.monitor.1);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].0, format!("POST /ngsi-ld/v1/entities {VIA}"));
    assert_eq!(sent[0].1["type"], "Patient");
    let sent = taken(&h.trial.1);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].1["type"], "ResearchSubject");
    assert!(sent[0].1.get("battery").is_none(), "battery is registered for Device entities only");
    let sent = taken(&h.records.1);
    assert_eq!(sent[0].1["type"], json!(["Patient", "ResearchSubject"]), "an unrestricted source gets every type");
    assert_split(&h, S1, 72, "A").await;

    // Merge with the types in the payload: each source again sees only its own.
    let mut fragment = enrolled(S1, 75, "B");
    fragment.as_object_mut().unwrap().remove("id");
    let (status, body) = call(&h.broker, "PATCH", &format!("/ngsi-ld/v1/entities/{S1}"), Some(fragment)).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert_eq!(taken(&h.monitor.1)[0].1["type"], "Patient");
    assert_eq!(taken(&h.trial.1)[0].1["type"], "ResearchSubject");
    assert_eq!(taken(&h.records.1)[0].1["type"], json!(["Patient", "ResearchSubject"]));
    assert_split(&h, S1, 75, "B").await;

    // Replace Entity.
    let (status, body) =
        call(&h.broker, "PUT", &format!("/ngsi-ld/v1/entities/{S1}"), Some(enrolled(S1, 78, "C"))).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert_eq!(
        taken(&h.monitor.1)[0],
        (format!("PUT /ngsi-ld/v1/entities/{S1} {VIA}"), sent_shape(S1, "Patient", "heartRate", json!(78)))
    );
    assert_eq!(taken(&h.trial.1)[0].1["type"], "ResearchSubject");
    taken(&h.records.1);
    assert_split(&h, S1, 78, "C").await;
}

fn sent_shape(id: &str, kind: &str, attr: &str, value: Value) -> Value {
    json!({"id": id, "type": kind, attr: property(value)})
}

#[tokio::test(flavor = "multi_thread")]
async fn batches_carry_only_the_offered_types() {
    let h = hospital().await;
    // Upsert creates S2: the monitor takes the batch, the trial system single requests.
    let batch = json!([enrolled(S2, 64, "A")]);
    let (status, body) = call(&h.broker, "POST", "/ngsi-ld/v1/entityOperations/upsert", Some(batch)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let sent = taken(&h.monitor.1);
    assert_eq!(sent[0].0, format!("POST /ngsi-ld/v1/entityOperations/upsert {VIA}"));
    assert_eq!(sent[0].1, json!([sent_shape(S2, "Patient", "heartRate", json!(64))]));
    let sent = taken(&h.trial.1);
    assert_eq!(sent[0].0, format!("POST /ngsi-ld/v1/entities {VIA}"));
    assert_eq!(sent[0].1, sent_shape(S2, "ResearchSubject", "studyArm", json!("A")));
    taken(&h.records.1);
    assert_split(&h, S2, 64, "A").await;

    // Update of the existing entity, then Merge.
    let batch = json!([enrolled(S2, 66, "B")]);
    let (status, body) = call(&h.broker, "POST", "/ngsi-ld/v1/entityOperations/update", Some(batch)).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert_eq!(taken(&h.monitor.1)[0].1, json!([sent_shape(S2, "Patient", "heartRate", json!(66))]));
    taken(&h.trial.1);
    taken(&h.records.1);
    assert_split(&h, S2, 66, "B").await;
    let batch = json!([enrolled(S2, 68, "C")]);
    let (status, body) = call(&h.broker, "POST", "/ngsi-ld/v1/entityOperations/merge", Some(batch)).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert_eq!(taken(&h.monitor.1)[0].1, json!([sent_shape(S2, "Patient", "heartRate", json!(68))]));
    assert_eq!(taken(&h.trial.1)[0].0, format!("PATCH /ngsi-ld/v1/entities/{S2} {VIA}"));
    assert_split(&h, S2, 68, "C").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_source_for_other_types_is_not_asked() {
    let h = hospital().await;
    // A Patient that is not enrolled: the trial system offers studyArm of ResearchSubject
    // entities and of one other Patient, so it is not asked, and studyArm stays local.
    let p3 = "urn:ngsi-ld:Patient:p3";
    let mut patient = enrolled(p3, 70, "A");
    patient["type"] = json!("Patient");
    let (status, body) = call(&h.broker, "POST", "/ngsi-ld/v1/entities", Some(patient)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert!(taken(&h.trial.1).is_empty());
    assert_eq!(taken(&h.monitor.1)[0].1, sent_shape(p3, "Patient", "heartRate", json!(70)));
    let local = held(&h.broker, p3).await;
    assert_eq!(local["type"], "Patient");
    assert_eq!(names(&local), ["battery", "careNote", "fullName", "studyArm"], "{local}");

    // The other Patient the trial system registers by id: it receives studyArm, typed Patient.
    let mut other = enrolled(OTHER, 70, "A");
    other["type"] = json!("Patient");
    let (status, body) = call(&h.broker, "POST", "/ngsi-ld/v1/entities", Some(other)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(taken(&h.trial.1)[0].1, sent_shape(OTHER, "Patient", "studyArm", json!("A")));
}

#[tokio::test(flavor = "multi_thread")]
async fn concise_payloads_are_forwarded_normalized() {
    let h = hospital().await;
    // Sources are only required to support the normalized representation (clause 4.3.6.1).
    let concise = json!({"id": S1, "type": ["Patient", "ResearchSubject"], "fullName": "Synthetic Subject",
        "heartRate": {"value": 61, "observedAt": "2026-11-19T08:00:00Z"}, "studyArm": "A", "@context": CONTEXT});
    let (status, body) = call(&h.broker, "POST", "/ngsi-ld/v1/entities", Some(concise)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let expected = json!({"id": S1, "type": "Patient",
        "heartRate": {"type": "Property", "value": 61, "observedAt": "2026-11-19T08:00:00Z"}});
    assert_eq!(taken(&h.monitor.1)[0].1, expected);
    assert_eq!(taken(&h.trial.1)[0].1, sent_shape(S1, "ResearchSubject", "studyArm", json!("A")));
    let local = held(&h.broker, S1).await;
    assert_eq!(local["fullName"], json!({"type": "Property", "value": "Synthetic Subject"}));
}
