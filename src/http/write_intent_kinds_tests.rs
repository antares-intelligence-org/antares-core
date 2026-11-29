//! Eight fixed-clock tests of what a core API write records (docs/STORAGE.md, "Write intent") and
//! reports (docs/COMPATIBILITY.md, "Which attributes an UpdateResult lists"), one per case the
//! ledger's acceptance slice did not yet pin over HTTP: a Null that matches nothing, a partly
//! skipped noOverwrite append, LanguageProperty, Replace Entity pruning, VocabProperty and
//! JsonProperty deletion, a merge that changes nothing, and Purge with drop and keep.
//!
//! Every clock reading returns one instant, so a same-value write in that instant leaves the
//! entity byte-identical and only the ledger can tell it was a write; every record a write adds
//! must carry that instant. Synthetic beacons under example.invalid; in-process SQLite, no socket.

use super::write_intent_tests::{Db, fresh_db, list};
use crate::config::Limits;
use crate::intent::{SIBLING_POLICY, SiblingPolicy};
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::{SqliteStore, sqlite::SqliteOptions};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const CONTEXT: &str = "https://contexts.example.invalid/beacons.jsonld";
const VOCAB: &str = "https://beacons.example.invalid/v#";
const AT: &str = "2027-02-03T04:05:06.000007Z";
const FOG: &str = "urn:ngsi-ld:Dataset:fog";
const NIGHT: &str = "urn:ngsi-ld:Dataset:night";
const MANUAL: &str = "urn:ngsi-ld:Dataset:manual";
const ATTRS: [&str; 4] = ["beam", "motto", "mode", "spec"];
const NULL: &str = "urn:ngsi-ld:null";

fn app() -> (crate::http::App, Db) {
    let db = fresh_db();
    let options = SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: Duration::from_secs(30) };
    let store = Arc::new(SqliteStore::open(&db.0, options).unwrap());
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    let context: Map<String, Value> = ["Beacon", "beam", "motto", "mode", "spec", "Idle", "Sweep"]
        .iter()
        .map(|t| (t.to_string(), json!(format!("{VOCAB}{t}"))))
        .collect();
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

fn beacon(n: u32) -> String {
    format!("urn:ngsi-ld:Beacon:kinds{n}")
}

fn beam(dataset: Option<&str>, value: f64) -> Value {
    let mut i = json!({"type": "Property", "value": value, "observedAt": "2027-02-01T00:00:00Z"});
    if let Some(d) = dataset {
        i["datasetId"] = json!(d);
    }
    i
}

fn with_dataset(mut i: Value, dataset: Option<&str>) -> Value {
    if let Some(d) = dataset {
        i["datasetId"] = json!(d);
    }
    i
}

fn motto(dataset: Option<&str>, text: &str) -> Value {
    with_dataset(json!({"type": "LanguageProperty", "languageMap": {"en": text}}), dataset)
}

fn mode(dataset: Option<&str>, term: &str) -> Value {
    with_dataset(json!({"type": "VocabProperty", "vocab": term}), dataset)
}

fn spec(rpm: u32) -> Value {
    json!({"type": "JsonProperty", "json": {"rpm": rpm, "lens": ["fresnel"]}})
}

async fn ok(app: &crate::http::App, method: &str, uri: &str, body: Option<Value>, want: StatusCode) -> Value {
    let (status, out) = call(app, method, uri, body).await;
    assert_eq!(status, want, "{method} {uri}: {out}");
    out
}

async fn create(app: &crate::http::App, body: Value) {
    ok(app, "POST", "/ngsi-ld/v1/entities", Some(body), StatusCode::CREATED).await;
}

async fn current(app: &crate::http::App, id: &str) -> Value {
    ok(app, "GET", &format!("/ngsi-ld/v1/entities/{id}?options=sysAttrs"), None, StatusCode::OK).await
}

/// Every record of the evolution, by instanceId: ("attr/dataset", record).
async fn history(app: &crate::http::App, id: &str) -> BTreeMap<String, (String, Value)> {
    let body =
        ok(app, "GET", &format!("/ngsi-ld/v1/temporal/entities/{id}?options=sysAttrs"), None, StatusCode::OK).await;
    let mut out = BTreeMap::new();
    for attr in ATTRS {
        for r in list(&body[attr]) {
            let ds = r.get("datasetId").and_then(Value::as_str).and_then(|d| d.rsplit(':').next()).unwrap_or("default");
            out.insert(r["instanceId"].as_str().unwrap().to_string(), (format!("{attr}/{ds}"), r));
        }
    }
    out
}

