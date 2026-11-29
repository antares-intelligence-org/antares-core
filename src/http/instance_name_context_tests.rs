//! Modify Attribute Instance (clause 5.6.14) under different @contexts: the target is the
//! attribute whose IRI the path name expands to with the call's own @context (clause 5.5.7: "the
//! @context used to perform compaction or expansion of terms shall be the one provided by each
//! API call ... and not any other @context which might have been supplied previously"), and the
//! fragment must name that same IRI once. One Entity holds four attributes: two that the same
//! term names under two contexts, one under a user `@vocab` IRI (which the core `@vocab` takes
//! precedence over, clause 4.4), and one in the core default context. Every case checks that only the target changed. Generated names, a Link context held
//! by the loader, inline contexts; in-process SQLite, nothing fetched.

use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::{SqliteStore, sqlite::SqliteOptions};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const AT: &str = "2026-05-09T11:40:00Z";
const LINKED: &str = "https://contexts.example.invalid/orchard-b.jsonld";
const DEFAULT_VOCAB: &str = "https://uri.etsi.org/ngsi-ld/default-context/";

struct TempDb(std::path::PathBuf);

impl Drop for TempDb {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
        }
    }
}

/// The names of one seed: the shared term, its alias in context A, and the four IRIs.
struct Names {
    term: String,
    alias: String,
    a: String,
    b: String,
    v: String,
    vocab_v: String,
    default: String,
}

fn names(seed: u32) -> Names {
    let stems = ["yield", "bloom", "frost", "brix", "canopy", "chill"];
    let term = format!("{}{seed}", stems[seed as usize % stems.len()]);
    let vocab_v = format!("https://vocab.example.invalid/v{seed}/");
    Names {
        alias: format!("{}Alias{seed}", stems[(seed as usize + 1) % stems.len()]),
        a: format!("https://vocab.example.invalid/a{seed}#{term}"),
        b: format!("https://vocab.example.invalid/b{seed}#{term}"),
        v: format!("{vocab_v}{term}"),
        default: format!("{DEFAULT_VOCAB}{term}"),
        vocab_v,
        term,
    }
}

fn app(n: &Names) -> (crate::http::App, TempDb) {
    let path = std::env::temp_dir().join(format!("antares-instance-ctx-{}.db", uuid::Uuid::new_v4()));
    let options = SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: Duration::from_secs(30) };
    let store = Arc::new(SqliteStore::open(&path, options).unwrap());
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    ld.loader().insert(LINKED, json!({"@context": { n.term.clone(): n.b.clone() }}));
    (crate::http::app(AppState::new(ld, store, "http://localhost".into(), Limits::default(), true)), TempDb(path))
}

/// How the call carries its @context.
#[derive(Clone, Debug)]
enum Ctx {
    Inline(Value),
    Link,
    None,
}

