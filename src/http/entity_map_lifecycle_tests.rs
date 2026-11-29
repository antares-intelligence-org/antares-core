//! The lifecycle of local EntityMaps (ETSI GS CIM 009 V1.9.1 clauses 4.5.25, 5.2.39, 5.5.14,
//! 5.14): a map stays usable until the `expiresAt` it was issued with unless its client deletes
//! it; a tenant at its map limit is refused a new map (Conflict) instead of losing a live one;
//! a place frees up when a map expires or is deleted; maps do not survive a restart. Synthetic
//! gauges in tenants unrelated to those of entity_map_tests.rs, created out of id order, with
//! their own boundary times; in-process SQLite, no socket.

use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::{SqliteStore, sqlite::SqliteOptions};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::{DateTime, Utc};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const CTX: &str = "https://contexts.example.invalid/gauges.jsonld";
const WARD: &str = "ward-7";
const ANNEX: &str = "annex";

struct Db(PathBuf);

impl Drop for Db {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
        }
    }
}

fn open(path: &Path, limits: Limits) -> crate::http::App {
    let options = SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: Duration::from_secs(30) };
    let store = Arc::new(SqliteStore::open(path, options).unwrap());
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    let context: Map<String, Value> = ["Gauge", "pressure"]
        .iter()
        .map(|t| (t.to_string(), json!(format!("https://vocab.example.invalid/gauges#{t}"))))
        .collect();
    ld.loader().insert(CTX, json!({"@context": context}));
    crate::http::app(AppState::new(ld, store, "http://localhost".into(), limits, false))
}

fn fresh(limits: Limits) -> (crate::http::App, Db) {
    let db = Db(std::env::temp_dir().join(format!("antares-entitymap-life-{}.db", uuid::Uuid::new_v4())));
    (open(&db.0, limits), db)
}

fn two_per_tenant() -> Limits {
    Limits { entity_maps_max: 2, ..Limits::default() }
}

