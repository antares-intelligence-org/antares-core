//! `q` through two or three Relationships, `building{room{temperature}}==30` (ETSI GS CIM 009
//! V1.9.1 clause 4.9: `LinkedEntityPath = AttrName {LinkedEntityPath} / ValuePath`, a "(recursively)
//! followed Relationship"), over entities stored locally in the same tenant (clause 4.5.23.1).
//! Each hop is evaluated on the entity the Relationship actually targets: a building's own
//! temperature, a sibling building's room or another tenant's room never stands in for it. The
//! depth is the number of Relationships followed and may not exceed `joinLevel`, 1 by default
//! (clause 5.7.2.4, Tables 6.4.3.2-1, 5.2.23-1): BadRequestData. Entity Type hints at any level
//! stay not supported. Synthetic campuses, buildings, rooms and sensors with exact sets of ids,
//! through GET and POST; the one-hop and ordinary controls of `linked_q_tests` run unchanged.
//! In-process SQLite, no socket.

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

const ESTATE: &str = "https://contexts.example.invalid/estate.jsonld";
const WEST: &str = "west";

struct Db(PathBuf);

impl Drop for Db {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
        }
    }
}

fn app() -> (crate::http::App, Db) {
    let db = Db(std::env::temp_dir().join(format!("antares-nestedq-{}.db", uuid::Uuid::new_v4())));
    let options = SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: Duration::from_secs(30) };
    let store = Arc::new(SqliteStore::open(&db.0, options).unwrap());
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    let terms = [
        "Campus",
        "Building",
        "Room",
        "Sensor",
        "building",
        "room",
        "sensor",
        "temperature",
        "label",
        "battery",
        "humidity",
    ];
    let context: Map<String, Value> =
        terms.iter().map(|t| (t.to_string(), json!(format!("https://vocab.example.invalid/estate#{t}")))).collect();
    ld.loader().insert(ESTATE, json!({"@context": context}));
    (crate::http::app(AppState::new(ld, store, "http://localhost".into(), Limits::default(), false)), db)
}

