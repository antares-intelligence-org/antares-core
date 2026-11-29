//! What the temporal evolution records when one dataset instance of a multi-instance attribute is
//! deleted while its siblings survive. ETSI GS CIM 009 V1.9.1 clause 4.5.5: "If a datasetId is
//! provided when creating, updating, appending or deleting Attributes, only instances with the
//! same datasetId are affected", and without one only the default instance is; clauses 4.5.7 and
//! 4.5.8: "In case the Property is deleted, an instance of the Property is recorded with its value
//! set to the URI "urn:ngsi-ld:null" and the deletedAt Temporal Property set" (the object, for a
//! Relationship); clause 4.5.0 uses that encoding "for representing deleted elements in
//! notifications and in the temporal representation", and clause 5.8.6 notifies a deleted
//! instance with its datasetId. Delete Attribute (clause 5.6.5.4), Update Attributes with NGSI-LD
//! Null (5.6.2) and Merge Entity with NGSI-LD Null (5.6.17, 5.5.12) remove the same instance, so
//! each records the same deletion. Controls: the default instance, a Relationship, deleteAll, the
//! last remaining instance, an update and an unchanged re-write of one instance, and an attribute
//! no case touches. Siblings of the changed instance are recorded again at each of these writes,
//! duplicates of their last record; V1.9.1 does not decide that (docs/COMPATIBILITY.md), and these
//! tests pin it so a change to it is a decision. Synthetic greenhouse lamps; in-process SQLite, no
//! socket.

use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::{SqliteStore, sqlite::SqliteOptions};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const GREENHOUSE: &str = "https://contexts.example.invalid/greenhouse.jsonld";
const NULL: &str = "urn:ngsi-ld:null";
const NIGHT: &str = "urn:ngsi-ld:Dataset:night";
const DAY: &str = "urn:ngsi-ld:Dataset:day";
const ALL: &str = "options=sysAttrs";

struct Db(PathBuf);

impl Drop for Db {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
        }
    }
}

fn app() -> (crate::http::App, Db) {
    let db = Db(std::env::temp_dir().join(format!("antares-instdel-{}.db", uuid::Uuid::new_v4())));
    let options = SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: Duration::from_secs(30) };
    let store = Arc::new(SqliteStore::open(&db.0, options).unwrap());
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    let context: serde_json::Map<String, Value> = ["Lamp", "brightness", "tendedBy", "colour"]
        .iter()
        .map(|t| (t.to_string(), json!(format!("https://vocab.example.invalid/greenhouse#{t}"))))
        .collect();
    ld.loader().insert(GREENHOUSE, json!({"@context": context}));
    (crate::http::app(AppState::new(ld, store, "http://localhost".into(), Limits::default(), true)), db)
}

