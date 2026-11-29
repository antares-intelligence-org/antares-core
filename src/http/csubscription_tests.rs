//! Context Source Registration Subscriptions (clause 5.11) through the HTTP API: a synthetic
//! hospital registers bed-tracking sources for its wards, and a dashboard subscribes to them.

use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::memory::MemoryStore;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tower::ServiceExt;

const REGS: &str = "/ngsi-ld/v1/csourceRegistrations";
const SUBS: &str = "/ngsi-ld/v1/csourceSubscriptions";

fn context() -> Value {
    json!({"Ward": "https://example.org/hospital#Ward", "Pharmacy": "https://example.org/hospital#Pharmacy",
        "beds": "https://example.org/hospital#beds", "stock": "https://example.org/hospital#stock"})
}

fn app() -> crate::http::App {
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    let state =
        AppState::new(ld, Arc::new(MemoryStore::in_memory()), "http://localhost".into(), Limits::default(), false);
    crate::csub::start_ticker(state.notifier.clone());
    crate::http::app(state)
}

async fn call(app: &crate::http::App, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, String, Value) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("Content-Type", "application/ld+json")
        .header("Accept", "application/ld+json")
        .body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let location = response.headers().get("Location").and_then(|l| l.to_str().ok()).unwrap_or_default().to_string();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, location, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn registration(n: u32, types: &[&str]) -> Value {
    let information: Vec<Value> = types.iter().map(|t| json!({"entities": [{"type": t}]})).collect();
    json!({"id": format!("urn:ngsi-ld:ContextSourceRegistration:w{n}"), "type": "ContextSourceRegistration",
        "information": information, "endpoint": "http://beds.example.org:1026", "@context": context()})
}

fn subscription(port: u16, extra: Value) -> Value {
    let mut sub = json!({"id": "urn:ngsi-ld:Subscription:dashboard", "type": "Subscription",
        "entities": [{"type": "Ward"}],
        "notification": {"endpoint": {"uri": format!("http://127.0.0.1:{port}/notify"), "accept": "application/json"}},
        "@context": context()});
    sub.as_object_mut().unwrap().extend(extra.as_object().cloned().unwrap_or_default());
    sub
}

/// A notification receiver: its port and the bodies it receives, in order.
pub(super) async fn receiver() -> (u16, mpsc::UnboundedReceiver<Value>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut raw = Vec::new();
            let mut buf = [0u8; 8192];
            let body = loop {
                let text = String::from_utf8_lossy(&raw).to_string();
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let length = head
                        .lines()
                        .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length: ").map(str::to_string))
                        .and_then(|v| v.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    if body.len() >= length {
                        break body.to_string();
                    }
                }
                let n = socket.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    break String::new();
                }
                raw.extend_from_slice(&buf[..n]);
            };
            let _ =
                socket.write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
            let _ = tx.send(serde_json::from_str(&body).unwrap_or(Value::Null));
        }
    });
    (port, rx)
}

pub(super) async fn next(rx: &mut mpsc::UnboundedReceiver<Value>) -> Value {
    tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.expect("a notification").unwrap()
}

pub(super) async fn nothing(rx: &mut mpsc::UnboundedReceiver<Value>) {
    let got = tokio::time::timeout(Duration::from_millis(600), rx.recv()).await;
    assert!(got.is_err(), "unexpected notification: {got:?}");
}

