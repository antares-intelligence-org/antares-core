//! Attribute names in a 207 UpdateResult are full IRIs (ETSI GS CIM 009 V1.9.1 clauses 5.2.18,
//! 5.2.19). The clauses say only "represented by their name" and no clause fixes the output form;
//! Antares Core writes the IRI because it is the form ordinary JSON-LD expansion preserves in both
//! lists: the core context types `attributeName` as `@vocab` but leaves `updated` untyped, so a
//! term there expands to a plain string. Holdouts preregistered before the change: every name,
//! vocabulary, context URL, entity id and datasetId is generated from a seed, and the expected
//! IRIs are computed from the generated contexts, not read from the broker. In-process, memory
//! store, no socket; contexts are held by the loader, nothing is fetched.

use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::memory::MemoryStore;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const SEEDS: [usize; 3] = [5, 11, 23];
const CORE_VOCAB: &str = "https://uri.etsi.org/ngsi-ld/default-context/";
const NGSI: &str = "https://uri.etsi.org/ngsi-ld/";

fn vocab(seed: usize, which: &str) -> String {
    format!("https://terms.example.invalid/{which}{seed}/")
}

fn context_url(seed: usize, which: &str) -> String {
    format!("https://contexts.example.invalid/water{seed}-{which}.jsonld")
}

/// Four distinct generated attribute terms (3 is coprime with the 7 stems).
fn names(seed: usize) -> Vec<String> {
    let stems = ["flowRate", "valveState", "pressure", "tankLevel", "feedsInto", "alarm", "pumpSpeed"];
    (0..4).map(|i| format!("{}{seed}", stems[(seed + 3 * i) % stems.len()])).collect()
}

/// Context "a" maps the type and names 0 to 2; name 3 has no term. Context "b" maps names 0 and 1
/// to another vocabulary: the same terms, other IRIs.
fn context(seed: usize, which: &str) -> Value {
    let n = names(seed);
    let mapped = if which == "a" { &n[..3] } else { &n[..2] };
    let mut c = Map::new();
    c.insert("Station".into(), json!(format!("{}Station", vocab(seed, which))));
    for t in mapped {
        c.insert(t.clone(), json!(format!("{}{t}", vocab(seed, which))));
    }
    Value::Object(c)
}

fn iri(seed: usize, which: &str, term: &str) -> String {
    format!("{}{term}", vocab(seed, which))
}

fn ld_with_contexts(seed: usize) -> Ld {
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    for which in ["a", "b"] {
        ld.loader().insert(&context_url(seed, which), json!({"@context": context(seed, which)}));
    }
    ld
}

fn app(seed: usize) -> crate::http::App {
    let state = AppState::new(
        ld_with_contexts(seed),
        Arc::new(MemoryStore::in_memory()),
        "http://localhost".into(),
        Limits::default(),
        false,
    );
    crate::http::app(state)
}

#[derive(Clone, Copy, Debug)]
enum Carried {
    /// application/json with the context URL in a Link header.
    LinkHeader,
    /// application/ld+json with the context URL as the body's @context.
    InlineBody,
    /// application/ld+json with the context object itself as the body's @context.
    InlineObject,
}

const CARRIAGES: [Carried; 3] = [Carried::LinkHeader, Carried::InlineBody, Carried::InlineObject];

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Value,
}

async fn send(
    app: &crate::http::App,
    method: &str,
    uri: &str,
    body: Option<Value>,
    ctx: Option<(Carried, usize, &str)>,
) -> Reply {
    let mut request = Request::builder().method(method).uri(uri);
    let mut body = body;
    match (ctx, body.as_mut()) {
        (Some((Carried::LinkHeader, seed, which)), Some(_)) => {
            let url = context_url(seed, which);
            request = request.header("Content-Type", "application/json").header(
                "Link",
                format!("<{url}>; rel=\"http://www.w3.org/ns/json-ld#context\"; type=\"application/ld+json\""),
            );
        }
        (Some((Carried::InlineBody, seed, which)), Some(b)) => {
            b["@context"] = json!(context_url(seed, which));
            request = request.header("Content-Type", "application/ld+json");
        }
        (Some((Carried::InlineObject, seed, which)), Some(b)) => {
            b["@context"] = context(seed, which);
            request = request.header("Content-Type", "application/ld+json");
        }
        (_, Some(_)) => request = request.header("Content-Type", "application/json"),
        (_, None) => {}
    }
    let text = body.map(|b| b.to_string()).unwrap_or_default();
    let response = app.clone().oneshot(request.body(Body::from(text)).unwrap()).await.unwrap();
    let (status, headers) = (response.status(), response.headers().clone());
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    Reply { status, headers, body: serde_json::from_slice(&bytes).unwrap_or(Value::Null) }
}

