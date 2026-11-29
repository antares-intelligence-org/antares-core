//! The simplified temporal data point of a deleted VocabProperty instance (clause 4.5.9:
//! `[{"vocab": <vocab>}, <time>]`). A VocabProperty's vocab is a String (Table 5.2.35-1), no member
//! admits JSON null (clause 5.2.1), and NGSI-LD Null is the URI "urn:ngsi-ld:null" (clause 4.5.0),
//! so the deletion's data point is `[{"vocab": "urn:ngsi-ld:null"}, <time>]`, never `{"vocab": null}`.
//!
//! Left open and pinned as today's output, not endorsed: the normalized deletion record of a
//! VocabProperty or JsonProperty (`value` NGSI-LD Null), and a JsonProperty's simplified deletion
//! data point (`{"json": null}`); see docs/COMPATIBILITY.md.
//!
//! Three independently named fixture sets, each with its own type, attribute, terms and datasetId,
//! deleted three ways: Delete Attribute of the default instance, Delete Attribute of a dataset
//! instance, and Merge Entity with NGSI-LD Null on a dataset instance. Fixed clock; synthetic names
//! under example.invalid; in-process SQLite, no socket.

use super::write_intent_tests::{Db, fresh_db, list};
use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::{SqliteStore, sqlite::SqliteOptions};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Map, Value, json};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const CONTEXT: &str = "https://contexts.example.invalid/wetland.jsonld";
const VOCAB: &str = "https://wetland.example.invalid/terms#";
const AT: &str = "2031-04-05T06:07:08.000009Z";
const OBSERVED: &str = "2031-04-01T00:00:00Z";
const NULL: &str = "urn:ngsi-ld:null";

/// One fixture set: entity type, VocabProperty name, its two terms, a datasetId, and a
/// JsonProperty name for the unchanged control.
struct Set {
    kind: &'static str,
    attr: &'static str,
    terms: [&'static str; 2],
    dataset: &'static str,
    json_attr: &'static str,
}

const SETS: [Set; 3] = [
    Set {
        kind: "Heron",
        attr: "plumage",
        terms: ["Slate", "Ivory"],
        dataset: "urn:ngsi-ld:Dataset:marsh",
        json_attr: "banding",
    },
    Set {
        kind: "Lantern",
        attr: "glow",
        terms: ["Ember", "Frost"],
        dataset: "urn:ngsi-ld:Dataset:harbor",
        json_attr: "wick",
    },
    Set {
        kind: "Quarry",
        attr: "strata",
        terms: ["Basalt", "Shale"],
        dataset: "urn:ngsi-ld:Dataset:north-face",
        json_attr: "survey",
    },
];

#[derive(Clone, Copy, Debug)]
enum Removal {
    DeleteDefault,
    DeleteDataset,
    MergeNullDataset,
}

fn app() -> (crate::http::App, Db) {
    let db = fresh_db();
    let options = SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: Duration::from_secs(30) };
    let store = Arc::new(SqliteStore::open(&db.0, options).unwrap());
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    let mut context = Map::new();
    for set in &SETS {
        for term in [set.kind, set.attr, set.json_attr, set.terms[0], set.terms[1]] {
            context.insert(term.into(), json!(format!("{VOCAB}{term}")));
        }
    }
    ld.loader().insert(CONTEXT, json!({"@context": context}));
    let state = AppState::new(ld, store, "http://localhost".into(), Limits::default(), true).with_clock(|| AT.into());
    (crate::http::app(state), db)
}

async fn call(app: &crate::http::App, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let link = format!(r#"<{CONTEXT}>; rel="http://www.w3.org/ns/json-ld#context"; type="application/ld+json""#);
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("Content-Type", "application/json")
        .header("Link", link)
        .body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn ok(app: &crate::http::App, method: &str, uri: &str, body: Option<Value>, want: StatusCode) -> Value {
    let (status, out) = call(app, method, uri, body).await;
    assert_eq!(status, want, "{method} {uri}: {out}");
    out
}

fn vocab(term: &str, dataset: Option<&str>) -> Value {
    let mut i = json!({"type": "VocabProperty", "vocab": term, "observedAt": OBSERVED});
    if let Some(d) = dataset {
        i["datasetId"] = json!(d);
    }
    i
}

/// Creates the entity, removes one VocabProperty instance and the JsonProperty, and returns the
/// entity id and the datasetId of the removed VocabProperty instance (None: the default one).
async fn seed(app: &crate::http::App, set: &Set, removal: Removal) -> (String, Option<&'static str>) {
    let id = format!("urn:ngsi-ld:{}:{:?}", set.kind, removal).to_lowercase();
    let body = json!({
        "id": id,
        "type": set.kind,
        set.attr: [vocab(set.terms[0], None), vocab(set.terms[1], Some(set.dataset))],
        set.json_attr: {"type": "JsonProperty", "json": {"tag": set.kind, "rings": [2, 3]}, "observedAt": OBSERVED},
    });
    ok(app, "POST", "/ngsi-ld/v1/entities", Some(body), StatusCode::CREATED).await;
    let removed = match removal {
        Removal::DeleteDefault => {
            ok(app, "DELETE", &format!("/ngsi-ld/v1/entities/{id}/attrs/{}", set.attr), None, StatusCode::NO_CONTENT)
                .await;
            None
        }
        Removal::DeleteDataset => {
            let uri = format!("/ngsi-ld/v1/entities/{id}/attrs/{}?datasetId={}", set.attr, set.dataset);
            ok(app, "DELETE", &uri, None, StatusCode::NO_CONTENT).await;
            Some(set.dataset)
        }
        Removal::MergeNullDataset => {
            let patch = json!({set.attr: {"type": "VocabProperty", "vocab": NULL, "datasetId": set.dataset}});
            ok(app, "PATCH", &format!("/ngsi-ld/v1/entities/{id}"), Some(patch), StatusCode::NO_CONTENT).await;
            Some(set.dataset)
        }
    };
    let uri = format!("/ngsi-ld/v1/entities/{id}/attrs/{}", set.json_attr);
    ok(app, "DELETE", &uri, None, StatusCode::NO_CONTENT).await;
    (id, removed)
}

/// The simplified groups of `attr`, by datasetId (None: the default instance).
fn group<'a>(groups: &'a [Value], dataset: Option<&str>) -> &'a Value {
    groups
        .iter()
        .find(|g| g.get("datasetId").and_then(Value::as_str) == dataset)
        .unwrap_or_else(|| panic!("no group for {dataset:?} in {groups:?}"))
}