fn ids(notification: &Value) -> Vec<&str> {
    notification["data"].as_array().unwrap().iter().filter_map(|r| r["id"].as_str()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn notifications_follow_registrations_as_they_start_change_and_stop_matching() {
    let app = app();
    let (port, mut rx) = receiver().await;
    assert_eq!(call(&app, "POST", REGS, Some(registration(1, &["Ward"]))).await.0, StatusCode::CREATED);
    let (status, location, _) = call(&app, "POST", SUBS, Some(subscription(port, json!({})))).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(location, "/ngsi-ld/v1/csourceSubscriptions/urn:ngsi-ld:Subscription:dashboard");

    let initial = next(&mut rx).await;
    assert_eq!(initial["type"], "ContextSourceNotification");
    assert_eq!(initial["subscriptionId"], "urn:ngsi-ld:Subscription:dashboard");
    assert_eq!(initial["triggerReason"], "newlyMatching");
    assert_eq!(ids(&initial), ["urn:ngsi-ld:ContextSourceRegistration:w1"]);
    assert!(initial["notifiedAt"].is_string());

    let w1 = format!("{REGS}/urn:ngsi-ld:ContextSourceRegistration:w1");
    let moved = json!({"endpoint": "http://beds2.example.org:1026", "@context": context()});
    assert_eq!(call(&app, "PATCH", &w1, Some(moved)).await.0, StatusCode::NO_CONTENT);
    let updated = next(&mut rx).await;
    assert_eq!(updated["triggerReason"], "updated");
    assert_eq!(updated["data"][0]["endpoint"], "http://beds2.example.org:1026");

    let retyped = json!({"information": [{"entities": [{"type": "Pharmacy"}]}], "@context": context()});
    assert_eq!(call(&app, "PATCH", &w1, Some(retyped)).await.0, StatusCode::NO_CONTENT);
    assert_eq!(next(&mut rx).await["triggerReason"], "noLongerMatching");

    // Only the RegistrationInfo elements relevant to the subscription are notified (5.11.7).
    assert_eq!(call(&app, "POST", REGS, Some(registration(2, &["Pharmacy", "Ward"]))).await.0, StatusCode::CREATED);
    let mixed = next(&mut rx).await;
    assert_eq!(mixed["triggerReason"], "newlyMatching");
    assert_eq!(mixed["data"][0]["information"], json!([{"entities": [{"type": "Ward"}]}]));

    assert_eq!(call(&app, "POST", REGS, Some(registration(3, &["Pharmacy"]))).await.0, StatusCode::CREATED);
    nothing(&mut rx).await;

    let w2 = format!("{REGS}/urn:ngsi-ld:ContextSourceRegistration:w2");
    assert_eq!(call(&app, "DELETE", &w2, None).await.0, StatusCode::NO_CONTENT);
    let gone = next(&mut rx).await;
    assert_eq!(gone["triggerReason"], "noLongerMatching");
    assert_eq!(ids(&gone), ["urn:ngsi-ld:ContextSourceRegistration:w2"]);

    let sub = format!("{SUBS}/urn:ngsi-ld:Subscription:dashboard");
    // The outcome of a delivery is recorded once the receiver has answered.
    let mut stored = Value::Null;
    for _ in 0..50 {
        stored = call(&app, "GET", &sub, None).await.2;
        if stored["notification"]["timesSent"] == json!(5) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(stored["status"], "active");
    assert_eq!(stored["notification"]["timesSent"], json!(5));
    assert!(stored["notification"]["lastSuccess"].is_string());

    // Updating the subscription notifies what now matches (5.11.3.4).
    let pharmacies = json!({"entities": [{"type": "Pharmacy"}], "@context": context()});
    assert_eq!(call(&app, "PATCH", &sub, Some(pharmacies)).await.0, StatusCode::NO_CONTENT);
    let now = next(&mut rx).await;
    assert_eq!(now["triggerReason"], "newlyMatching");
    let mut found = ids(&now);
    found.sort_unstable();
    assert_eq!(found, ["urn:ngsi-ld:ContextSourceRegistration:w1", "urn:ngsi-ld:ContextSourceRegistration:w3"]);

    // A paused subscription is not notified.
    let paused = json!({"isActive": false, "@context": context()});
    assert_eq!(call(&app, "PATCH", &sub, Some(paused)).await.0, StatusCode::NO_CONTENT);
    assert_eq!(call(&app, "POST", REGS, Some(registration(4, &["Pharmacy"]))).await.0, StatusCode::CREATED);
    nothing(&mut rx).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_periodic_subscription_notifies_each_interval_even_without_matches() {
    let app = app();
    let (port, mut rx) = receiver().await;
    let periodic = subscription(port, json!({"timeInterval": 1}));
    assert_eq!(call(&app, "POST", SUBS, Some(periodic)).await.0, StatusCode::CREATED);
    let first = next(&mut rx).await;
    assert_eq!(first["data"], json!([]));
    assert_eq!(call(&app, "POST", REGS, Some(registration(1, &["Ward"]))).await.0, StatusCode::CREATED);
    // The registration does not trigger a notification of its own; the next period carries it.
    let second = next(&mut rx).await;
    assert_eq!(ids(&second), ["urn:ngsi-ld:ContextSourceRegistration:w1"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn subscriptions_are_validated_queried_and_deleted() {
    let app = app();
    for (wrong, why) in [
        (json!({"watchedAttributes": []}), "empty watchedAttributes"),
        (json!({"timeInterval": 5, "watchedAttributes": ["beds"]}), "timeInterval with watchedAttributes"),
        (json!({"timeInterval": -1}), "a negative timeInterval"),
        (json!({"q": "(beds"}), "a malformed q"),
        (json!({"expiresAt": "2020-01-01T00:00:00Z"}), "an expiry in the past"),
        (json!({"temporalQ": {"timeAt": "2020-01-01T00:00:00Z"}}), "a temporalQ without timerel"),
    ] {
        let (status, _, body) = call(&app, "POST", SUBS, Some(subscription(9, wrong))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{why}: {body}");
        assert_eq!(body["type"], "https://uri.etsi.org/ngsi-ld/errors/BadRequestData", "{why}");
    }
    let mut anonymous = subscription(9, json!({"isActive": false}));
    anonymous.as_object_mut().unwrap().remove("id");
    let (status, location, _) = call(&app, "POST", SUBS, Some(anonymous)).await;
    assert_eq!(status, StatusCode::CREATED);
    assert!(location.starts_with("/ngsi-ld/v1/csourceSubscriptions/urn:ngsi-ld:Subscription:"));
    let (_, _, paused) = call(&app, "GET", &location, None).await;
    assert_eq!(paused["status"], "paused");
    assert_eq!(call(&app, "POST", SUBS, Some(subscription(9, json!({})))).await.0, StatusCode::CREATED);
    assert_eq!(call(&app, "POST", SUBS, Some(subscription(9, json!({})))).await.0, StatusCode::CONFLICT);

    let (status, _, page) = call(&app, "GET", &format!("{SUBS}?limit=1"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page.as_array().map(Vec::len), Some(1));
    let (_, _, all) = call(&app, "GET", SUBS, None).await;
    assert_eq!(all.as_array().map(Vec::len), Some(2));
    // Entity subscriptions and registration subscriptions are listed apart.
    let (_, _, entity_subs) = call(&app, "GET", "/ngsi-ld/v1/subscriptions", None).await;
    assert_eq!(entity_subs, json!([]));

    let invalid_type = json!({"type": null, "@context": context()});
    let sub = format!("{SUBS}/urn:ngsi-ld:Subscription:dashboard");
    assert_eq!(call(&app, "PATCH", &sub, Some(invalid_type)).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(call(&app, "DELETE", &sub, None).await.0, StatusCode::NO_CONTENT);
    assert_eq!(call(&app, "DELETE", &sub, None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(call(&app, "GET", &format!("{SUBS}/not-a-uri"), None).await.0, StatusCode::BAD_REQUEST);
}