fn property(v: usize) -> Value {
    json!({"type": "Property", "value": v})
}

fn updated(body: &Value) -> Vec<String> {
    body["updated"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect()
}

fn not_updated(body: &Value) -> BTreeSet<String> {
    let list = body["notUpdated"].as_array().unwrap();
    for n in list {
        assert!(!n["reason"].as_str().unwrap().is_empty(), "a reason is given: {n}");
    }
    list.iter().map(|n| n["attributeName"].as_str().unwrap().to_string()).collect()
}

fn set(items: &[String]) -> BTreeSet<String> {
    items.iter().cloned().collect()
}

/// The context URL a response's Link header names.
fn linked(headers: &HeaderMap) -> Option<String> {
    let link = headers.get(header::LINK)?.to_str().ok()?;
    Some(link.split('<').nth(1)?.split('>').next()?.to_string())
}

/// JSON-LD expansion of a 207 body with the context its Link names, by the broker's own JSON-LD
/// processor (`Ld::expand_object`, the `jsonld` crate), on a separate instance that holds only
/// the generated contexts and, for a context the broker served, the bytes it serves.
async fn expanded_names(
    app: &crate::http::App,
    seed: usize,
    url: &str,
    body: &Value,
) -> (Vec<String>, BTreeSet<String>) {
    let ld = ld_with_contexts(seed);
    if let Some(path) = url.strip_prefix("http://localhost") {
        let served = send(app, "GET", path, None, None).await;
        assert_eq!(served.status, StatusCode::OK, "{path}");
        ld.loader().insert(url, served.body);
    }
    let ctx = ld.context(Some(&json!(url))).unwrap();
    let doc = ld.expand_object(body.as_object().unwrap(), &ctx).await.unwrap();
    let scalar = |v: &Value| v.get("@id").or_else(|| v.get("@value")).and_then(Value::as_str).unwrap().to_string();
    let up = doc
        .get(&format!("{NGSI}updated"))
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |a| a.iter().map(scalar).collect());
    let not = doc
        .get(&format!("{NGSI}notUpdated"))
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |a| a.iter().map(|n| scalar(&n[format!("{NGSI}attributeName")][0])).collect());
    (up, not.into_iter().collect())
}

/// H1 (Link header), H2 (inline @context), H3 (no term: core @vocab IRI), H4a (a full IRI with no
/// term), H4b (a full IRI the context has a term for) and H6 (the JSON-LD round trip), in one
/// noOverwrite append per seed and carriage.
#[tokio::test(flavor = "multi_thread")]
async fn names_in_both_lists_are_the_full_iris_that_were_written() {
    for seed in SEEDS {
        for carried in CARRIAGES {
            let (n, a) = (names(seed), context_url(seed, "a"));
            let app = app(seed);
            let id = format!("urn:ngsi-ld:Station{seed}:main");
            let foreign = format!("https://elsewhere.example.invalid/{seed}/gauge");
            let mut entity = json!({"id": id, "type": "Station"});
            entity[&n[0]] = property(1);
            entity[&n[3]] = property(2);
            entity[&foreign] = property(3);
            entity[&iri(seed, "a", &n[2])] = property(4);
            let created = send(&app, "POST", "/ngsi-ld/v1/entities", Some(entity), Some((carried, seed, "a"))).await;
            assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);

            let mut fragment = json!({});
            fragment[&n[0]] = property(10);
            fragment[&n[3]] = property(11);
            fragment[&foreign] = property(12);
            fragment[&iri(seed, "a", &n[2])] = property(13);
            fragment[&n[1]] = property(14);
            let uri = format!("/ngsi-ld/v1/entities/{id}/attrs?options=noOverwrite");
            let r = send(&app, "POST", &uri, Some(fragment), Some((carried, seed, "a"))).await;
            assert_eq!(r.status, StatusCode::MULTI_STATUS, "seed={seed} {carried:?}: {}", r.body);

            let want_updated = vec![iri(seed, "a", &n[1])];
            let want_not =
                set(&[iri(seed, "a", &n[0]), format!("{CORE_VOCAB}{}", n[3]), foreign.clone(), iri(seed, "a", &n[2])]);
            assert_eq!(updated(&r.body), want_updated, "seed={seed} {carried:?} updated");
            assert_eq!(not_updated(&r.body), want_not, "seed={seed} {carried:?} notUpdated");

            let url = linked(&r.headers).unwrap_or_else(|| panic!("seed={seed} {carried:?}: a 207 without a Link"));
            if let Carried::LinkHeader = carried {
                assert_eq!(url, a, "the request's own context");
            }
            let (up, not) = expanded_names(&app, seed, &url, &r.body).await;
            assert_eq!(up, want_updated, "seed={seed} {carried:?}: JSON-LD expansion keeps updated");
            assert_eq!(not, want_not, "seed={seed} {carried:?}: JSON-LD expansion keeps notUpdated");
            println!("H1-H4,H6 seed={seed} {carried:?}: updated={up:?} notUpdated={not:?} link={url}");
        }
    }
}

