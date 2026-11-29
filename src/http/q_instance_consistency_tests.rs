//! Query and subscription agree on `q` terms over a multi-instance Relationship (see
//! `crate::query::q_instance_tests` and ScorpioBroker/ScorpioBroker#674, a lead): both reach the
//! same evaluator through `EntityFilter`, and the same crates come back from GET and POST queries
//! as are notified. Notifications go to a `*.capture.invalid` endpoint and are captured in
//! process (`crate::delivery_capture`); no socket is opened.

use crate::config::Limits;
use crate::delivery_capture;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::memory::MemoryStore;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const DEPOT: &str = "https://contexts.example.invalid/depot.jsonld";
const Q: &str = r#"storedIn=="urn:ngsi-ld:Bay:A";storedIn.level=="high""#;

fn app() -> crate::http::App {
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    let context: serde_json::Map<String, Value> = ["Crate", "storedIn", "level"]
        .iter()
        .map(|t| (t.to_string(), Value::String(format!("https://vocab.example.invalid/depot#{t}"))))
        .collect();
    ld.loader().insert(DEPOT, json!({"@context": context}));
    crate::http::app(AppState::new(
        ld,
        Arc::new(MemoryStore::in_memory()),
        "http://localhost".into(),
        Limits::default(),
        false,
    ))
}

async fn call(app: &crate::http::App, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let link = format!(r#"<{DEPOT}>; rel="http://www.w3.org/ns/json-ld#context"; type="application/ld+json""#);
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("Content-Type", "application/json")
        .header("Link", link)
        .body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn stored_in(bay: &str, dataset: Option<&str>, level: &str) -> Value {
    let mut instance = json!({"type": "Relationship", "object": format!("urn:ngsi-ld:Bay:{bay}"),
        "level": {"type": "Property", "value": level}});
    if let Some(d) = dataset {
        instance["datasetId"] = json!(format!("urn:ngsi-ld:Dataset:{d}"));
    }
    instance
}

fn ids(items: &Value) -> BTreeSet<String> {
    items.as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap().to_string()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn query_and_subscription_select_the_same_crates() {
    let app = app();
    let endpoint = format!("http://crates-{}.capture.invalid/n", uuid::Uuid::new_v4().simple());
    let sub = json!({"type": "Subscription", "entities": [{"type": "Crate"}], "q": Q,
        "notification": {"endpoint": {"uri": endpoint}}});
    let (status, body) = call(&app, "POST", "/ngsi-ld/v1/subscriptions", Some(sub)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    // split: bay A low and bay B high in two instances; joint: one instance in bay A, high;
    // single: one instance in bay A, low; elsewhere: one instance in bay C, high.
    let crates = [
        ("split", json!([stored_in("A", None, "low"), stored_in("B", Some("b"), "high")])),
        ("joint", stored_in("A", None, "high")),
        ("single", stored_in("A", None, "low")),
        ("elsewhere", stored_in("C", None, "high")),
    ];
    for (name, attr) in crates {
        let entity = json!({"id": format!("urn:ngsi-ld:Crate:{name}"), "type": "Crate", "storedIn": attr});
        let (status, body) = call(&app, "POST", "/ngsi-ld/v1/entities", Some(entity)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    }
    let expected: BTreeSet<String> = ["urn:ngsi-ld:Crate:split", "urn:ngsi-ld:Crate:joint"].map(String::from).into();

    let encoded = Q.replace('"', "%22").replace(';', "%3B").replace('=', "%3D").replace(':', "%3A");
    let (status, body) = call(&app, "GET", &format!("/ngsi-ld/v1/entities?type=Crate&q={encoded}"), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body), expected, "GET");
    let query = json!({"type": "Query", "entities": [{"type": "Crate"}], "q": Q});
    let (status, body) = call(&app, "POST", "/ngsi-ld/v1/entityOperations/query", Some(query)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body), expected, "POST query");

    let mut notified = BTreeSet::new();
    for _ in 0..200 {
        for d in delivery_capture::take(&endpoint) {
            notified.extend(ids(&d.body["data"]));
        }
        if notified.len() >= expected.len() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    for d in delivery_capture::take(&endpoint) {
        notified.extend(ids(&d.body["data"]));
    }
    assert_eq!(notified, expected, "subscription");
}