async fn simplified(app: &crate::http::App, id: &str, attr: &str, query: &str) -> Vec<Value> {
    let uri = format!("/ngsi-ld/v1/temporal/entities/{id}?options=temporalValues{query}");
    list(&ok(app, "GET", &uri, None, StatusCode::OK).await[attr])
}

async fn check(app: &crate::http::App, set: &Set, removal: Removal) {
    let (id, removed) = seed(app, set, removal).await;
    let case = format!("{} {removal:?}", set.kind);
    let deleted = json!({"vocab": NULL});
    let (kept_term, kept_dataset, removed_term) = match removed {
        None => (set.terms[1], Some(set.dataset), set.terms[0]),
        Some(_) => (set.terms[0], None, set.terms[1]),
    };

    // Default view: the deleted instance's group holds its former value and the Null; the other
    // instance's group is untouched. No data point carries a JSON null vocab.
    let groups = simplified(app, &id, set.attr, "").await;
    assert_eq!(groups.len(), 2, "{case}: {groups:?}");
    let points = group(&groups, removed)["vocabs"].as_array().cloned().unwrap();
    let firsts: Vec<&Value> = points.iter().map(|p| &p[0]).collect();
    assert!(firsts.contains(&&deleted), "{case}: {points:?}");
    assert!(firsts.contains(&&json!({"vocab": removed_term})), "{case}: {points:?}");
    assert_eq!(points.len(), 2, "{case}: {points:?}");
    let kept = group(&groups, kept_dataset);
    assert_eq!(kept["vocabs"], json!([[{"vocab": kept_term}, OBSERVED]]), "{case}");
    for g in &groups {
        for p in g["vocabs"].as_array().unwrap() {
            assert!(p[0]["vocab"].is_string(), "{case}: JSON null vocab in {p}");
        }
    }

    // Selected by deletedAt: exactly the deletion, at the write's instant, in its own group.
    let window = "&timerel=after&timeAt=2031-01-01T00:00:00Z&timeproperty=";
    let groups = simplified(app, &id, set.attr, &format!("{window}deletedAt")).await;
    assert_eq!(groups.len(), 1, "{case}: {groups:?}");
    assert_eq!(groups[0]["vocabs"], json!([[deleted, AT]]), "{case}");
    assert_eq!(groups[0].get("datasetId").and_then(Value::as_str), removed, "{case}");
    assert_eq!(groups[0]["type"], json!("VocabProperty"), "{case}");

    // Selected by modifiedAt: the deletion is paired with the same instant.
    let groups = simplified(app, &id, set.attr, &format!("{window}modifiedAt")).await;
    let points = group(&groups, removed)["vocabs"].as_array().cloned().unwrap();
    assert!(points.contains(&json!([deleted, AT])), "{case}: {points:?}");

    // Open, pinned not endorsed: the normalized record and the JsonProperty's simplified point.
    let uri = format!("/ngsi-ld/v1/temporal/entities/{id}?options=sysAttrs");
    let normalized = ok(app, "GET", &uri, None, StatusCode::OK).await;
    let records: Vec<Value> =
        list(&normalized[set.attr]).into_iter().filter(|r| r.get("deletedAt").is_some()).collect();
    assert_eq!(records.len(), 1, "{case}: {normalized}");
    assert_eq!(records[0]["value"], json!(NULL), "{case}");
    assert!(records[0].get("vocab").is_none(), "{case}");
    assert_eq!(records[0].get("datasetId").and_then(Value::as_str), removed, "{case}");
    assert_eq!(records[0]["deletedAt"], json!(AT), "{case}");
    let json_points = simplified(app, &id, set.json_attr, &format!("{window}deletedAt")).await;
    assert_eq!(json_points, vec![json!({"type": "JsonProperty", "jsons": [[{"json": null}, AT]]})], "{case}");
}

#[tokio::test]
async fn a_deleted_vocab_property_is_the_ngsi_ld_null_in_its_simplified_data_point() {
    for set in &SETS {
        for removal in [Removal::DeleteDefault, Removal::DeleteDataset, Removal::MergeNullDataset] {
            let (app, _db) = app();
            check(&app, set, removal).await;
        }
    }
}
