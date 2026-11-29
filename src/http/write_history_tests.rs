//! An acknowledged write is in the history (docs/STORAGE.md), also when it rewrites an attribute
//! instance with its current value in the same microsecond as the state it replaces. The entity
//! is then byte for byte unchanged, so comparing it before and after finds nothing to record; the
//! write is recorded because the operation reports what it wrote (its ledger, `crate::intent`).
//! Untouched sibling instances follow `intent::SIBLING_POLICY`: touched-only records none of them,
//! `CopySiblings` records each again as a copy (`sibling_history_tests`). A scripted clock fixes
//! every write at one time.
//! Synthetic wind masts; in-process SQLite, no socket.

use super::write_clock_tests::{LIDAR, app_with, call, mast, wind};
use axum::http::StatusCode;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const SODAR: &str = "urn:ngsi-ld:Dataset:sodar";
const T0: &str = "2026-06-01T12:00:00.000000Z";

fn label(dataset: Option<&str>) -> String {
    dataset.and_then(|d| d.rsplit(':').next()).unwrap_or("default").to_string()
}

/// The records of an evolution: instanceId to "attribute/dataset".
async fn records(app: &crate::http::App, id: &str) -> BTreeMap<String, String> {
    let (status, body) = call(app, "GET", &format!("/ngsi-ld/v1/temporal/entities/{id}?options=sysAttrs"), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut out = BTreeMap::new();
    for attr in ["windSpeed", "heading"] {
        let items = match &body[attr] {
            Value::Array(items) => items.clone(),
            Value::Null => Vec::new(),
            one => vec![one.clone()],
        };
        for i in items {
            let key = format!("{attr}/{}", label(i.get("datasetId").and_then(Value::as_str)));
            out.insert(i["instanceId"].as_str().unwrap().to_string(), key);
        }
    }
    out
}

/// What one request added to the evolution of `id`, by "attribute/dataset".
async fn added(
    app: &crate::http::App,
    id: &str,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> BTreeMap<String, usize> {
    let earlier = records(app, id).await;
    let (status, out) = call(app, method, uri, body).await;
    assert!(status.is_success(), "{method} {uri}: {status} {out}");
    let mut counts = BTreeMap::new();
    for (instance, key) in records(app, id).await {
        if !earlier.contains_key(&instance) {
            *counts.entry(key).or_insert(0) += 1;
        }
    }
    counts
}

fn counts(list: &[(&str, usize)]) -> BTreeMap<String, usize> {
    list.iter().map(|(k, n)| (k.to_string(), *n)).collect()
}

/// `touched`, plus one copy of each of `siblings` when the policy copies untouched siblings.
fn with_copies(touched: &[(&str, usize)], siblings: &[&str]) -> BTreeMap<String, usize> {
    let mut out = counts(touched);
    if crate::intent::SIBLING_POLICY == crate::intent::SiblingPolicy::CopySiblings {
        for s in siblings {
            *out.entry(s.to_string()).or_insert(0) += 1;
        }
    }
    out
}

fn fixed_clock() -> (crate::http::App, super::write_clock_tests::Db) {
    app_with(|_| Box::new(|| T0.to_string()))
}

#[tokio::test]
async fn a_same_value_rewrite_in_the_same_microsecond_is_recorded_by_every_core_write() {
    let (app, _db) = fixed_clock();
    let same = || json!({"windSpeed": wind(Some(LIDAR), 7.0)});
    let lidar_and_copy = with_copies(&[("windSpeed/lidar", 1)], &["windSpeed/default"]);
    let everything = counts(&[("windSpeed/default", 1), ("windSpeed/lidar", 1), ("heading/default", 1)]);
    type Case = (&'static str, &'static str, fn(&str) -> String, fn(&str) -> Value, bool);
    let cases: Vec<Case> = vec![
        ("update attributes", "PATCH", |id| format!("/ngsi-ld/v1/entities/{id}/attrs"), |_| json!(null), false),
        ("append attributes", "POST", |id| format!("/ngsi-ld/v1/entities/{id}/attrs"), |_| json!(null), false),
        ("merge entity", "PATCH", |id| format!("/ngsi-ld/v1/entities/{id}"), |_| json!(null), false),
        (
            "partial attribute update",
            "PATCH",
            |id| format!("/ngsi-ld/v1/entities/{id}/attrs/windSpeed"),
            |_| wind(Some(LIDAR), 7.0),
            false,
        ),
        (
            "replace attribute",
            "PUT",
            |id| format!("/ngsi-ld/v1/entities/{id}/attrs/windSpeed"),
            |_| wind(Some(LIDAR), 7.0),
            false,
        ),
        (
            "batch upsert, update",
            "POST",
            |_| "/ngsi-ld/v1/entityOperations/upsert?options=update".into(),
            |id| json!([{"id": id, "type": "Mast", "windSpeed": wind(Some(LIDAR), 7.0)}]),
            false,
        ),
        (
            "batch update",
            "POST",
            |_| "/ngsi-ld/v1/entityOperations/update".into(),
            |id| json!([{"id": id, "type": "Mast", "windSpeed": wind(Some(LIDAR), 7.0)}]),
            false,
        ),
        (
            "batch merge",
            "POST",
            |_| "/ngsi-ld/v1/entityOperations/merge".into(),
            |id| json!([{"id": id, "type": "Mast", "windSpeed": wind(Some(LIDAR), 7.0)}]),
            false,
        ),
        ("replace entity", "PUT", |id| format!("/ngsi-ld/v1/entities/{id}"), |id| mast(id), true),
        (
            "batch upsert, replace",
            "POST",
            |_| "/ngsi-ld/v1/entityOperations/upsert?options=replace".into(),
            |id| json!([mast(id)]),
            true,
        ),
    ];
    let mut wrong = Vec::new();
    for (n, (name, method, uri, body, whole)) in cases.into_iter().enumerate() {
        let id = format!("urn:ngsi-ld:Mast:same{n}");
        assert_eq!(call(&app, "POST", "/ngsi-ld/v1/entities", Some(mast(&id))).await.0, StatusCode::CREATED);
        let payload = match body(&id) {
            Value::Null => same(),
            other => other,
        };
        let got = added(&app, &id, method, &uri(&id), Some(payload)).await;
        let want = if whole { &everything } else { &lidar_and_copy };
        if &got != want {
            wrong.push(format!("{name}: recorded {got:?}, want {want:?}"));
        }
    }
    // The rewrite is recorded, and copies of its untouched siblings only under CopySiblings.
    assert!(wrong.is_empty(), "same-value rewrites in one microsecond:\n{}", wrong.join("\n"));
}

#[tokio::test]
async fn writes_that_put_no_instance_record_nothing_at_one_time() {
    let (app, _db) = fixed_clock();
    assert_eq!(
        call(&app, "POST", "/ngsi-ld/v1/entities", Some(mast("urn:ngsi-ld:Mast:g1"))).await.0,
        StatusCode::CREATED
    );
    let e = "/ngsi-ld/v1/entities/urn:ngsi-ld:Mast:g1";
    let null_sodar = json!({"windSpeed": {"type": "Property", "value": "urn:ngsi-ld:null", "datasetId": SODAR}});
    let id = "urn:ngsi-ld:Mast:g1";
    assert_eq!(
        added(&app, id, "PATCH", e, Some(null_sodar.clone())).await,
        counts(&[]),
        "merge Null, no such instance"
    );
    assert_eq!(
        added(&app, id, "PATCH", &format!("{e}/attrs"), Some(null_sodar)).await,
        counts(&[]),
        "update Null, no such instance"
    );
    let existing = json!({"windSpeed": wind(None, 11.0)});
    assert_eq!(
        added(&app, id, "POST", &format!("{e}/attrs?options=noOverwrite"), Some(existing)).await,
        counts(&[]),
        "noOverwrite skipped every instance"
    );
    let new_one = json!({"windSpeed": [wind(None, 11.0), wind(Some(SODAR), 5.0)]});
    assert_eq!(
        added(&app, id, "POST", &format!("{e}/attrs?options=noOverwrite"), Some(new_one)).await,
        with_copies(&[("windSpeed/sodar", 1)], &["windSpeed/default", "windSpeed/lidar"]),
        "noOverwrite wrote sodar: recorded; its siblings are copied only under CopySiblings"
    );
}

#[tokio::test]
async fn at_distinct_times_the_records_follow_the_sibling_policy() {
    let n = Arc::new(AtomicUsize::new(0));
    let (app, _db) = app_with(move |_| {
        let n = n.clone();
        Box::new(move || format!("2026-06-01T12:00:00.{:06}Z", n.fetch_add(1, Ordering::SeqCst) + 1))
    });
    let id = "urn:ngsi-ld:Mast:d1";
    let e = format!("/ngsi-ld/v1/entities/{id}");
    assert_eq!(call(&app, "POST", "/ngsi-ld/v1/entities", Some(mast(id))).await.0, StatusCode::CREATED);
    let lidar = json!({"windSpeed": wind(Some(LIDAR), 7.0)});
    assert_eq!(
        added(&app, id, "PATCH", &format!("{e}/attrs"), Some(lidar)).await,
        with_copies(&[("windSpeed/lidar", 1)], &["windSpeed/default"])
    );
    assert_eq!(
        added(&app, id, "DELETE", &format!("{e}/attrs/windSpeed?datasetId={LIDAR}"), None).await,
        with_copies(&[("windSpeed/lidar", 1)], &["windSpeed/default"]),
        "a deletion record for lidar, and a copy of default only under CopySiblings"
    );
    let keys: BTreeSet<String> = records(&app, id).await.into_values().collect();
    assert!(keys.contains("heading/default"));
}
