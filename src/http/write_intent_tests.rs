//! Acceptance slice for temporal write intent (docs/STORAGE.md, "Write intent"). Black-box over
//! the HTTP API, in-process (no socket), on a private SQLite file, with a scripted clock injected
//! through `AppState::with_clock`, so that equal and backward clock readings are deterministic.
//! It checks what an acknowledged core API write adds to the temporal evolution:
//! - clock ties: writes stamped with the same microsecond are all recorded, in write order, even
//!   a same-value rewrite that leaves the entity byte-identical;
//! - clock backsteps: a write stamped earlier than the state it replaces is recorded with the
//!   reading the broker took, and earlier records keep their content and instanceId;
//! - a partial noOverwrite batch: written instances are recorded, skipped ones are not;
//! - deleted against untouched instances: a deletion adds one deletion record and nothing for
//!   the instances the write did not touch (under `CopySiblings`, the earlier behaviour);
//! - one clock reading per write, taken under the write gate, stamps everything the write makes.
//!
//! Synthetic wind masts.

use crate::config::Limits;
use crate::intent::{SIBLING_POLICY, SiblingPolicy};
use crate::ld::Ld;
use crate::state::{AppState, Clock};
use crate::store::{SqliteStore, sqlite::SqliteOptions};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Map, Value, json};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tower::ServiceExt;

pub(super) const CONTEXT: &str = "https://contexts.example.invalid/intent.jsonld";
pub(super) const LIDAR: &str = "urn:ngsi-ld:Dataset:lidar";
pub(super) const SODAR: &str = "urn:ngsi-ld:Dataset:sodar";
pub(super) const T: &str = "2026-06-01T12:00:00.000000Z";
pub(super) const T_BACK: &str = "2026-06-01T11:59:59.000000Z";
pub(super) const EPOCH: &str = "2000-01-01T00:00:00Z";

/// A clock that returns queued readings in order and then repeats the last one, counting reads.
#[derive(Clone)]
pub(super) struct Scripted(pub(super) Arc<Mutex<(VecDeque<String>, String, usize)>>);

impl Scripted {
    pub(super) fn new(first: &str) -> Self {
        Self(Arc::new(Mutex::new((VecDeque::new(), first.to_string(), 0))))
    }
    pub(super) fn next(&self, readings: &[&str]) {
        self.0.lock().unwrap().0.extend(readings.iter().map(|r| r.to_string()));
    }
    pub(super) fn reads(&self) -> usize {
        self.0.lock().unwrap().2
    }
    pub(super) fn clock(&self) -> Clock {
        let me = self.clone();
        Arc::new(move || {
            let mut g = me.0.lock().unwrap();
            g.2 += 1;
            if let Some(n) = g.0.pop_front() {
                g.1 = n;
            }
            g.1.clone()
        })
    }
}

pub(super) struct Db(pub(super) PathBuf);
impl Drop for Db {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
        }
    }
}

pub(super) fn fresh_db() -> Db {
    Db(std::env::temp_dir().join(format!("antares-intent-{}.db", uuid::Uuid::new_v4())))
}

pub(super) fn app(clock: &Scripted) -> (crate::http::App, Db) {
    let db = fresh_db();
    let app = app_at(&db.0, clock.clock(), SIBLING_POLICY);
    (app, db)
}

/// The broker over the SQLite file at `path` with `clock` and a sibling policy.
pub(super) fn app_at(path: &std::path::Path, clock: Clock, policy: SiblingPolicy) -> crate::http::App {
    let options = SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: Duration::from_secs(30) };
    let store = Arc::new(SqliteStore::open(path, options).unwrap());
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    let context: Map<String, Value> = ["Mast", "windSpeed", "heading"]
        .iter()
        .map(|t| (t.to_string(), json!(format!("https://vocab.example.invalid/intent#{t}"))))
        .collect();
    ld.loader().insert(CONTEXT, json!({"@context": context}));
    let state = AppState::new(ld, store, "http://localhost".into(), Limits::default(), true)
        .with_clock(move || clock())
        .with_sibling_policy(policy);
    crate::http::app(state)
}

