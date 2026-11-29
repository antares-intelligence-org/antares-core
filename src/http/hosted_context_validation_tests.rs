//! Add @context refuses an invalid @context (ETSI GS CIM 009 V1.9.1 clause 5.13.2.4: "The
//! behaviour described in clause 5.5.4 about JSON and JSON-LD validation shall be applied in case of
//! invalid @context"; 5.5.4: BadRequestData). Invalid means an error of the JSON-LD 1.1 context
//! processing algorithm, which the broker already applies to every context it uses. A refused
//! request stores nothing. Documents a context names are taken only from what the broker holds:
//! one it does not hold is not fetched, and that context is checked at first use, as before.
//! In-process router, remote contexts off, no socket.

use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::EntityStore;
use crate::store::memory::MemoryStore;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;

const API: &str = "/ngsi-ld/v1";
const BASE: &str = "http://broker.example.invalid";
const V: &str = "https://example.org/clinic#";
/// Never fetched: remote contexts are off and the check does not fetch.
const UNHELD: &str = "http://contexts.example.invalid/clinic.jsonld";

fn setup() -> (crate::http::App, Ld, Arc<MemoryStore>) {
    let ld = Ld::new(false, std::time::Duration::from_secs(1), 2).unwrap();
    let store = Arc::new(MemoryStore::in_memory());
    let state = AppState::new(ld.clone(), store.clone(), BASE.into(), Limits::default(), false);
    (crate::http::app(state), ld, store)
}

struct Reply {
    status: StatusCode,
    body: Value,
    location: Option<String>,
    content_type: Option<String>,
}

async fn send(
    app: &crate::http::App,
    method: &str,
    uri: &str,
    ctype: Option<&str>,
    link: Option<&str>,
    body: Option<Value>,
) -> Reply {
    let mut request = Request::builder().method(method).uri(uri);
    if let Some(ctype) = ctype {
        request = request.header("Content-Type", ctype);
    }
    if let Some(link) = link {
        request = request.header(
            "Link",
            format!(r#"<{link}>; rel="http://www.w3.org/ns/json-ld#context"; type="application/ld+json""#),
        );
    }
    let body = body.map(|b| b.to_string()).unwrap_or_default();
    let response = app.clone().oneshot(request.body(Body::from(body)).unwrap()).await.unwrap();
    let header = |name: &str| response.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_string);
    let (location, content_type) = (header("Location"), header("Content-Type"));
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    Reply { status, body: serde_json::from_slice(&bytes).unwrap_or(Value::Null), location, content_type }
}

async fn add(app: &crate::http::App, context: Value) -> Reply {
    send(
        app,
        "POST",
        &format!("{API}/jsonldContexts"),
        Some("application/ld+json"),
        None,
        Some(json!({"@context": context})),
    )
    .await
}