async fn call(app: &crate::http::App, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let link = format!(r#"<{GREENHOUSE}>; rel="http://www.w3.org/ns/json-ld#context"; type="application/ld+json""#);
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

fn with(dataset: Option<&str>, mut instance: Value) -> Value {
    if let Some(d) = dataset {
        instance["datasetId"] = json!(d);
    }
    instance
}

/// Lamp `n`: brightness in the default instance and the night and day datasets, tendedBy in the
/// default instance and the night dataset, and a single-instance colour that no case touches.
async fn lamp(app: &crate::http::App, n: u32) -> String {
    let id = format!("urn:ngsi-ld:Lamp:{n}");
    let property = |d, v| with(d, json!({"type": "Property", "value": v}));
    let relationship = |d, o| with(d, json!({"type": "Relationship", "object": o}));
    let entity = json!({"id": id, "type": "Lamp",
        "brightness": [property(None, 40), property(Some(NIGHT), 5), property(Some(DAY), 90)],
        "tendedBy": [relationship(None, "urn:ngsi-ld:Person:ana"), relationship(Some(NIGHT), "urn:ngsi-ld:Person:bo")],
        "colour": {"type": "Property", "value": "amber"}});
    let (status, body) = call(app, "POST", "/ngsi-ld/v1/entities", Some(entity)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    id
}

/// One recorded instance: its dataset ("default" for none) and its value or object, or "DELETED"
/// for a deletion record (deletedAt set, value or object NGSI-LD Null).
type Entry = (String, String);

async fn recorded(app: &crate::http::App, id: &str) -> Vec<(String, String, Entry)> {
    let (status, body) = call(app, "GET", &format!("/ngsi-ld/v1/temporal/entities/{id}?{ALL}"), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut out = Vec::new();
    for attr in ["brightness", "tendedBy", "colour"] {
        let items = match &body[attr] {
            Value::Array(items) => items.clone(),
            Value::Null => Vec::new(),
            one => vec![one.clone()],
        };
        for i in items {
            let dataset = i.get("datasetId").and_then(Value::as_str).unwrap_or("default");
            let dataset = dataset.rsplit(':').next().unwrap().to_string();
            let held = i.get("value").or_else(|| i.get("object")).cloned().unwrap_or(Value::Null);
            let shown = if i.get("deletedAt").is_some() {
                assert_eq!(held, json!(NULL), "a deletion record holds NGSI-LD Null: {i}");
                "DELETED".to_string()
            } else {
                held.to_string().trim_matches('"').to_string()
            };
            out.push((i["instanceId"].as_str().unwrap().to_string(), attr.to_string(), (dataset, shown)));
        }
    }
    out
}

/// What a write added to the recorded evolution, per attribute, as a set of entries.
async fn added_by(app: &crate::http::App, id: &str, write: (&str, String, Option<Value>)) -> Vec<(String, Entry)> {
    let before: BTreeSet<String> = recorded(app, id).await.into_iter().map(|r| r.0).collect();
    let (status, body) = call(app, write.0, &write.1, write.2).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{} {}: {body}", write.0, write.1);
    let mut added: Vec<(String, Entry)> =
        recorded(app, id).await.into_iter().filter(|r| !before.contains(&r.0)).map(|r| (r.1, r.2)).collect();
    added.sort();
    added
}

/// The records of untouched siblings a write adds, under the sibling policy
/// (`crate::intent::SIBLING_POLICY`): all of them when siblings are copied, none otherwise.
fn copies<T>(records: Vec<T>) -> Vec<T> {
    if crate::intent::SIBLING_POLICY == crate::intent::SiblingPolicy::CopySiblings { records } else { Vec::new() }
}

fn e(attr: &str, dataset: &str, shown: &str) -> (String, Entry) {
    (attr.to_string(), (dataset.to_string(), shown.to_string()))
}

type Write = (&'static str, String, Option<Value>);

/// A named write on lamp `id` (given the night datasetId query) and what it adds to the record.
type Case = (&'static str, fn(&str, &str) -> Write, Vec<(String, Entry)>);

fn delete(id: &str, attr: &str, query: &str) -> Write {
    ("DELETE", format!("/ngsi-ld/v1/entities/{id}/attrs/{attr}{query}"), None)
}

fn night_brightness(value: Value) -> Value {
    json!({"brightness": {"type": "Property", "value": value, "datasetId": NIGHT}})
}

fn update(id: &str, fragment: Value) -> Write {
    ("PATCH", format!("/ngsi-ld/v1/entities/{id}/attrs"), Some(fragment))
}

fn merge(id: &str, fragment: Value) -> Write {
    ("PATCH", format!("/ngsi-ld/v1/entities/{id}"), Some(fragment))
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_one_instance_records_its_deletion_and_records_its_siblings_again() {
    let (app, _db) = app();
    let night = format!("?datasetId={NIGHT}");
    let brightness_survivors = || copies(vec![e("brightness", "day", "90"), e("brightness", "default", "40")]);
    let cases: Vec<Case> = vec![
        (
            "Delete Attribute of the night instance",
            |id, night| delete(id, "brightness", night),
            [brightness_survivors(), vec![e("brightness", "night", "DELETED")]].concat(),
        ),
        (
            "Update Attributes with NGSI-LD Null in the night dataset",
            |id, _| update(id, night_brightness(json!(NULL))),
            [brightness_survivors(), vec![e("brightness", "night", "DELETED")]].concat(),
        ),
        (
            "Merge Entity with NGSI-LD Null in the night dataset",
            |id, _| merge(id, night_brightness(json!(NULL))),
            [brightness_survivors(), vec![e("brightness", "night", "DELETED")]].concat(),
        ),
        (
            "Delete Attribute of the default instance",
            |id, _| delete(id, "brightness", ""),
            [
                copies(vec![e("brightness", "day", "90"), e("brightness", "night", "5")]),
                vec![e("brightness", "default", "DELETED")],
            ]
            .concat(),
        ),
        (
            "Delete Attribute of the night Relationship instance",
            |id, night| delete(id, "tendedBy", night),
            [copies(vec![e("tendedBy", "default", "urn:ngsi-ld:Person:ana")]), vec![e("tendedBy", "night", "DELETED")]]
                .concat(),
        ),
    ];
    for (n, (name, write, expected)) in cases.into_iter().enumerate() {
        let id = lamp(&app, n as u32).await;
        let mut expected = expected;
        expected.sort();
        assert_eq!(added_by(&app, &id, write(&id, &night)).await, expected, "{name}");
    }

    // The deletion record keeps the instance's type and datasetId, NGSI-LD Null in place of its
    // value or object, and deletedAt. When siblings are copied, the record of a surviving sibling
    // is a duplicate of its last one, with the same modifiedAt and a new instanceId; otherwise the
    // sibling keeps its one earlier record.
    let id = lamp(&app, 10).await;
    let (status, _) = call(&app, "DELETE", &delete(&id, "tendedBy", &night).1, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let uri = format!("/ngsi-ld/v1/temporal/entities/{id}?{ALL}");
    let (_, body) = call(&app, "GET", &uri, None).await;
    let tended = body["tendedBy"].as_array().unwrap();
    let dead: Vec<&Value> = tended.iter().filter(|i| i.get("deletedAt").is_some()).collect();
    assert_eq!(dead.len(), 1, "{body}");
    assert_eq!(
        (&dead[0]["type"], &dead[0]["object"], &dead[0]["datasetId"]),
        (&json!("Relationship"), &json!(NULL), &json!(NIGHT))
    );
    let ana: Vec<&Value> = tended.iter().filter(|i| i.get("datasetId").is_none()).collect();
    assert_eq!(ana.len(), 1 + copies(vec![()]).len(), "{body}");
    if let [first, second] = ana.as_slice() {
        assert_eq!(first["modifiedAt"], second["modifiedAt"], "{body}");
        assert_ne!(first["instanceId"], second["instanceId"], "{body}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn whole_attribute_deletions_updates_and_untouched_attributes() {
    let (app, _db) = app();
    let night = format!("?datasetId={NIGHT}");
    // deleteAll records every instance as deleted, as before.
    let id = lamp(&app, 0).await;
    let expected = vec![
        e("brightness", "day", "DELETED"),
        e("brightness", "default", "DELETED"),
        e("brightness", "night", "DELETED"),
    ];
    assert_eq!(added_by(&app, &id, delete(&id, "brightness", "?deleteAll=true")).await, expected);

    // Deleting the last remaining instance records that one deletion and nothing else.
    let id = lamp(&app, 1).await;
    added_by(&app, &id, delete(&id, "brightness", "")).await;
    added_by(&app, &id, delete(&id, "brightness", &format!("?datasetId={DAY}"))).await;
    assert_eq!(added_by(&app, &id, delete(&id, "brightness", &night)).await, vec![e("brightness", "night", "DELETED")]);

    // An update of one instance and a re-write with its current value delete nothing; the changed
    // instance is recorded, and its siblings when they are copied.
    for (n, value) in [(2, 6), (3, 5)] {
        let id = lamp(&app, n).await;
        let added = added_by(&app, &id, update(&id, night_brightness(json!(value)))).await;
        let night = value.to_string();
        let mut expected = [
            copies(vec![e("brightness", "day", "90"), e("brightness", "default", "40")]),
            vec![e("brightness", "night", &night)],
        ]
        .concat();
        expected.sort();
        assert_eq!(added, expected, "night set to {value}");
    }

    // A dataset that does not exist is not found and records nothing; colour is never recorded
    // again by any write above.
    let id = lamp(&app, 4).await;
    let before = recorded(&app, &id).await;
    let (status, _) =
        call(&app, "DELETE", &delete(&id, "brightness", "?datasetId=urn:ngsi-ld:Dataset:dusk").1, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(recorded(&app, &id).await, before);
    for n in 0..4 {
        let colour: Vec<_> =
            recorded(&app, &format!("urn:ngsi-ld:Lamp:{n}")).await.into_iter().filter(|r| r.1 == "colour").collect();
        assert_eq!(colour.len(), 1, "lamp {n}: {colour:?}");
    }
}
