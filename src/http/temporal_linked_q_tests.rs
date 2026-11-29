//! Linked `q` on Query Temporal Evolution of Entities (ETSI GS CIM 009 V1.9.1 clause 5.7.4.4: "If
//! projection attributes or filter conditions indicate the use of Linked Entity retrieval, an error
//! of type BadRequestData shall be raised"), with the values filter of the same clause (set S2,
//! checked against the attribute instances in the interval) as the control that must not move.
//! Generated silos, terms, ids and two @contexts whose different aliases name the same IRIs, per
//! seed, under example.invalid; mixed histories inside and outside the interval and a dataset
//! instance. In-process SQLite (and one memory-store app), no socket.

use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::memory::MemoryStore;
use crate::store::{SqliteStore, sqlite::SqliteOptions};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::Arc;
use tower::ServiceExt;

const SEEDS: [usize; 3] = [5, 13, 29];
const BAD_REQUEST: &str = "https://uri.etsi.org/ngsi-ld/errors/BadRequestData";
const NOT_SUPPORTED: &str = "https://uri.etsi.org/ngsi-ld/errors/OperationNotSupported";
const INVALID_REQUEST: &str = "https://uri.etsi.org/ngsi-ld/errors/InvalidRequest";
const WINDOW: &str = "timerel=between&timeAt=2027-04-01T00:00:00Z&endTimeAt=2027-04-20T00:00:00Z";

struct Names {
    ty: String,
    level: String,
    drains: String,
    grain: String,
    wheat: String,
    /// The same IRIs under other aliases (the second @context).
    alt_ty: String,
    alt_level: String,
    alt_drains: String,
}

fn names(seed: usize) -> Names {
    let tag = format!("{:x}", seed * 2654435761 % 0xffff);
    Names {
        ty: format!("Silo{tag}"),
        level: format!("fill{tag}"),
        drains: format!("drainsTo{tag}"),
        grain: format!("crop{tag}"),
        wheat: format!("Spelt{tag}"),
        alt_ty: format!("Bin{tag}"),
        alt_level: format!("depth{tag}"),
        alt_drains: format!("outlet{tag}"),
    }
}

fn iri(seed: usize, local: &str) -> String {
    format!("https://grain.example.invalid/s{seed}#{local}")
}
fn ctx_url(seed: usize, alt: bool) -> String {
    format!("https://contexts.example.invalid/silos{seed}{}.jsonld", if alt { "-alt" } else { "" })
}

fn context(seed: usize, alt: bool) -> Value {
    let n = names(seed);
    let pairs = if alt {
        vec![(n.alt_ty.clone(), "Silo"), (n.alt_level.clone(), "level"), (n.alt_drains.clone(), "drains")]
    } else {
        vec![(n.ty.clone(), "Silo"), (n.level.clone(), "level"), (n.drains.clone(), "drains")]
    };
    let mut c = serde_json::Map::new();
    for (term, local) in pairs {
        c.insert(term, json!(iri(seed, local)));
    }
    c.insert(n.grain.clone(), json!(iri(seed, "grain")));
    c.insert(n.wheat.clone(), json!(iri(seed, "Wheat")));
    Value::Object(c)
}

struct TempDb(std::path::PathBuf);

impl Drop for TempDb {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
        }
    }
}

fn ld(seed: usize) -> Ld {
    let ld = Ld::new(false, std::time::Duration::from_secs(1), 2).unwrap();
    for alt in [false, true] {
        ld.loader().insert(&ctx_url(seed, alt), json!({"@context": context(seed, alt)}));
    }
    ld
}

fn id(seed: usize, n: usize) -> String {
    format!("urn:ngsi-ld:Silo{seed}:s{n}")
}

/// s1: fill 8 and 2 in the interval, 9 before it, a dataset instance 4; drains to s2; a crop.
/// s2: fill 1 in the interval, 12 after it. s3: fill 6 before the interval only; drains to s1.
async fn seeded(seed: usize) -> (crate::http::App, TempDb) {
    let path = std::env::temp_dir().join(format!("antares-tlq-{}.db", uuid::Uuid::new_v4()));
    let options =
        SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: std::time::Duration::from_secs(30) };
    let store = Arc::new(SqliteStore::open(&path, options).unwrap());
    let app = crate::http::app(AppState::new(ld(seed), store, "http://localhost".into(), Limits::default(), false));
    let n = names(seed);
    let at = |v: i64, t: &str| json!({"type": "Property", "value": v, "observedAt": t});
    let rel = |to: String, t: &str| json!({"type": "Relationship", "object": to, "observedAt": t});
    let mut s1 = json!({"id": id(seed, 1), "type": n.ty});
    s1[&n.level] = json!([at(8, "2027-04-02T06:00:00Z"), at(2, "2027-04-15T06:00:00Z"), at(9, "2027-03-20T06:00:00Z"),
        {"type": "Property", "value": 4, "observedAt": "2027-04-05T06:00:00Z", "datasetId": format!("urn:ngsi-ld:Dataset:probe{seed}")}]);
    s1[&n.drains] = json!([rel(id(seed, 2), "2027-04-02T06:00:00Z")]);
    s1[&n.grain] = json!([{"type": "VocabProperty", "vocab": n.wheat, "observedAt": "2027-04-03T06:00:00Z"}]);
    let mut s2 = json!({"id": id(seed, 2), "type": n.ty});
    s2[&n.level] = json!([at(1, "2027-04-10T06:00:00Z"), at(12, "2027-05-01T06:00:00Z")]);
    let mut s3 = json!({"id": id(seed, 3), "type": n.ty});
    s3[&n.level] = json!([at(6, "2027-03-10T06:00:00Z")]);
    s3[&n.drains] = json!([rel(id(seed, 1), "2027-03-10T06:00:00Z")]);
    for e in [s1, s2, s3] {
        let (s, b) = call(&app, "POST", "/ngsi-ld/v1/temporal/entities", Some(e), &ctx_url(seed, false)).await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
    }
    (app, TempDb(path))
}