/// Everything a refused request could have changed: the stored records and the listed contexts.
fn state_of(ld: &Ld, store: &MemoryStore) -> (usize, Vec<(String, &'static str)>) {
    let listed = ld.loader().stored_all().into_iter().map(|(id, s)| (id, s.kind.name())).collect();
    (store.context_list().unwrap().len(), listed)
}

fn invalid_contexts() -> Vec<(&'static str, Value)> {
    vec![
        ("@id is a number", json!({"bed": {"@id": 12}})),
        ("term definition is an array", json!({"bed": [format!("{V}bed")]})),
        ("@type given a string", json!({"@type": format!("{V}kind")})),
        ("@vocab is a boolean", json!({"@vocab": false})),
        ("unknown container", json!({"cots": {"@id": format!("{V}cots"), "@container": "@bucket"}})),
        ("cyclic IRI mapping", json!({"p": "q:a", "q": "p:b"})),
        ("invalid scoped context", json!({"Ward": {"@id": format!("{V}Ward"), "@context": {"cot": {"@id": true}}}})),
        ("second object invalid", json!([{"bed": format!("{V}bed")}, {"cot": 3}])),
        ("after the core context", json!([crate::ld::CORE_CONTEXT_URL, {"bed": {"@id": 1}}])),
        ("@protected is a number", json!({"@protected": 1, "bed": format!("{V}bed")})),
        ("invalid object before an unheld document", json!([{"bed": {"@id": 3}}, UNHELD])),
        // A syntax error does not depend on any document, so it is found even after one not held.
        ("syntax error after an unheld document", json!([UNHELD, {"bed": {"@id": 3}}])),
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn an_invalid_context_is_refused_and_nothing_is_stored() {
    let (app, ld, store) = setup();
    let first = add(&app, json!({"bed": format!("{V}bed")})).await;
    assert_eq!(first.status, StatusCode::CREATED);
    let before = state_of(&ld, &store);
    for (why, context) in invalid_contexts() {
        let reply = add(&app, context).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{why}: {}", reply.body);
        assert_eq!(reply.body["type"], json!("https://uri.etsi.org/ngsi-ld/errors/BadRequestData"), "{why}");
        assert!(
            reply.body["detail"].as_str().is_some_and(|d| d.starts_with("invalid @context")),
            "{why}: {}",
            reply.body
        );
        assert_eq!(reply.content_type.as_deref(), Some("application/json"), "{why}");
        assert_eq!(reply.location, None, "{why}");
        assert_eq!(state_of(&ld, &store), before, "{why}: a refused request stored nothing");
    }
    // The same contexts used inline are refused too: Add applies the processing every use applies.
    // (A refused inline use lists no ImplicitlyCreated entry; see implicit_context_state_tests.
    // It is still checked after the Add requests above.)
    for (why, context) in invalid_contexts() {
        let entity = json!({"id": "urn:ngsi-ld:Ward:h0", "type": "Ward", "@context": context});
        let inline =
            send(&app, "POST", &format!("{API}/entities"), Some("application/ld+json"), None, Some(entity)).await;
        assert_eq!(inline.status, StatusCode::BAD_REQUEST, "{why} inline: {}", inline.body);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn legal_contexts_are_still_stored_and_served() {
    let (app, ld, store) = setup();
    let legal = [
        json!({"bed": format!("{V}bed")}),
        json!({"@version": 1.1, "@protected": true, "cl": V, "cot": "cl:cot"}),
        json!({"retired": null, "bed": {"@id": null}}),
        json!({"Ward": {"@id": format!("{V}Ward"), "@context": {"cot": format!("{V}cot")}}, "beds": {"@id": format!("{V}beds"), "@container": "@list"}}),
        json!([{"bed": format!("{V}bed")}, crate::ld::CORE_CONTEXT_URL]),
        json!({"@vocab": V, "@language": "en"}),
    ];
    for context in legal {
        let (records, listed) = state_of(&ld, &store);
        let reply = add(&app, context.clone()).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{context}: {}", reply.body);
        let location = reply.location.unwrap();
        let served = send(&app, "GET", &location, None, None, None).await;
        assert_eq!(served.body, json!({"@context": context}));
        let (records_after, listed_after) = state_of(&ld, &store);
        assert_eq!(records_after, records + 1);
        assert_eq!(listed_after.len(), listed.len() + 1, "only the Hosted entry is new: no Cached or implicit entry");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_context_naming_a_hosted_context_is_checked_against_it() {
    let (app, ld, _) = setup();
    let first = add(&app, json!({"bed": format!("{V}bed"), "Ward": format!("{V}Ward")})).await.location.unwrap();
    let url = format!("{BASE}{first}");
    let second = add(&app, json!([url, {"cot": format!("{V}cot")}])).await;
    assert_eq!(second.status, StatusCode::CREATED, "{}", second.body);
    // The same reference followed by an invalid object is refused.
    let refused = add(&app, json!([url, {"cot": {"@id": false}}])).await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    // The stored context works through Link, as before.
    let link = format!("{BASE}{}", second.location.unwrap());
    let entity = json!({"id": "urn:ngsi-ld:Ward:h1", "type": "Ward", "bed": {"type": "Property", "value": 4}, "cot": {"type": "Property", "value": 1}});
    let created =
        send(&app, "POST", &format!("{API}/entities"), Some("application/json"), Some(&link), Some(entity)).await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let expanded = send(&app, "GET", &format!("{API}/entities/urn:ngsi-ld:Ward:h1"), None, None, None).await.body;
    assert_eq!(expanded["type"], json!(format!("{V}Ward")));
    assert_eq!(expanded[format!("{V}cot")]["value"], json!(1));
    let compacted =
        send(&app, "GET", &format!("{API}/entities/urn:ngsi-ld:Ward:h1"), None, Some(&link), None).await.body;
    assert_eq!((compacted["type"].clone(), compacted["bed"]["value"].clone()), (json!("Ward"), json!(4)));
    assert!(ld.loader().stored_all().iter().all(|(id, _)| id != UNHELD));
}

/// The limit of the check, kept on purpose: a document the broker does not hold is not fetched at
/// Add time, so an error that can only be found by processing past it (here a cyclic IRI mapping)
/// is found at first use, as it was before this check existed.
#[tokio::test(flavor = "multi_thread")]
async fn an_unheld_document_defers_the_check_to_first_use_without_fetching() {
    let (app, ld, store) = setup();
    for context in [json!(UNHELD), json!([UNHELD, {"p": "q:a", "q": "p:b"}])] {
        let reply = add(&app, context.clone()).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{context}: {}", reply.body);
        let link = format!("{BASE}{}", reply.location.unwrap());
        let entity = json!({"id": "urn:ngsi-ld:Ward:h2", "type": "Ward"});
        let used =
            send(&app, "POST", &format!("{API}/entities"), Some("application/json"), Some(&link), Some(entity)).await;
        assert_eq!(used.status, StatusCode::GATEWAY_TIMEOUT, "first use still fails as before: {}", used.body);
    }
    let kinds: Vec<&str> = ld.loader().stored_all().iter().map(|(_, s)| s.kind.name()).collect();
    assert!(!ld.loader().stored_all().iter().any(|(id, _)| id == UNHELD), "nothing was fetched or cached: {kinds:?}");
    assert_eq!(store.context_list().unwrap().len(), 2);
}
