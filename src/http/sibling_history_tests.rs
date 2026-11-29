//! Which instances the temporal evolution records at a core API write to one instance of a
//! multi-instance attribute: the instance the write touched, and copies of its untouched siblings.
//! ETSI GS CIM 009 V1.9.1 does not say whether untouched siblings are recorded (clause 4.3.1 only
//! asks a broker to "consider updating the Temporal Evolution" on core API changes), so these tests
//! pin current behaviour and show that a write's intent can be told apart from a copy without
//! comparing values. Every core operation stamps the instances it writes with a fresh modifiedAt
//! (`ops::stamp_instance`) and leaves the others byte for byte as they were; so a touched instance,
//! even rewritten with its current value, differs from its previous state, and a copy is identical
//! to its sibling's previous record apart from the instanceId. The tests also show what copies do
//! to totalCount and sum (clause 4.5.19.1: totalCount is "the number of times the value has been
//! updated inside the period"), that earlier instanceIds are stable, and that the temporal API
//! records what it is given, identical data points included, so it needs no such rule.
//! Synthetic wind masts; in-process SQLite, no socket.

use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::{SqliteStore, sqlite::SqliteOptions};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const MAST: &str = "https://contexts.example.invalid/mast.jsonld";
const ID: &str = "urn:ngsi-ld:Mast:m1";
const LIDAR: &str = "urn:ngsi-ld:Dataset:lidar";
const SODAR: &str = "urn:ngsi-ld:Dataset:sodar";

struct Db(PathBuf);
impl Drop for Db {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
        }
    }
}

fn app() -> (crate::http::App, Db) {
    let db = Db(std::env::temp_dir().join(format!("antares-sibling-{}.db", uuid::Uuid::new_v4())));
    let options = SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: Duration::from_secs(30) };
    let store = Arc::new(SqliteStore::open(&db.0, options).unwrap());
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    let context: Map<String, Value> = ["Mast", "windSpeed", "heading"]
        .iter()
        .map(|t| (t.to_string(), json!(format!("https://vocab.example.invalid/mast#{t}"))))
        .collect();
    ld.loader().insert(MAST, json!({"@context": context}));
    (crate::http::app(AppState::new(ld, store, "http://localhost".into(), Limits::default(), true)), db)
}