async fn call(
    app: &crate::http::App,
    tenant: &str,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, bool, Value) {
    let link = format!(r#"<{CTX}>; rel="http://www.w3.org/ns/json-ld#context"; type="application/ld+json""#);
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("Content-Type", "application/json")
        .header("Link", link)
        .header("NGSILD-Tenant", tenant)
        .body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let (status, located) = (response.status(), response.headers().contains_key("NGSILD-EntityMap"));
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, located, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn gauge(id: &str) -> String {
    format!("urn:ngsi-ld:Gauge:{id}")
}

/// zz-090 (pressure 7), mm-045 (pressure 3), aa-001 (pressure 1), created in that order.
async fn seed(app: &crate::http::App, tenant: &str) {
    for (id, pressure) in [("zz-090", 7), ("mm-045", 3), ("aa-001", 1)] {
        let e = json!({"id": gauge(id), "type": "Gauge", "pressure": {"type": "Property", "value": pressure}});
        let (status, _, body) = call(app, tenant, "POST", "/ngsi-ld/v1/entities", Some(e)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    }
}

/// Creates a map; returns its path and body.
async fn create(app: &crate::http::App, tenant: &str, query: &str) -> (String, Value) {
    let (status, located, body) = call(app, tenant, "GET", &format!("/ngsi-ld/v1/entityMaps?{query}"), None).await;
    assert_eq!(status, StatusCode::CREATED, "{query}: {body}");
    assert!(located);
    (format!("/ngsi-ld/v1/entityMaps/{}", body["id"].as_str().unwrap()), body)
}

async fn refused(app: &crate::http::App, tenant: &str, query: &str) -> String {
    let (status, located, body) = call(app, tenant, "GET", &format!("/ngsi-ld/v1/entityMaps?{query}"), None).await;
    assert!(!located, "{query}");
    assert_eq!(status, StatusCode::CONFLICT, "{query}: {body}");
    assert_eq!(body["type"], "https://uri.etsi.org/ngsi-ld/errors/Conflict");
    body["detail"].as_str().unwrap_or_default().to_string()
}

fn expires(map: &Value) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(map["expiresAt"].as_str().unwrap()).unwrap().with_timezone(&Utc)
}

fn order(map: &Value) -> Vec<String> {
    map["entityMap"].as_object().unwrap().keys().cloned().collect()
}

#[tokio::test]
async fn a_full_tenant_is_refused_and_keeps_its_live_maps() {
    let (app, _db) = fresh(two_per_tenant());
    for tenant in [WARD, ANNEX] {
        seed(&app, tenant).await;
    }
    let (first, first_body) = create(&app, WARD, "type=Gauge&q=pressure%3E2&local=true&entityMapLifetime=PT5H").await;
    let (second, second_body) = create(&app, WARD, "type=Gauge&local=true&entityMapLifetime=PT4H").await;
    // The map lists its Entities in the order they were created, not by id.
    assert_eq!(order(&second_body), [gauge("zz-090"), gauge("mm-045"), gauge("aa-001")]);
    assert_eq!(order(&first_body), [gauge("zz-090"), gauge("mm-045")]);

    let detail = refused(&app, WARD, "type=Gauge&local=true&entityMapLifetime=PT1H").await;
    assert!(detail.contains(second_body["expiresAt"].as_str().unwrap()), "{detail}");
    let query = json!({"type": "Query", "entities": [{"type": "Gauge"}]});
    let (status, located, _) = call(&app, WARD, "POST", "/ngsi-ld/v1/entityMaps?local=true", Some(query)).await;
    assert_eq!((status, located), (StatusCode::CONFLICT, false));
    // Admission is decided before any Entity is selected: a request that would be too large is
    // refused for the full tenant, not for its size; invalid input is still BadRequestData.
    let small = Limits { entity_maps_max: 2, entity_map_max_entities: 1, ..Limits::default() };
    let (tight, _tight_db) = fresh(small);
    seed(&tight, WARD).await;
    create(&tight, WARD, "type=Gauge&q=pressure%3E5&local=true").await;
    create(&tight, WARD, "type=Gauge&q=pressure%3C2&local=true").await;
    refused(&tight, WARD, "type=Gauge&local=true").await;
    let (status, _, _) =
        call(&tight, WARD, "GET", "/ngsi-ld/v1/entityMaps?type=Gauge&q=pressure%3E%3E1&local=true", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Both live maps are intact, expiry included; another tenant is not affected.
    assert_eq!(call(&app, WARD, "GET", &first, None).await.2, first_body);
    assert_eq!(call(&app, WARD, "GET", &second, None).await.2, second_body);
    create(&app, ANNEX, "type=Gauge&local=true").await;
    create(&app, ANNEX, "type=Gauge&local=true").await;
    refused(&app, ANNEX, "type=Gauge&local=true").await;

    // Deleting a map frees its place; the tenant is full again after the next one.
    assert_eq!(call(&app, WARD, "DELETE", &first, None).await.0, StatusCode::NO_CONTENT);
    let (third, third_body) = create(&app, WARD, "type=Gauge&q=pressure%3C5&local=true").await;
    assert_eq!(order(&third_body), [gauge("mm-045"), gauge("aa-001")]);
    refused(&app, WARD, "type=Gauge&local=true").await;
    // Extending a live map's expiry does not take a place.
    let later = (Utc::now() + chrono::Duration::hours(6)).format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let (status, _, _) = call(&app, WARD, "PATCH", &third, Some(json!({"expiresAt": later}))).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(call(&app, WARD, "GET", &second, None).await.2, second_body);

    // Queries are not affected by the maps or by a full tenant.
    let (status, _, list) = call(&app, WARD, "GET", "/ngsi-ld/v1/entities?type=Gauge&q=pressure%3E2", None).await;
    assert_eq!(status, StatusCode::OK);
    let ids: Vec<_> = list.as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap().to_string()).collect();
    assert_eq!(ids, [gauge("zz-090"), gauge("mm-045")]);
}

#[tokio::test]
async fn a_place_frees_up_when_a_map_expires() {
    let (app, _db) = fresh(two_per_tenant());
    seed(&app, ANNEX).await;
    let (short, short_body) = create(&app, ANNEX, "type=Gauge&local=true&entityMapLifetime=PT1S").await;
    let (long, long_body) = create(&app, ANNEX, "type=Gauge&local=true&entityMapLifetime=PT6H").await;
    refused(&app, ANNEX, "type=Gauge&local=true").await;
    // Usable until the expiresAt it was issued with.
    let deadline = expires(&short_body);
    assert!(Utc::now() < deadline);
    assert_eq!(call(&app, ANNEX, "GET", &short, None).await.0, StatusCode::OK);
    let wait = (deadline - Utc::now()).to_std().unwrap_or_default() + Duration::from_millis(50);
    tokio::time::sleep(wait).await;
    assert!(Utc::now() > deadline);
    let (status, _, body) = call(&app, ANNEX, "GET", &short, None).await;
    assert_eq!(
        (status, body["type"].as_str()),
        (StatusCode::NOT_FOUND, Some("https://uri.etsi.org/ngsi-ld/errors/ResourceNotFound"))
    );
    let (next, _) = create(&app, ANNEX, "type=Gauge&q=pressure%3E2&local=true").await;
    assert_ne!(next, short);
    assert_eq!(call(&app, ANNEX, "GET", &long, None).await.2, long_body);
    refused(&app, ANNEX, "type=Gauge&local=true").await;
}

#[tokio::test]
async fn maps_do_not_survive_a_restart() {
    let db = Db(std::env::temp_dir().join(format!("antares-entitymap-restart-{}.db", uuid::Uuid::new_v4())));
    let (path, before) = {
        let app = open(&db.0, two_per_tenant());
        seed(&app, WARD).await;
        let (path, _) = create(&app, WARD, "type=Gauge&local=true&entityMapLifetime=PT6H").await;
        create(&app, WARD, "type=Gauge&local=true").await;
        let entities = call(&app, WARD, "GET", "/ngsi-ld/v1/entities?type=Gauge", None).await.2;
        (path, entities)
    };
    // A new broker over the same data file has the Entities but no maps, so the tenant has room.
    let app = open(&db.0, two_per_tenant());
    assert_eq!(call(&app, WARD, "GET", "/ngsi-ld/v1/entities?type=Gauge", None).await.2, before);
    let fragment = json!({"expiresAt": "2999-01-01T00:00:00Z"});
    for (method, body) in [("GET", None), ("PATCH", Some(fragment)), ("DELETE", None)] {
        assert_eq!(call(&app, WARD, method, &path, body).await.0, StatusCode::NOT_FOUND, "{method}");
    }
    create(&app, WARD, "type=Gauge&local=true").await;
    create(&app, WARD, "type=Gauge&local=true").await;
    refused(&app, WARD, "type=Gauge&local=true").await;
}

/// A tenant label that holds no Entities gets an empty map, as its Query Entities answers an empty
/// list (Antares Core does not answer NonexistentTenant for reads): any label can hold maps, which
/// is why the per-tenant cap does not bound process memory (docs/CONFIGURATION.md).
#[tokio::test]
async fn a_tenant_without_entities_gets_an_empty_map() {
    let (app, _db) = fresh(two_per_tenant());
    let (status, _, list) = call(&app, "never-used-3", "GET", "/ngsi-ld/v1/entities?type=Gauge", None).await;
    assert_eq!((status, list), (StatusCode::OK, json!([])));
    let (path, body) = create(&app, "never-used-3", "type=Gauge&local=true").await;
    assert_eq!((&body["entityMap"], &body["linkedMaps"]), (&json!({}), &json!({})));
    assert_eq!(call(&app, "never-used-3", "GET", &path, None).await.2, body);
    assert_eq!(call(&app, WARD, "GET", &path, None).await.0, StatusCode::NOT_FOUND);
}

/// The process ceiling is shared by all tenants: once it is reached, a tenant with room of its own
/// is refused with a diagnostic that says nothing about the other tenants, and a deletion
/// anywhere frees a place. Queries answer as before throughout.
#[tokio::test]
async fn the_process_ceiling_is_shared_and_says_nothing_about_other_tenants() {
    let (app, _db) = fresh(Limits { entity_maps_max: 2, entity_maps_total_max: 3, ..Limits::default() });
    for tenant in ["quay-12", "loft"] {
        seed(&app, tenant).await;
    }
    let query = "/ngsi-ld/v1/entities?type=Gauge&q=pressure%3C5";
    let before = call(&app, "loft", "GET", query, None).await;
    let (quay_a, quay_a_body) = create(&app, "quay-12", "type=Gauge&q=pressure%3E5&local=true").await;
    create(&app, "quay-12", "type=Gauge&local=true").await;
    let (loft_a, _) = create(&app, "loft", "type=Gauge&q=pressure%3C2&local=true").await;
    // loft holds one map of its two, but the process holds three.
    let detail = refused(&app, "loft", "type=Gauge&local=true").await;
    assert!(detail.contains("ANTARES_ENTITY_MAPS_TOTAL_MAX"), "{detail}");
    for other in ["quay-12", quay_a_body["id"].as_str().unwrap(), quay_a_body["expiresAt"].as_str().unwrap(), "zz-090"]
    {
        assert!(!detail.contains(other), "{detail} names {other}");
    }
    // quay-12 is at its own limit and is told about its own maps.
    let own = refused(&app, "quay-12", "type=Gauge&local=true").await;
    assert!(own.contains("ANTARES_ENTITY_MAPS_MAX"), "{own}");
    assert_eq!(call(&app, "loft", "GET", query, None).await, before);
    // A deletion in quay-12 frees a place that loft can take; the live maps are untouched.
    assert_eq!(call(&app, "quay-12", "DELETE", &quay_a, None).await.0, StatusCode::NO_CONTENT);
    create(&app, "loft", "type=Gauge&local=true").await;
    refused(&app, "loft", "type=Gauge&local=true").await;
    assert_eq!(call(&app, "loft", "GET", &loft_a, None).await.0, StatusCode::OK);
    assert_eq!(call(&app, "quay-12", "GET", &quay_a, None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(call(&app, "loft", "GET", query, None).await, before);
}
