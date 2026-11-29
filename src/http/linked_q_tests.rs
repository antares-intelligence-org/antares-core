//! `q` through a Relationship to the entity it targets (ETSI GS CIM 009 V1.9.1 clause 4.9, the
//! `LinkedEntityRelation` production and examples 13 and 14), one hop, over entities stored
//! locally in the same tenant (clause 4.5.23.1: "Only Relationships targeting a locally stored
//! Entity ... are considered to be retrievable in this manner"). Clause 5.7.2.4: "If the filter
//! conditions specified by the query includes Linked Entity attributes, and the use of Linked
//! Entity retrieval is not specified, or the Linked Entity attribute query depth exceeds the
//! Linked Entity retrieval depth, an error of type BadRequestData shall be raised"; `join` is
//! "flat", "inline" or "@none" (the default) and `joinLevel` defaults to 1 (Tables 6.4.3.2-1,
//! 5.2.23-1). Paths through more than one Relationship and Entity Type hints are refused as not
//! supported. Synthetic weather stations and sensors, exact sets of ids through GET and POST;
//! in-process SQLite, no socket.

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

const MET: &str = "https://contexts.example.invalid/met.jsonld";
const EAST: &str = "east";

struct Db(PathBuf);

impl Drop for Db {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
        }
    }
}

fn app() -> (crate::http::App, Db) {
    let db = Db(std::env::temp_dir().join(format!("antares-linkedq-{}.db", uuid::Uuid::new_v4())));
    let options = SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: Duration::from_secs(30) };
    let store = Arc::new(SqliteStore::open(&db.0, options).unwrap());
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    let context: Map<String, Value> =
        ["Station", "Sensor", "Site", "hosts", "feeds", "site", "humidity", "status", "zone", "battery", "name"]
            .iter()
            .map(|t| (t.to_string(), json!(format!("https://vocab.example.invalid/met#{t}"))))
            .collect();
    ld.loader().insert(MET, json!({"@context": context}));
    (crate::http::app(AppState::new(ld, store, "http://localhost".into(), Limits::default(), false)), db)
}