async fn call(app: &crate::http::App, method: &str, uri: &str, body: Option<Value>, ctx: &str) -> (StatusCode, Value) {
    let link = format!("<{ctx}>; rel=\"http://www.w3.org/ns/json-ld#context\"; type=\"application/ld+json\"");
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
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 22).await.unwrap();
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

fn numbers(seed: usize, body: &Value) -> BTreeSet<usize> {
    let prefix = format!("urn:ngsi-ld:Silo{seed}:s");
    body.as_array()
        .unwrap()
        .iter()
        .map(|e| e["id"].as_str().unwrap().strip_prefix(&prefix).unwrap().parse().unwrap())
        .collect()
}

async fn get(app: &crate::http::App, seed: usize, ty: &str, q: &str, extra: &str, alt: bool) -> (StatusCode, Value) {
    let uri = format!("/ngsi-ld/v1/temporal/entities?type={}&q={}&{WINDOW}{extra}", enc(ty), enc(q));
    call(app, "GET", &uri, None, &ctx_url(seed, alt)).await
}

fn post_body(ty: &str, q: &str) -> Value {
    json!({"type": "Query", "entities": [{"type": ty}], "q": q,
        "temporalQ": {"timerel": "between", "timeAt": "2027-04-01T00:00:00Z", "endTimeAt": "2027-04-20T00:00:00Z"}})
}