pub(super) async fn call(app: &crate::http::App, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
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

pub(super) fn wind(dataset: Option<&str>, value: f64, hour: u32) -> Value {
    let mut i = json!({"type": "Property", "value": value, "observedAt": format!("2026-06-01T{hour:02}:00:00Z")});
    if let Some(d) = dataset {
        i["datasetId"] = json!(d);
    }
    i
}

pub(super) fn mast(n: u32) -> String {
    format!("urn:ngsi-ld:Mast:intent{n}")
}

pub(super) fn list(v: &Value) -> Vec<Value> {
    match v {
        Value::Array(items) => items.clone(),
        Value::Null => Vec::new(),
        one => vec![one.clone()],
    }
}

/// The windSpeed records of one dataset (None: the default instance), in the order served.
pub(super) async fn records(app: &crate::http::App, id: &str, dataset: Option<&str>, query: &str) -> Vec<Value> {
    let uri = format!("/ngsi-ld/v1/temporal/entities/{id}?attrs=windSpeed&options=sysAttrs{query}");
    let (status, body) = call(app, "GET", &uri, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    list(&body["windSpeed"]).into_iter().filter(|i| i.get("datasetId").and_then(Value::as_str) == dataset).collect()
}

/// The records in `after` whose instanceId is not in `before` (the ones a write added).
pub(super) fn added(before: &[Value], after: &[Value]) -> Vec<Value> {
    after.iter().filter(|r| !before.iter().any(|b| b["instanceId"] == r["instanceId"])).cloned().collect()
}

pub(super) fn only(mut records: Vec<Value>) -> Value {
    assert_eq!(records.len(), 1, "exactly one new record: {records:?}");
    records.remove(0)
}

pub(super) fn values(records: &[Value]) -> Vec<Value> {
    records.iter().map(|r| r["value"].clone()).collect()
}

pub(super) async fn entity(app: &crate::http::App, id: &str) -> Value {
    let (status, body) = call(app, "GET", &format!("/ngsi-ld/v1/entities/{id}?options=sysAttrs"), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

pub(super) async fn create(app: &crate::http::App, body: Value) {
    let (status, out) = call(app, "POST", "/ngsi-ld/v1/entities", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{out}");
}

pub(super) async fn patch_attrs(app: &crate::http::App, id: &str, body: Value) {
    let (status, out) = call(app, "PATCH", &format!("/ngsi-ld/v1/entities/{id}/attrs"), Some(body)).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{out}");
}

#[tokio::test(flavor = "multi_thread")]
async fn clock_ties_keep_every_acknowledged_write_in_write_order() {
    let clock = Scripted::new(T); // every reading is T
    let (app, _db) = app(&clock);
    let id = mast(1);
    create(&app, json!({"id": id, "type": "Mast", "windSpeed": wind(None, 10.0, 6)})).await;
    for v in [11.0, 12.0] {
        patch_attrs(&app, &id, json!({"windSpeed": wind(None, v, 6)})).await;
    }
    // A same-value rewrite in the same microsecond leaves the entity byte-identical...
    let before = entity(&app, &id).await;
    patch_attrs(&app, &id, json!({"windSpeed": wind(None, 12.0, 6)})).await;
    assert_eq!(entity(&app, &id).await, before, "the rewrite is invisible in the current state");
    // ...and is still a recorded write: four records, equal times, distinct identities.
    let all = records(&app, &id, None, "").await;
    assert_eq!(values(&all), vec![json!(10.0), json!(11.0), json!(12.0), json!(12.0)], "write order on ties");
    assert!(all.iter().all(|r| r["modifiedAt"] == T && r["createdAt"].is_string()), "{all:?}");
    let ids: std::collections::BTreeSet<&str> = all.iter().map(|r| r["instanceId"].as_str().unwrap()).collect();
    assert_eq!(ids.len(), 4, "each write has its own instanceId");
    // lastN breaks the tie by write order too.
    let last = records(&app, &id, None, &format!("&lastN=1&timerel=after&timeAt={EPOCH}")).await;
    assert_eq!(last.len(), 1);
    assert_eq!(last[0]["instanceId"], all[3]["instanceId"], "lastN=1 is the last write");
    let (status, agg) = call(
        &app,
        "GET",
        &format!(
            "/ngsi-ld/v1/temporal/entities/{id}?attrs=windSpeed&options=aggregatedValues&aggrMethods=totalCount\
             &timerel=between&timeAt=2026-06-01T06:00:00Z&endTimeAt=2026-06-01T07:00:00Z"
        ),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{agg}");
    assert_eq!(agg["windSpeed"]["totalCount"][0][0], json!(4), "four writes counted: {agg}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_backward_clock_step_is_recorded_as_read_and_rewrites_nothing() {
    let clock = Scripted::new(T);
    let (app, _db) = app(&clock);
    let id = mast(2);
    create(&app, json!({"id": id, "type": "Mast", "windSpeed": wind(None, 10.0, 6)})).await;
    let first = records(&app, &id, None, "").await;
    clock.next(&[T_BACK]);
    patch_attrs(&app, &id, json!({"windSpeed": wind(None, 11.0, 6)})).await;
    // The clock stays back: a same-value rewrite lands on the stamp it replaces.
    let before = entity(&app, &id).await;
    patch_attrs(&app, &id, json!({"windSpeed": wind(None, 11.0, 6)})).await;
    assert_eq!(entity(&app, &id).await, before);
    let all = records(&app, &id, None, "").await;
    assert_eq!(all[0], first[0], "the earlier record keeps its content and instanceId");
    assert_eq!(values(&all), vec![json!(10.0), json!(11.0), json!(11.0)], "observedAt ties: write order");
    let stamps: Vec<&Value> = all.iter().map(|r| &r["modifiedAt"]).collect();
    assert_eq!(stamps, vec![&json!(T), &json!(T_BACK), &json!(T_BACK)], "the reading the broker took, not adjusted");
    assert_eq!(entity(&app, &id).await["modifiedAt"], json!(T_BACK));
    // By modifiedAt the backward writes come first; nothing is reordered within equal times.
    let by_modified = records(&app, &id, None, &format!("&timeproperty=modifiedAt&timerel=after&timeAt={EPOCH}")).await;
    assert_eq!(values(&by_modified), vec![json!(11.0), json!(11.0), json!(10.0)]);
    assert_eq!(by_modified[0]["instanceId"], all[1]["instanceId"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_partial_no_overwrite_batch_records_what_it_wrote_and_nothing_it_skipped() {
    let clock = Scripted::new(T);
    let (app, _db) = app(&clock);
    let (a, b) = (mast(3), mast(4));
    create(&app, json!({"id": a, "type": "Mast", "windSpeed": wind(None, 10.0, 6)})).await;
    create(&app, json!({"id": b, "type": "Mast", "heading": {"type": "Property", "value": "NW"}})).await;
    clock.next(&["2026-06-01T12:00:01.000000Z"]);
    let batch = json!([
        {"id": a, "type": "Mast", "windSpeed": [wind(None, 99.0, 7), wind(Some(LIDAR), 5.0, 7)]},
        {"id": b, "type": "Mast", "windSpeed": wind(None, 3.0, 7)},
    ]);
    let (status, out) =
        call(&app, "POST", "/ngsi-ld/v1/entityOperations/update?options=noOverwrite", Some(batch)).await;
    // Today's batch report: a, with one instance skipped, is listed as an error although its
    // lidar instance was written (and committed); b succeeded.
    assert_eq!(status, StatusCode::MULTI_STATUS, "{out}");
    assert_eq!(out["success"], json!([b]), "{out}");
    assert_eq!(out["errors"][0]["entityId"], json!(a), "{out}");
    let current = entity(&app, &a).await;
    let mut held: Vec<(Option<String>, Value)> = list(&current["windSpeed"])
        .iter()
        .map(|i| (i.get("datasetId").and_then(Value::as_str).map(str::to_string), i["value"].clone()))
        .collect();
    held.sort_by(|x, y| x.0.cmp(&y.0));
    assert_eq!(held, vec![(None, json!(10.0)), (Some(LIDAR.to_string()), json!(5.0))], "{current}");
    // The skipped default instance gains no record of its own. Under CopySiblings
    // policy it is still recorded again, as a sibling of the lidar write: skipped is then not the
    // same as unrecorded.
    let copies = usize::from(SIBLING_POLICY == SiblingPolicy::CopySiblings);
    assert_eq!(values(&records(&app, &a, None, "").await), vec![json!(10.0); 1 + copies], "the skipped default");
    assert_eq!(values(&records(&app, &a, Some(LIDAR), "").await), vec![json!(5.0)], "the written lidar instance");
    assert_eq!(values(&records(&app, &b, None, "").await), vec![json!(3.0)]);
    // History and current state agree for every instance of a.
    for (dataset, value) in [(None, json!(10.0)), (Some(LIDAR), json!(5.0))] {
        let last = records(&app, &a, dataset, "").await.last().cloned().unwrap();
        assert_eq!(last["value"], value);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deletion_adds_one_record_and_untouched_instances_add_none() {
    let clock = Scripted::new(T);
    let (app, _db) = app(&clock);
    let id = mast(5);
    let three = [wind(None, 10.0, 6), wind(Some(LIDAR), 7.0, 6), wind(Some(SODAR), 8.0, 6)];
    create(&app, json!({"id": id, "type": "Mast", "windSpeed": three})).await;
    let count = |r: &Vec<Value>| r.len();
    let (d0, l0, s0) = (
        records(&app, &id, None, "").await,
        records(&app, &id, Some(LIDAR), "").await,
        records(&app, &id, Some(SODAR), "").await,
    );
    assert_eq!((count(&d0), count(&l0), count(&s0)), (1, 1, 1));
    let deleted_at = "2026-06-01T12:00:02.000000Z";
    clock.next(&[deleted_at]);
    let (status, out) =
        call(&app, "DELETE", &format!("/ngsi-ld/v1/entities/{id}/attrs/windSpeed?datasetId={LIDAR}"), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{out}");
    let lidar = records(&app, &id, Some(LIDAR), "").await;
    assert_eq!(lidar.len(), 2);
    assert!(lidar.contains(&l0[0]), "the earlier record is unchanged");
    let tomb = only(added(&l0, &lidar));
    assert_eq!((&tomb["value"], &tomb["deletedAt"]), (&json!("urn:ngsi-ld:null"), &json!(deleted_at)));
    let copies = usize::from(SIBLING_POLICY == SiblingPolicy::CopySiblings);
    assert_eq!(records(&app, &id, None, "").await.len(), 1 + copies, "untouched default instance");
    assert_eq!(records(&app, &id, Some(SODAR), "").await.len(), 1 + copies, "untouched sodar instance");
    // An update of sodar adds one sodar record and nothing for the default instance.
    patch_attrs(&app, &id, json!({"windSpeed": wind(Some(SODAR), 9.0, 7)})).await;
    assert_eq!(values(&records(&app, &id, Some(SODAR), "").await).last(), Some(&json!(9.0)));
    assert_eq!(records(&app, &id, None, "").await.len(), 1 + 2 * copies);
    assert_eq!(records(&app, &id, Some(LIDAR), "").await.len(), 2, "a deleted instance is not copied");
}

#[tokio::test(flavor = "multi_thread")]
async fn one_clock_reading_stamps_everything_a_write_makes() {
    let clock = Scripted::new(T);
    let (app, _db) = app(&clock);
    let id = mast(6);
    create(&app, json!({"id": id, "type": "Mast", "windSpeed": [wind(None, 10.0, 6), wind(Some(LIDAR), 7.0, 6)]}))
        .await;
    // Distinct readings queued: a write that read the clock twice would carry two of them.
    let readings = ["2026-06-01T12:00:03.000000Z", "2026-06-01T12:00:04.000000Z", "2026-06-01T12:00:05.000000Z"];
    clock.next(&readings);
    let reads = clock.reads();
    // (A variable named `null` would be the JSON literal inside json!.)
    let lidar_null = json!({"type": "Property", "value": "urn:ngsi-ld:null", "datasetId": LIDAR});
    let (d0, l0) = (records(&app, &id, None, "").await, records(&app, &id, Some(LIDAR), "").await);
    patch_attrs(&app, &id, json!({"windSpeed": [lidar_null, wind(None, 12.0, 7)]})).await;
    assert_eq!(clock.reads() - reads, 1, "one clock reading for the whole write");
    let stamp = json!(readings[0]);
    let written = only(added(&d0, &records(&app, &id, None, "").await));
    let deleted = only(added(&l0, &records(&app, &id, Some(LIDAR), "").await));
    assert_eq!(written["value"], json!(12.0), "{written}");
    assert_eq!(written["modifiedAt"], stamp, "{written}");
    assert_eq!((&deleted["deletedAt"], &deleted["modifiedAt"]), (&stamp, &stamp), "{deleted}");
    assert_eq!(entity(&app, &id).await["modifiedAt"], stamp);
    // Every other core write reads the clock once as well.
    let writes: [(&str, String, Option<Value>); 5] = [
        (
            "POST",
            format!("/ngsi-ld/v1/entities/{id}/attrs"),
            Some(json!({"heading": {"type": "Property", "value": "N"}})),
        ),
        ("PATCH", format!("/ngsi-ld/v1/entities/{id}"), Some(json!({"windSpeed": wind(None, 13.0, 8)}))),
        ("PATCH", format!("/ngsi-ld/v1/entities/{id}/attrs/windSpeed"), Some(json!({"value": 14.0}))),
        ("PUT", format!("/ngsi-ld/v1/entities/{id}/attrs/windSpeed"), Some(wind(None, 15.0, 9))),
        ("DELETE", format!("/ngsi-ld/v1/entities/{id}/attrs/heading"), None),
    ];
    for (method, uri, body) in writes {
        let reads = clock.reads();
        let (status, out) = call(&app, method, &uri, body).await;
        assert!(status.is_success(), "{method} {uri}: {out}");
        assert_eq!(clock.reads() - reads, 1, "{method} {uri}");
    }
}