/// Why the term form was dropped: expanding a term-form body with the same context loses the IRI
/// in `updated` (a plain string) and keeps it in `attributeName` (typed `@vocab`).
#[tokio::test(flavor = "multi_thread")]
async fn a_term_in_updated_does_not_survive_expansion() {
    for seed in SEEDS {
        let (n, a) = (names(seed), context_url(seed, "a"));
        let app = app(seed);
        let term_form = json!({"updated": [n[1]], "notUpdated": [{"attributeName": n[0], "reason": "kept"}]});
        let (up, not) = expanded_names(&app, seed, &a, &term_form).await;
        assert_eq!(up, vec![n[1].clone()], "seed={seed}: the term stays a string");
        assert_eq!(not, set(&[iri(seed, "a", &n[0])]), "seed={seed}: attributeName expands");
    }
}

/// H5: a multi-instance attribute with one datasetId present and one new is reported by IRI in
/// both lists: updated, since its new instance was appended (clause 5.6.3.5, "actually
/// appended"), and notUpdated for the skipped one; the new instance is written.
#[tokio::test(flavor = "multi_thread")]
async fn a_partly_skipped_multi_instance_attribute_is_named_by_iri() {
    for seed in SEEDS {
        for carried in CARRIAGES {
            let n = names(seed);
            let app = app(seed);
            let id = format!("urn:ngsi-ld:Station{seed}:multi");
            let (ds_a, ds_b) = (format!("urn:ngsi-ld:Dataset:{seed}-a"), format!("urn:ngsi-ld:Dataset:{seed}-b"));
            let mut entity = json!({"id": id, "type": "Station"});
            entity[&n[1]] = json!({"type": "Property", "value": 1, "datasetId": ds_a});
            assert_eq!(
                send(&app, "POST", "/ngsi-ld/v1/entities", Some(entity), Some((carried, seed, "a"))).await.status,
                StatusCode::CREATED
            );
            let mut fragment = json!({});
            fragment[&n[1]] = json!([
                {"type": "Property", "value": 2, "datasetId": ds_a},
                {"type": "Property", "value": 3, "datasetId": ds_b}
            ]);
            fragment[&n[2]] = property(4);
            let uri = format!("/ngsi-ld/v1/entities/{id}/attrs?options=noOverwrite");
            let r = send(&app, "POST", &uri, Some(fragment), Some((carried, seed, "a"))).await;
            assert_eq!(r.status, StatusCode::MULTI_STATUS, "{}", r.body);
            assert_eq!(updated(&r.body), vec![iri(seed, "a", &n[1]), iri(seed, "a", &n[2])], "seed={seed} {carried:?}");
            assert_eq!(not_updated(&r.body), set(&[iri(seed, "a", &n[1])]), "seed={seed} {carried:?}");
            let stored = send(&app, "GET", &format!("/ngsi-ld/v1/entities/{id}"), None, None).await.body;
            let datasets: BTreeSet<String> = stored[iri(seed, "a", &n[1])]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| i["datasetId"].as_str().unwrap().to_string())
                .collect();
            assert_eq!(datasets, set(&[ds_a.clone(), ds_b.clone()]), "seed={seed}: the new instance is written");
            println!(
                "H5 seed={seed} {carried:?}: updated={:?} notUpdated={:?}",
                updated(&r.body),
                not_updated(&r.body)
            );
        }
    }
}

