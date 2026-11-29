//! EntityMaps (ETSI GS CIM 009 V1.9.1 clauses 4.3.6.7, 4.5.25, 5.2.39, 5.14; HTTP 6.32, 6.34,
//! 6.35), local scope only: creation by GET and POST, retrieval, update of the expiry, deletion,
//! tenants, unknown and invalid ids, refused inputs, and the queries next to them. Each map is
//! checked against hand-written expected ids and against what Query Entities returns for the same
//! local parameters. Synthetic sensors and valves; in-process SQLite, no socket.

use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::{SqliteStore, sqlite::SqliteOptions};
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use chrono::{DateTime, Utc};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const CTX: &str = "https://contexts.example.invalid/em.jsonld";
const EAST: &str = "east";

struct Db(PathBuf);

impl Drop for Db {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
        }
    }
}

fn app_with(limits: Limits) -> (crate::http::App, Db) {
    let db = Db(std::env::temp_dir().join(format!("antares-entitymap-{}.db", uuid::Uuid::new_v4())));
    let options = SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: Duration::from_secs(30) };
    let store = Arc::new(SqliteStore::open(&db.0, options).unwrap());
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    let context: Map<String, Value> = ["Sensor", "Valve", "temperature", "humidity", "feeds"]
        .iter()
        .map(|t| (t.to_string(), json!(format!("https://vocab.example.invalid/em#{t}"))))
        .collect();
    ld.loader().insert(CTX, json!({"@context": context}));
    (crate::http::app(AppState::new(ld, store, "http://localhost".into(), limits, false)), db)
}

fn app() -> (crate::http::App, Db) {
    app_with(Limits::default())
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Value,
}

async fn send(app: &crate::http::App, method: &str, uri: &str, body: Option<&str>, extra: &[(&str, &str)]) -> Reply {
    let link = format!(r#"<{CTX}>; rel="http://www.w3.org/ns/json-ld#context"; type="application/ld+json""#);
    let mut request =
        Request::builder().method(method).uri(uri).header("Content-Type", "application/json").header("Link", link);
    for (k, v) in extra {
        request = request.header(*k, *v);
    }
    let request = request.body(Body::from(body.unwrap_or_default().to_string())).unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let (status, headers) = (response.status(), response.headers().clone());
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    Reply { status, headers, body: serde_json::from_slice(&bytes).unwrap_or(Value::Null) }
}

async fn call(app: &crate::http::App, method: &str, uri: &str, body: Option<Value>) -> Reply {
    send(app, method, uri, body.map(|b| b.to_string()).as_deref(), &[]).await
}

async fn in_tenant(app: &crate::http::App, tenant: &str, method: &str, uri: &str, body: Option<Value>) -> Reply {
    send(app, method, uri, body.map(|b| b.to_string()).as_deref(), &[("NGSILD-Tenant", tenant)]).await
}

fn error(reply: &Reply) -> String {
    reply.body["type"].as_str().unwrap_or_default().rsplit('/').next().unwrap_or_default().to_string()
}

fn urn(name: &str) -> String {
    let kind = if name.starts_with('v') { "Valve" } else { "Sensor" };
    format!("urn:ngsi-ld:{kind}:{name}")
}

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|n| urn(n)).collect()
}

fn keys(map: &Value) -> BTreeSet<String> {
    map["entityMap"].as_object().map(|m| m.keys().cloned().collect()).unwrap_or_default()
}

fn ids(list: &Value) -> BTreeSet<String> {
    list.as_array().map(|a| a.iter().filter_map(|e| e["id"].as_str().map(str::to_string)).collect()).unwrap_or_default()
}

fn expires(map: &Value) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(map["expiresAt"].as_str().unwrap()).unwrap().with_timezone(&Utc)
}

fn sensor(name: &str, members: Value) -> Value {
    let mut e = json!({"id": urn(name), "type": if name.starts_with('v') { "Valve" } else { "Sensor" }});
    e.as_object_mut().unwrap().extend(members.as_object().unwrap().clone());
    e
}

