//! `q` on an attribute's `valueType` member with `expandValues` (ETSI GS CIM 009 V1.9.1 clauses
//! 4.5.2, 4.9 and 5.7.2.4; Tables 5.2.5-1 and 5.2.32-1). The core @context coerces `valueType` with
//! `@vocab`, so when `expandValues` names valueType a compared string is expanded the way `vocab`
//! is: a term of the request's @context, a compact IRI, an absolute IRI, or else the core
//! `@vocab`. Without the flag, or with a flag naming another attribute, nothing changes.
//! `objectType` is left as it was. Generated terms, prefixes, vocabularies and ids per seed under
//! example.invalid; in-process, memory store, no socket.

use crate::config::Limits;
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

const SEEDS: [usize; 3] = [3, 11, 26];
const CORE_DEFAULT: &str = "https://uri.etsi.org/ngsi-ld/default-context/";
const LANG_STRING: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#langString";

fn ctx_url(seed: usize) -> String {
    format!("https://contexts.example.invalid/assets{seed}.jsonld")
}
/// The same terms, except that the datatype term `Text{seed}` names another IRI.
fn alt_url(seed: usize) -> String {
    format!("https://contexts.example.invalid/assets{seed}-alt.jsonld")
}
fn types(seed: usize) -> String {
    format!("https://types.example.invalid/t{seed}/")
}
fn vocab(seed: usize) -> String {
    format!("https://terms.example.invalid/v{seed}#")
}
fn prefix(seed: usize) -> String {
    format!("dt{}x", seed * 7 % 23)
}

struct Names {
    ty: String,
    reading: String,
    label: String,
    status: String,
    link: String,
    text: String,
    postal: String,
    active: String,
}

fn names(seed: usize) -> Names {
    Names {
        ty: format!("Asset{seed}"),
        reading: format!("reading{seed}"),
        label: format!("label{seed}"),
        status: format!("status{seed}"),
        link: format!("feeds{seed}"),
        text: format!("Text{seed}"),
        postal: format!("Postal{seed}"),
        active: format!("Active{seed}"),
    }
}

fn context(seed: usize, alt: bool) -> Value {
    let n = names(seed);
    let mut c = serde_json::Map::new();
    for term in [&n.ty, &n.reading, &n.label, &n.status, &n.link, &n.active] {
        c.insert(term.clone(), json!(format!("{}{term}", vocab(seed))));
    }
    let text = if alt { format!("https://types.example.invalid/alt{seed}#{}", n.text) } else { text_iri(seed) };
    c.insert(n.text.clone(), json!(text));
    c.insert(n.postal.clone(), json!(postal_iri(seed)));
    c.insert(prefix(seed), json!(types(seed)));
    Value::Object(c)
}

fn text_iri(seed: usize) -> String {
    format!("{}{}", types(seed), names(seed).text)
}
fn postal_iri(seed: usize) -> String {
    format!("{}{}", types(seed), names(seed).postal)
}

fn app(seed: usize) -> crate::http::App {
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    ld.loader().insert(&ctx_url(seed), json!({"@context": context(seed, false)}));
    ld.loader().insert(&alt_url(seed), json!({"@context": context(seed, true)}));
    crate::http::app(AppState::new(
        ld,
        Arc::new(MemoryStore::in_memory()),
        "http://localhost".into(),
        Limits::default(),
        false,
    ))
}