async fn call(app: &crate::http::App, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let link = format!(r#"<{MAST}>; rel="http://www.w3.org/ns/json-ld#context"; type="application/ld+json""#);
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

fn at(hour: u32) -> String {
    format!("2026-06-01T{hour:02}:00:00Z")
}

fn wind(dataset: Option<&str>, value: f64, hour: u32) -> Value {
    let mut i = json!({"type": "Property", "value": value, "observedAt": at(hour)});
    if let Some(d) = dataset {
        i["datasetId"] = json!(d);
    }
    i
}

fn label(dataset: Option<&str>) -> String {
    dataset.and_then(|d| d.rsplit(':').next()).unwrap_or("default").to_string()
}

/// One recorded instance: attribute, dataset label, and its body without the instanceId.
type Recorded = BTreeMap<String, (String, String, Value)>;

async fn recorded(app: &crate::http::App, id: &str) -> Recorded {
    let (status, body) = call(app, "GET", &format!("/ngsi-ld/v1/temporal/entities/{id}?options=sysAttrs"), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut out = Recorded::new();
    for attr in ["windSpeed", "heading"] {
        let items = match &body[attr] {
            Value::Array(items) => items.clone(),
            Value::Null => Vec::new(),
            one => vec![one.clone()],
        };
        for mut i in items {
            let instance = i.as_object_mut().unwrap().remove("instanceId").unwrap();
            let dataset = label(i.get("datasetId").and_then(Value::as_str));
            out.insert(instance.as_str().unwrap().to_string(), (attr.to_string(), dataset, i));
        }
    }
    out
}

/// The instances of the current entity, by (attribute, dataset), with their system members.
async fn current(app: &crate::http::App) -> BTreeMap<(String, String), Value> {
    let (status, body) = call(app, "GET", &format!("/ngsi-ld/v1/entities/{ID}?options=sysAttrs"), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut out = BTreeMap::new();
    for attr in ["windSpeed", "heading"] {
        let items = match &body[attr] {
            Value::Array(items) => items.clone(),
            Value::Null => Vec::new(),
            one => vec![one.clone()],
        };
        for i in items {
            out.insert((attr.to_string(), label(i.get("datasetId").and_then(Value::as_str))), i);
        }
    }
    out
}

type Keys = BTreeSet<(String, String)>;

fn keys(list: &[(&str, &str)]) -> Keys {
    list.iter().map(|(a, d)| (a.to_string(), d.to_string())).collect()
}

/// What one write added to the evolution: (touched, copies, deletion records). A copy is
/// identical, apart from its instanceId, to an earlier record of the same attribute and dataset.
fn classify(earlier: &Recorded, now: &Recorded) -> (Keys, Keys, Keys) {
    let (mut touched, mut copies, mut deleted) = (Keys::new(), Keys::new(), Keys::new());
    for (id, (attr, dataset, body)) in now.iter().filter(|(id, _)| !earlier.contains_key(*id)) {
        let key = (attr.clone(), dataset.clone());
        let copy = earlier.values().any(|(a, d, b)| a == attr && d == dataset && b == body);
        let set = match (body.get("deletedAt").is_some(), copy) {
            (true, _) => &mut deleted,
            (false, true) => &mut copies,
            (false, false) => &mut touched,
        };
        assert!(set.insert(key), "one record per instance and write: {id}");
    }
    (touched, copies, deleted)
}

/// The proposed rule, from the entity before and after the write: an instance is touched when it
/// is new or differs, system members included, from its previous state with the same datasetId.
fn intended(before: &BTreeMap<(String, String), Value>, after: &BTreeMap<(String, String), Value>) -> Keys {
    after.iter().filter(|(k, v)| before.get(*k) != Some(*v)).map(|(k, _)| k.clone()).collect()
}

fn wind_d(dataset: &str, value: f64, hour: u32) -> Value {
    wind(Some(dataset), value, hour)
}

struct Step {
    name: &'static str,
    method: &'static str,
    uri: String,
    body: Option<Value>,
    status: StatusCode,
    touched: Keys,
    copies: Keys,
    deleted: Keys,
}

fn steps() -> Vec<Step> {
    let attrs = format!("/ngsi-ld/v1/entities/{ID}/attrs");
    let attr = format!("{attrs}/windSpeed");
    let (ok, multi) = (StatusCode::NO_CONTENT, StatusCode::MULTI_STATUS);
    let w = |d| ("windSpeed", d);
    // Copies are expected only under `CopySiblings`, the earlier behaviour.
    let copying = crate::intent::SIBLING_POLICY == crate::intent::SiblingPolicy::CopySiblings;
    let step = move |name, method, uri: String, body, status, touched: &[(&str, &str)], copies: &[(&str, &str)]| Step {
        name,
        method,
        uri,
        body,
        status,
        touched: keys(touched),
        copies: if copying { keys(copies) } else { Keys::new() },
        deleted: Keys::new(),
    };
    let heading = json!({"type": "Property", "value": "NW", "observedAt": at(6)});
    vec![
        step(
            "update lidar",
            "PATCH",
            attrs.clone(),
            Some(json!({"windSpeed": wind_d(LIDAR, 13.0, 7)})),
            ok,
            &[w("lidar")],
            &[w("default"), w("sodar")],
        ),
        step(
            "update lidar with the same value and observedAt",
            "PATCH",
            attrs.clone(),
            Some(json!({"windSpeed": wind_d(LIDAR, 13.0, 7)})),
            ok,
            &[w("lidar")],
            &[w("default"), w("sodar")],
        ),
        step(
            "merge sodar",
            "PATCH",
            format!("/ngsi-ld/v1/entities/{ID}"),
            Some(json!({"windSpeed": wind_d(SODAR, 14.0, 8)})),
            ok,
            &[w("sodar")],
            &[w("default"), w("lidar")],
        ),
        step(
            "partial attribute update of lidar",
            "PATCH",
            attr.clone(),
            Some(json!({"value": 15.0, "observedAt": at(8), "datasetId": LIDAR})),
            ok,
            &[w("lidar")],
            &[w("default"), w("sodar")],
        ),
        step(
            "replace attribute, default instance",
            "PUT",
            attr.clone(),
            Some(wind(None, 16.0, 9)),
            ok,
            &[w("default")],
            &[w("lidar"), w("sodar")],
        ),
        step(
            "append with noOverwrite on lidar",
            "POST",
            format!("{attrs}?options=noOverwrite"),
            Some(json!({"windSpeed": wind_d(LIDAR, 99.0, 9)})),
            multi,
            &[],
            &[],
        ),
        Step {
            deleted: keys(&[w("sodar")]),
            ..step(
                "delete sodar",
                "DELETE",
                format!("{attr}?datasetId={SODAR}"),
                None,
                ok,
                &[],
                &[w("default"), w("lidar")],
            )
        },
        step(
            "replace entity",
            "PUT",
            format!("/ngsi-ld/v1/entities/{ID}"),
            Some(json!({"type": "Mast", "windSpeed": [wind(None, 20.0, 10), wind_d(LIDAR, 21.0, 10)],
                "heading": heading})),
            ok,
            &[w("default"), w("lidar"), ("heading", "default")],
            &[],
        ),
    ]
}

/// An instance (by datasetId), an aggregation method and its (start hour, value) per period.
type Pinned = (Option<&'static str>, &'static str, Vec<(u32, f64)>);

async fn aggregated(app: &crate::http::App, id: &str, methods: &str) -> Value {
    let uri = format!(
        "/ngsi-ld/v1/temporal/entities/{id}?options=aggregatedValues&aggrMethods={methods}&aggrPeriodDuration=PT1H\
         &timerel=between&timeAt={}&endTimeAt={}",
        at(6),
        at(11)
    );
    let (status, body) = call(app, "GET", &uri, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

/// totalCount per period of the windSpeed instance with `dataset`, as (start hour, count).
fn counts(body: &Value, dataset: Option<&str>, method: &str) -> Vec<(u32, f64)> {
    let objects = match &body["windSpeed"] {
        Value::Array(items) => items.clone(),
        one => vec![one.clone()],
    };
    let object = objects.into_iter().find(|o| o.get("datasetId").and_then(Value::as_str) == dataset).unwrap();
    object[method]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| (t[1].as_str().unwrap()[11..13].parse().unwrap(), t[0].as_f64().unwrap()))
        .collect()
}

/// Records per (dataset, observedAt hour), with or without the copies.
fn per_hour(records: &Recorded, copies: &BTreeSet<String>, dataset: &str, with_copies: bool) -> Vec<(u32, f64)> {
    let mut out: BTreeMap<u32, f64> = BTreeMap::new();
    for (id, (attr, d, body)) in records {
        let Some(observed) = body.get("observedAt").and_then(Value::as_str) else { continue };
        if attr == "windSpeed" && d == dataset && (with_copies || !copies.contains(id)) {
            *out.entry(observed[11..13].parse().unwrap()).or_default() += 1.0;
        }
    }
    out.into_iter().collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn touched_instances_and_sibling_copies_are_told_apart_by_write_intent() {
    let (app, _db) = app();
    let entity = json!({"id": ID, "type": "Mast",
        "windSpeed": [wind(None, 10.0, 6), wind_d(LIDAR, 11.0, 6), wind_d(SODAR, 12.0, 6)],
        "heading": {"type": "Property", "value": "NW", "observedAt": at(6)}});
    assert_eq!(call(&app, "POST", "/ngsi-ld/v1/entities", Some(entity)).await.0, StatusCode::CREATED);
    let early = aggregated(&app, ID, "totalCount").await;
    assert_eq!(counts(&early, None, "totalCount"), vec![(6, 1.0)], "{early}");

    let mut history = recorded(&app, ID).await;
    let mut copy_ids = BTreeSet::new();
    for step in steps() {
        let before = current(&app).await;
        let (status, body) = call(&app, step.method, &step.uri, step.body.clone()).await;
        assert_eq!(status, step.status, "{}: {body}", step.name);
        let after = current(&app).await;
        let now = recorded(&app, ID).await;
        // Earlier records keep their instanceIds and their content.
        for (id, record) in &history {
            assert_eq!(now.get(id), Some(record), "{}: earlier record {id} changed", step.name);
        }
        let (touched, copies, deleted) = classify(&history, &now);
        assert_eq!(touched, step.touched, "{}: touched", step.name);
        assert_eq!(copies, step.copies, "{}: copies", step.name);
        assert_eq!(deleted, step.deleted, "{}: deletion records", step.name);
        // The write's intent, read from the entity before and after without comparing values,
        // is exactly the touched set (heading is never written outside the replacement).
        assert_eq!(intended(&before, &after), step.touched, "{}: intent", step.name);
        let added = now.keys().filter(|id| !history.contains_key(*id));
        copy_ids.extend(added.filter(|id| copies.contains(&(now[*id].0.clone(), now[*id].1.clone()))).cloned());
        history = now;
    }

    // Aggregation over observedAt hours. Copies carry their sibling's observedAt, so they land in
    // the sibling's earlier period: the default instance's 06:00 hour, 1 just after creation, now
    // counts five updates and sums 50 for one value of 10.
    let body = aggregated(&app, ID, "totalCount,sum").await;
    let copied: [Pinned; 4] = [
        (None, "totalCount", vec![(6, 5.0), (9, 2.0), (10, 1.0)]),
        (None, "sum", vec![(6, 50.0), (9, 32.0), (10, 20.0)]),
        (Some(LIDAR), "totalCount", vec![(6, 1.0), (7, 3.0), (8, 3.0), (10, 1.0)]),
        (Some(SODAR), "totalCount", vec![(6, 3.0), (8, 3.0)]),
    ];
    // Touched instances only: totalCount is the number of writes to each instance per hour (the
    // same-value rewrite of lidar at 07:00 is a write), and sum adds each written value once.
    let touched_only: [Pinned; 4] = [
        (None, "totalCount", vec![(6, 1.0), (9, 1.0), (10, 1.0)]),
        (None, "sum", vec![(6, 10.0), (9, 16.0), (10, 20.0)]),
        (Some(LIDAR), "totalCount", vec![(6, 1.0), (7, 2.0), (8, 1.0), (10, 1.0)]),
        (Some(SODAR), "totalCount", vec![(6, 1.0), (8, 1.0)]),
    ];
    let pinned =
        if crate::intent::SIBLING_POLICY == crate::intent::SiblingPolicy::CopySiblings { copied } else { touched_only };
    for (dataset, method, expected) in pinned {
        assert_eq!(counts(&body, dataset, method), expected, "{method} of {dataset:?}: {body}");
    }
    // The API's totalCount is every record, copies included; without them it is the number of
    // writes to each instance, the same-value rewrite of lidar at 07:00 counted as one.
    for (dataset, label) in [(None, "default"), (Some(LIDAR), "lidar"), (Some(SODAR), "sodar")] {
        assert_eq!(counts(&body, dataset, "totalCount"), per_hour(&history, &copy_ids, label, true), "{label}");
    }
    let without = |label| per_hour(&history, &copy_ids, label, false);
    assert_eq!(without("default"), vec![(6, 1.0), (9, 1.0), (10, 1.0)]);
    assert_eq!(without("lidar"), vec![(6, 1.0), (7, 2.0), (8, 1.0), (10, 1.0)]);
    assert_eq!(without("sodar"), vec![(6, 1.0), (8, 1.0)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_temporal_api_records_what_it_is_given() {
    // Provisioning (and so any import or replay through the temporal API) is not a core write:
    // two data points identical in value, observedAt and dataset are both kept and both counted,
    // with system times the store assigns. Identity in stored history therefore does not mark a
    // copy; only the core write path, which sees the entity before and after, can tell.
    let (app, _db) = app();
    let id = "urn:ngsi-ld:Mast:import";
    let evolution = json!({"id": id, "type": "Mast",
        "windSpeed": [wind(None, 10.0, 6), wind(None, 10.0, 6), wind_d(LIDAR, 11.0, 6)]});
    let (status, body) = call(&app, "POST", "/ngsi-ld/v1/temporal/entities", Some(evolution)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let more = json!({"windSpeed": [wind_d(LIDAR, 11.0, 6)]});
    let (status, body) = call(&app, "POST", &format!("/ngsi-ld/v1/temporal/entities/{id}/attrs"), Some(more)).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let records = recorded(&app, id).await;
    assert_eq!(records.len(), 4, "{records:?}");
    let defaults: Vec<&Value> = records.values().filter(|r| r.1 == "default").map(|r| &r.2).collect();
    assert_eq!(defaults.len(), 2);
    assert_eq!(defaults[0], defaults[1], "identical apart from instanceId, and both kept");
    let body = aggregated(&app, id, "totalCount").await;
    assert_eq!(counts(&body, None, "totalCount"), vec![(6, 2.0)], "{body}");
    assert_eq!(counts(&body, Some(LIDAR), "totalCount"), vec![(6, 2.0)], "{body}");
}