async fn call(app: &crate::http::App, method: &str, uri: &str, body: Option<Value>, ctx: &Ctx) -> (StatusCode, Value) {
    let mut request = Request::builder().method(method).uri(uri);
    let mut body = body;
    match (ctx, body.as_mut()) {
        (Ctx::Inline(c), Some(b)) => {
            b["@context"] = c.clone();
            request = request.header("Content-Type", "application/ld+json");
        }
        (Ctx::Link, Some(_)) => {
            request = request.header("Content-Type", "application/json").header(
                "Link",
                format!("<{LINKED}>; rel=\"http://www.w3.org/ns/json-ld#context\"; type=\"application/ld+json\""),
            );
        }
        (_, Some(_)) => request = request.header("Content-Type", "application/json"),
        (_, None) => {}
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

fn reading(v: i64) -> Value {
    json!({"type": "Property", "value": v, "observedAt": AT})
}

/// Every attribute's (instanceId, value), by IRI.
async fn history(app: &crate::http::App, id: &str) -> BTreeMap<String, (String, i64)> {
    let (status, body) = call(app, "GET", &format!("/ngsi-ld/v1/temporal/entities/{id}"), None, &Ctx::None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut out = BTreeMap::new();
    for (k, v) in body.as_object().unwrap() {
        let item = match v {
            Value::Array(a) if a.len() == 1 => &a[0],
            Value::Object(_) => v,
            _ => continue,
        };
        if let (Some(i), Some(x)) = (item["instanceId"].as_str(), item["value"].as_i64()) {
            // Read without a user context, a default-context IRI comes back compacted to its term
            // by the core `@vocab`; key everything by IRI.
            let iri = if k.contains(':') { k.clone() } else { format!("{DEFAULT_VOCAB}{k}") };
            out.insert(iri, (i.to_string(), x));
        }
    }
    out
}

/// (what, call context, path name, fragment member names, target IRI or None when refused).
type Case<'a> = (&'a str, &'a Ctx, &'a str, Vec<&'a str>, Option<&'a str>);

#[tokio::test(flavor = "multi_thread")]
async fn the_target_is_what_the_path_name_expands_to_with_the_calls_own_context() {
    for seed in [4_u32, 9, 17] {
        let n = names(seed);
        let (app, _db) = app(&n);
        let id = format!("urn:ngsi-ld:Orchard:o{seed}");
        let mut entity = json!({"id": id, "type": "https://vocab.example.invalid/Orchard"});
        for (i, iri) in [&n.a, &n.b, &n.v, &n.default].into_iter().enumerate() {
            entity[iri] = json!([reading(i as i64)]);
        }
        let (status, body) = call(&app, "POST", "/ngsi-ld/v1/temporal/entities", Some(entity), &Ctx::None).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        assert_eq!(history(&app, &id).await.len(), 4);

        let ctx_a = Ctx::Inline(json!({ n.term.clone(): n.a.clone(), n.alias.clone(): n.a.clone() }));
        let ctx_v = Ctx::Inline(json!({"@vocab": n.vocab_v.clone()}));
        let cases: Vec<Case> = vec![
            ("alias in the fragment", &ctx_a, &n.term, vec![&n.alias], Some(&n.a)),
            ("IRI in the path, alias in the fragment", &ctx_a, &n.a, vec![&n.alias], Some(&n.a)),
            ("linked context, term then IRI", &Ctx::Link, &n.term, vec![&n.b], Some(&n.b)),
            ("linked context, IRI then term", &Ctx::Link, &n.b, vec![&n.term], Some(&n.b)),
            // The core @context comes last and is protected (clause 4.4), so a user `@vocab` does not
            // displace the core one (docs/COMPATIBILITY.md): the term is the default-context IRI.
            ("user @vocab, term then the default-context IRI", &ctx_v, &n.term, vec![&n.default], Some(&n.default)),
            ("core default context, term then IRI", &Ctx::None, &n.term, vec![&n.default], Some(&n.default)),
            ("core default context, IRI then term", &Ctx::None, &n.default, vec![&n.term], Some(&n.default)),
            // Refused, nothing changed.
            ("the same term under another context", &ctx_a, &n.term, vec![&n.b], None),
            ("linked context, another context's IRI", &Ctx::Link, &n.term, vec![&n.a], None),
            ("default context, a user IRI", &Ctx::None, &n.term, vec![&n.v], None),
            ("user @vocab, term then the @vocab IRI", &ctx_v, &n.term, vec![&n.v], None),
            ("two aliases of the target", &ctx_a, &n.term, vec![&n.term, &n.alias], None),
            ("term and IRI of the target", &Ctx::Link, &n.term, vec![&n.term, &n.b], None),
        ];
        for (k, (what, ctx, path_name, members, target)) in cases.into_iter().enumerate() {
            let before = history(&app, &id).await;
            let instance = match target {
                Some(t) => before[t].0.clone(),
                None => before[&n.a].0.clone(),
            };
            let value = 100 * seed as i64 + k as i64;
            let mut fragment = json!({});
            for m in &members {
                fragment[*m] = json!([reading(value)]);
            }
            let uri = format!("/ngsi-ld/v1/temporal/entities/{id}/attrs/{}/{}", enc(path_name), enc(&instance));
            let (status, problem) = call(&app, "PATCH", &uri, Some(fragment), ctx).await;
            let after = history(&app, &id).await;
            match target {
                Some(t) => {
                    assert_eq!(status, StatusCode::NO_CONTENT, "seed={seed} {what}: {problem}");
                    let mut expected = before.clone();
                    expected.get_mut(t).unwrap().1 = value;
                    assert_eq!(after, expected, "seed={seed} {what}: only {t} changes, keeping its instanceId");
                }
                None => {
                    assert_eq!(status, StatusCode::BAD_REQUEST, "seed={seed} {what}: {problem}");
                    assert_eq!(problem["type"], "https://uri.etsi.org/ngsi-ld/errors/BadRequestData", "{what}");
                    assert_eq!(after, before, "seed={seed} {what}: nothing changes");
                }
            }
        }
    }
}