/// Default tenant: s1 (temperature 21, scope /east), s2 (temperature 30), s3 (humidity 50 only),
/// valve v1 (temperature 21, feeds s2). Tenant east: e1 (temperature 21).
async fn seed(app: &crate::http::App) {
    let p = |v: Value| json!({"type": "Property", "value": v});
    let default = [
        sensor("s1", json!({"temperature": p(json!(21)), "scope": "/east"})),
        sensor("s2", json!({"temperature": p(json!(30))})),
        sensor("s3", json!({"humidity": p(json!(50))})),
        sensor("v1", json!({"temperature": p(json!(21)), "feeds": {"type": "Relationship", "object": urn("s2")}})),
    ];
    for e in default {
        let r = call(app, "POST", "/ngsi-ld/v1/entities", Some(e)).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    }
    let r =
        in_tenant(app, EAST, "POST", "/ngsi-ld/v1/entities", Some(sensor("e1", json!({"temperature": p(json!(21))}))))
            .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
}

/// Creates a map by GET and checks it against `want` and against Query Entities with the same
/// local parameters.
async fn map_of(app: &crate::http::App, tenant: Option<&str>, query: &str, want: &BTreeSet<String>) -> Value {
    let uri = format!("/ngsi-ld/v1/entityMaps?{query}");
    let r = match tenant {
        Some(t) => in_tenant(app, t, "GET", &uri, None).await,
        None => call(app, "GET", &uri, None).await,
    };
    assert_eq!(r.status, StatusCode::CREATED, "{query}: {}", r.body);
    assert_eq!(&keys(&r.body), want, "{query}");
    let entities = format!("/ngsi-ld/v1/entities?{query}&limit=1000");
    let q = match tenant {
        Some(t) => in_tenant(app, t, "GET", &entities, None).await,
        None => call(app, "GET", &entities, None).await,
    };
    assert_eq!(q.status, StatusCode::OK, "{query}: {}", q.body);
    assert_eq!(&ids(&q.body), want, "Query Entities for {query}");
    r.body
}

