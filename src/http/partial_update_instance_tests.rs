//! Which instance Partial Attribute Update (ETSI GS CIM 009 V1.9.1 clause 5.6.4) targets. Clause
//! 5.6.4.4: "If the target Entity does not contain the target Attribute: as a default instance in
//! case no datasetId is present; as an instance with the specified datasetId if present; then an
//! error of type ResourceNotFound shall be raised", and otherwise the targeted instance is patched
//! (clause 5.5.8). So a fragment without a datasetId never reaches a named instance, and nothing is
//! created: an attribute held only as named instances answers ResourceNotFound to it. This is the
//! local half of ETSI D005_01_inc (docs/GATE_3C39B2A.md). Local scope only: no registration, no
//! socket. Generated names, dataset ids and values on the memory store.

use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::memory::MemoryStore;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const NOT_FOUND: &str = "https://uri.etsi.org/ngsi-ld/errors/ResourceNotFound";

fn app() -> crate::http::App {
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    crate::http::app(AppState::new(
        ld,
        Arc::new(MemoryStore::in_memory()),
        "http://localhost".into(),
        Limits::default(),
        false,
    ))
}

async fn call(app: &crate::http::App, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let mut request = Request::builder().method(method).uri(uri);
    if body.is_some() {
        // Full IRIs throughout, so no user @context: application/json without a Link.
        request = request.header("Content-Type", "application/json");
    }
    let body = body.map(|b| b.to_string()).unwrap_or_default();
    let response = app.clone().oneshot(request.body(Body::from(body)).unwrap()).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// The instances of `iri` as read back, keyed by datasetId ("" for the default instance).
async fn instances(app: &crate::http::App, id: &str, iri: &str) -> BTreeMap<String, i64> {
    let (status, body) = call(app, "GET", &format!("/ngsi-ld/v1/entities/{id}"), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let items = match &body[iri] {
        Value::Array(a) => a.clone(),
        Value::Null => Vec::new(),
        one => vec![one.clone()],
    };
    items
        .iter()
        .map(|i| (i["datasetId"].as_str().unwrap_or_default().to_string(), i["value"].as_i64().unwrap()))
        .collect()
}

/// Which instances the stored attribute has.
#[derive(Clone, Copy, Debug)]
enum Held {
    NamedOnly,
    DefaultAndNamed,
    DefaultOnly,
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fragment_reaches_only_the_instance_its_dataset_id_names() {
    for seed in [6_u32, 21, 34] {
        let app = app();
        let iri = format!("https://vocab.example.invalid/fleet{seed}#odometer");
        let named = format!("urn:ngsi-ld:Dataset:gauge-{seed}");
        let other = format!("urn:ngsi-ld:Dataset:absent-{seed}");
        for (k, held) in [Held::NamedOnly, Held::DefaultAndNamed, Held::DefaultOnly].into_iter().enumerate() {
            let id = format!("urn:ngsi-ld:Truck:t{seed}-{k}");
            let base = seed as i64 * 100;
            let instances_held = match held {
                Held::NamedOnly => json!([{"type": "Property", "value": base + 1, "datasetId": named}]),
                Held::DefaultAndNamed => json!([{"type": "Property", "value": base + 2},
                    {"type": "Property", "value": base + 3, "datasetId": named}]),
                Held::DefaultOnly => json!([{"type": "Property", "value": base + 4}]),
            };
            let mut entity = json!({"id": id, "type": "https://vocab.example.invalid/Truck"});
            entity[&iri] = instances_held;
            assert_eq!(call(&app, "POST", "/ngsi-ld/v1/entities", Some(entity)).await.0, StatusCode::CREATED);
            let uri = format!("/ngsi-ld/v1/entities/{id}/attrs/{}", enc(&iri));

            // (fragment datasetId, whether the entity holds that instance)
            let cases = [
                (None, !matches!(held, Held::NamedOnly)),
                (Some(named.as_str()), !matches!(held, Held::DefaultOnly)),
                (Some(other.as_str()), false),
            ];
            for (n, (dataset, present)) in cases.into_iter().enumerate() {
                let before = instances(&app, &id, &iri).await;
                let value = base + 50 + n as i64;
                let mut fragment = json!({"type": "Property", "value": value});
                if let Some(d) = dataset {
                    fragment["datasetId"] = json!(d);
                }
                let mut body = json!({});
                body[&iri] = fragment;
                let (status, problem) = call(&app, "PATCH", &uri, Some(body)).await;
                let after = instances(&app, &id, &iri).await;
                let what = format!("seed={seed} {held:?} datasetId={dataset:?}");
                if present {
                    assert_eq!(status, StatusCode::NO_CONTENT, "{what}: {problem}");
                    let mut expected = before.clone();
                    expected.insert(dataset.unwrap_or_default().to_string(), value);
                    assert_eq!(after, expected, "{what}: only the targeted instance changes");
                } else {
                    assert_eq!((status, problem["type"].as_str()), (StatusCode::NOT_FOUND, Some(NOT_FOUND)), "{what}");
                    // The operation answered, not the router.
                    let detail = problem["detail"].as_str().unwrap_or_default();
                    assert!(!detail.contains("not an NGSI-LD resource"), "{what}: {detail}");
                    assert_eq!(after, before, "{what}: nothing changes and no instance is created");
                }
            }
        }
    }
}
