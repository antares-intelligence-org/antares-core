//! Retrieve Context Source Identity Information (ETSI GS CIM 009 V1.9.1 clauses 5.15.1, 6.33,
//! data type 5.2.40) at the HTTP interface. Clause 5.15.1.4: "Return a JSON-LD object representing
//! the identity of the Context Source itself as mandated by clause 5.2.40"; Table 6.33.3.1-1 allows
//! 200 with that body or 501. The alias is checked against the broker's own loop detection
//! (clause 6.3.18: the Via pseudonym is "its own unique Context Source hostAlias (see clause
//! 5.2.40)"). A named Tenant gets 501 (clause 5.2.40 wants an alias identifying the Tenant, which
//! this broker does not have). Generated base URLs and tenant names; memory store; no socket.

use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::memory::MemoryStore;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tower::ServiceExt;

const PATH: &str = "/ngsi-ld/v1/info/sourceIdentity";
const CORE: &str = "https://uri.etsi.org/ngsi-ld/v1/ngsi-ld-core-context-v1.9.jsonld";
const USER_CONTEXT: &str = "https://contexts.example.invalid/identity-probe.jsonld";

/// (base URL, the alias it must yield: the authority, written out by hand, not derived here).
fn fixtures(seed: u32) -> [(String, String); 2] {
    let port = 4000 + seed * 7;
    [
        (format!("http://broker{seed}.example.invalid:{port}"), format!("broker{seed}.example.invalid:{port}")),
        (format!("https://gw-{seed}.example.invalid/ngsi"), format!("gw-{seed}.example.invalid")),
    ]
}

fn app(base_url: &str, up_for: Duration) -> crate::http::App {
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    ld.loader().insert(USER_CONTEXT, json!({"@context": {"probe": "https://vocab.example.invalid/probe"}}));
    let mut state =
        AppState::new(ld, Arc::new(MemoryStore::in_memory()), base_url.to_string(), Limits::default(), false);
    state.started = Instant::now().checked_sub(up_for).expect("a start in the past");
    crate::http::app(state)
}

async fn call(
    app: &crate::http::App,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut request = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        request = request.header(*k, *v);
    }
    let response = app.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
    let (status, headers) = (response.status(), response.headers().clone());
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, headers, bytes.to_vec())
}

fn json_of(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).unwrap_or(Value::Null)
}

fn header_text(headers: &HeaderMap, name: header::HeaderName) -> Option<&str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

