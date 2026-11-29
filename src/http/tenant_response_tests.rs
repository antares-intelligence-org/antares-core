//! The NGSILD-Tenant header on responses (ETSI GS CIM 009 V1.9.1 clause 6.3.14): "If the HTTP
//! header "NGSILD-Tenant" is present in the HTTP request, it shall also be present in HTTP
//! response", and for the default Tenant "the HTTP header is omitted"; clause 5.5.10: "In case an
//! operation applies to a Tenant, this information shall also be provided in the response to the
//! operation". Every response to a request naming a Tenant carries that Tenant, on success and on
//! error; the default Tenant, a blank header and paths outside the API get none. The notification
//! half of the clause ("This also applies to HTTP notifications") is shown apart, for Context
//! Source Registration Subscriptions; entity subscriptions are covered by tenant_restart_tests.
//! Generated tenant names, in-process router, notifications captured in process (no socket).

use crate::config::Limits;
use crate::delivery_capture;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::memory::MemoryStore;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const API: &str = "/ngsi-ld/v1";

fn app() -> crate::http::App {
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    let state = AppState::new(
        ld,
        Arc::new(MemoryStore::in_memory()),
        "http://broker.example.invalid".into(),
        Limits::default(),
        false,
    );
    crate::http::app(state)
}

/// (header value sent, Tenant expected back): plain, with dots and underscores, a URN with
/// colons, and one padded with spaces, which names the trimmed Tenant.
fn tenants(seed: u32) -> [(String, String); 4] {
    let plain = format!("ward-{seed}");
    let dotted = format!("Lab_{seed}.North");
    let urn = format!("urn:ngsi-ld:Tenant:site{seed}");
    let padded = format!("clinic{seed}");
    [(plain.clone(), plain), (dotted.clone(), dotted), (urn.clone(), urn), (format!("  {padded} "), padded)]
}

struct Call<'a> {
    method: &'a str,
    uri: String,
    tenant: Option<&'a str>,
    content_type: Option<&'a str>,
    accept: Option<&'a str>,
    body: Option<String>,
}

fn get(uri: String, tenant: Option<&str>) -> Call<'_> {
    Call { method: "GET", uri, tenant, content_type: None, accept: None, body: None }
}

async fn send(app: &crate::http::App, c: Call<'_>) -> (StatusCode, HeaderMap) {
    let mut request = Request::builder().method(c.method).uri(&c.uri);
    if let Some(t) = c.tenant {
        request = request.header("NGSILD-Tenant", t);
    }
    if let Some(ct) = c.content_type {
        request = request.header("Content-Type", ct);
    }
    if let Some(a) = c.accept {
        request = request.header("Accept", a);
    }
    let response = app.clone().oneshot(request.body(Body::from(c.body.unwrap_or_default())).unwrap()).await.unwrap();
    let (status, headers) = (response.status(), response.headers().clone());
    let _ = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, headers)
}

fn echoed(headers: &HeaderMap) -> Vec<String> {
    headers.get_all("NGSILD-Tenant").iter().map(|v| v.to_str().unwrap().to_string()).collect()
}

fn entity(id: &str) -> String {
    json!({"id": id, "type": "https://vocab.example.invalid/Bed", "https://vocab.example.invalid/occupied":
        {"type": "Property", "value": false}})
    .to_string()
}