/// What one request added to the evolution of `id`: "attr/dataset" to its new records. Each new
/// record carries the one clock reading, as modifiedAt (and deletedAt for a deletion record).
async fn added(
    app: &crate::http::App,
    id: &str,
    method: &str,
    uri: &str,
    body: Option<Value>,
    want: StatusCode,
) -> (BTreeMap<String, Vec<Value>>, Value) {
    let before = history(app, id).await;
    let out = ok(app, method, uri, body, want).await;
    let mut new: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for (instance, (key, record)) in history(app, id).await {
        if !before.contains_key(&instance) {
            assert_eq!(record["modifiedAt"], AT, "{key}: one clock reading stamps the record: {record}");
            if let Some(deleted) = record.get("deletedAt") {
                assert_eq!(deleted, AT, "{key}: {record}");
            }
            new.entry(key).or_default().push(record);
        }
    }
    (new, out)
}

fn keys(added: &BTreeMap<String, Vec<Value>>) -> BTreeMap<String, usize> {
    added.iter().map(|(k, v)| (k.clone(), v.len())).collect()
}

fn counts(list: &[(&str, usize)]) -> BTreeMap<String, usize> {
    list.iter().map(|(k, n)| (k.to_string(), *n)).collect()
}

/// `touched`, plus one copy of each of `siblings` under CopySiblings.
fn with_copies(touched: &[(&str, usize)], siblings: &[&str]) -> BTreeMap<String, usize> {
    let mut out = counts(touched);
    if SIBLING_POLICY == SiblingPolicy::CopySiblings {
        for s in siblings {
            *out.entry(s.to_string()).or_insert(0) += 1;
        }
    }
    out
}

fn is_deletion(record: &Value) -> bool {
    record.get("deletedAt").is_some()
}

/// 1. Update Attributes with a Null that matches no instance writes nothing, records nothing and
/// answers 204, alone or in a batch; next to a value for another instance, only that value is
/// recorded.
#[tokio::test(flavor = "multi_thread")]
async fn a_null_that_matches_nothing_records_nothing() {
    let (app, _db) = app();
    let id = beacon(1);
    create(&app, json!({"id": id, "type": "Beacon", "beam": beam(None, 3.0)})).await;
    let attrs = format!("/ngsi-ld/v1/entities/{id}/attrs");
    let null_fog = json!({"beam": {"type": "Property", "value": NULL, "datasetId": FOG}});
    let (new, _) = added(&app, &id, "PATCH", &attrs, Some(null_fog.clone()), StatusCode::NO_CONTENT).await;
    assert!(new.is_empty(), "nothing deleted, nothing recorded: {new:?}");
    let mut element = null_fog.clone();
    element["id"] = json!(id);
    element["type"] = json!("Beacon");
    let (new, out) =
        added(&app, &id, "POST", "/ngsi-ld/v1/entityOperations/update", Some(json!([element])), StatusCode::NO_CONTENT)
            .await;
    assert!(new.is_empty() && out.is_null(), "batch: a success with nothing recorded: {new:?} {out}");
    let mixed = json!({"beam": [{"type": "Property", "value": NULL, "datasetId": FOG}, beam(None, 4.0)]});
    let (new, _) = added(&app, &id, "PATCH", &attrs, Some(mixed), StatusCode::NO_CONTENT).await;
    assert_eq!(keys(&new), counts(&[("beam/default", 1)]), "only the written value");
}

/// 2. Append with noOverwrite that writes one instance and skips another: 207 names the attribute
/// in updated and in notUpdated (with the skipped instance named), and only the written instance
/// is recorded.
#[tokio::test(flavor = "multi_thread")]
async fn a_partly_skipped_append_is_reported_in_both_lists_and_records_what_it_wrote() {
    let (app, _db) = app();
    let id = beacon(2);
    create(&app, json!({"id": id, "type": "Beacon", "beam": beam(None, 3.0)})).await;
    let uri = format!("/ngsi-ld/v1/entities/{id}/attrs?options=noOverwrite");
    let body = json!({"beam": [beam(None, 9.0), beam(Some(FOG), 5.0)]});
    let (new, out) = added(&app, &id, "POST", &uri, Some(body), StatusCode::MULTI_STATUS).await;
    let name = format!("{VOCAB}beam");
    assert_eq!(out["updated"], json!([name]), "{out}");
    assert_eq!(out["notUpdated"].as_array().unwrap().len(), 1, "{out}");
    assert_eq!(out["notUpdated"][0]["attributeName"], json!(name), "{out}");
    let reason = out["notUpdated"][0]["reason"].as_str().unwrap();
    assert!(reason.ends_with("skipped: the default instance"), "{reason}");
    assert_eq!(keys(&new), with_copies(&[("beam/fog", 1)], &["beam/default"]));
    assert_eq!(current(&app, &id).await["beam"][0]["value"], json!(3.0), "the default instance is untouched");
}