fn duration_text(secs: u64) -> String {
    format!("PT{}H{}M{}S", secs / 3600, secs % 3600 / 60, secs % 60)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_default_tenant_gets_the_identity_the_broker_publishes() {
    for seed in [3_u32, 8, 21] {
        let up_for = Duration::from_secs([0, 3725, 90061][seed as usize % 3]);
        for (base, alias) in fixtures(seed) {
            let app = app(&base, up_for);
            let before = chrono::Utc::now();
            let (status, headers, bytes) = call(&app, "GET", PATH, &[]).await;
            let after = chrono::Utc::now();
            let body = json_of(&bytes);
            let what = format!("seed={seed} base={base}");
            assert_eq!(status, StatusCode::OK, "{what}: {body}");
            assert_eq!(header_text(&headers, header::CONTENT_TYPE), Some("application/json"), "{what}");
            let link = header_text(&headers, header::LINK).unwrap_or_default();
            assert!(link.starts_with(&format!("<{CORE}>")), "{what}: the core context is linked: {link}");
            let mut members: Vec<&str> = body.as_object().unwrap().keys().map(String::as_str).collect();
            members.sort_unstable();
            assert_eq!(
                members,
                vec!["contextSourceAlias", "contextSourceTimeAt", "contextSourceUptime", "id", "type"],
                "{what}: the mandatory members of Table 5.2.40-1 and nothing else"
            );
            assert_eq!(body["id"], json!(base), "{what}");
            assert_eq!(body["type"], json!("ContextSourceIdentity"), "{what}");
            assert_eq!(body["contextSourceAlias"], json!(alias), "{what}");
            let up = up_for.as_secs();
            let uptime = body["contextSourceUptime"].as_str().unwrap();
            assert!([duration_text(up), duration_text(up + 1)].contains(&uptime.to_string()), "{what}: {uptime}");
            let at = chrono::DateTime::parse_from_rfc3339(body["contextSourceTimeAt"].as_str().unwrap()).unwrap();
            assert!(before <= at && at <= after, "{what}: the time of the answer");

            // The alias is the one the broker treats as itself in a Via header (clause 6.3.18).
            let entity = "/ngsi-ld/v1/entities/urn:ngsi-ld:Probe:absent";
            let via_self = format!("1.1 {alias}");
            let (looped, _, _) = call(&app, "GET", entity, &[("Via", &via_self)]).await;
            assert_eq!(looped, StatusCode::LOOP_DETECTED, "{what}: Via naming the alias loops back");
            let (other, _, _) = call(&app, "GET", entity, &[("Via", "1.1 elsewhere.example.invalid")]).await;
            assert_eq!(other, StatusCode::NOT_FOUND, "{what}: another pseudonym does not");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn media_types_and_head_follow_the_get() {
    for seed in [5_u32, 13] {
        for (base, alias) in fixtures(seed) {
            let app = app(&base, Duration::from_secs(seed as u64));
            let what = format!("seed={seed} base={base}");

            let (status, headers, bytes) = call(&app, "GET", PATH, &[("Accept", "application/ld+json")]).await;
            let body = json_of(&bytes);
            assert_eq!(status, StatusCode::OK, "{what}");
            assert_eq!(header_text(&headers, header::CONTENT_TYPE), Some("application/ld+json"), "{what}");
            assert!(headers.get(header::LINK).is_none(), "{what}: the @context is in the body instead");
            assert!(body.get("@context").is_some(), "{what}: {body}");
            assert_eq!(body["contextSourceAlias"], json!(alias), "{what}");

            let weighted = "application/json;q=0.4, application/ld+json;q=0.8";
            let (_, headers, _) = call(&app, "GET", PATH, &[("Accept", weighted)]).await;
            assert_eq!(header_text(&headers, header::CONTENT_TYPE), Some("application/ld+json"), "{what}: q-values");

            // A user context in the request is the one linked back; the core terms stay as they are.
            let user_link =
                format!("<{USER_CONTEXT}>; rel=\"http://www.w3.org/ns/json-ld#context\"; type=\"application/ld+json\"");
            let (status, headers, bytes) = call(&app, "GET", PATH, &[("Link", &user_link)]).await;
            assert_eq!(status, StatusCode::OK, "{what}");
            let link = header_text(&headers, header::LINK).unwrap_or_default();
            assert!(link.starts_with(&format!("<{USER_CONTEXT}>")), "{what}: {link}");
            assert_eq!(json_of(&bytes)["type"], json!("ContextSourceIdentity"), "{what}");

            let (status, _, bytes) = call(&app, "GET", PATH, &[("Accept", "text/csv")]).await;
            assert_eq!(status, StatusCode::NOT_ACCEPTABLE, "{what}");
            // Clause 6.3.4: a 406 lists the representations on offer.
            assert_eq!(json_of(&bytes), json!(["application/json", "application/ld+json"]), "{what}");

            // HEAD is the GET without content (IETF RFC 9110, clause 9.3.2): same status, no body.
            let (status, headers, bytes) = call(&app, "HEAD", PATH, &[]).await;
            assert_eq!(status, StatusCode::OK, "{what}");
            assert!(bytes.is_empty(), "{what}: no body");
            assert_eq!(header_text(&headers, header::CONTENT_TYPE), Some("application/json"), "{what}");
            let (status, _, bytes) = call(&app, "HEAD", PATH, &[("Accept", "text/csv")]).await;
            assert_eq!((status, bytes.is_empty()), (StatusCode::NOT_ACCEPTABLE, true), "{what}: an error, no body");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_named_tenant_gets_501_and_nothing_else_changes() {
    for seed in [2_u32, 17] {
        let (base, _) = fixtures(seed)[seed as usize % 2].clone();
        let app = app(&base, Duration::from_secs(60));
        let what = format!("seed={seed}");
        let known = format!("ward-{seed}");
        let entity = json!({"id": format!("urn:ngsi-ld:Probe:p{seed}"), "type": "https://vocab.example.invalid/Probe"});
        let request = Request::builder()
            .method("POST")
            .uri("/ngsi-ld/v1/entities")
            .header("Content-Type", "application/json")
            .header("NGSILD-Tenant", &known)
            .body(Body::from(entity.to_string()))
            .unwrap();
        assert_eq!(app.clone().oneshot(request).await.unwrap().status(), StatusCode::CREATED, "{what}");

        // A Tenant that holds data, one that has never been used, and the same with a media type.
        for tenant in [known.as_str(), &format!("unused-{seed}")] {
            for accept in ["application/json", "application/ld+json"] {
                let (status, headers, bytes) =
                    call(&app, "GET", PATH, &[("NGSILD-Tenant", tenant), ("Accept", accept)]).await;
                let problem = json_of(&bytes);
                assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{what} tenant={tenant}: {problem}");
                assert_eq!(problem["type"], json!("about:blank"), "{what}: NotImplemented has no type URI");
                assert_eq!(problem["status"], json!(501), "{what}");
                assert!(problem["detail"].as_str().unwrap().contains(tenant), "{what}: {problem}");
                assert!(headers.get(header::LINK).is_none(), "{what}: an error carries no Link");
            }
        }
        // A blank header names no Tenant: the default one.
        let (status, _, bytes) = call(&app, "GET", PATH, &[("NGSILD-Tenant", "  ")]).await;
        assert_eq!(status, StatusCode::OK, "{what}: {}", json_of(&bytes));
        // The Tenant's data is untouched.
        let (status, _, _) =
            call(&app, "GET", &format!("/ngsi-ld/v1/entities/urn:ngsi-ld:Probe:p{seed}"), &[("NGSILD-Tenant", &known)])
                .await;
        assert_eq!(status, StatusCode::OK, "{what}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn only_get_and_head_are_bound_and_other_info_paths_are_unchanged() {
    let (base, _) = fixtures(11)[0].clone();
    let app = app(&base, Duration::ZERO);
    for method in ["POST", "PUT", "PATCH", "DELETE"] {
        let (status, _, _) = call(&app, method, PATH, &[]).await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{method}: no operation binds it (Table 6.33.3.1-1)");
    }
    let (status, _, bytes) = call(&app, "GET", "/ngsi-ld/v1/info/conformance", &[]).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{}", json_of(&bytes));
}

/// Two base URLs chosen after the change was written, run against it unchanged: an IPv6 literal
/// authority, and an upper-case host with a port and a trailing slash.
#[tokio::test(flavor = "multi_thread")]
async fn base_urls_chosen_after_the_change_keep_id_alias_and_via_consistent() {
    let cases = [
        ("http://[fd00::7]:1026", "[fd00::7]:1026"),
        ("https://Edge.Example.INVALID:8443/", "Edge.Example.INVALID:8443"),
    ];
    for (base, alias) in cases {
        let app = app(base, Duration::from_secs(1));
        let (status, _, bytes) = call(&app, "GET", PATH, &[("Accept", "application/ld+json")]).await;
        let body = json_of(&bytes);
        assert_eq!(status, StatusCode::OK, "{base}: {body}");
        assert_eq!((body["id"].as_str(), body["contextSourceAlias"].as_str()), (Some(base), Some(alias)), "{base}");
        let via_self = format!("1.1 {alias}");
        let (looped, _, _) = call(&app, "GET", "/ngsi-ld/v1/entities/urn:ngsi-ld:Probe:x", &[("Via", &via_self)]).await;
        assert_eq!(looped, StatusCode::LOOP_DETECTED, "{base}");
    }
}
