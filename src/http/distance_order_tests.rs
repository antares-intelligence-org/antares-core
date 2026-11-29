//! Query Entities ordered by distance (ETSI GS CIM 009 V1.9.1 clauses 4.23, 5.2.43, 5.7.2.4,
//! Table 6.4.3.2-1) through GET and POST, on the memory and the SQLite store. Synthetic sites
//! around the reference point [0,-20], created out of distance order; the expected orders are read
//! off the geometry: points on the meridian lon 0 lie 0.25, 0.75, 1 and 1.5 degrees from it, and the
//! mirror pair at [0.5,-20] and [-0.5,-20] ties exactly (about 52 km), between the first two.

use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::memory::MemoryStore;
use crate::store::{SqliteStore, sqlite::SqliteOptions};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Map, Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const CTX: &str = "https://contexts.example.invalid/sites.jsonld";
const QUAY: &str = "quay-3";
const DEPOT: &str = "depot";
const SITES: &str = "/ngsi-ld/v1/entities?type=Site";
const POST_QUERY: &str = "/ngsi-ld/v1/entityOperations/query";

struct Db(Option<PathBuf>);

impl Drop for Db {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            for suffix in ["", "-wal", "-shm"] {
                let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
            }
        }
    }
}

fn app(sqlite: bool) -> (crate::http::App, Db) {
    let (store, db): (Arc<dyn crate::store::EntityStore>, Db) = match sqlite {
        false => (Arc::new(MemoryStore::in_memory()), Db(None)),
        true => {
            let path = std::env::temp_dir().join(format!("antares-distance-order-{}.db", uuid::Uuid::new_v4()));
            let options =
                SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: Duration::from_secs(30) };
            (Arc::new(SqliteStore::open(&path, options).unwrap()), Db(Some(path)))
        }
    };
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    let context: Map<String, Value> = ["Site", "kind"]
        .iter()
        .map(|t| (t.to_string(), json!(format!("https://vocab.example.invalid/sites#{t}"))))
        .collect();
    ld.loader().insert(CTX, json!({"@context": context}));
    (crate::http::app(AppState::new(ld, store, "http://localhost".into(), Limits::default(), false)), db)
}

struct Answer {
    status: StatusCode,
    count: Option<String>,
    body: Value,
}

async fn call(app: &crate::http::App, tenant: &str, method: &str, uri: &str, body: Option<Value>) -> Answer {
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
    let status = response.status();
    let count = response.headers().get("NGSILD-Results-Count").map(|v| v.to_str().unwrap().to_string());
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    Answer { status, count, body: serde_json::from_slice(&bytes).unwrap_or(Value::Null) }
}

fn names(body: &Value) -> Vec<String> {
    let list = body.as_array().unwrap_or_else(|| panic!("not a list: {body}"));
    list.iter().map(|e| e["id"].as_str().unwrap().rsplit(':').next().unwrap().to_string()).collect()
}

/// A site: a GeoProperty Point, a Property in place of a location, or no location.
fn site(name: &str, location: Option<Value>, kind: &str) -> Value {
    let mut entity = json!({"id": format!("urn:ngsi-ld:Site:{name}"), "type": "Site",
        "kind": {"type": "Property", "value": kind}});
    match location {
        Some(Value::Array(coordinates)) => {
            entity["location"] = json!({"type": "GeoProperty", "value": {"type": "Point", "coordinates": coordinates}})
        }
        Some(other) => entity["location"] = json!({"type": "Property", "value": other}),
        None => {}
    }
    entity
}

/// The sites in the given creation order.
async fn create(app: &crate::http::App, tenant: &str, order: &[&str]) {
    for name in order {
        let entity = match *name {
            "A" => site("A", Some(json!([0.0, -20.25])), "crane"),
            "B" => site("B", Some(json!([0.0, -20.75])), "crane"),
            "C" => site("C", Some(json!([0.0, -19.0])), "gate"),
            "D" => site("D", Some(json!([0.0, -21.5])), "crane"),
            "X" => site("X", Some(json!([0.5, -20.0])), "gate"),
            "Y" => site("Y", Some(json!([-0.5, -20.0])), "crane"),
            "N" => site("N", Some(json!("unmapped")), "crane"),
            _ => site(name, None, "crane"),
        };
        let answer = call(app, tenant, "POST", "/ngsi-ld/v1/entities", Some(entity)).await;
        assert_eq!(answer.status, StatusCode::CREATED, "{}", answer.body);
    }
}

const CREATED: [&str; 8] = ["D", "Y", "B", "N", "A", "M", "X", "C"];

async fn get(app: &crate::http::App, tenant: &str, query: &str) -> Answer {
    call(app, tenant, "GET", &format!("{SITES}&{query}"), None).await
}

