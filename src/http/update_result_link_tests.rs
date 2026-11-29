//! The @context of a 207 UpdateResult (ETSI GS CIM 009 V1.9.1 clauses 5.2.18, 5.2.19, 6.3.6).
//! Antares Core writes the attribute names of `updated` and `notUpdated[].attributeName` as full
//! IRIs (a reading: clause 5.2.18 says only "represented by their name", and no clause fixes the
//! output form; `src/http/update_result_iri_tests.rs` covers the names). Clause 6.3.6: "If the
//! target response's MIME type is "application/json" such response shall include a Link to the
//! associated JSON-LD @context"; only responses without a body and error responses go without.
//! So a 207 still carries the Link to the request's context. Generated names, a Link header
//! context held by the loader and an inline body context; nothing is fetched.

use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::memory::MemoryStore;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use serde_json::{Map, Value, json};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const CONTEXT_URL: &str = "https://contexts.example.invalid/greenhouse.jsonld";

fn vocab(seed: u32) -> String {
    format!("https://vocab.example.invalid/greenhouse{seed}#")
}

/// Generated attribute terms, all mapped in the context, and one IRI that has no term.
fn terms(seed: u32) -> (Vec<String>, String) {
    let stems = ["soilMoisture", "lightLevel", "ventOpen", "co2", "irrigatedBy", "canopyTemp"];
    let names = (0..3).map(|i| format!("{}{seed}", stems[(seed as usize + 2 * i) % stems.len()])).collect();
    (names, format!("{}unmapped{seed}", vocab(seed)))
}

fn context(seed: u32, names: &[String]) -> Value {
    let mut c = Map::new();
    c.insert("Bed".into(), json!(format!("{}Bed", vocab(seed))));
    for n in names {
        c.insert(n.clone(), json!(format!("{}{n}", vocab(seed))));
    }
    Value::Object(c)
}

fn app(seed: u32, names: &[String]) -> crate::http::App {
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    ld.loader().insert(CONTEXT_URL, json!({"@context": context(seed, names)}));
    crate::http::app(AppState::new(
        ld,
        Arc::new(MemoryStore::in_memory()),
        "http://localhost".into(),
        Limits::default(),
        false,
    ))
}

/// How the request carries its @context.
#[derive(Clone, Copy, Debug)]
enum Carried {
    LinkHeader,
    InlineBody,
}