/// H7: the same term under two contexts names two attributes, and each 207 reports the IRI of
/// its own call's context (clause 5.5.7: the @context "provided by each API call").
#[tokio::test(flavor = "multi_thread")]
async fn each_call_names_attributes_through_its_own_context() {
    for seed in SEEDS {
        for carried in CARRIAGES {
            let n = names(seed);
            let app = app(seed);
            let id = format!("urn:ngsi-ld:Station{seed}:twin");
            let mut entity = json!({"id": id, "type": iri(seed, "a", "Station")});
            entity[&iri(seed, "a", &n[0])] = property(1);
            entity[&iri(seed, "b", &n[0])] = property(2);
            assert_eq!(
                send(&app, "POST", "/ngsi-ld/v1/entities", Some(entity), None).await.status,
                StatusCode::CREATED
            );
            let uri = format!("/ngsi-ld/v1/entities/{id}/attrs?options=noOverwrite");
            for (which, new) in [("a", &n[2]), ("b", &n[1])] {
                let mut fragment = json!({});
                fragment[&n[0]] = property(5);
                fragment[new] = property(6);
                let r = send(&app, "POST", &uri, Some(fragment), Some((carried, seed, which))).await;
                assert_eq!(r.status, StatusCode::MULTI_STATUS, "{}", r.body);
                assert_eq!(updated(&r.body), vec![iri(seed, which, new)], "seed={seed} {carried:?} {which}");
                assert_eq!(not_updated(&r.body), set(&[iri(seed, which, &n[0])]), "seed={seed} {carried:?} {which}");
            }
        }
    }
}

/// H8: outside the 207 nothing changes. A complete append is 204 without body or Link; an error
/// is ProblemDetails without names or Link; a batch 207 still lists Entity ids.
#[tokio::test(flavor = "multi_thread")]
async fn complete_writes_errors_and_batch_results_are_unchanged() {
    for seed in SEEDS {
        let n = names(seed);
        let app = app(seed);
        let id = format!("urn:ngsi-ld:Station{seed}:plain");
        let mut entity = json!({"id": id, "type": "Station"});
        entity[&n[0]] = property(1);
        assert_eq!(
            send(&app, "POST", "/ngsi-ld/v1/entities", Some(entity), Some((Carried::LinkHeader, seed, "a")))
                .await
                .status,
            StatusCode::CREATED
        );

        let mut fragment = json!({});
        fragment[&n[1]] = property(2);
        let uri = format!("/ngsi-ld/v1/entities/{id}/attrs?options=noOverwrite");
        let r = send(&app, "POST", &uri, Some(fragment.clone()), Some((Carried::LinkHeader, seed, "a"))).await;
        assert_eq!(r.status, StatusCode::NO_CONTENT, "seed={seed}: {}", r.body);
        assert_eq!(r.body, Value::Null, "no body");
        assert!(r.headers.get(header::LINK).is_none(), "204 has no Link");

        let absent = format!("/ngsi-ld/v1/entities/urn:ngsi-ld:Station{seed}:absent/attrs");
        let r = send(&app, "POST", &absent, Some(fragment), Some((Carried::LinkHeader, seed, "a"))).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
        assert!(r.body.get("type").is_some() && r.body.get("title").is_some(), "ProblemDetails: {}", r.body);
        assert!(r.body.get("updated").is_none() && r.body.get("notUpdated").is_none(), "{}", r.body);
        assert!(r.headers.get(header::LINK).is_none(), "an error has no Link");

        let fresh = format!("urn:ngsi-ld:Station{seed}:fresh");
        let batch = json!([{"id": fresh, "type": "Station"}, {"id": id, "type": "Station"}]);
        let r = send(
            &app,
            "POST",
            "/ngsi-ld/v1/entityOperations/create",
            Some(batch),
            Some((Carried::LinkHeader, seed, "a")),
        )
        .await;
        assert_eq!(r.status, StatusCode::MULTI_STATUS, "{}", r.body);
        assert_eq!(r.body["success"], json!([fresh]), "seed={seed}: {}", r.body);
        assert_eq!(r.body["errors"][0]["entityId"], json!(id), "seed={seed}: {}", r.body);
        assert!(r.body.get("updated").is_none() && r.body.get("notUpdated").is_none(), "{}", r.body);
    }
}