#[tokio::test]
async fn lifecycle_of_a_local_entity_map() {
    let (app, _db) = app();
    seed(&app).await;
    let before = Utc::now();
    let r = call(&app, "GET", "/ngsi-ld/v1/entityMaps?type=Sensor&local=true", None).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let map = r.body.clone();
    let id = map["id"].as_str().unwrap().to_string();
    assert!(id.starts_with("urn:ngsi-ld:EntityMap:"), "{id}");
    assert_eq!(r.headers["NGSILD-EntityMap"], format!("/ngsi-ld/v1/entityMaps/{id}").as_str());
    assert_eq!(r.headers["content-type"], "application/json");
    assert!(r.headers.contains_key("link"));
    let mut expected = json!({"id": id, "type": "EntityMap", "expiresAt": map["expiresAt"],
        "entityMap": {urn("s1"): ["@none"], urn("s2"): ["@none"], urn("s3"): ["@none"]}, "linkedMaps": {}});
    assert_eq!(map, expected);
    // The default lifetime is one hour (ANTARES_ENTITY_MAP_LIFETIME_S).
    let lifetime = expires(&map) - before;
    assert!(lifetime > chrono::Duration::minutes(59) && lifetime <= chrono::Duration::minutes(61), "{lifetime}");

    let path = format!("/ngsi-ld/v1/entityMaps/{id}");
    let r = call(&app, "GET", &path, None).await;
    assert_eq!((r.status, &r.body), (StatusCode::OK, &expected));
    // JSON-LD carries the @context in the body.
    let r = send(&app, "GET", &path, None, &[("Accept", "application/ld+json")]).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.get("@context").is_some(), "{}", r.body);
    assert_eq!(keys(&r.body), keys(&expected));

    // The map fixes its Entities: a new matching sensor and a deleted one do not change it.
    let p = json!({"type": "Property", "value": 5});
    let r = call(&app, "POST", "/ngsi-ld/v1/entities", Some(sensor("s4", json!({"temperature": p})))).await;
    assert_eq!(r.status, StatusCode::CREATED);
    let r = call(&app, "DELETE", &format!("/ngsi-ld/v1/entities/{}", urn("s2")), None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(call(&app, "GET", &path, None).await.body, expected);

    // Only the expiry changes; output-only members, type and id are accepted and ignored.
    let later = (Utc::now() + chrono::Duration::hours(2)).format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let fragment = json!({"expiresAt": later, "entityMap": {"urn:x:y": ["urn:r"]}, "linkedMaps": {"urn:r": "urn:m"},
        "type": "EntityMap", "id": id});
    let r = call(&app, "PATCH", &path, Some(fragment)).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    expected["expiresAt"] = json!(format!("{}.000000Z", later.trim_end_matches('Z')));
    assert_eq!(call(&app, "GET", &path, None).await.body, expected);
    let r = call(&app, "PATCH", &path, Some(json!({}))).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(call(&app, "GET", &path, None).await.body, expected);
    // An expiry beyond the maximum lifetime (one day) is kept at the maximum.
    let r = call(&app, "PATCH", &path, Some(json!({"expiresAt": "2999-01-01T00:00:00Z"}))).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let capped = expires(&call(&app, "GET", &path, None).await.body) - Utc::now();
    assert!(capped <= chrono::Duration::days(1) && capped > chrono::Duration::hours(23), "{capped}");

    let r = call(&app, "DELETE", &path, None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    for (method, body) in [("GET", None), ("PATCH", Some(json!({"expiresAt": later}))), ("DELETE", None)] {
        let r = call(&app, method, &path, body).await;
        assert_eq!((r.status, error(&r).as_str()), (StatusCode::NOT_FOUND, "ResourceNotFound"), "{method}");
    }
}

#[tokio::test]
async fn what_a_local_map_holds() {
    let (app, _db) = app();
    seed(&app).await;
    let all = set(&["s1", "s2", "s3", "v1"]);
    for (query, want) in [
        ("type=Sensor&local=true", set(&["s1", "s2", "s3"])),
        ("type=Sensor&q=temperature%3E25&local=true", set(&["s2"])),
        ("attrs=humidity&local=true", set(&["s3"])),
        ("type=Sensor&idPattern=.*s%5B12%5D%24&local=true", set(&["s1", "s2"])),
        (&format!("id={},{}&local=true", urn("s1"), urn("v1")), set(&["s1", "v1"])),
        ("type=Sensor,Valve&local=true", all.clone()),
        ("type=Sensor&scopeQ=/east&local=true", set(&["s1"])),
        ("type=Sensor&q=temperature==99&local=true", set(&[])),
        // type=* implies local scope (clause 5.2.33).
        ("type=*", all.clone()),
        // Linked Entity terms over local data (clause 4.5.23.1); the map holds the matching
        // Entities, not the ones they link to (inline join, so that Query Entities lists the same).
        ("type=Valve&q=feeds%7Btemperature%7D%3E25&join=inline&local=true", set(&["v1"])),
        // limit is ignored (clause 5.14.4.3); paging and projection do not change the map.
        ("type=Sensor&limit=1&local=true", set(&["s1", "s2", "s3"])),
        ("type=Sensor&pick=id&local=true", set(&["s1", "s2", "s3"])),
    ] {
        let map = if query.contains("limit=1&") || query.contains("pick=") {
            let r = call(&app, "GET", &format!("/ngsi-ld/v1/entityMaps?{query}"), None).await;
            assert_eq!(r.status, StatusCode::CREATED, "{query}: {}", r.body);
            assert_eq!(keys(&r.body), want, "{query}");
            r.body
        } else {
            map_of(&app, None, query, &want).await
        };
        assert_eq!(map["linkedMaps"], json!({}), "{query}");
    }
    // The entityMap flag and an NGSILD-EntityMap header are ignored when creating (5.14.4.3).
    let r = send(
        &app,
        "GET",
        "/ngsi-ld/v1/entityMaps?type=Sensor&local=true&entityMap=true",
        None,
        &[("NGSILD-EntityMap", "/ngsi-ld/v1/entityMaps/urn:ngsi-ld:EntityMap:old")],
    )
    .await;
    assert_eq!((r.status, keys(&r.body)), (StatusCode::CREATED, set(&["s1", "s2", "s3"])), "{}", r.body);

    // POST with a Query body; entityMapLifetime is a member there.
    let before = Utc::now();
    let query = json!({"type": "Query", "entities": [{"type": "Sensor"}], "q": "temperature==21", "entityMapLifetime": "PT2H",
        "entityMap": true});
    let r = call(&app, "POST", "/ngsi-ld/v1/entityMaps?local=true", Some(query)).await;
    assert_eq!((r.status, keys(&r.body)), (StatusCode::CREATED, set(&["s1"])), "{}", r.body);
    let lifetime = expires(&r.body) - before;
    assert!(lifetime > chrono::Duration::minutes(119) && lifetime <= chrono::Duration::minutes(121), "{lifetime}");
    let id = r.body["id"].as_str().unwrap();
    assert_eq!(r.headers["NGSILD-EntityMap"], format!("/ngsi-ld/v1/entityMaps/{id}").as_str());
    // A lifetime beyond the maximum (one day) is capped.
    let before = Utc::now();
    let r = call(&app, "GET", "/ngsi-ld/v1/entityMaps?type=Sensor&local=true&entityMapLifetime=P30D", None).await;
    assert_eq!(r.status, StatusCode::CREATED);
    let lifetime = expires(&r.body) - before;
    assert!(lifetime > chrono::Duration::hours(23) && lifetime <= chrono::Duration::hours(25), "{lifetime}");
}

#[tokio::test]
async fn refused_and_invalid_requests() {
    let (app, _db) = app();
    seed(&app).await;
    let get = |q: &str| format!("/ngsi-ld/v1/entityMaps?{q}");
    let cases: Vec<(String, StatusCode, &str)> = vec![
        // Not limited to local scope: the map would need split Entities or Context Sources.
        (get("type=Sensor"), StatusCode::UNPROCESSABLE_ENTITY, "OperationNotSupported"),
        (get("type=Sensor&local=false"), StatusCode::UNPROCESSABLE_ENTITY, "OperationNotSupported"),
        (get("type=Sensor&splitEntities=false"), StatusCode::UNPROCESSABLE_ENTITY, "OperationNotSupported"),
        // Too wide (5.14.4.4), checked first.
        (get("idPattern=.*"), StatusCode::BAD_REQUEST, "BadRequestData"),
        // Invalid input is BadRequestData whether or not local scope is given.
        (get("id=not%20a%20uri&local=true"), StatusCode::BAD_REQUEST, "BadRequestData"),
        (get("type=Sensor&q=temperature%3E%3E1"), StatusCode::BAD_REQUEST, "BadRequestData"),
        (get("type=Sensor&q=temperature%3E%3E1&local=true"), StatusCode::BAD_REQUEST, "BadRequestData"),
        (get("type=Valve&q=feeds%7Btemperature%7D%3E25&local=true"), StatusCode::BAD_REQUEST, "BadRequestData"),
        (get("type=Sensor&local=true&entityMapLifetime=soon"), StatusCode::BAD_REQUEST, "BadRequestData"),
        (get("type=Sensor&local=true&splitEntities=maybe"), StatusCode::BAD_REQUEST, "BadRequestData"),
        (get("type=Sensor&local=true&geometryProperty=location"), StatusCode::BAD_REQUEST, "BadRequestData"),
        (get("type=Sensor&local=maybe"), StatusCode::BAD_REQUEST, "BadRequestData"),
        (get("type=Sensor&local=true&colour=red"), StatusCode::BAD_REQUEST, "InvalidRequest"),
        // Inputs that would change the map but are not evaluated.
        (get("type=Sensor&local=true&csf=x==1"), StatusCode::UNPROCESSABLE_ENTITY, "OperationNotSupported"),
        (get("type=Sensor&local=true&containedBy=urn:a:b"), StatusCode::UNPROCESSABLE_ENTITY, "OperationNotSupported"),
        (
            get("type=Sensor&local=true&entityMapLifetime=PT0.5H"),
            StatusCode::UNPROCESSABLE_ENTITY,
            "OperationNotSupported",
        ),
    ];
    for (uri, status, kind) in cases {
        let r = call(&app, "GET", &uri, None).await;
        assert_eq!((r.status, error(&r).as_str()), (status, kind), "{uri}: {}", r.body);
        assert!(!r.headers.contains_key("NGSILD-EntityMap"), "{uri}");
    }
    let r = send(&app, "GET", &get("type=Sensor&local=true"), None, &[("Accept", "application/geo+json")]).await;
    assert_eq!(r.status, StatusCode::NOT_ACCEPTABLE, "{}", r.body);
    for (body, status) in [
        ("[1]", StatusCode::BAD_REQUEST),
        ("{not json", StatusCode::BAD_REQUEST),
        (r#"{"type": "Query", "entities": [{"type": "Sensor"}], "entityMapLifetime": 5}"#, StatusCode::BAD_REQUEST),
        (r#"{"type": "Query", "entities": [{"type": "Sensor"}], "csf": "x==1"}"#, StatusCode::UNPROCESSABLE_ENTITY),
        (r#"{"type": "Query", "entities": [{"type": "Sensor"}]}"#, StatusCode::UNPROCESSABLE_ENTITY),
    ] {
        let uri = if status == StatusCode::UNPROCESSABLE_ENTITY && !body.contains("csf") {
            "/ngsi-ld/v1/entityMaps"
        } else {
            "/ngsi-ld/v1/entityMaps?local=true"
        };
        let r = send(&app, "POST", uri, Some(body), &[]).await;
        assert_eq!(r.status, status, "{body}: {}", r.body);
    }

    // Invalid and unknown EntityMap ids.
    let unknown = "/ngsi-ld/v1/entityMaps/urn:ngsi-ld:EntityMap:unknown";
    let invalid = "/ngsi-ld/v1/entityMaps/not%20a%20uri";
    let fragment = json!({"expiresAt": "2999-01-01T00:00:00Z"});
    for (method, body) in [("GET", None), ("PATCH", Some(fragment.clone())), ("DELETE", None)] {
        let r = call(&app, method, invalid, body.clone()).await;
        assert_eq!((r.status, error(&r).as_str()), (StatusCode::BAD_REQUEST, "BadRequestData"), "{method}");
        let r = call(&app, method, unknown, body).await;
        assert_eq!((r.status, error(&r).as_str()), (StatusCode::NOT_FOUND, "ResourceNotFound"), "{method}");
    }
    // An update fragment is checked before the map is looked up.
    let r = call(&app, "GET", &get("type=Sensor&local=true"), None).await;
    let path = format!("/ngsi-ld/v1/entityMaps/{}", r.body["id"].as_str().unwrap());
    let kept = r.body.clone();
    for (fragment, target) in [
        (r#"{"expiresAt": "tomorrow"}"#, &path),
        (r#"{"expiresAt": "2001-01-01T00:00:00Z"}"#, &path),
        (r#"{"type": "Entity"}"#, &path),
        (r#"{"id": "urn:ngsi-ld:EntityMap:other"}"#, &path),
        (r#"{"colour": "red"}"#, &path),
        (r#"{"expiresAt": "tomorrow"}"#, &unknown.to_string()),
    ] {
        let r = send(&app, "PATCH", target, Some(fragment), &[]).await;
        assert_eq!((r.status, error(&r).as_str()), (StatusCode::BAD_REQUEST, "BadRequestData"), "{fragment}");
    }
    let r = send(&app, "PATCH", &path, Some("{not json"), &[]).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(call(&app, "GET", &path, None).await.body, kept);

    // Temporal EntityMaps are not implemented.
    for method in ["GET", "POST"] {
        let r = call(&app, method, "/ngsi-ld/v1/temporal/entityMaps?type=Sensor&local=true", Some(json!({}))).await;
        assert_eq!((r.status, error(&r).as_str()), (StatusCode::UNPROCESSABLE_ENTITY, "OperationNotSupported"));
    }
}

#[tokio::test]
async fn maps_belong_to_their_tenant() {
    let (app, _db) = app();
    seed(&app).await;
    let east = map_of(&app, Some(EAST), "type=Sensor&local=true", &[urn("e1")].into()).await;
    let home = map_of(&app, None, "type=Sensor&local=true", &set(&["s1", "s2", "s3"])).await;
    let east_path = format!("/ngsi-ld/v1/entityMaps/{}", east["id"].as_str().unwrap());
    let home_path = format!("/ngsi-ld/v1/entityMaps/{}", home["id"].as_str().unwrap());
    assert_eq!(call(&app, "GET", &east_path, None).await.status, StatusCode::NOT_FOUND);
    assert_eq!(in_tenant(&app, EAST, "GET", &home_path, None).await.status, StatusCode::NOT_FOUND);
    assert_eq!(call(&app, "DELETE", &east_path, None).await.status, StatusCode::NOT_FOUND);
    let fragment = json!({"expiresAt": "2999-01-01T00:00:00Z"});
    assert_eq!(in_tenant(&app, EAST, "PATCH", &home_path, Some(fragment)).await.status, StatusCode::NOT_FOUND);
    assert_eq!(in_tenant(&app, EAST, "GET", &east_path, None).await.body, east);
    assert_eq!(call(&app, "GET", &home_path, None).await.body, home);
    assert_eq!(in_tenant(&app, EAST, "DELETE", &east_path, None).await.status, StatusCode::NO_CONTENT);
    assert_eq!(call(&app, "GET", &home_path, None).await.body, home);
}

#[tokio::test]
async fn queries_next_to_entity_maps() {
    let (app, _db) = app();
    seed(&app).await;
    let query = "/ngsi-ld/v1/entities?type=Sensor";
    let before = call(&app, "GET", query, None).await;
    assert_eq!((before.status, ids(&before.body)), (StatusCode::OK, set(&["s1", "s2", "s3"])));
    let r = call(&app, "GET", "/ngsi-ld/v1/entityMaps?type=Sensor&q=temperature%3E25&local=true", None).await;
    assert_eq!(r.status, StatusCode::CREATED);
    let location = r.headers["NGSILD-EntityMap"].to_str().unwrap().to_string();
    assert_eq!(call(&app, "GET", query, None).await.body, before.body);
    // Query Entities answers from the map (entity_map_paging_tests.rs covers it); every other
    // operation that could use one refuses it rather than ignoring it.
    let with_map = [("NGSILD-EntityMap", location.as_str())];
    let creating = "/ngsi-ld/v1/entities?type=Sensor&q=temperature%3E25&local=true";
    let r = send(&app, "GET", creating, None, &with_map).await;
    assert_eq!((r.status, ids(&r.body)), (StatusCode::OK, set(&["s2"])), "{}", r.body);
    assert_eq!(r.headers["NGSILD-EntityMap"], location.as_str());
    // Without the creating q it is another query, which may not use the map (clause 5.5.14).
    let r = send(&app, "GET", query, None, &with_map).await;
    assert_eq!((r.status, error(&r).as_str()), (StatusCode::BAD_REQUEST, "BadRequestData"), "{}", r.body);
    // POST /entityOperations/query is the same operation (clause 6.23; entity_map_post_tests.rs).
    let post = "/ngsi-ld/v1/entityOperations/query?local=true";
    let same = r#"{"type": "Query", "entities": [{"type": "Sensor"}], "q": "temperature>25"}"#;
    let r = send(&app, "POST", post, Some(same), &with_map).await;
    assert_eq!((r.status, ids(&r.body)), (StatusCode::OK, set(&["s2"])), "{}", r.body);
    let other = r#"{"type": "Query", "entities": [{"type": "Sensor"}]}"#;
    let r = send(&app, "POST", post, Some(other), &with_map).await;
    assert_eq!((r.status, error(&r).as_str()), (StatusCode::BAD_REQUEST, "BadRequestData"), "{}", r.body);
    let refused = [
        ("GET", format!("/ngsi-ld/v1/entities/{}", urn("s1")), None),
        ("DELETE", "/ngsi-ld/v1/entities?type=Valve".to_string(), None),
        (
            "GET",
            "/ngsi-ld/v1/temporal/entities?type=Sensor&timerel=after&timeAt=2020-01-01T00:00:00Z".to_string(),
            None,
        ),
        ("GET", format!("/ngsi-ld/v1/temporal/entities/{}", urn("s1")), None),
        (
            "POST",
            "/ngsi-ld/v1/temporal/entityOperations/query".to_string(),
            Some(
                r#"{"type": "Query", "entities": [{"type": "Sensor"}], "temporalQ": {"timerel": "after", "timeAt": "2020-01-01T00:00:00Z"}}"#,
            ),
        ),
    ];
    for (method, uri, body) in refused {
        let r = send(&app, method, &uri, body, &with_map).await;
        assert_eq!(
            (r.status, error(&r).as_str()),
            (StatusCode::UNPROCESSABLE_ENTITY, "OperationNotSupported"),
            "{method} {uri}"
        );
    }
    assert_eq!(call(&app, "GET", &format!("/ngsi-ld/v1/entities/{}", urn("v1")), None).await.status, StatusCode::OK);
    // A new map from Query Entities needs local scope, as Create EntityMap does here.
    let r = call(&app, "GET", &format!("{query}&entityMap=true"), None).await;
    assert_eq!((r.status, error(&r).as_str()), (StatusCode::UNPROCESSABLE_ENTITY, "OperationNotSupported"));
    assert_eq!(call(&app, "DELETE", &location, None).await.status, StatusCode::NO_CONTENT);
    assert_eq!(call(&app, "GET", query, None).await.body, before.body);
}

#[tokio::test]
async fn expiry_capacity_and_size() {
    let limits = Limits { entity_maps_max: 2, entity_map_max_entities: 2, ..Limits::default() };
    let (app, _db) = app_with(limits);
    seed(&app).await;
    // At its expiry a map is no longer known.
    let r = call(&app, "GET", "/ngsi-ld/v1/entityMaps?type=Valve&local=true&entityMapLifetime=PT1S", None).await;
    assert_eq!(r.status, StatusCode::CREATED);
    let path = format!("/ngsi-ld/v1/entityMaps/{}", r.body["id"].as_str().unwrap());
    assert_eq!(call(&app, "GET", &path, None).await.status, StatusCode::OK);
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert_eq!(call(&app, "GET", &path, None).await.status, StatusCode::NOT_FOUND);
    // A tenant holds at most two live maps; a third is refused and neither live map is dropped.
    let mut paths = Vec::new();
    for lifetime in ["PT3H", "PT1H"] {
        let uri = format!("/ngsi-ld/v1/entityMaps?type=Valve&local=true&entityMapLifetime={lifetime}");
        let r = call(&app, "GET", &uri, None).await;
        assert_eq!(r.status, StatusCode::CREATED);
        paths.push(format!("/ngsi-ld/v1/entityMaps/{}", r.body["id"].as_str().unwrap()));
    }
    let r = call(&app, "GET", "/ngsi-ld/v1/entityMaps?type=Valve&local=true&entityMapLifetime=PT2H", None).await;
    assert_eq!((r.status, error(&r).as_str()), (StatusCode::CONFLICT, "Conflict"), "{}", r.body);
    let statuses: Vec<_> = futures_statuses(&app, &paths).await;
    assert_eq!(statuses, [StatusCode::OK, StatusCode::OK]);
    assert_eq!(call(&app, "DELETE", &paths[1], None).await.status, StatusCode::NO_CONTENT);
    // A map of more Entities than allowed is refused, not truncated.
    let r = call(&app, "GET", "/ngsi-ld/v1/entityMaps?type=Sensor&local=true", None).await;
    assert_eq!((r.status, error(&r).as_str()), (StatusCode::FORBIDDEN, "TooManyResults"), "{}", r.body);
    let r = call(&app, "GET", "/ngsi-ld/v1/entityMaps?type=Sensor&q=temperature%3E25&local=true", None).await;
    assert_eq!((r.status, keys(&r.body)), (StatusCode::CREATED, set(&["s2"])));
}

async fn futures_statuses(app: &crate::http::App, paths: &[String]) -> Vec<StatusCode> {
    let mut out = Vec::new();
    for p in paths {
        out.push(call(app, "GET", p, None).await.status);
    }
    out
}
