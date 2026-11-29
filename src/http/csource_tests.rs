//! Context Source Registrations (clauses 5.9, 5.10) through the HTTP API, with synthetic
//! registrations of a hospital's bed-tracking source.

use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::memory::MemoryStore;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;

const REGS: &str = "/ngsi-ld/v1/csourceRegistrations";
/// An inline context naming the terms these tests use.
fn context() -> Value {
    json!({"Ward": "https://example.org/hospital#Ward", "beds": "https://example.org/hospital#beds",
        "nurse": "https://example.org/hospital#nurse", "feed": "https://example.org/hospital#feed"})
}

fn app() -> crate::http::App {
    let ld = Ld::new(false, std::time::Duration::from_secs(1), 2).unwrap();
    let state =
        AppState::new(ld, Arc::new(MemoryStore::in_memory()), "http://localhost".into(), Limits::default(), false);
    crate::http::app(state)
}

async fn call(app: &crate::http::App, method: &str, uri: &str, ld: bool, body: Option<Value>) -> (StatusCode, Value) {
    let media = if ld { "application/ld+json" } else { "application/json" };
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("Content-Type", media)
        .header("Accept", media)
        .body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn registration(n: u32, extra: Value) -> Value {
    let mut reg = json!({"id": format!("urn:ngsi-ld:ContextSourceRegistration:{n}"), "type": "ContextSourceRegistration",
        "information": [{"entities": [{"type": "Ward"}], "propertyNames": ["beds"], "relationshipNames": ["nurse"]}],
        "endpoint": "http://beds.example.org:1026", "feed": "hl7", "@context": context()});
    reg.as_object_mut().unwrap().extend(extra.as_object().cloned().unwrap_or_default());
    reg
}

async fn query(app: &crate::http::App, params: &str) -> (StatusCode, Vec<String>) {
    // A GET carries no inline context, so these queries name the hospital terms by IRI.
    let (status, body) = call(app, "GET", &format!("{REGS}?{params}"), false, None).await;
    let ids = body
        .as_array()
        .map(|a| a.iter().filter_map(|r| r["id"].as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    (status, ids)
}

#[tokio::test(flavor = "multi_thread")]
async fn registrations_are_created_retrieved_updated_and_deleted() {
    let app = app();
    let (status, body) = call(&app, "POST", REGS, true, Some(registration(1, json!({})))).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, _) = call(&app, "POST", REGS, true, Some(registration(1, json!({})))).await;
    assert_eq!(status, StatusCode::CONFLICT);

    let uri = format!("{REGS}/urn:ngsi-ld:ContextSourceRegistration:1");
    let (_, expanded) = call(&app, "GET", &uri, false, None).await;
    assert_eq!(expanded["information"][0]["entities"][0]["type"], "https://example.org/hospital#Ward");
    assert_eq!(expanded["information"][0]["propertyNames"], json!(["https://example.org/hospital#beds"]));
    assert_eq!(expanded["https://example.org/hospital#feed"], "hl7");
    assert_eq!(expanded["mode"], "inclusive");
    assert_eq!(expanded["operations"], json!(["federationOps"]));
    assert!(expanded.get("createdAt").is_none());

    let patch = json!({"description": "bed tracking", "endpoint": "http://beds2.example.org", "@context": context()});
    let (status, body) = call(&app, "PATCH", &uri, true, Some(patch)).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let (_, updated) = call(&app, "GET", &format!("{uri}?options=sysAttrs"), false, None).await;
    assert_eq!(updated["endpoint"], "http://beds2.example.org");
    assert_eq!(updated["description"], "bed tracking");
    assert!(updated.get("modifiedAt").is_some());
    for bad in [json!({"information": null}), json!({"type": "Subscription"}), json!({"endpoint": "nope"})] {
        let (status, _) = call(&app, "PATCH", &uri, false, Some(bad.clone())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
    }
    let (status, _) = call(
        &app,
        "PATCH",
        &format!("{REGS}/urn:ngsi-ld:ContextSourceRegistration:9"),
        false,
        Some(json!({"description": "x"})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _) = call(&app, "DELETE", &uri, false, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = call(&app, "GET", &uri, false, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(&app, "GET", &format!("{REGS}/not-a-uri"), false, None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test(flavor = "multi_thread")]
async fn invalid_registrations_are_bad_request_data() {
    let app = app();
    for (label, reg) in [
        ("no information", json!({"type": "ContextSourceRegistration", "endpoint": "http://x.org"})),
        ("null information", registration(2, json!({"information": null}))),
        ("past expiry", registration(2, json!({"expiresAt": "2001-01-01T00:00:00Z"}))),
        ("wrong type", registration(2, json!({"type": "Subscription"}))),
    ] {
        let (status, body) = call(&app, "POST", REGS, true, Some(reg)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{label}: {body}");
    }
    let mut no_id = registration(0, json!({}));
    no_id.as_object_mut().unwrap().remove("id");
    let (status, _) = call(&app, "POST", REGS, true, Some(no_id)).await;
    assert_eq!(status, StatusCode::CREATED, "an id is generated");
}

#[tokio::test(flavor = "multi_thread")]
async fn discovery_matches_entities_attributes_space_time_and_properties() {
    let app = app();
    let area =
        json!({"type": "Polygon", "coordinates": [[[2.0, 48.0], [3.0, 48.0], [3.0, 49.0], [2.0, 49.0], [2.0, 48.0]]]});
    for (n, extra) in [
        // Its location attribute is offered, so a geo-query on it matches (clause 5.10.2.4).
        (
            1,
            json!({"location": area, "information": [{"entities": [{"type": "Ward"}],
            "propertyNames": ["beds", "location"], "relationshipNames": ["nurse"]}]}),
        ),
        (2, json!({"information": [{"entities": [{"type": "Ward", "id": "urn:ngsi-ld:Ward:east"}]}], "source": "csv"})),
        (3, json!({"observationInterval": {"startAt": "2026-01-01T00:00:00Z", "endAt": "2026-02-01T00:00:00Z"}})),
    ] {
        let (status, body) = call(&app, "POST", REGS, true, Some(registration(n, extra))).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    }
    let id = |n: u32| format!("urn:ngsi-ld:ContextSourceRegistration:{n}");
    let ward = "type=https%3A%2F%2Fexample.org%2Fhospital%23Ward";
    let beds = "https%3A%2F%2Fexample.org%2Fhospital%23beds";
    assert_eq!(query(&app, ward).await.1, [id(1), id(2)], "registrations of latest information only");
    assert_eq!(query(&app, &format!("attrs={beds}")).await.1, [id(1), id(2)], "2 offers every attribute");
    assert_eq!(query(&app, &format!("{ward}&id=urn:ngsi-ld:Ward:west")).await.1, [id(1)]);
    // Names of the default vocabulary, which the core context expands alike.
    let room = json!({"id": id(4), "type": "ContextSourceRegistration", "endpoint": "http://rooms.example.org",
        "information": [{"entities": [{"type": "Room"}], "propertyNames": ["occupancy"]}]});
    call(&app, "POST", REGS, false, Some(room)).await;
    assert_eq!(query(&app, "q=occupancy%3E1").await.1, [id(2), id(4)], "q names attributes; 2 offers all");
    let near = "georel=near%3BmaxDistance%3D%3D5000&geometry=Point&coordinates=%5B2.5%2C48.5%5D";
    assert_eq!(query(&app, &format!("{ward}&{near}")).await.1, [id(1)]);
    let time = "timerel=between&timeAt=2026-01-15T00:00:00Z&endTimeAt=2026-03-01T00:00:00Z";
    assert_eq!(query(&app, &format!("{ward}&{time}")).await.1, [id(3)]);
    let csf = "csf=source%3D%3D%22csv%22";
    assert_eq!(query(&app, &format!("{ward}&{csf}")).await.1, [id(2)]);
    for bad in [
        "",
        "id=urn:ngsi-ld:Ward:x",
        "id=bad&type=Ward",
        "q=(open",
        "georel=within&type=Ward",
        "timerel=before&type=Ward",
    ] {
        let (status, _) = query(&app, bad).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad:?}");
    }
}