/// 3. LanguageProperty: a same-value rewrite in the same instant is recorded though the entity is
/// byte-identical; a languageMap Null on one dataset instance adds one LanguageProperty deletion
/// record and nothing for the default instance.
#[tokio::test(flavor = "multi_thread")]
async fn a_language_property_rewrite_and_deletion_are_recorded_with_their_type() {
    let (app, _db) = app();
    let id = beacon(3);
    create(
        &app,
        json!({"id": id, "type": "Beacon", "motto": [motto(None, "keep watch"), motto(Some(NIGHT), "quiet")]}),
    )
    .await;
    let attrs = format!("/ngsi-ld/v1/entities/{id}/attrs");
    let state = current(&app, &id).await;
    let (new, _) =
        added(&app, &id, "PATCH", &attrs, Some(json!({"motto": motto(None, "keep watch")})), StatusCode::NO_CONTENT)
            .await;
    assert_eq!(current(&app, &id).await, state, "byte-identical after the rewrite");
    assert_eq!(keys(&new), with_copies(&[("motto/default", 1)], &["motto/night"]));
    assert_eq!(new["motto/default"][0]["type"], "LanguageProperty");
    assert_eq!(new["motto/default"][0]["languageMap"], json!({"en": "keep watch"}));

    let null_night = json!({"motto": {"type": "LanguageProperty", "languageMap": {"@none": NULL}, "datasetId": NIGHT}});
    let (new, _) = added(&app, &id, "PATCH", &attrs, Some(null_night), StatusCode::NO_CONTENT).await;
    assert_eq!(keys(&new), with_copies(&[("motto/night", 1)], &["motto/default"]));
    let record = &new["motto/night"][0];
    assert!(is_deletion(record), "{record}");
    assert_eq!(record["type"], "LanguageProperty", "{record}");
    assert!(record.get("value").is_none(), "a LanguageProperty deletion has no value: {record}");
    assert!(record["languageMap"].to_string().contains(NULL), "{record}");
}

/// 4. Replace Entity prunes what the replacement omits: a deletion record for each earlier
/// instance it lacks (a dataset instance and three attributes of other kinds), a write for each
/// instance it holds.
#[tokio::test(flavor = "multi_thread")]
async fn replace_entity_records_a_deletion_for_each_pruned_instance() {
    let (app, _db) = app();
    let id = beacon(4);
    create(
        &app,
        json!({"id": id, "type": "Beacon", "beam": [beam(None, 3.0), beam(Some(FOG), 5.0)],
               "mode": mode(None, "Idle"), "spec": spec(12)}),
    )
    .await;
    let replacement = json!({"id": id, "type": "Beacon", "beam": beam(Some(FOG), 6.0),
                             "motto": motto(None, "new light")});
    let (new, _) =
        added(&app, &id, "PUT", &format!("/ngsi-ld/v1/entities/{id}"), Some(replacement), StatusCode::NO_CONTENT).await;
    assert_eq!(
        keys(&new),
        counts(&[("beam/fog", 1), ("motto/default", 1), ("beam/default", 1), ("mode/default", 1), ("spec/default", 1)])
    );
    for key in ["beam/default", "mode/default", "spec/default"] {
        assert!(is_deletion(&new[key][0]), "{key} pruned: {:?}", new[key]);
    }
    assert!(!is_deletion(&new["beam/fog"][0]) && !is_deletion(&new["motto/default"][0]));
    assert_eq!(new["mode/default"][0]["type"], "VocabProperty");
    assert_eq!(new["spec/default"][0]["type"], "JsonProperty");
    let after = current(&app, &id).await;
    assert!(after.get("mode").is_none() && after.get("spec").is_none(), "{after}");
}