async fn call(
    app: &crate::http::App,
    method: &str,
    uri: &str,
    body: Option<Value>,
    context: &str,
) -> (StatusCode, Value) {
    let link = format!("<{context}>; rel=\"http://www.w3.org/ns/json-ld#context\"; type=\"application/ld+json\"");
    let mut r = Request::builder().method(method).uri(uri).header("Link", link);
    if body.is_some() {
        r = r.header("Content-Type", "application/json");
    }
    let response = app
        .clone()
        .oneshot(r.body(Body::from(body.map(|b| b.to_string()).unwrap_or_default())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn id(seed: usize, n: usize) -> String {
    format!("urn:ngsi-ld:Asset{seed}:a{n}")
}

/// a1: valueType a term; LanguageProperty valueType langString; VocabProperty status.
/// a2: valueType a compact IRI. a3: no valueType; a Relationship with objectType a term.
/// a4: valueType a term no @context defines (core @vocab). a5: valueType the absolute IRI of a1's.
async fn seeded(seed: usize) -> crate::http::App {
    let app = app(seed);
    let n = names(seed);
    let mut entities = Vec::new();
    let mut e = json!({"id": id(seed, 1), "type": n.ty});
    e[&n.reading] = json!({"type": "Property", "value": "free text", "valueType": n.text});
    e[&n.label] =
        json!({"type": "LanguageProperty", "languageMap": {"en": "pump", "fr": "pompe"}, "valueType": "langString"});
    e[&n.status] = json!({"type": "VocabProperty", "vocab": n.active});
    entities.push(e);
    let mut e = json!({"id": id(seed, 2), "type": n.ty});
    e[&n.reading] = json!({"type": "Property", "value": {"street": "Main", "city": "X"}, "valueType": format!("{}:{}", prefix(seed), n.postal)});
    entities.push(e);
    let mut e = json!({"id": id(seed, 3), "type": n.ty});
    e[&n.reading] = json!({"type": "Property", "value": "plain"});
    e[&n.link] = json!({"type": "Relationship", "object": format!("urn:ngsi-ld:Pump{seed}:9"), "objectType": n.text});
    entities.push(e);
    let mut e = json!({"id": id(seed, 4), "type": n.ty});
    e[&n.reading] = json!({"type": "Property", "value": 5, "valueType": format!("Unmapped{seed}")});
    entities.push(e);
    let mut e = json!({"id": id(seed, 5), "type": n.ty});
    e[&n.reading] = json!({"type": "Property", "value": 1, "valueType": text_iri(seed)});
    entities.push(e);
    for e in entities {
        let (s, b) = call(&app, "POST", "/ngsi-ld/v1/entities", Some(e), &ctx_url(seed)).await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
    }
    app
}

async fn get(app: &crate::http::App, seed: usize, q: &str, expand: Option<&str>, context: &str) -> BTreeSet<usize> {
    let mut uri = format!("/ngsi-ld/v1/entities?type={}&q={}", enc(&names(seed).ty), enc(q));
    if let Some(list) = expand {
        uri.push_str(&format!("&expandValues={}", enc(list)));
    }
    let (s, b) = call(app, "GET", &uri, None, context).await;
    assert_eq!(s, StatusCode::OK, "{q} {expand:?}: {b}");
    ids_of(seed, &b)
}

fn ids_of(seed: usize, body: &Value) -> BTreeSet<usize> {
    let prefix = format!("urn:ngsi-ld:Asset{seed}:a");
    body.as_array()
        .unwrap()
        .iter()
        .map(|e| e["id"].as_str().unwrap().strip_prefix(&prefix).unwrap().parse().unwrap())
        .collect()
}

fn set(items: &[usize]) -> BTreeSet<usize> {
    items.iter().copied().collect()
}

/// Each case: (q, expandValues, @context, expected entity numbers).
async fn check(app: &crate::http::App, seed: usize, cases: Vec<(String, Option<String>, String, Vec<usize>)>) {
    for (q, expand, context, want) in cases {
        let got = get(app, seed, &q, expand.as_deref(), &context).await;
        println!("seed={seed} q={q} expandValues={expand:?} ctx={} -> {got:?}", context.rsplit('/').next().unwrap());
        assert_eq!(got, set(&want), "seed={seed} q={q} expandValues={expand:?} context={context}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn without_the_flag_nothing_changes() {
    for seed in SEEDS {
        let app = seeded(seed).await;
        let n = names(seed);
        let (r, c) = (n.reading.clone(), ctx_url(seed));
        let cases = vec![
            (format!("{r}.valueType"), None, c.clone(), vec![1, 2, 4, 5]),
            (format!("{r}.valueType==\"{}\"", n.text), None, c.clone(), vec![]),
            (format!("{r}.valueType==\"{}:{}\"", prefix(seed), n.text), None, c.clone(), vec![]),
            (format!("{r}.valueType==\"{}\"", text_iri(seed)), None, c.clone(), vec![1, 5]),
            (format!("{r}.valueType==\"Unmapped{seed}\""), None, c.clone(), vec![]),
            (format!("{r}.valueType==\"{CORE_DEFAULT}Unmapped{seed}\""), None, c.clone(), vec![4]),
            (format!("{r}.valueType!=\"{}\"", text_iri(seed)), None, c.clone(), vec![2, 4]),
            (format!("{}.valueType==\"langString\"", n.label), None, c.clone(), vec![]),
            (format!("{}.valueType==\"{LANG_STRING}\"", n.label), None, c.clone(), vec![1]),
        ];
        check(&app, seed, cases).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn with_expand_values_naming_value_type_the_value_expands_like_vocab() {
    for seed in SEEDS {
        let app = seeded(seed).await;
        let n = names(seed);
        let (r, c, alt) = (n.reading.clone(), ctx_url(seed), alt_url(seed));
        let vt = Some("valueType".to_string());
        let cases = vec![
            // A term of the request's @context, a compact IRI and an absolute IRI.
            (format!("{r}.valueType==\"{}\"", n.text), vt.clone(), c.clone(), vec![1, 5]),
            (format!("{r}.valueType==\"{}:{}\"", prefix(seed), n.text), vt.clone(), c.clone(), vec![1, 5]),
            (format!("{r}.valueType==\"{}\"", text_iri(seed)), vt.clone(), c.clone(), vec![1, 5]),
            (format!("{r}.valueType==\"{}\"", n.postal), vt.clone(), c.clone(), vec![2]),
            (format!("{r}.valueType==\"{}\",\"{}\"", n.text, n.postal), vt.clone(), c.clone(), vec![1, 2, 5]),
            (format!("{r}.valueType!=\"{}\"", n.text), vt.clone(), c.clone(), vec![2, 4]),
            // A term no @context defines expands with the core @vocab, as `vocab` would.
            (format!("{r}.valueType==\"Unmapped{seed}\""), vt.clone(), c.clone(), vec![4]),
            (format!("{r}.valueType==\"Missing{seed}\""), vt.clone(), c.clone(), vec![]),
            // The core term langString on a LanguageProperty.
            (format!("{}.valueType==\"langString\"", n.label), vt.clone(), c.clone(), vec![1]),
            // The request's @context decides: here the same term names another IRI.
            (format!("{r}.valueType==\"{}\"", n.text), vt.clone(), alt.clone(), vec![]),
            (format!("{r}.valueType==\"{}\"", text_iri(seed)), vt.clone(), alt.clone(), vec![1, 5]),
            // The member named by its expanded IRI, or among other names.
            (
                format!("{r}.valueType==\"{}\"", n.text),
                Some("https://uri.etsi.org/ngsi-ld/hasValueType".into()),
                c.clone(),
                vec![1, 5],
            ),
            (format!("{r}.valueType==\"{}\"", n.text), Some(format!("{r},valueType")), c.clone(), vec![1, 5]),
            // A pattern is a regular expression, not a value, and still meets the stored IRI.
            (format!("{r}.valueType~={}$", n.text), vt.clone(), c.clone(), vec![1, 5]),
        ];
        check(&app, seed, cases).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_flag_naming_another_attribute_leaves_value_type_alone() {
    for seed in SEEDS {
        let app = seeded(seed).await;
        let n = names(seed);
        let (r, c) = (n.reading.clone(), ctx_url(seed));
        let cases = vec![
            (format!("{r}.valueType==\"{}\"", n.text), Some(r.clone()), c.clone(), vec![]),
            (format!("{r}.valueType==\"{}\"", n.text), Some(n.status.clone()), c.clone(), vec![]),
            // The VocabProperty itself still expands when it is the one named.
            (format!("{}==\"{}\"", n.status, n.active), Some(n.status.clone()), c.clone(), vec![1]),
            (format!("{}==\"{}\"", n.status, n.active), None, c.clone(), vec![]),
        ];
        check(&app, seed, cases).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn object_type_is_unchanged() {
    for seed in SEEDS {
        let app = seeded(seed).await;
        let n = names(seed);
        let (l, c) = (n.link.clone(), ctx_url(seed));
        let ot = Some("objectType".to_string());
        let cases = vec![
            (format!("{l}.objectType==\"{}\"", text_iri(seed)), None, c.clone(), vec![3]),
            (format!("{l}.objectType==\"{}\"", n.text), None, c.clone(), vec![]),
            (format!("{l}.objectType==\"{}\"", n.text), ot.clone(), c.clone(), vec![]),
            (format!("{l}.objectType==\"{}:{}\"", prefix(seed), n.text), ot.clone(), c.clone(), vec![3]),
            (format!("{l}.objectType==\"{}\"", n.text), Some("valueType".into()), c.clone(), vec![]),
        ];
        check(&app, seed, cases).await;
    }
}

/// The POST Query binding reads expandValues from the body (QuerySpec::from_body, the same reader
/// and compiler a Subscription's q and expandValues go through).
#[tokio::test(flavor = "multi_thread")]
async fn the_post_query_binding_follows_the_same_rule() {
    for seed in SEEDS {
        let app = seeded(seed).await;
        let n = names(seed);
        let q = format!("{}.valueType==\"{}\"", n.reading, n.text);
        for (expand, want) in [(Some("valueType"), vec![1, 5]), (None, vec![])] {
            let mut body = json!({"type": "Query", "entities": [{"type": n.ty}], "q": q});
            if let Some(list) = expand {
                body["expandValues"] = json!(list);
            }
            let (s, b) = call(&app, "POST", "/ngsi-ld/v1/entityOperations/query", Some(body), &ctx_url(seed)).await;
            assert_eq!(s, StatusCode::OK, "{b}");
            assert_eq!(ids_of(seed, &b), set(&want), "seed={seed} expandValues={expand:?}");
        }
    }
}