async fn call(
    app: &crate::http::App,
    tenant: Option<&str>,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let link = format!(r#"<{MET}>; rel="http://www.w3.org/ns/json-ld#context"; type="application/ld+json""#);
    let mut request =
        Request::builder().method(method).uri(uri).header("Content-Type", "application/json").header("Link", link);
    if let Some(t) = tenant {
        request = request.header("NGSILD-Tenant", t);
    }
    let request = request.body(Body::from(body.map(|b| b.to_string()).unwrap_or_default())).unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn rel(object: &str, dataset: Option<&str>) -> Value {
    let mut r = json!({"type": "Relationship", "object": format!("urn:ngsi-ld:{object}")});
    if let Some(d) = dataset {
        r["datasetId"] = json!(format!("urn:ngsi-ld:Dataset:{d}"));
    }
    r
}

fn prop(value: Value) -> Value {
    json!({"type": "Property", "value": value})
}

fn entity(kind: &str, id: &str, members: Value) -> Value {
    let mut e = json!({"id": format!("urn:ngsi-ld:{kind}:{id}"), "type": kind});
    e.as_object_mut().unwrap().extend(members.as_object().unwrap().clone());
    e
}

/// The default tenant: sensors s1 (humidity 40, ok), s2 (75, fault), s9 (40, linked by nothing);
/// stations a (hosts s1), b (hosts s2), c (hosts a sensor that does not exist), d (hosts s2 by
/// default and s1 in its backup dataset), e (no hosts, its own humidity 40), f (hosts as a
/// Property holding s1's id), g (hosts s3, which exists only in the east tenant), h (feeds, a
/// ListRelationship to s2 and s1), each with a zone. The east tenant: s3 (40) and station x
/// hosting it.
async fn seed(app: &crate::http::App) {
    let default = vec![
        entity("Sensor", "s1", json!({"humidity": prop(json!(40)), "status": prop(json!("ok"))})),
        entity("Sensor", "s2", json!({"humidity": prop(json!(75)), "status": prop(json!("fault"))})),
        entity("Sensor", "s9", json!({"humidity": prop(json!(40)), "status": prop(json!("ok"))})),
        entity("Station", "a", json!({"hosts": rel("Sensor:s1", None), "zone": prop(json!("north"))})),
        entity("Station", "b", json!({"hosts": rel("Sensor:s2", None), "zone": prop(json!("north"))})),
        entity("Station", "c", json!({"hosts": rel("Sensor:missing", None), "zone": prop(json!("south"))})),
        entity(
            "Station",
            "d",
            json!({"hosts": [rel("Sensor:s2", None), rel("Sensor:s1", Some("backup"))],
            "zone": prop(json!("south"))}),
        ),
        entity("Station", "e", json!({"humidity": prop(json!(40)), "zone": prop(json!("north"))})),
        entity("Station", "f", json!({"hosts": prop(json!("urn:ngsi-ld:Sensor:s1")), "zone": prop(json!("north"))})),
        entity("Station", "g", json!({"hosts": rel("Sensor:s3", None), "zone": prop(json!("south"))})),
        entity(
            "Station",
            "h",
            json!({"feeds": {"type": "ListRelationship",
            "objectList": [{"object": "urn:ngsi-ld:Sensor:s2"}, {"object": "urn:ngsi-ld:Sensor:s1"}]},
            "zone": prop(json!("north"))}),
        ),
    ];
    let east = vec![
        entity("Sensor", "s3", json!({"humidity": prop(json!(40)), "status": prop(json!("ok"))})),
        entity("Station", "x", json!({"hosts": rel("Sensor:s3", None), "zone": prop(json!("east"))})),
    ];
    for (tenant, entities) in [(None, default), (Some(EAST), east)] {
        for e in entities {
            let (status, body) = call(app, tenant, "POST", "/ngsi-ld/v1/entities", Some(e)).await;
            assert_eq!(status, StatusCode::CREATED, "{body}");
        }
    }
}

fn encode(q: &str) -> String {
    q.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// The ids, by entity type, of an array of entities: (stations, sensors).
fn ids(items: &Value) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut out = (BTreeSet::new(), BTreeSet::new());
    for e in items.as_array().unwrap_or_else(|| panic!("{items}")) {
        let id = e["id"].as_str().unwrap();
        let short = id.rsplit(':').next().unwrap().to_string();
        if id.contains(":Station:") {
            out.0.insert(short)
        } else {
            out.1.insert(short)
        };
    }
    out
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

async fn get(app: &crate::http::App, tenant: Option<&str>, q: &str, rest: &str) -> (StatusCode, Value) {
    call(app, tenant, "GET", &format!("/ngsi-ld/v1/entities?type=Station&q={}{rest}", encode(q)), None).await
}

async fn post(app: &crate::http::App, q: &str, join: Value) -> (StatusCode, Value) {
    let mut query = json!({"type": "Query", "entities": [{"type": "Station"}], "q": q});
    query.as_object_mut().unwrap().extend(join.as_object().unwrap().clone());
    call(app, None, "POST", "/ngsi-ld/v1/entityOperations/query", Some(query)).await
}

#[tokio::test(flavor = "multi_thread")]
async fn one_hop_terms_select_the_same_stations_by_get_and_post() {
    let (app, _db) = app();
    seed(&app).await;
    let cases: Vec<(&str, Vec<&str>)> = vec![
        // Through the default instance and through the backup dataset instance of d; the
        // dangling c, the cross-tenant g and the Property f are not followed.
        (r#"hosts{humidity}==40"#, vec!["a", "d"]),
        (r#"hosts{humidity}==75"#, vec!["b", "d"]),
        (r#"hosts{humidity}>50"#, vec!["b", "d"]),
        (r#"hosts{humidity}!=40"#, vec!["b", "d"]),
        (r#"hosts{status}=="fault""#, vec!["b", "d"]),
        ("hosts{status}~=^fa", vec!["b", "d"]),
        ("hosts{humidity}", vec!["a", "b", "d"]),
        ("hosts{battery}", vec![]),
        // Conditions nothing can meet, alone and beside others that have matches or none.
        ("hosts{battery};feeds{battery}", vec![]),
        (r#"hosts{battery};zone=="south""#, vec![]),
        (r#"hosts{battery};zone=="nowhere""#, vec![]),
        (r#"(hosts{battery}|feeds{battery});zone=="south""#, vec![]),
        (r#"hosts{battery}|feeds{battery}"#, vec![]),
        (r#"hosts{battery}|zone=="south""#, vec!["c", "d", "g"]),
        (r#"hosts{humidity}==10..45"#, vec!["a", "d"]),
        // A ListRelationship is followed to each of its objects.
        (r#"feeds{humidity}==40"#, vec!["h"]),
        (r#"feeds{status}=="fault""#, vec!["h"]),
        // Combined with ordinary terms, AND before OR unless parenthesized.
        (r#"hosts{humidity}==40;zone=="north""#, vec!["a"]),
        (r#"hosts{humidity}==40|zone=="north""#, vec!["a", "b", "d", "e", "f", "h"]),
        (r#"(hosts{humidity}==75|hosts{humidity}==40);zone=="south""#, vec!["d"]),
        (r#"hosts{humidity}==75|hosts{humidity}==40;zone=="north""#, vec!["a", "b", "d"]),
        // Ordinary terms are unchanged: the station's own humidity, and the object compared as
        // a value.
        ("humidity==40", vec!["e"]),
        (r#"hosts=="urn:ngsi-ld:Sensor:s2""#, vec!["b", "d"]),
        (r#"zone=="south""#, vec!["c", "d", "g"]),
    ];
    let mut failures = Vec::new();
    for (q, expected) in &cases {
        let expected = set(expected);
        for (how, (status, body)) in [
            ("GET flat", get(&app, None, q, "&join=flat").await),
            ("GET inline", get(&app, None, q, "&join=inline&joinLevel=1").await),
            ("GET local", get(&app, None, q, "&join=flat&local=true").await),
            ("POST flat", post(&app, q, json!({"join": "flat"})).await),
            ("POST inline", post(&app, q, json!({"join": "inline", "joinLevel": 2})).await),
        ] {
            if status != StatusCode::OK {
                failures.push(format!("{how} {q}: {status} {body}"));
                continue;
            }
            let (stations, _) = ids(&body);
            if stations != expected {
                failures.push(format!("{how} {q}: expected {expected:?}, got {stations:?}"));
            }
        }
    }
    assert!(failures.is_empty(), "{} failures:\n{}", failures.len(), failures.join("\n"));

    // join=flat appends the linked entities of the selected stations, each once (clause
    // 4.5.23.3); s9, linked by nothing, never appears.
    let (_, body) = get(&app, None, "hosts{humidity}==40", "&join=flat").await;
    assert_eq!(ids(&body), (set(&["a", "d"]), set(&["s1", "s2"])), "{body}");

    // Same tenant only: in east, station x reaches s3; the default tenant's stations are not seen.
    let (status, body) = get(&app, Some(EAST), "hosts{humidity}==40", "&join=flat").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body).0, set(&["x"]), "{body}");
}

#[tokio::test(flavor = "multi_thread")]
async fn linked_terms_need_linked_entity_retrieval_deep_enough() {
    let (app, _db) = app();
    seed(&app).await;
    let error = |body: &Value| body["type"].as_str().unwrap_or_default().rsplit('/').next().unwrap().to_string();
    // No retrieval requested, or join=@none: BadRequestData (clause 5.7.2.4).
    for rest in ["", "&join=%40none", "&joinLevel=2"] {
        let (status, body) = get(&app, None, "hosts{humidity}==40", rest).await;
        assert_eq!((status, error(&body).as_str()), (StatusCode::BAD_REQUEST, "BadRequestData"), "{rest}: {body}");
    }
    for join in [json!({}), json!({"join": "@none"})] {
        let (status, body) = post(&app, "hosts{humidity}==40", join.clone()).await;
        assert_eq!((status, error(&body).as_str()), (StatusCode::BAD_REQUEST, "BadRequestData"), "{join}: {body}");
    }
    // Two Relationships deep with joinLevel 1: too deep, BadRequestData; with joinLevel 2 the
    // path is followed (src/http/linked_q_nested_tests.rs), and no sensor here has a site.
    let (status, body) = get(&app, None, r#"hosts{site{name}}=="Ridge""#, "&join=flat").await;
    assert_eq!((status, error(&body).as_str()), (StatusCode::BAD_REQUEST, "BadRequestData"), "{body}");
    let (status, body) = post(&app, r#"hosts{site{name}}=="Ridge""#, json!({"join": "flat"})).await;
    assert_eq!((status, error(&body).as_str()), (StatusCode::BAD_REQUEST, "BadRequestData"), "{body}");
    let (status, body) = get(&app, None, r#"hosts{site{name}}=="Ridge""#, "&join=flat&joinLevel=2").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body).0, set(&[]), "{body}");
    // An Entity Type hint is not supported.
    let (status, body) = get(&app, None, "hosts{Sensor:humidity}==40", "&join=flat").await;
    assert_eq!((status, error(&body).as_str()), (StatusCode::UNPROCESSABLE_ENTITY, "OperationNotSupported"), "{body}");

    // Once a Context Source Registration concerns stations, a linked term is refused rather than
    // answered from local data alone; nothing is sent to the source. local=true keeps the query
    // local (clause 5.5.13), and is answered.
    let reg = json!({"id": "urn:ngsi-ld:ContextSourceRegistration:linked", "type": "ContextSourceRegistration",
        "information": [{"entities": [{"type": "Station"}]}], "endpoint": "http://stations.capture.invalid"});
    let (status, body) = call(&app, None, "POST", "/ngsi-ld/v1/csourceRegistrations", Some(reg)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, body) = get(&app, None, "hosts{humidity}==40", "&join=flat").await;
    assert_eq!((status, error(&body).as_str()), (StatusCode::UNPROCESSABLE_ENTITY, "OperationNotSupported"), "{body}");
    let (status, body) = post(&app, "hosts{humidity}==40", json!({"join": "flat"})).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let (status, body) = get(&app, None, "hosts{humidity}==40", "&join=flat&local=true").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body).0, set(&["a", "d"]), "{body}");
    // The retrieval prerequisite is still checked first.
    let (status, _) = get(&app, None, "hosts{humidity}==40", "").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}
