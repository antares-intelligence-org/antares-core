//! The temporal record of a deleted LanguageProperty. ETSI GS CIM 009 V1.9.1 clauses 4.5.18.2 and
//! 4.5.18.3: NGSI-LD Null in a languageMap "shall be encoded as the JSON object {"@none":
//! "urn:ngsi-ld:null"}. The same representation is also used to indicate a deletion in
//! notifications and in temporal evolutions for encoding a deleted LanguageProperty", and a
//! LanguageProperty "shall never include" "value". Clause 4.5.9 gives each simplified data point as
//! a JSON Object holding a single "languageMap", paired with the Temporal Property. Covered: the
//! last instance deleted after earlier samples, a named instance deleted beside a surviving sibling,
//! deleteAll over two instances, Merge Entity with the Null map, the simplified form by GET and
//! POST, the language filter (pinned, see docs/COMPATIBILITY.md), and the deletion records of other
//! attribute types, unchanged. Synthetic gallery exhibits with real language tags; in-process
//! SQLite, no socket.

use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::{SqliteStore, sqlite::SqliteOptions};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const GALLERY: &str = "https://contexts.example.invalid/gallery.jsonld";
const AUDIO: &str = "urn:ngsi-ld:Dataset:audioguide";
const NULL: &str = "urn:ngsi-ld:null";
const ON_DELETION: &str = "timeproperty=deletedAt&timerel=after&timeAt=2000-01-01T00:00:00Z";

struct Db(PathBuf);
impl Drop for Db {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
        }
    }
}

fn app() -> (crate::http::App, Db) {
    let db = Db(std::env::temp_dir().join(format!("antares-langdel-{}.db", uuid::Uuid::new_v4())));
    let options = SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: Duration::from_secs(30) };
    let store = Arc::new(SqliteStore::open(&db.0, options).unwrap());
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    let context: Map<String, Value> = ["Exhibit", "label", "caption", "height", "heldBy", "materials"]
        .iter()
        .map(|t| (t.to_string(), json!(format!("https://vocab.example.invalid/gallery#{t}"))))
        .collect();
    ld.loader().insert(GALLERY, json!({"@context": context}));
    (crate::http::app(AppState::new(ld, store, "http://localhost".into(), Limits::default(), true)), db)
}