#[tokio::test(flavor = "multi_thread")]
async fn sites_come_nearest_or_farthest_first_on_both_stores() {
    for sqlite in [false, true] {
        let (app, _db) = app(sqlite);
        create(&app, QUAY, &CREATED).await;
        let ordered = |q: &'static str, expected: &'static [&'static str]| (q, expected);
        for (query, expected) in [
            ordered("orderBy=location;dist-asc&orderFrom=[0,-20]", &["A", "Y", "X", "B", "C", "D", "N", "M"]),
            ordered(
                "orderBy=location;dist-asc&orderFrom=0,-20&orderGeometry=Point",
                &["A", "Y", "X", "B", "C", "D", "N", "M"],
            ),
            ordered("orderBy=location;dist-desc&orderFrom=[0,-20]", &["D", "C", "B", "Y", "X", "A", "N", "M"]),
            ordered("orderBy=location;dist-asc,id&orderFrom=[0,-20]", &["A", "X", "Y", "B", "C", "D", "N", "M"]),
            ordered("orderBy=location;dist-asc&orderFrom=[0,-21.5]", &["D", "B", "A", "Y", "X", "C", "N", "M"]),
            ordered(
                "orderBy=location;dist-asc&orderFrom=[0,-20]&local=true",
                &["A", "Y", "X", "B", "C", "D", "N", "M"],
            ),
            // Filter, then order, then page; the count is the filtered total.
            ordered(
                "q=kind==%22crane%22&orderBy=location;dist-asc&orderFrom=[0,-20]&offset=1&limit=2&count=true",
                &["Y", "B"],
            ),
            ordered(
                "georel=near;maxDistance==60000&geometry=Point&coordinates=[0,-20]&orderBy=location;dist-desc&orderFrom=[0,-20]",
                &["Y", "X", "A"],
            ),
        ] {
            let answer = get(&app, QUAY, query).await;
            assert_eq!(answer.status, StatusCode::OK, "{sqlite} {query}: {}", answer.body);
            assert_eq!(names(&answer.body), expected, "sqlite={sqlite} {query}");
            if query.contains("count=true") {
                assert_eq!(answer.count.as_deref(), Some("6"), "{query}");
            }
        }
        // The same ordering through the Query of POST /entityOperations/query.
        let query = |ordering: Value| json!({"type": "Query", "entities": [{"type": "Site"}], "ordering": ordering});
        for (ordering, expected) in [
            (
                json!({"orderBy": ["location;dist-asc"], "coordinates": [0, -20]}),
                ["A", "Y", "X", "B", "C", "D", "N", "M"],
            ),
            (
                json!({"orderBy": ["location;dist-desc", "id;desc"], "coordinates": [0, -20], "geometry": "Point"}),
                ["D", "C", "B", "Y", "X", "A", "N", "M"],
            ),
            (json!({"orderBy": ["kind", "id;desc"]}), ["Y", "N", "M", "D", "B", "A", "X", "C"]),
        ] {
            let answer = call(&app, QUAY, "POST", POST_QUERY, Some(query(ordering.clone()))).await;
            assert_eq!(answer.status, StatusCode::OK, "{ordering}: {}", answer.body);
            assert_eq!(names(&answer.body), expected, "sqlite={sqlite} {ordering}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_tie_follows_creation_order_and_other_queries_answer_as_before() {
    let (app, _db) = app(false);
    let reversed: Vec<&str> = CREATED.iter().rev().copied().collect();
    create(&app, QUAY, &CREATED).await;
    create(&app, DEPOT, &reversed).await;
    let asc = "orderBy=location;dist-asc&orderFrom=[0,-20]";
    assert_eq!(names(&get(&app, QUAY, asc).await.body), ["A", "Y", "X", "B", "C", "D", "N", "M"]);
    assert_eq!(names(&get(&app, DEPOT, asc).await.body), ["A", "X", "Y", "B", "C", "D", "N", "M"]);
    // Without ordering: creation order; ordering by value: unchanged.
    assert_eq!(names(&get(&app, QUAY, "limit=20").await.body), CREATED);
    assert_eq!(names(&get(&app, DEPOT, "limit=20").await.body), reversed);
    let by_value = get(&app, QUAY, "orderBy=kind;desc,id").await;
    assert_eq!(names(&by_value.body), ["C", "X", "A", "B", "D", "M", "N", "Y"]);
    let filtered = get(&app, QUAY, "q=kind==%22gate%22&count=true").await;
    assert_eq!((names(&filtered.body), filtered.count.as_deref()), (vec!["X".to_string(), "C".to_string()], Some("2")));
}

#[tokio::test(flavor = "multi_thread")]
async fn ordering_inputs_are_refused_rather_than_ignored() {
    let (app, _db) = app(true);
    create(&app, QUAY, &["A", "X"]).await;
    let (bad, unsupported) = (StatusCode::BAD_REQUEST, StatusCode::UNPROCESSABLE_ENTITY);
    for (query, status) in [
        ("orderBy=location;dist-asc", bad),
        ("orderBy=location;dist-asc&orderFrom=north", bad),
        ("orderBy=location;dist-asc&orderFrom=[0]", bad),
        ("orderBy=location;dist-asc&orderFrom=[0,-20]&orderGeometry=Circle", bad),
        ("orderBy=location;dist-asc&orderFrom=[[0,-20]]&orderGeometry=GeometryCollection", bad),
        ("orderBy=location;dist-asc&orderFrom=[0,-20]&orderGeometry=LineString", bad),
        ("orderBy=location;dist-asc&orderFrom=[[0,-20],[1,-21]]&orderGeometry=LineString", unsupported),
        ("orderBy=id;dist-asc&orderFrom=[0,-20]", bad),
        ("orderBy=location[type];dist-asc&orderFrom=[0,-20]", bad),
        ("orderBy=location.kind;dist-asc&orderFrom=[0,-20]", unsupported),
        ("orderBy=location;nearest&orderFrom=[0,-20]", bad),
        ("orderBy=kind&orderFrom=[0,-20]", bad),
        ("orderGeometry=Point", bad),
        ("orderFrom=[0,-20]", bad),
        ("orderBy=location;dist-asc&orderFrom=[0,-20]&collation=und-u-ks-identic", unsupported),
    ] {
        let answer = get(&app, QUAY, query).await;
        assert_eq!(answer.status, status, "{query}: {}", answer.body);
    }
    let query = |extra: Value| {
        let mut body = json!({"type": "Query", "entities": [{"type": "Site"}]});
        body.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        body
    };
    for (body, uri, status) in [
        (json!({"ordering": "location;dist-asc"}), POST_QUERY, bad),
        (json!({"ordering": {}}), POST_QUERY, bad),
        (json!({"ordering": {"orderBy": []}}), POST_QUERY, bad),
        (json!({"ordering": {"orderBy": ["location;dist-asc,id"], "coordinates": [0, -20]}}), POST_QUERY, bad),
        (json!({"ordering": {"orderBy": ["location;dist-asc"]}}), POST_QUERY, bad),
        (json!({"ordering": {"orderBy": ["location;dist-asc"], "coordinates": "[0,-20]"}}), POST_QUERY, bad),
        (
            json!({"ordering": {"orderBy": ["location;dist-asc"], "coordinates": [0, -20], "near": true}}),
            POST_QUERY,
            bad,
        ),
        (json!({"ordering": {"orderBy": ["kind"], "coordinates": [0, -20]}}), POST_QUERY, bad),
        (
            json!({"ordering": {"orderBy": ["location;dist-asc"], "coordinates": [[0, -20], [1, -21]], "geometry": "LineString"}}),
            POST_QUERY,
            unsupported,
        ),
        (
            json!({"ordering": {"orderBy": ["location;dist-asc"], "coordinates": [0, -20], "collation": "und"}}),
            POST_QUERY,
            unsupported,
        ),
        (json!({"ordering": {"orderBy": ["kind"]}}), "/ngsi-ld/v1/entityOperations/query?orderBy=id", bad),
    ] {
        let answer = call(&app, QUAY, "POST", uri, Some(query(body.clone()))).await;
        assert_eq!(answer.status, status, "{body}: {}", answer.body);
    }
    // Elsewhere orderFrom is refused as before: unsupported on Retrieve Entity, and not a
    // parameter of Query Temporal Evolution of Entities (Table 6.18.3.2-1, clause 6.3.20).
    let retrieve = call(&app, QUAY, "GET", "/ngsi-ld/v1/entities/urn:ngsi-ld:Site:A?orderFrom=[0,-20]", None).await;
    assert_eq!(retrieve.status, unsupported, "{}", retrieve.body);
    let temporal = call(&app, QUAY, "GET", "/ngsi-ld/v1/temporal/entities?type=Site&orderFrom=[0,-20]", None).await;
    assert_eq!(temporal.status, bad, "{}", temporal.body);
}

#[tokio::test(flavor = "multi_thread")]
async fn distance_ordering_stays_local_when_a_registration_concerns_the_query() {
    let (app, _db) = app(false);
    create(&app, QUAY, &["A", "X", "B"]).await;
    let registration = json!({"id": "urn:ngsi-ld:ContextSourceRegistration:yard", "type": "ContextSourceRegistration",
        "information": [{"entities": [{"type": "Site"}]}], "endpoint": "http://yard-source.example.invalid"});
    let answer = call(&app, QUAY, "POST", "/ngsi-ld/v1/csourceRegistrations", Some(registration)).await;
    assert_eq!(answer.status, StatusCode::CREATED, "{}", answer.body);
    let refused = get(&app, QUAY, "orderBy=location;dist-asc&orderFrom=[0,-20]").await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", refused.body);
    let local = get(&app, QUAY, "orderBy=location;dist-asc&orderFrom=[0,-20]&local=true").await;
    assert_eq!((local.status, names(&local.body)), (StatusCode::OK, vec!["A".into(), "X".into(), "B".into()]));
}