/// The representative calls for one Tenant header value, each with the status it must get.
fn calls<'a>(sent: Option<&'a str>, seed: u32, k: usize) -> Vec<(&'static str, StatusCode, Call<'a>)> {
    let id = format!("urn:ngsi-ld:Bed:b{seed}-{k}");
    let json = Some("application/json");
    let attr = "https%3A%2F%2Fvocab.example.invalid%2Foccupied";
    vec![
        (
            "create",
            StatusCode::CREATED,
            Call {
                method: "POST",
                uri: format!("{API}/entities"),
                tenant: sent,
                content_type: json,
                accept: None,
                body: Some(entity(&id)),
            },
        ),
        ("retrieve", StatusCode::OK, get(format!("{API}/entities/{id}"), sent)),
        ("query", StatusCode::OK, get(format!("{API}/entities?type=https%3A%2F%2Fvocab.example.invalid%2FBed"), sent)),
        (
            "update",
            StatusCode::NO_CONTENT,
            Call {
                method: "PATCH",
                uri: format!("{API}/entities/{id}/attrs/{attr}"),
                tenant: sent,
                content_type: json,
                accept: None,
                body: Some(json!({"type": "Property", "value": true}).to_string()),
            },
        ),
        ("head", StatusCode::OK, Call { method: "HEAD", ..get(format!("{API}/entities/{id}"), sent) }),
        ("types", StatusCode::OK, get(format!("{API}/types"), sent)),
        ("unknown entity", StatusCode::NOT_FOUND, get(format!("{API}/entities/urn:ngsi-ld:Bed:none{seed}"), sent)),
        ("invalid id", StatusCode::BAD_REQUEST, get(format!("{API}/entities/not-a-uri"), sent)),
        (
            "not acceptable",
            StatusCode::NOT_ACCEPTABLE,
            Call { accept: Some("text/csv"), ..get(format!("{API}/entities/{id}"), sent) },
        ),
        (
            "unsupported media type",
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Call {
                method: "POST",
                uri: format!("{API}/entities"),
                tenant: sent,
                content_type: Some("text/plain"),
                accept: None,
                body: Some(entity(&format!("{id}x"))),
            },
        ),
        (
            "method not allowed",
            StatusCode::METHOD_NOT_ALLOWED,
            Call { method: "PUT", ..get(format!("{API}/types"), sent) },
        ),
        ("not an API resource", StatusCode::NOT_FOUND, get(format!("{API}/no-such-resource"), sent)),
        ("delete", StatusCode::NO_CONTENT, Call { method: "DELETE", ..get(format!("{API}/entities/{id}"), sent) }),
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn a_named_tenant_comes_back_on_success_and_on_error() {
    for seed in [4_u32, 19] {
        let app = app();
        for (k, (sent, expected)) in tenants(seed).iter().enumerate() {
            for (what, status, call) in calls(Some(sent), seed, k) {
                let (got, headers) = send(&app, call).await;
                let case = format!("seed={seed} tenant={sent:?} {what}");
                assert_eq!(got, status, "{case}");
                assert_eq!(echoed(&headers), vec![expected.clone()], "{case}: exactly the Tenant of the request");
            }
        }
        // The named-Tenant source identity answer (501) carries it too.
        let (sent, expected) = &tenants(seed)[0];
        let (got, headers) = send(&app, get(format!("{API}/info/sourceIdentity"), Some(sent))).await;
        assert_eq!((got, echoed(&headers)), (StatusCode::NOT_IMPLEMENTED, vec![expected.clone()]));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_default_tenant_gets_no_header() {
    let app = app();
    for (label, sent) in [("absent", None), ("blank", Some("   "))] {
        for (what, status, call) in calls(sent, 7, 0) {
            let (got, headers) = send(&app, call).await;
            assert_eq!(got, status, "{label} {what}");
            assert!(echoed(&headers).is_empty(), "{label} {what}: the default Tenant omits the header");
        }
        let (got, headers) = send(&app, get(format!("{API}/info/sourceIdentity"), sent)).await;
        assert_eq!((got, echoed(&headers).is_empty()), (StatusCode::OK, true), "{label}: source identity");
    }
    // Outside the API the header is not an NGSI-LD request header.
    let (got, headers) = send(&app, get("/health".into(), Some("ward-1"))).await;
    assert_eq!((got, echoed(&headers).is_empty()), (StatusCode::OK, true));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_response_names_only_its_own_tenant() {
    let app = app();
    let json = Some("application/json");
    let id = "urn:ngsi-ld:Bed:shared";
    for t in ["east-3", "west-8"] {
        let create = Call {
            method: "POST",
            uri: format!("{API}/entities"),
            tenant: Some(t),
            content_type: json,
            accept: None,
            body: Some(entity(id)),
        };
        assert_eq!(send(&app, create).await.0, StatusCode::CREATED);
    }
    // A third Tenant sees nothing of the other two, and its answers name only itself.
    let (got, headers) = send(&app, get(format!("{API}/entities/{id}"), Some("north-5"))).await;
    assert_eq!((got, echoed(&headers)), (StatusCode::NOT_FOUND, vec!["north-5".to_string()]));
    let (got, headers) = send(&app, get(format!("{API}/entities/{id}"), Some("east-3"))).await;
    assert_eq!((got, echoed(&headers)), (StatusCode::OK, vec!["east-3".to_string()]));
    let (got, headers) = send(&app, get(format!("{API}/entities/{id}"), None)).await;
    assert_eq!((got, echoed(&headers).is_empty()), (StatusCode::NOT_FOUND, true), "the default Tenant is separate");
}

async fn captured(prefix: &str, n: usize) -> Vec<delivery_capture::Delivery> {
    let mut got = Vec::new();
    for _ in 0..200 {
        got.extend(delivery_capture::take(prefix));
        if got.len() >= n {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    got.extend(delivery_capture::take(prefix));
    got
}

/// The notification half of clause 6.3.14, for a Context Source Registration Subscription
/// (clause 5.11): a named Tenant's newlyMatching notification carries the Tenant, the default
/// Tenant's carries none. This is behaviour the broker already had; it is shown here, apart.
#[tokio::test(flavor = "multi_thread")]
async fn registration_subscription_notifications_carry_their_tenant() {
    let app = app();
    let ld = Some("application/ld+json");
    for (label, tenant) in [("named", Some("lab-14.annex")), ("default", None)] {
        let host = format!("csub-{label}.capture.invalid");
        let ctx = json!({"Bed": "https://vocab.example.invalid/Bed"});
        let registration = json!({"id": format!("urn:ngsi-ld:ContextSourceRegistration:{label}"),
            "type": "ContextSourceRegistration", "information": [{"entities": [{"type": "Bed"}]}],
            "endpoint": "http://beds.example.invalid:1026", "@context": ctx});
        let reg = Call {
            method: "POST",
            uri: format!("{API}/csourceRegistrations"),
            tenant,
            content_type: ld,
            accept: None,
            body: Some(registration.to_string()),
        };
        assert_eq!(send(&app, reg).await.0, StatusCode::CREATED, "{label}");

        let subscription = json!({"id": format!("urn:ngsi-ld:Subscription:{label}"), "type": "Subscription",
            "entities": [{"type": "Bed"}],
            "notification": {"endpoint": {"uri": format!("http://{host}/notify"), "accept": "application/json"}},
            "@context": ctx});
        let sub = Call {
            method: "POST",
            uri: format!("{API}/csourceSubscriptions"),
            tenant,
            content_type: ld,
            accept: None,
            body: Some(subscription.to_string()),
        };
        assert_eq!(send(&app, sub).await.0, StatusCode::CREATED, "{label}");
        let got = captured(&format!("http://{host}"), 1).await;
        assert_eq!(got.len(), 1, "{label}: {got:?}");
        let header =
            got[0].headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("NGSILD-Tenant")).map(|(_, v)| v.clone());
        assert_eq!(header.as_deref(), tenant, "{label}");
        let body: &Value = &got[0].body;
        assert_eq!(body["triggerReason"], json!("newlyMatching"), "{label}: {body}");
    }
}

/// Two inputs chosen after the change was written, run against it unchanged: a Tenant with inner
/// spaces on the batch upsert path, and a 200-character Tenant on the temporal API (which the
/// memory store does not implement, so an error answer).
#[tokio::test(flavor = "multi_thread")]
async fn tenants_chosen_after_the_change_come_back_unchanged() {
    let app = app();
    let spaced = "east wing 2";
    let batch = format!("[{}]", entity("urn:ngsi-ld:Bed:batch1"));
    let upsert = Call {
        method: "POST",
        uri: format!("{API}/entityOperations/upsert"),
        tenant: Some(spaced),
        content_type: Some("application/json"),
        accept: None,
        body: Some(batch),
    };
    let (status, headers) = send(&app, upsert).await;
    assert!(status.is_success(), "{status}");
    assert_eq!(echoed(&headers), vec![spaced.to_string()]);

    let long: String = (0..200).map(|i| ["a", "Z", "7", "-", "_", "."][i % 6]).collect();
    let (status, headers) = send(&app, get(format!("{API}/temporal/entities/urn:ngsi-ld:Bed:t1"), Some(&long))).await;
    assert!(status.is_client_error(), "{status}");
    assert_eq!(echoed(&headers), vec![long]);
}