async fn call(
    app: &crate::http::App,
    tenant: Option<&str>,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let link = format!(r#"<{ESTATE}>; rel="http://www.w3.org/ns/json-ld#context"; type="application/ld+json""#);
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

fn rel(target: &str, dataset: Option<&str>) -> Value {
    let mut r = json!({"type": "Relationship", "object": format!("urn:ngsi-ld:{target}")});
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

/// Default tenant. Sensor s1 (battery 5). Rooms r1 (21, lab, sensor s1), r2 (30, server), r9 (30,
/// linked by nothing). Buildings b1 (room r1), b2 (room r2), b3 (room r1, annex room r2), b4 (a
/// room that does not exist), b5 (room as a Property naming r2), b6 (room r3, which only the west
/// tenant has), b7 (its own temperature 30, room r1). Campuses c1..c4 and c6..c8 reach b1..b4 and
/// b5..b7, c5 a building that does not exist, c9 no building but its own temperature 30, c10 a
/// ListRelationship to b2 and b4, c11 b1 by default and b4 in its east dataset, c12 b8, whose
/// room is c12 itself (temperature 25). West tenant: r3 (21), b6 (room r3), cw (building b6).
async fn seed(app: &crate::http::App) {
    let t = |v: i64| prop(json!(v));
    let default = vec![
        entity("Sensor", "s1", json!({"battery": t(5)})),
        entity(
            "Room",
            "r1",
            json!({"temperature": t(21), "label": prop(json!("lab")), "sensor": rel("Sensor:s1", None)}),
        ),
        entity("Room", "r2", json!({"temperature": t(30), "label": prop(json!("server"))})),
        entity("Room", "r9", json!({"temperature": t(30), "label": prop(json!("server"))})),
        entity("Building", "b1", json!({"room": rel("Room:r1", None)})),
        entity("Building", "b2", json!({"room": rel("Room:r2", None)})),
        entity("Building", "b3", json!({"room": [rel("Room:r1", None), rel("Room:r2", Some("annex"))]})),
        entity("Building", "b4", json!({"room": rel("Room:gone", None)})),
        entity("Building", "b5", json!({"room": prop(json!("urn:ngsi-ld:Room:r2"))})),
        entity("Building", "b6", json!({"room": rel("Room:r3", None)})),
        entity("Building", "b7", json!({"temperature": t(30), "room": rel("Room:r1", None)})),
        entity("Building", "b8", json!({"room": rel("Campus:c12", None)})),
        entity("Campus", "c1", json!({"building": rel("Building:b1", None)})),
        entity("Campus", "c2", json!({"building": rel("Building:b2", None)})),
        entity("Campus", "c3", json!({"building": rel("Building:b3", None)})),
        entity("Campus", "c4", json!({"building": rel("Building:b4", None)})),
        entity("Campus", "c5", json!({"building": rel("Building:gone", None)})),
        entity("Campus", "c6", json!({"building": rel("Building:b5", None)})),
        entity("Campus", "c7", json!({"building": rel("Building:b6", None)})),
        entity("Campus", "c8", json!({"building": rel("Building:b7", None)})),
        entity("Campus", "c9", json!({"temperature": t(30)})),
        entity(
            "Campus",
            "c10",
            json!({"building": {"type": "ListRelationship",
            "objectList": [{"object": "urn:ngsi-ld:Building:b2"}, {"object": "urn:ngsi-ld:Building:b4"}]}}),
        ),
        entity("Campus", "c11", json!({"building": [rel("Building:b1", None), rel("Building:b4", Some("east"))]})),
        entity("Campus", "c12", json!({"temperature": t(25), "building": rel("Building:b8", None)})),
    ];
    let west = vec![
        entity("Room", "r3", json!({"temperature": t(21)})),
        entity("Building", "b6", json!({"room": rel("Room:r3", None)})),
        entity("Campus", "cw", json!({"building": rel("Building:b6", None)})),
    ];
    for (tenant, entities) in [(None, default), (Some(WEST), west)] {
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

/// Ids by kind: (campuses, others).
fn ids(items: &Value) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut out = (BTreeSet::new(), BTreeSet::new());
    for e in items.as_array().unwrap_or_else(|| panic!("{items}")) {
        let id = e["id"].as_str().unwrap();
        let short = id.rsplit(':').next().unwrap().to_string();
        if id.contains(":Campus:") {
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
    call(app, tenant, "GET", &format!("/ngsi-ld/v1/entities?type=Campus&q={}{rest}", encode(q)), None).await
}

async fn post(app: &crate::http::App, q: &str, join: Value) -> (StatusCode, Value) {
    let mut query = json!({"type": "Query", "entities": [{"type": "Campus"}], "q": q});
    query.as_object_mut().unwrap().extend(join.as_object().unwrap().clone());
    call(app, None, "POST", "/ngsi-ld/v1/entityOperations/query", Some(query)).await
}

fn error(body: &Value) -> String {
    body["type"].as_str().unwrap_or_default().rsplit('/').next().unwrap().to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn nested_terms_follow_each_relationship_to_the_entity_it_targets() {
    let (app, _db) = app();
    seed(&app).await;
    let two = "building{room{temperature}}";
    let cases: Vec<(String, usize, Vec<&str>)> = vec![
        // b2 and b3's annex room are 30; b7's own 30 and the unlinked r9 do not count; b5's room
        // is a Property, b6's room is in another tenant, b4's and c5's targets do not exist.
        (format!("{two}==30"), 2, vec!["c2", "c3", "c10"]),
        (format!("{two}==21"), 2, vec!["c1", "c3", "c8", "c11"]),
        (format!("{two}!=21"), 2, vec!["c2", "c3", "c10", "c12"]),
        (format!("{two}>=25"), 2, vec!["c2", "c3", "c10", "c12"]),
        (two.to_string(), 2, vec!["c1", "c2", "c3", "c8", "c10", "c11", "c12"]),
        (r#"building{room{label}}=="server""#.to_string(), 2, vec!["c2", "c3", "c10"]),
        ("building{room{label}}~=^la".to_string(), 2, vec!["c1", "c3", "c8", "c11"]),
        ("building{room{humidity}}".to_string(), 2, vec![]),
        // A loop: b8's room is the campus c12 itself, followed as written.
        (format!("{two}==25"), 2, vec!["c12"]),
        // Three Relationships.
        ("building{room{sensor{battery}}}<10".to_string(), 3, vec!["c1", "c3", "c8", "c11"]),
        ("building{room{sensor{battery}}}>10".to_string(), 3, vec![]),
        // Mixed with one-hop and ordinary terms.
        ("building{temperature}==30".to_string(), 2, vec!["c8"]),
        (format!("{two}==30;building{{temperature}}==30"), 2, vec![]),
        (format!("{two}==21;building{{temperature}}==30"), 2, vec!["c8"]),
        (format!("{two}==21|temperature==30"), 2, vec!["c1", "c3", "c8", "c9", "c11"]),
        (format!("({two}==30|{two}==25);temperature==25"), 2, vec!["c12"]),
        ("building{room}".to_string(), 2, vec!["c1", "c2", "c3", "c4", "c6", "c7", "c8", "c10", "c11", "c12"]),
        ("temperature==30".to_string(), 2, vec!["c9"]),
    ];
    let mut failures = Vec::new();
    for (q, level, expected) in &cases {
        let expected = set(expected);
        let deep = 3;
        for (how, (status, body)) in [
            ("GET flat", get(&app, None, q, &format!("&join=flat&joinLevel={level}")).await),
            ("GET inline", get(&app, None, q, &format!("&join=inline&joinLevel={deep}")).await),
            ("GET local", get(&app, None, q, &format!("&join=flat&joinLevel={level}&local=true")).await),
            ("POST flat", post(&app, q, json!({"join": "flat", "joinLevel": level})).await),
            ("POST inline", post(&app, q, json!({"join": "inline", "joinLevel": deep})).await),
        ] {
            if status != StatusCode::OK {
                failures.push(format!("{how} {q}: {status} {body}"));
            } else if ids(&body).0 != expected {
                failures.push(format!("{how} {q}: expected {expected:?}, got {:?}", ids(&body).0));
            }
        }
    }
    assert!(failures.is_empty(), "{} failures:\n{}", failures.len(), failures.join("\n"));

    // join=flat with joinLevel 2 appends what the selected campuses reach in two hops, b4 (from
    // c10's list) included although its room does not exist.
    let (_, body) = get(&app, None, &format!("{two}==30"), "&join=flat&joinLevel=2").await;
    assert_eq!(ids(&body), (set(&["c2", "c3", "c10"]), set(&["b2", "b3", "b4", "r1", "r2"])), "{body}");
    // The west tenant reaches its own r3 and nothing of the default tenant.
    let (status, body) = get(&app, Some(WEST), &format!("{two}==21"), "&join=flat&joinLevel=2").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body).0, set(&["cw"]), "{body}");
    let (_, body) = get(&app, Some(WEST), &format!("{two}==30"), "&join=flat&joinLevel=2").await;
    assert_eq!(ids(&body).0, set(&[]), "{body}");
}

#[tokio::test(flavor = "multi_thread")]
async fn nested_terms_need_a_join_level_as_deep_as_the_path() {
    let (app, _db) = app();
    seed(&app).await;
    let bad = (StatusCode::BAD_REQUEST, "BadRequestData".to_string());
    let unsupported = (StatusCode::UNPROCESSABLE_ENTITY, "OperationNotSupported".to_string());
    let two = "building{room{temperature}}==30";
    let three = "building{room{sensor{battery}}}<10";
    for (q, rest, expected) in [
        (two, "", &bad),
        (two, "&join=%40none&joinLevel=2", &bad),
        (two, "&joinLevel=2", &bad),
        (two, "&join=flat", &bad),
        (two, "&join=inline&joinLevel=1", &bad),
        (three, "&join=flat&joinLevel=2", &bad),
        // Entity Type hints, at either level, are not supported.
        ("building{Building:room{temperature}}==30", "&join=flat&joinLevel=2", &unsupported),
        ("building{room{Room:temperature}}==30", "&join=flat&joinLevel=2", &unsupported),
    ] {
        let (status, body) = get(&app, None, q, rest).await;
        assert_eq!(&(status, error(&body)), expected, "{q}{rest}: {body}");
    }
    for join in [json!({}), json!({"join": "flat"}), json!({"join": "flat", "joinLevel": 1}), json!({"join": "@none"})]
    {
        let (status, body) = post(&app, two, join.clone()).await;
        assert_eq!((status, error(&body)), bad, "{join}: {body}");
    }
    // A Context Source Registration concerning campuses makes a nested term not supported,
    // without contacting the source; local=true answers.
    let reg = json!({"id": "urn:ngsi-ld:ContextSourceRegistration:estate", "type": "ContextSourceRegistration",
        "information": [{"entities": [{"type": "Campus"}]}], "endpoint": "http://campus.capture.invalid"});
    let (status, body) = call(&app, None, "POST", "/ngsi-ld/v1/csourceRegistrations", Some(reg)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, body) = get(&app, None, two, "&join=flat&joinLevel=2").await;
    assert_eq!((status, error(&body)), unsupported, "{body}");
    let (status, body) = get(&app, None, two, "&join=flat&joinLevel=2&local=true").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body).0, set(&["c2", "c3", "c10"]), "{body}");
}
