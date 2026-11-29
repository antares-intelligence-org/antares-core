//! Where the touched-instances ledger (docs/STORAGE.md, "Write intent") meets write units
//! (docs/WRITE_ATOMICITY.md): what one core API write records in the temporal evolution, and
//! whom it notifies, when its unit commits and when it fails. A failed unit leaves no record and
//! no notification; its retry records exactly what the ledger names (touched instances and their
//! deletions, never sibling copies), each stamped with the one clock reading of the write.
//!
//! Faults are real SQLite failures on the writer connection (`store::sqlite::faults`); deliveries
//! are captured in process (`delivery_capture`). Synthetic orchards and silos under
//! example.invalid, fixed clock, fresh SQLite file per test, no socket.

use crate::config::Limits;
use crate::delivery_capture;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::sqlite::{SqliteOptions, SqliteStore, faults};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Map, Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const CONTEXT: &str = "https://contexts.example.invalid/orchard.jsonld";
const VOCAB: &str = "https://orchard.example.invalid/o#";
const AT: &str = "2032-07-08T09:10:11.000012Z";
const EAST: &str = "urn:ngsi-ld:Dataset:east-row";
const WEST: &str = "urn:ngsi-ld:Dataset:west-row";
const NULL: &str = "urn:ngsi-ld:null";

struct Broker {
    app: crate::http::App,
    store: Arc<SqliteStore>,
    _dir: Dir,
}

struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn broker(name: &str) -> Broker {
    let dir = std::env::temp_dir().join(format!("antares-rc-ledger-{}-{name}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let options = SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: Duration::from_secs(30) };
    let store = Arc::new(SqliteStore::open(&dir.join("antares.db"), options).unwrap());
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    let context: Map<String, Value> = ["Orchard", "Silo", "harvest", "cultivar", "grain", "moisture", "Bramley", "Cox"]
        .iter()
        .map(|t| (t.to_string(), json!(format!("{VOCAB}{t}"))))
        .collect();
    ld.loader().insert(CONTEXT, json!({"@context": context}));
    let state =
        AppState::new(ld, store.clone(), "http://localhost".into(), Limits::default(), true).with_clock(|| AT.into());
    Broker { app: crate::http::app(state), store, _dir: Dir(dir) }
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

fn rows(store: &SqliteStore) -> i64 {
    store
        .with_writer_connection(|c| c.query_row("SELECT COUNT(*) FROM main.temporal_instances", [], |r| r.get(0)))
        .unwrap()
}

fn list(v: &Value) -> Vec<Value> {
    match v {
        Value::Array(items) => items.clone(),
        Value::Null => Vec::new(),
        one => vec![one.clone()],
    }
}

/// Every record of `attr`, as served in the normalized temporal representation.
async fn records(app: &crate::http::App, id: &str, attr: &str) -> Vec<Value> {
    let uri = format!("/ngsi-ld/v1/temporal/entities/{id}?options=sysAttrs&attrs={attr}");
    list(&ok(app, "GET", &uri, None, StatusCode::OK).await[attr])
}

fn dataset(r: &Value) -> Option<&str> {
    r.get("datasetId").and_then(Value::as_str)
}

fn orchard(id: &str) -> Value {
    json!({
        "id": id,
        "type": "Orchard",
        "harvest": [
            {"type": "Property", "value": 40.5, "observedAt": "2032-07-01T00:00:00Z"},
            {"type": "Property", "value": 12.25, "datasetId": EAST, "observedAt": "2032-07-01T00:00:00Z"},
        ],
        "cultivar": [
            {"type": "VocabProperty", "vocab": "Bramley"},
            {"type": "VocabProperty", "vocab": "Cox", "datasetId": WEST},
        ],
    })
}

/// A failed COMMIT of a dataset-instance deletion leaves the entity and its evolution as they were;
/// the retry adds one deletion record, for that instance only, and its simplified data point is
/// the NGSI-LD Null.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_deletion_records_nothing_and_its_retry_records_one_deletion() {
    let b = broker("delete");
    let id = "urn:ngsi-ld:Orchard:rc-delete";
    ok(&b.app, "POST", "/ngsi-ld/v1/entities", Some(orchard(id)), StatusCode::CREATED).await;
    let (before_rows, before) =
        (rows(&b.store), ok(&b.app, "GET", &format!("/ngsi-ld/v1/entities/{id}"), None, StatusCode::OK).await);
    let uri = format!("/ngsi-ld/v1/entities/{id}/attrs/cultivar?datasetId={WEST}");

    faults::fail_commit_after(&b.store, "entities");
    let (status, body) = call(&b.app, "DELETE", &uri, None).await;
    faults::clear(&b.store);
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(ok(&b.app, "GET", &format!("/ngsi-ld/v1/entities/{id}"), None, StatusCode::OK).await, before);
    assert_eq!(rows(&b.store), before_rows, "a failed unit adds no history");

    ok(&b.app, "DELETE", &uri, None, StatusCode::NO_CONTENT).await;
    assert_eq!(rows(&b.store), before_rows + 1, "one record: the deleted instance, no sibling copy");
    let deletions: Vec<Value> =
        records(&b.app, id, "cultivar").await.into_iter().filter(|r| r.get("deletedAt").is_some()).collect();
    assert_eq!(deletions.len(), 1, "{deletions:?}");
    assert_eq!(dataset(&deletions[0]), Some(WEST));
    assert_eq!(deletions[0]["deletedAt"], json!(AT));
    let uri = format!(
        "/ngsi-ld/v1/temporal/entities/{id}?options=temporalValues&attrs=cultivar\
         &timerel=after&timeAt=2032-01-01T00:00:00Z&timeproperty=deletedAt"
    );
    let simplified = ok(&b.app, "GET", &uri, None, StatusCode::OK).await;
    assert_eq!(simplified["cultivar"]["vocabs"], json!([[{"vocab": NULL}, AT]]), "{simplified}");
    assert_eq!(simplified["cultivar"]["datasetId"], json!(WEST), "{simplified}");
}

/// A merge that writes one instance and deletes another, failing on its history insert or on its
/// COMMIT, changes nothing, records nothing and notifies nobody; its retry records the written instance and the
/// deletion (the two touched instances, not their siblings) and notifies once.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_merge_records_and_notifies_nothing_and_its_retry_records_what_it_touched() {
    let b = broker("merge");
    let id = "urn:ngsi-ld:Orchard:rc-merge";
    let endpoint = format!("http://rc-{}.capture.invalid/orchard", uuid::Uuid::new_v4().simple());
    let subscription = json!({
        "id": "urn:ngsi-ld:Subscription:rc-merge",
        "type": "Subscription",
        "entities": [{"type": "Orchard"}],
        "notificationTrigger": ["attributeUpdated", "attributeDeleted"],
        "notification": {"endpoint": {"uri": endpoint, "accept": "application/json"}},
    });
    ok(&b.app, "POST", "/ngsi-ld/v1/subscriptions", Some(subscription), StatusCode::CREATED).await;
    ok(&b.app, "POST", "/ngsi-ld/v1/entities", Some(orchard(id)), StatusCode::CREATED).await;
    let before = ok(&b.app, "GET", &format!("/ngsi-ld/v1/entities/{id}"), None, StatusCode::OK).await;
    let before_rows = rows(&b.store);
    let patch = json!({
        "harvest": {"type": "Property", "value": 44.75, "observedAt": "2032-07-02T00:00:00Z"},
        "cultivar": {"type": "VocabProperty", "vocab": NULL, "datasetId": WEST},
    });

    // Two failures: the history insert aborts inside the unit, then the COMMIT itself is refused
    // after the change event was queued.
    for fault in ["statement", "commit"] {
        match fault {
            "statement" => faults::fail_statement(&b.store, "INSERT", "temporal_instances"),
            _ => faults::fail_commit_after(&b.store, "entities"),
        }
        let (status, body) = call(&b.app, "PATCH", &format!("/ngsi-ld/v1/entities/{id}"), Some(patch.clone())).await;
        faults::clear(&b.store);
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{fault}: {body}");
        assert_eq!(ok(&b.app, "GET", &format!("/ngsi-ld/v1/entities/{id}"), None, StatusCode::OK).await, before);
        assert_eq!(rows(&b.store), before_rows, "{fault}");
    }

    ok(&b.app, "PATCH", &format!("/ngsi-ld/v1/entities/{id}"), Some(patch), StatusCode::NO_CONTENT).await;
    assert_eq!(rows(&b.store), before_rows + 2, "the written harvest instance and the cultivar deletion");
    let harvest = records(&b.app, id, "harvest").await;
    let at_write: Vec<&Value> = harvest.iter().filter(|r| r["modifiedAt"] == AT && r["value"] == 44.75).collect();
    assert_eq!(at_write.len(), 1, "{harvest:?}");
    assert_eq!(dataset(at_write[0]), None);
    assert_eq!(harvest.iter().filter(|r| dataset(r) == Some(EAST)).count(), 1, "the east-row sibling is not copied");
    let cultivar = records(&b.app, id, "cultivar").await;
    assert_eq!(cultivar.iter().filter(|r| r.get("deletedAt").is_some() && dataset(r) == Some(WEST)).count(), 1);
    assert_eq!(cultivar.iter().filter(|r| dataset(r).is_none()).count(), 1, "the default cultivar is not copied");

    // Deliveries happen after commit; wait for the one the retry caused, then check there is no other.
    let mut captured = Vec::new();
    for _ in 0..200 {
        captured.extend(delivery_capture::take(&endpoint));
        if !captured.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    captured.extend(delivery_capture::take(&endpoint));
    assert_eq!(captured.len(), 1, "one notification, for the committed merge only: {:?}", captured.len());
    let data = &captured[0].body["data"][0];
    assert_eq!(data["id"], json!(id), "{data}");
    assert!(data.to_string().contains("44.75"), "the committed value is notified: {data}");
}

fn silo(n: u32) -> Value {
    json!({
        "id": format!("urn:ngsi-ld:Silo:rc-{n}"),
        "type": "Silo",
        "grain": {"type": "Property", "value": "barley"},
        "moisture": [
            {"type": "Property", "value": 11.5 + f64::from(n)},
            {"type": "Property", "value": 13.0 + f64::from(n), "datasetId": EAST},
        ],
    })
}

/// A purge whose write to one silo fails changes no silo and records nothing; its retry records,
/// per silo, a deletion for each removed moisture instance and nothing for grain.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_purge_records_nothing_and_its_retry_records_only_the_removed_instances() {
    let b = broker("purge");
    for n in 1..=3 {
        ok(&b.app, "POST", "/ngsi-ld/v1/entities", Some(silo(n)), StatusCode::CREATED).await;
    }
    let before_rows = rows(&b.store);

    faults::fail_statement_where(&b.store, "rc_silo2", "UPDATE", "entities", "OLD.id = 'urn:ngsi-ld:Silo:rc-2'");
    let (status, body) = call(&b.app, "DELETE", "/ngsi-ld/v1/entities?type=Silo&drop=moisture", None).await;
    faults::clear(&b.store);
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    for n in 1..=3 {
        let e = ok(&b.app, "GET", &format!("/ngsi-ld/v1/entities/urn:ngsi-ld:Silo:rc-{n}"), None, StatusCode::OK).await;
        assert_eq!(list(&e["moisture"]).len(), 2, "silo {n} keeps its moisture: {e}");
    }
    assert_eq!(rows(&b.store), before_rows, "a failed purge adds no history");

    ok(&b.app, "DELETE", "/ngsi-ld/v1/entities?type=Silo&drop=moisture", None, StatusCode::NO_CONTENT).await;
    assert_eq!(rows(&b.store), before_rows + 6, "two deletions per silo, nothing else");
    for n in 1..=3 {
        let id = format!("urn:ngsi-ld:Silo:rc-{n}");
        let moisture = records(&b.app, &id, "moisture").await;
        let deletions: Vec<&Value> = moisture.iter().filter(|r| r.get("deletedAt").is_some()).collect();
        assert_eq!(deletions.len(), 2, "silo {n}: {moisture:?}");
        assert!(deletions.iter().all(|r| r["deletedAt"] == AT && r["value"] == NULL), "silo {n}: {deletions:?}");
        let mut sets: Vec<Option<&str>> = deletions.iter().map(|r| dataset(r)).collect();
        sets.sort();
        assert_eq!(sets, vec![None, Some(EAST)], "silo {n}");
        assert_eq!(records(&b.app, &id, "grain").await.len(), 1, "silo {n}: grain only has its creation record");
    }
}