async fn send(
    app: &crate::http::App,
    method: &str,
    uri: &str,
    body: Option<Value>,
    carried: Carried,
) -> (StatusCode, HeaderMap, Value) {
    let mut request = Request::builder().method(method).uri(uri);
    if body.is_some() {
        request = match carried {
            Carried::LinkHeader => request.header("Content-Type", "application/json").header(
                "Link",
                format!("<{CONTEXT_URL}>; rel=\"http://www.w3.org/ns/json-ld#context\"; type=\"application/ld+json\""),
            ),
            Carried::InlineBody => request.header("Content-Type", "application/ld+json"),
        };
    }
    let body = body.map(|b| b.to_string()).unwrap_or_default();
    let response = app.clone().oneshot(request.body(Body::from(body)).unwrap()).await.unwrap();
    let (status, headers) = (response.status(), response.headers().clone());
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, headers, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn with_context(mut body: Value, carried: Carried, ctx: &Value) -> Value {
    if let Carried::InlineBody = carried {
        body["@context"] = ctx.clone();
    }
    body
}

fn property(v: u32) -> Value {
    json!({"type": "Property", "value": v})
}

/// The context URL of the response's Link header, if it has one.
fn linked(headers: &HeaderMap) -> Option<String> {
    let link = headers.get(header::LINK)?.to_str().ok()?;
    assert!(link.contains("rel=\"http://www.w3.org/ns/json-ld#context\""), "{link}");
    assert!(link.contains("type=\"application/ld+json\""), "{link}");
    Some(link.split('<').nth(1)?.split('>').next()?.to_string())
}

/// The terms of the linked context: from the loader for the request URL, or as Antares Core serves
/// an implicitly created context at /jsonldContexts/{id}.
async fn linked_terms(app: &crate::http::App, url: &str, seed: u32, names: &[String]) -> Map<String, Value> {
    if url == CONTEXT_URL {
        return context(seed, names).as_object().unwrap().clone();
    }
    let path = url.strip_prefix("http://localhost").expect("a context served by this broker");
    let (status, _, served) = send(app, "GET", path, None, Carried::LinkHeader).await;
    assert_eq!(status, StatusCode::OK, "{path}: {served}");
    let mut terms = Map::new();
    let mut add = |v: &Value| {
        if let Some(o) = v.as_object() {
            terms.extend(o.clone());
        }
    };
    match &served["@context"] {
        Value::Array(items) => items.iter().for_each(&mut add),
        other => add(other),
    }
    terms
}

fn expand(name: &str, terms: &Map<String, Value>) -> String {
    terms.get(name).and_then(Value::as_str).map_or_else(|| name.to_string(), str::to_string)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_207_update_result_links_the_context_that_expands_its_names() {
    for seed in [3_u32, 8, 13] {
        for carried in [Carried::LinkHeader, Carried::InlineBody] {
            let (names, unmapped) = terms(seed);
            let ctx = context(seed, &names);
            let app = app(seed, &names);
            let id = format!("urn:ngsi-ld:Bed:b{seed}");
            let mut entity = json!({"id": id, "type": "Bed"});
            entity[&names[0]] = property(seed);
            entity[&unmapped] = property(seed + 1);
            let (status, headers, _) =
                send(&app, "POST", "/ngsi-ld/v1/entities", Some(with_context(entity, carried, &ctx)), carried).await;
            assert_eq!(status, StatusCode::CREATED);
            assert!(headers.get(header::LINK).is_none(), "201 without a body has no Link");

            // Append with noOverwrite: names[0] and the unmapped IRI exist, names[1] is new.
            let mut fragment = json!({});
            fragment[&names[0]] = property(100);
            fragment[&unmapped] = property(101);
            fragment[&names[1]] = property(102);
            let uri = format!("/ngsi-ld/v1/entities/{id}/attrs?options=noOverwrite");
            let (status, headers, result) =
                send(&app, "POST", &uri, Some(with_context(fragment, carried, &ctx)), carried).await;
            assert_eq!(status, StatusCode::MULTI_STATUS, "seed={seed} {carried:?}: {result}");
            assert_eq!(
                result["updated"],
                json!([format!("{}{}", vocab(seed), names[1])]),
                "seed={seed} {carried:?}: the full IRI, not the request's term"
            );
            let mut failed: Vec<String> = result["notUpdated"]
                .as_array()
                .unwrap()
                .iter()
                .map(|n| n["attributeName"].as_str().unwrap().into())
                .collect();
            failed.sort();
            let mut expected = vec![format!("{}{}", vocab(seed), names[0]), unmapped.clone()];
            expected.sort();
            assert_eq!(failed, expected, "seed={seed} {carried:?}: full IRIs, with or without a term");

            let url = linked(&headers).unwrap_or_else(|| panic!("seed={seed} {carried:?}: a 207 body without a Link"));
            if let Carried::LinkHeader = carried {
                assert_eq!(url, CONTEXT_URL, "the request's own context");
            }
            // The linked context is the request's own: it maps the request's terms.
            let terms = linked_terms(&app, &url, seed, &names).await;
            assert_eq!(expand(&names[1], &terms), format!("{}{}", vocab(seed), names[1]));

            // Control: Update Attributes appends a name the Entity lacks (clause 5.6.2.4), so it is
            // complete: 204, no body, no Link.
            let mut fragment = json!({});
            fragment[&names[2]] = property(7);
            let uri = format!("/ngsi-ld/v1/entities/{id}/attrs");
            let (status, headers, _) =
                send(&app, "PATCH", &uri, Some(with_context(fragment, carried, &ctx)), carried).await;
            assert_eq!(status, StatusCode::NO_CONTENT, "seed={seed} {carried:?}");
            assert!(headers.get(header::LINK).is_none(), "204 has no Link");
            let (_, _, stored) = send(&app, "GET", &format!("/ngsi-ld/v1/entities/{id}"), None, carried).await;
            assert!(stored.get(format!("{}{}", vocab(seed), names[2])).is_some(), "appended: {stored}");

            // Controls: an update of an existing name is 204 without a Link; an error has none either.
            let mut fragment = json!({});
            fragment[&names[0]] = property(8);
            let (status, headers, _) =
                send(&app, "PATCH", &uri, Some(with_context(fragment, carried, &ctx)), carried).await;
            assert_eq!(status, StatusCode::NO_CONTENT);
            assert!(headers.get(header::LINK).is_none(), "204 has no Link");
            let missing = "/ngsi-ld/v1/entities/urn:ngsi-ld:Bed:absent/attrs";
            let (status, headers, _) =
                send(&app, "PATCH", missing, Some(with_context(json!({}), carried, &ctx)), carried).await;
            assert!(status.is_client_error(), "{status}");
            assert!(headers.get(header::LINK).is_none(), "an error response has no Link");
        }
    }
}