async fn call(app: &crate::http::App, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let link = format!(r#"<{GALLERY}>; rel="http://www.w3.org/ns/json-ld#context"; type="application/ld+json""#);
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

fn null_map() -> Value {
    json!({"@none": NULL})
}

fn language(map: Value, dataset: Option<&str>) -> Value {
    let mut i = json!({"type": "LanguageProperty", "languageMap": map});
    if let Some(d) = dataset {
        i["datasetId"] = json!(d);
    }
    i
}

/// Exhibit `name`: a label in English and French (default instance) and in German and Spanish
/// (audioguide dataset), a caption in English and Brazilian Portuguese, a height, the lender it
/// is held by and its materials.
async fn exhibit(app: &crate::http::App, name: &str) -> String {
    let id = format!("urn:ngsi-ld:Exhibit:{name}");
    let entity = json!({"id": id, "type": "Exhibit",
        "label": [language(json!({"en": "Bronze mask", "fr": "Masque de bronze"}), None),
                  language(json!({"de": "Bronzemaske", "es": "Máscara de bronce"}), Some(AUDIO))],
        "caption": language(json!({"en": "Room 4", "pt-BR": "Sala 4"}), None),
        "height": {"type": "Property", "value": 0.42, "unitCode": "MTR"},
        "heldBy": {"type": "Relationship", "object": "urn:ngsi-ld:Lender:l1"},
        "materials": {"type": "ListProperty", "valueList": ["bronze", "gold leaf"]}});
    let (status, body) = call(app, "POST", "/ngsi-ld/v1/entities", Some(entity)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    id
}

async fn delete(app: &crate::http::App, id: &str, attr: &str, query: &str) {
    let (status, body) = call(app, "DELETE", &format!("/ngsi-ld/v1/entities/{id}/attrs/{attr}{query}"), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{attr}{query}: {body}");
}

async fn evolution(app: &crate::http::App, id: &str, query: &str) -> Value {
    let (status, body) = call(app, "GET", &format!("/ngsi-ld/v1/temporal/entities/{id}?{query}"), None).await;
    assert_eq!(status, StatusCode::OK, "{query}: {body}");
    body
}

fn instances(body: &Value, attr: &str) -> Vec<Value> {
    match &body[attr] {
        Value::Array(items) => items.clone(),
        Value::Null => Vec::new(),
        one => vec![one.clone()],
    }
}

fn tombstones(body: &Value, attr: &str) -> Vec<Value> {
    instances(body, attr).into_iter().filter(|i| i.get("deletedAt").is_some()).collect()
}

/// A deletion record of a LanguageProperty in the normalized form: the Null map, no value.
fn assert_null_language(record: &Value, dataset: Option<&str>) {
    assert_eq!(record["type"], "LanguageProperty", "{record}");
    assert_eq!(record["languageMap"], null_map(), "{record}");
    assert!(record.get("value").is_none(), "a LanguageProperty never has value (4.5.18.2): {record}");
    assert_eq!(record.get("datasetId").and_then(Value::as_str), dataset, "{record}");
    assert!(record["deletedAt"].is_string() && record["instanceId"].is_string(), "{record}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_last_instance_deleted_is_recorded_with_the_null_language_map() {
    let (app, _db) = app();
    let id = exhibit(&app, "mask").await;
    // A second sample of the caption before it goes.
    let attr = format!("/ngsi-ld/v1/entities/{id}/attrs/caption");
    let patch = json!({"type": "LanguageProperty", "languageMap": {"en": "Room 5", "pt-BR": "Sala 5"}});
    assert_eq!(call(&app, "PATCH", &attr, Some(patch)).await.0, StatusCode::NO_CONTENT);
    delete(&app, &id, "caption", "").await;

    let body = evolution(&app, &id, "options=sysAttrs").await;
    let dead = tombstones(&body, "caption");
    assert_eq!(dead.len(), 1, "{body}");
    assert_null_language(&dead[0], None);
    // The earlier samples are kept, in order, with their tags.
    let maps: Vec<Value> = instances(&body, "caption")
        .into_iter()
        .filter(|i| i.get("deletedAt").is_none())
        .map(|i| i["languageMap"].clone())
        .collect();
    assert_eq!(maps, vec![json!({"en": "Room 4", "pt-BR": "Sala 4"}), json!({"en": "Room 5", "pt-BR": "Sala 5"})]);

    // Simplified with a temporal query on deletedAt: one data point, a single-member object
    // holding the Null map, paired with deletedAt (clause 4.5.9), by GET and by POST.
    let simple =
        json!({"type": "LanguageProperty", "languageMaps": [[{"languageMap": null_map()}, dead[0]["deletedAt"]]]});
    let body = evolution(&app, &id, &format!("{ON_DELETION}&options=temporalValues")).await;
    assert_eq!(body["caption"], simple, "{body}");
    let query = json!({"type": "Query", "entities": [{"type": "Exhibit"}], "attrs": ["caption"],
        "temporalQ": {"timeproperty": "deletedAt", "timerel": "after", "timeAt": "2000-01-01T00:00:00Z"}});
    let uri = "/ngsi-ld/v1/temporal/entityOperations/query";
    let (status, found) = call(&app, "POST", &format!("{uri}?format=temporalValues"), Some(query.clone())).await;
    assert_eq!(status, StatusCode::OK, "{found}");
    assert_eq!(found[0]["caption"], simple, "{found}");
    let (_, found) = call(&app, "POST", uri, Some(query)).await;
    let normalized =
        json!([{"type": "LanguageProperty", "languageMap": null_map(), "instanceId": dead[0]["instanceId"]}]);
    assert_eq!(found[0]["caption"], normalized, "{found}");

    // Aggregation over modifiedAt: the deletion record counts as an update in totalCount only
    // (clause 4.5.19.1), beside the two samples.
    let aggregation = "options=aggregatedValues&aggrMethods=totalCount&aggrPeriodDuration=PT0S&attrs=caption\
        &timeproperty=modifiedAt&timerel=after&timeAt=2000-01-01T00:00:00Z";
    let body = evolution(&app, &id, aggregation).await;
    assert_eq!(body["caption"]["type"], "LanguageProperty", "{body}");
    assert_eq!(body["caption"]["totalCount"][0][0], 3, "{body}");

    // The language filter (clause 4.15) turns each instance into a Property holding one string.
    // Pinned as it is: a live sample gets its French string and lang; the deletion record has
    // only the "@none" entry, so it becomes a Property whose value is NGSI-LD Null, without lang.
    let body = evolution(&app, &id, "lang=fr").await;
    let filtered = instances(&body, "caption");
    assert_eq!(filtered.len(), 3, "{body}");
    assert!(filtered.iter().all(|i| i["type"] == "Property" && i.get("languageMap").is_none()), "{body}");
    let values: BTreeSet<String> = filtered.iter().map(|i| i["value"].as_str().unwrap().to_string()).collect();
    assert!(values.contains(NULL), "{body}");
    let null_point = filtered.iter().find(|i| i["value"] == NULL).unwrap();
    assert!(null_point.get("lang").is_none(), "{body}");
    // The caption has no French, so its live samples fall back to a supported language.
    assert!(filtered.iter().filter(|i| i["value"] != NULL).all(|i| i["lang"] == "en"), "{body}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_named_instance_deleted_beside_a_surviving_sibling() {
    let (app, _db) = app();
    let id = exhibit(&app, "vase").await;
    delete(&app, &id, "label", &format!("?datasetId={AUDIO}")).await;
    let (_, now) = call(&app, "GET", &format!("/ngsi-ld/v1/entities/{id}"), None).await;
    assert_eq!(now["label"]["languageMap"], json!({"en": "Bronze mask", "fr": "Masque de bronze"}), "{now}");

    let body = evolution(&app, &id, "options=sysAttrs").await;
    let dead = tombstones(&body, "label");
    assert_eq!(dead.len(), 1, "only the audioguide instance was deleted: {body}");
    assert_null_language(&dead[0], Some(AUDIO));
    // The audioguide's earlier sample keeps its German and Spanish strings.
    let audio = instances(&body, "label").into_iter().find(|i| i["datasetId"] == AUDIO && i.get("deletedAt").is_none());
    assert_eq!(audio.unwrap()["languageMap"], json!({"de": "Bronzemaske", "es": "Máscara de bronce"}), "{body}");

    let body = evolution(&app, &id, &format!("{ON_DELETION}&options=temporalValues")).await;
    let expected = json!({"type": "LanguageProperty", "datasetId": AUDIO,
        "languageMaps": [[{"languageMap": null_map()}, dead[0]["deletedAt"]]]});
    assert_eq!(body["label"], expected, "{body}");
}

#[tokio::test(flavor = "multi_thread")]
async fn every_instance_deleted_and_merge_with_the_null_map() {
    let (app, _db) = app();
    let id = exhibit(&app, "lamp").await;
    delete(&app, &id, "label", "?deleteAll=true").await;
    let merge = json!({"caption": language(null_map(), None)});
    let (status, body) = call(&app, "PATCH", &format!("/ngsi-ld/v1/entities/{id}"), Some(merge)).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");

    let body = evolution(&app, &id, "options=sysAttrs").await;
    let mut dead = tombstones(&body, "label");
    dead.sort_by_key(|i| i.get("datasetId").is_some());
    assert_eq!(dead.len(), 2, "{body}");
    assert_null_language(&dead[0], None);
    assert_null_language(&dead[1], Some(AUDIO));
    let caption = tombstones(&body, "caption");
    assert_eq!(caption.len(), 1, "{body}");
    assert_null_language(&caption[0], None);
}

#[tokio::test(flavor = "multi_thread")]
async fn other_attribute_types_keep_their_deletion_records() {
    let (app, _db) = app();
    let id = exhibit(&app, "bowl").await;
    for attr in ["height", "heldBy", "materials"] {
        delete(&app, &id, attr, "").await;
    }
    let body = evolution(&app, &id, "options=sysAttrs").await;
    for (attr, kind, member, null) in [
        ("height", "Property", "value", json!(NULL)),
        ("heldBy", "Relationship", "object", json!(NULL)),
        ("materials", "ListProperty", "valueList", json!([NULL])),
    ] {
        let dead = tombstones(&body, attr);
        assert_eq!(dead.len(), 1, "{attr}: {body}");
        assert_eq!((&dead[0]["type"], &dead[0][member]), (&json!(kind), &null), "{attr}: {body}");
        assert!(dead[0].get("languageMap").is_none(), "{attr}: {body}");
    }
    // The LanguageProperties were not touched and have no deletion record.
    assert!(tombstones(&body, "label").is_empty() && tombstones(&body, "caption").is_empty(), "{body}");
}