fn assert_linked_refusal(status: StatusCode, body: &Value, what: &str) {
    assert_eq!(status, StatusCode::BAD_REQUEST, "{what}: {body}");
    assert_eq!(body["type"], BAD_REQUEST, "{what}: {body}");
    assert!(body["detail"].as_str().unwrap_or("").contains("clause 5.7.4.4"), "{what}: {body}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_linked_q_is_bad_request_data_on_query_temporal_evolution() {
    for seed in SEEDS {
        let (app, _db) = seeded(seed).await;
        let n = names(seed);
        let (d, l, ad, al) = (&n.drains, &n.level, &n.alt_drains, &n.alt_level);
        let cases = [
            (n.ty.clone(), format!("{d}{{{l}}}>5"), false),
            (n.ty.clone(), format!("{d}{{{d}{{{l}}}}}>0"), false),
            (n.ty.clone(), format!("{l}>7;{d}{{{l}}}>5"), false),
            (n.ty.clone(), format!("{l}>100|{d}{{{l}}}>5"), false),
            (n.ty.clone(), format!("{d}{{{l}}}"), false),
            (n.alt_ty.clone(), format!("{ad}{{{al}}}<3"), true),
        ];
        for (ty, q, alt) in cases {
            let (s, b) = get(&app, seed, &ty, &q, "", alt).await;
            assert_linked_refusal(s, &b, &format!("seed={seed} GET q={q}"));
            let (s, b) = call(
                &app,
                "POST",
                "/ngsi-ld/v1/temporal/entityOperations/query",
                Some(post_body(&ty, &q)),
                &ctx_url(seed, alt),
            )
            .await;
            assert_linked_refusal(s, &b, &format!("seed={seed} POST q={q}"));
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_values_filter_is_unchanged() {
    for seed in SEEDS {
        let (app, _db) = seeded(seed).await;
        let n = names(seed);
        let (l, d) = (&n.level, &n.drains);
        let cases: Vec<(String, String, String, bool, Vec<usize>)> = vec![
            // Instances in the interval only: s1's 9 and s2's 12 are outside it; s3 has none in it.
            (n.ty.clone(), format!("{l}>7"), String::new(), false, vec![1]),
            (n.ty.clone(), format!("{l}<2"), String::new(), false, vec![2]),
            (n.ty.clone(), format!("{l}>10"), String::new(), false, vec![]),
            (n.ty.clone(), format!("{l}==4"), String::new(), false, vec![1]),
            (n.ty.clone(), l.to_string(), String::new(), false, vec![1, 2]),
            (n.ty.clone(), format!("{d}==\"{}\"", id(seed, 2)), String::new(), false, vec![1]),
            (n.ty.clone(), format!("{d}==\"{}\"", id(seed, 1)), String::new(), false, vec![]),
            (n.ty.clone(), format!("{}==\"{}\"", n.grain, n.wheat), String::new(), false, vec![]),
            (
                n.ty.clone(),
                format!("{}==\"{}\"", n.grain, n.wheat),
                format!("&expandValues={}", n.grain),
                false,
                vec![1],
            ),
            (n.ty.clone(), format!("{l}>7"), format!("&attrs={}", n.grain), false, vec![1]),
            // The same IRIs under the other @context's aliases.
            (n.alt_ty.clone(), format!("{}>7", n.alt_level), String::new(), true, vec![1]),
        ];
        for (ty, q, extra, alt, want) in cases {
            let (s, b) = get(&app, seed, &ty, &q, &extra, alt).await;
            assert_eq!(s, StatusCode::OK, "seed={seed} q={q}{extra}: {b}");
            assert_eq!(numbers(seed, &b), want.into_iter().collect(), "seed={seed} q={q}{extra}");
        }
        let (s, b) = call(
            &app,
            "POST",
            "/ngsi-ld/v1/temporal/entityOperations/query",
            Some(post_body(&n.ty, &format!("{l}>7"))),
            &ctx_url(seed, false),
        )
        .await;
        assert_eq!((s, numbers(seed, &b)), (StatusCode::OK, [1].into_iter().collect()), "seed={seed} POST");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn other_surfaces_keep_their_answers() {
    for seed in SEEDS {
        let (app, _db) = seeded(seed).await;
        let n = names(seed);
        let ctx = ctx_url(seed, false);
        let linked = format!("{}{{{}}}", n.drains, n.level);
        // A malformed q stays BadRequestData from the parser, not from the linked rule.
        let (s, b) = get(&app, seed, &n.ty, &format!("{}>>3", n.level), "", false).await;
        assert_eq!((s, b["type"].as_str()), (StatusCode::BAD_REQUEST, Some(BAD_REQUEST)), "{b}");
        assert!(!b["detail"].as_str().unwrap_or("").contains("5.7.4.4"), "{b}");
        // Linked projection was already BadRequestData, on Query and Retrieve.
        for uri in [
            format!("/ngsi-ld/v1/temporal/entities?type={}&pick={}&{WINDOW}", enc(&n.ty), enc(&linked)),
            format!("/ngsi-ld/v1/temporal/entities/{}?pick={}&{WINDOW}", id(seed, 1), enc(&linked)),
        ] {
            let (s, b) = call(&app, "GET", &uri, None, &ctx).await;
            assert_eq!((s, b["type"].as_str()), (StatusCode::BAD_REQUEST, Some(BAD_REQUEST)), "{uri}: {b}");
        }
        // join: not a Query Temporal Evolution parameter (InvalidRequest); declined on Retrieve.
        let (s, b) = call(
            &app,
            "GET",
            &format!("/ngsi-ld/v1/temporal/entities?type={}&join=inline&{WINDOW}", enc(&n.ty)),
            None,
            &ctx,
        )
        .await;
        assert_eq!((s, b["type"].as_str()), (StatusCode::BAD_REQUEST, Some(INVALID_REQUEST)), "{b}");
        let (s, b) = call(
            &app,
            "GET",
            &format!("/ngsi-ld/v1/temporal/entities/{}?join=inline&{WINDOW}", id(seed, 1)),
            None,
            &ctx,
        )
        .await;
        assert_eq!((s, b["type"].as_str()), (StatusCode::UNPROCESSABLE_ENTITY, Some(NOT_SUPPORTED)), "{b}");
        // Linked q on the core Query Entities keeps its own rule: refused without join (clause
        // 5.7.2.4), accepted with it.
        let core = format!("/ngsi-ld/v1/entities?type={}&q={}", enc(&n.ty), enc(&format!("{linked}>5")));
        let (s, b) = call(&app, "GET", &core, None, &ctx).await;
        assert_eq!((s, b["type"].as_str()), (StatusCode::BAD_REQUEST, Some(BAD_REQUEST)), "{b}");
        assert!(b["detail"].as_str().unwrap_or("").contains("5.7.2.4"), "{b}");
        let (s, b) = call(&app, "GET", &format!("{core}&join=flat"), None, &ctx).await;
        assert_eq!(s, StatusCode::OK, "{b}");
    }
    // The temporal API with the memory store is still OperationNotSupported first.
    let seed = SEEDS[0];
    let n = names(seed);
    let app = crate::http::app(AppState::new(
        ld(seed),
        Arc::new(MemoryStore::in_memory()),
        "http://localhost".into(),
        Limits::default(),
        false,
    ));
    let (s, b) = get(&app, seed, &n.ty, &format!("{}{{{}}}>5", n.drains, n.level), "", false).await;
    assert_eq!((s, b["type"].as_str()), (StatusCode::UNPROCESSABLE_ENTITY, Some(NOT_SUPPORTED)), "{b}");
}