/// 5. Deleting one VocabProperty dataset instance adds one VocabProperty deletion record and
/// nothing for the default instance. The record carries NGSI-LD Null in `value`, the encoding
/// docs/COMPATIBILITY.md notes as differing from clause 4.5.20; pinned here, not endorsed.
#[tokio::test(flavor = "multi_thread")]
async fn a_vocab_property_deletion_adds_one_record_and_none_for_its_sibling() {
    let (app, _db) = app();
    let id = beacon(5);
    create(&app, json!({"id": id, "type": "Beacon", "mode": [mode(None, "Idle"), mode(Some(MANUAL), "Sweep")]})).await;
    let uri = format!("/ngsi-ld/v1/entities/{id}/attrs/mode?datasetId={MANUAL}");
    let (new, _) = added(&app, &id, "DELETE", &uri, None, StatusCode::NO_CONTENT).await;
    assert_eq!(keys(&new), with_copies(&[("mode/manual", 1)], &["mode/default"]));
    let record = &new["mode/manual"][0];
    assert!(is_deletion(record), "{record}");
    assert_eq!(record["type"], "VocabProperty", "{record}");
    assert_eq!(record["value"], NULL, "today's encoding: {record}");
    assert_eq!(current(&app, &id).await["mode"]["vocab"], "Idle", "the default instance is untouched");
}

/// 6. Merge Entity with a JsonProperty Null adds one JsonProperty deletion record and nothing for
/// the entity's other attributes (same encoding note as test 5, clause 4.5.24).
#[tokio::test(flavor = "multi_thread")]
async fn a_json_property_deletion_by_merge_adds_one_record() {
    let (app, _db) = app();
    let id = beacon(6);
    create(&app, json!({"id": id, "type": "Beacon", "spec": spec(12), "beam": beam(None, 3.0)})).await;
    let null_spec = json!({"spec": {"type": "JsonProperty", "json": NULL}});
    let (new, _) =
        added(&app, &id, "PATCH", &format!("/ngsi-ld/v1/entities/{id}"), Some(null_spec), StatusCode::NO_CONTENT).await;
    assert_eq!(keys(&new), counts(&[("spec/default", 1)]));
    let record = &new["spec/default"][0];
    assert!(is_deletion(record), "{record}");
    assert_eq!(record["type"], "JsonProperty", "{record}");
    assert_eq!(record["value"], NULL, "today's encoding: {record}");
    assert!(current(&app, &id).await.get("spec").is_none());
}

/// 7. A Merge Entity patch that changes nothing, in the same instant as the state it patches,
/// leaves the entity byte-identical and is still recorded once.
#[tokio::test(flavor = "multi_thread")]
async fn a_merge_that_changes_nothing_is_still_a_recorded_write() {
    let (app, _db) = app();
    let id = beacon(7);
    create(&app, json!({"id": id, "type": "Beacon", "beam": [beam(None, 3.0), beam(Some(FOG), 5.0)]})).await;
    let state = current(&app, &id).await;
    let (new, _) = added(
        &app,
        &id,
        "PATCH",
        &format!("/ngsi-ld/v1/entities/{id}"),
        Some(json!({"beam": beam(None, 3.0)})),
        StatusCode::NO_CONTENT,
    )
    .await;
    assert_eq!(current(&app, &id).await, state, "byte-identical");
    assert_eq!(keys(&new), with_copies(&[("beam/default", 1)], &["beam/fog"]));
    assert_eq!(new["beam/default"][0]["value"], json!(3.0));
}

/// 8. Purge Entities with drop, then keep: each beacon records a deletion only for what was
/// removed from it, and a beacon that loses nothing records nothing.
#[tokio::test(flavor = "multi_thread")]
async fn purge_records_deletions_only_for_what_it_removed() {
    let (app, _db) = app();
    let (full, bare) = (beacon(80), beacon(81));
    create(
        &app,
        json!({"id": full, "type": "Beacon", "beam": beam(None, 3.0), "mode": mode(None, "Idle"), "spec": spec(4)}),
    )
    .await;
    create(&app, json!({"id": bare, "type": "Beacon", "beam": beam(None, 1.0)})).await;
    for (query, from_full) in [("drop=mode", "mode/default"), ("keep=beam", "spec/default")] {
        let (before_full, before_bare) = (history(&app, &full).await, history(&app, &bare).await);
        ok(&app, "DELETE", &format!("/ngsi-ld/v1/entities?type=Beacon&{query}"), None, StatusCode::NO_CONTENT).await;
        let after_full = history(&app, &full).await;
        let new: Vec<&(String, Value)> =
            after_full.iter().filter(|(i, _)| !before_full.contains_key(*i)).map(|(_, r)| r).collect();
        assert_eq!(new.len(), 1, "{query}: {new:?}");
        assert_eq!(new[0].0, from_full, "{query}");
        assert!(is_deletion(&new[0].1) && new[0].1["deletedAt"] == AT, "{query}: {:?}", new[0].1);
        assert_eq!(history(&app, &bare).await, before_bare, "{query}: nothing removed, nothing recorded");
    }
    let after = current(&app, &full).await;
    assert!(after.get("beam").is_some() && after.get("mode").is_none() && after.get("spec").is_none(), "{after}");
}
