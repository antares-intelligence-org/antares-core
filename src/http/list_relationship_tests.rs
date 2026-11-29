//! ListRelationship (ETSI GS CIM 009 V1.9.1 clauses 4.5.22, 5.2.37) and its `q` semantics
//! (clause 4.9) through create, retrieve, update, GET and POST queries, subscriptions and temporal
//! queries. Synthetic delivery routes that call at depots, under a made-up vocabulary.

use super::csubscription_tests::{next, nothing, receiver};
use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::memory::MemoryStore;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

pub(super) const LOGISTICS: &str = "https://contexts.example.invalid/logistics.jsonld";

pub(super) fn depot(name: &str) -> String {
    format!("urn:ngsi-ld:Depot:{name}")
}

pub(super) fn ld() -> Ld {
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    let vocab = |term: &str| format!("https://vocab.example.invalid/logistics#{term}");
    let context: serde_json::Map<String, Value> =
        ["Route", "stops", "detours", "depot", "zones", "checkedOn", "approvedBy"]
            .iter()
            .map(|t| (t.to_string(), Value::String(vocab(t))))
            .collect();
    ld.loader().insert(LOGISTICS, json!({"@context": context}));
    ld
}

fn app() -> crate::http::App {
    let state =
        AppState::new(ld(), Arc::new(MemoryStore::in_memory()), "http://localhost".into(), Limits::default(), false);
    crate::http::app(state)
}

pub(super) async fn call(app: &crate::http::App, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let link = format!(r#"<{LOGISTICS}>; rel="http://www.w3.org/ns/json-ld#context"; type="application/ld+json""#);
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

pub(super) fn route(n: u32) -> Value {
    json!({"id": format!("urn:ngsi-ld:Route:{n}"), "type": "Route"})
}

/// The normalized objectList: one Relationship Object per URI, in order.
pub(super) fn objects(names: &[&str]) -> Value {
    Value::Array(names.iter().map(|n| json!({"object": depot(n)})).collect())
}

pub(super) fn stops(names: &[&str]) -> Value {
    json!({"type": "ListRelationship", "objectList": objects(names)})
}

pub(super) async fn create(app: &crate::http::App, entity: Value) {
    let (status, body) = call(app, "POST", "/ngsi-ld/v1/entities", Some(entity)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

pub(super) async fn read(app: &crate::http::App, n: u32, options: &str) -> Value {
    let (status, body) = call(app, "GET", &format!("/ngsi-ld/v1/entities/urn:ngsi-ld:Route:{n}{options}"), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

#[tokio::test(flavor = "multi_thread")]
async fn the_objects_keep_their_order_in_every_accepted_form() {
    let app = app();
    // Normalized, with a repeated depot and a nested Property and Relationship.
    let mut first = route(1);
    first["stops"] = stops(&["west", "north", "west"]);
    first["stops"]["checkedOn"] = json!({"type": "Property", "value": 3});
    first["stops"]["approvedBy"] = json!({"type": "Relationship", "object": "urn:ngsi-ld:Planner:p1"});
    create(&app, first).await;
    // Concise with the type kept and the objects written as URIs (clause 5.2.37).
    let mut second = route(2);
    second["stops"] = json!({"type": "ListRelationship", "objectList": [depot("south"), depot("east")]});
    create(&app, second).await;
    // Concise without a type, mixing both item forms (clause 4.5.22.3).
    let mut third = route(3);
    third["stops"] = json!({"objectList": [depot("east"), {"object": depot("north")}]});
    create(&app, third).await;

    let normalized = read(&app, 1, "").await;
    assert_eq!(normalized["stops"]["type"], "ListRelationship");
    assert_eq!(normalized["stops"]["objectList"], objects(&["west", "north", "west"]), "{normalized}");
    assert_eq!(normalized["stops"]["checkedOn"]["value"], 3);
    assert_eq!(normalized["stops"]["approvedBy"]["object"], "urn:ngsi-ld:Planner:p1");
    assert_eq!(read(&app, 2, "").await["stops"]["objectList"], objects(&["south", "east"]));
    assert_eq!(read(&app, 3, "").await["stops"], stops(&["east", "north"]));
    let concise = read(&app, 1, "?options=concise").await;
    assert_eq!(concise["stops"]["objectList"], json!([depot("west"), depot("north"), depot("west")]), "{concise}");
    assert_eq!(read(&app, 2, "?options=concise").await["stops"]["objectList"], json!([depot("south"), depot("east")]));
}

#[tokio::test(flavor = "multi_thread")]
async fn malformed_object_lists_are_bad_request_data() {
    let app = app();
    let malformed = [
        json!({"type": "ListRelationship", "objectList": [{"object": depot("north")}, {"depot": depot("east")}]}),
        json!({"type": "ListRelationship", "objectList": [{}]}),
        json!({"type": "ListRelationship", "objectList": [{"object": 17}]}),
        json!({"type": "ListRelationship", "objectList": [{"object": "north depot"}]}),
        json!({"type": "ListRelationship", "objectList": ["north depot"]}),
        json!({"type": "ListRelationship", "objectList": [{"object": depot("north"), "note": "first"}]}),
        json!({"type": "ListRelationship", "objectList": [{"object": [depot("north"), depot("east")]}]}),
        json!({"type": "ListRelationship", "objectList": [9]}),
        json!({"type": "ListRelationship", "objectList": [true]}),
        json!({"type": "ListRelationship", "objectList": [[depot("north")]]}),
        json!({"type": "ListRelationship", "object": depot("north")}),
        json!({"type": "ListRelationship", "object": depot("north"), "objectList": objects(&["north"])}),
        json!({"type": "ListRelationship"}),
    ];
    for (n, attribute) in malformed.iter().enumerate() {
        let mut entity = route(100 + n as u32);
        entity["stops"] = attribute.clone();
        let (status, body) = call(&app, "POST", "/ngsi-ld/v1/entities", Some(entity)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{attribute}: {body}");
        assert_eq!(body["type"], "https://uri.etsi.org/ngsi-ld/errors/BadRequestData", "{attribute}");
    }
    // The same check guards every write that carries an objectList.
    let mut kept = route(1);
    kept["stops"] = stops(&["north"]);
    create(&app, kept).await;
    let bad = json!({"type": "ListRelationship", "objectList": [{"object": 17}]});
    let base = "/ngsi-ld/v1/entities/urn:ngsi-ld:Route:1";
    for (method, uri, body) in [
        ("POST", format!("{base}/attrs"), json!({"stops": bad})),
        ("PATCH", format!("{base}/attrs"), json!({"stops": bad})),
        ("PATCH", base.to_string(), json!({"stops": bad})),
        ("PUT", format!("{base}/attrs/stops"), bad.clone()),
        ("PATCH", format!("{base}/attrs/stops"), json!({"objectList": [{"object": "north depot"}]})),
        ("PATCH", format!("{base}/attrs/stops"), json!({"objectList": [{"objekt": depot("east")}]})),
    ] {
        let (status, response) = call(&app, method, &uri, Some(body.clone())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{method} {uri} {body}: {response}");
    }
    let mut batched = route(2);
    batched["stops"] = bad;
    let (status, body) = call(&app, "POST", "/ngsi-ld/v1/entityOperations/create", Some(json!([batched]))).await;
    assert_eq!(status, StatusCode::MULTI_STATUS, "{body}");
    assert_eq!(body["errors"][0]["error"]["type"], "https://uri.etsi.org/ngsi-ld/errors/BadRequestData", "{body}");
    // Nothing was written: the stored list is still the one created, and an empty list is valid.
    assert_eq!(read(&app, 1, "").await["stops"], stops(&["north"]));
    let mut empty = route(3);
    empty["stops"] = json!({"type": "ListRelationship", "objectList": []});
    create(&app, empty).await;
    assert_eq!(read(&app, 3, "").await["stops"]["objectList"], json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn updates_replace_the_list_and_null_deletes_it() {
    let app = app();
    let mut entity = route(1);
    entity["stops"] = stops(&["north", "east"]);
    entity["stops"]["checkedOn"] = json!({"type": "Property", "value": 1});
    create(&app, entity).await;
    let attr = "/ngsi-ld/v1/entities/urn:ngsi-ld:Route:1/attrs/stops";
    // Partial Attribute Update with concise URIs: the list is replaced, the sub-property stays.
    let (status, body) = call(&app, "PATCH", attr, Some(json!({"objectList": [depot("south"), depot("west")]}))).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let after = read(&app, 1, "").await;
    assert_eq!(after["stops"]["objectList"], objects(&["south", "west"]), "{after}");
    assert_eq!(after["stops"]["checkedOn"]["value"], 1, "{after}");
    // Merge with the type and URIs.
    let merge = json!({"stops": {"type": "ListRelationship", "objectList": [depot("east")]}});
    let (status, body) = call(&app, "PATCH", "/ngsi-ld/v1/entities/urn:ngsi-ld:Route:1", Some(merge)).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert_eq!(read(&app, 1, "").await["stops"]["objectList"], objects(&["east"]));
    // NGSI-LD Null as the only object deletes the attribute (clause 4.5.0).
    let null = json!({"stops": {"type": "ListRelationship", "objectList": ["urn:ngsi-ld:null"]}});
    let (status, body) = call(&app, "PATCH", "/ngsi-ld/v1/entities/urn:ngsi-ld:Route:1", Some(null)).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert!(read(&app, 1, "").await.get("stops").is_none());
}

/// Route 1 calls at west then north, route 2 at north then east, route 3 at south only; route 4
/// has no stops but a single Relationship. Route 1's list carries a nested Property, and route 1
/// has a ListProperty of zones.
async fn routes(app: &crate::http::App) {
    let mut first = route(1);
    first["stops"] = stops(&["west", "north"]);
    first["stops"]["checkedOn"] = json!({"type": "Property", "value": 3});
    first["zones"] = json!({"type": "ListProperty", "valueList": ["b", "a"]});
    let mut second = route(2);
    second["stops"] = json!({"objectList": [depot("north"), depot("east")]});
    let mut third = route(3);
    third["stops"] = json!({"type": "ListRelationship", "objectList": [depot("south")]});
    let mut fourth = route(4);
    fourth["depot"] = json!({"type": "Relationship", "object": depot("north")});
    for entity in [first, second, third, fourth] {
        create(app, entity).await;
    }
}

fn enc(q: &str) -> String {
    q.replace('%', "%25")
        .replace('"', "%22")
        .replace(';', "%3B")
        .replace('|', "%7C")
        .replace('<', "%3C")
        .replace('>', "%3E")
}

async fn found(app: &crate::http::App, q: &str) -> Vec<String> {
    let (status, body) = call(app, "GET", &format!("/ngsi-ld/v1/entities?type=Route&q={}", enc(q)), None).await;
    assert_eq!(status, StatusCode::OK, "{q}: {body}");
    route_numbers(&body)
}

fn route_numbers(body: &Value) -> Vec<String> {
    let mut ids: Vec<String> = body
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["id"].as_str().unwrap().rsplit(':').next().unwrap().to_string())
        .collect();
    ids.sort();
    ids
}

/// q terms and the routes they select: the target of a ListRelationship is its array of objects.
fn cases() -> Vec<(String, Vec<&'static str>)> {
    let d = depot;
    vec![
        (format!(r#"stops=="{}""#, d("north")), vec!["1", "2"]),
        (format!(r#"stops=="{}""#, d("west")), vec!["1"]),
        (format!("stops=={}", d("east")), vec!["2"]),
        (format!(r#"stops=="{}","{}""#, d("west"), d("south")), vec!["1", "3"]),
        (format!(r#"stops=="{}""#, d("nowhere")), vec![]),
        (format!(r#"stops!="{}""#, d("north")), vec!["3"]),
        (format!("stops!={}", d("south")), vec!["1", "2"]),
        (format!(r#"stops!="{}","{}""#, d("west"), d("east")), vec!["3"]),
        (format!(r#"stops!="{}","{}","{}""#, d("north"), d("south"), d("east")), vec![]),
        ("stops".to_string(), vec!["1", "2", "3"]),
        // Any operator other than equal or unequal does not match a ListRelationship.
        (r#"stops>"urn:a""#.to_string(), vec![]),
        (r#"stops<="urn:z""#.to_string(), vec![]),
        // A range is written with the equal operator, so it is compared object by object.
        (r#"stops=="urn:a".."urn:z""#.to_string(), vec!["1", "2", "3"]),
        ("stops~=north".to_string(), vec![]),
        ("stops!~=nowhere".to_string(), vec![]),
        // A nested Property of the ListRelationship is an ordinary Property.
        ("stops.checkedOn>2".to_string(), vec!["1"]),
        ("stops.checkedOn==4".to_string(), vec![]),
        // Combined with other terms; a Relationship and a ListProperty keep their own semantics.
        (format!(r#"stops=="{}";zones=="a""#, d("north")), vec!["1"]),
        (format!(r#"stops=="{}"|depot=="{}""#, d("east"), d("north")), vec!["2", "4"]),
        (r#"depot>"urn:a""#.to_string(), vec!["4"]),
        (r#"zones>"a""#.to_string(), vec!["1"]),
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn queries_compare_with_the_array_of_objects() {
    let app = app();
    routes(&app).await;
    for (q, expected) in cases() {
        assert_eq!(found(&app, &q).await, expected, "{q}");
    }
    // The POST binding evaluates the same q.
    for (q, expected) in cases() {
        let query = json!({"type": "Query", "entities": [{"type": "Route"}], "q": q});
        let (status, body) = call(&app, "POST", "/ngsi-ld/v1/entityOperations/query", Some(query)).await;
        assert_eq!(status, StatusCode::OK, "{q}: {body}");
        assert_eq!(route_numbers(&body), expected, "POST {q}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subscription_q_reads_the_objects() {
    let app = app();
    let (port, mut rx) = receiver().await;
    let sub = json!({"type": "Subscription", "entities": [{"type": "Route"}],
        "q": format!(r#"stops=="{}""#, depot("south")),
        "notification": {"endpoint": {"uri": format!("http://127.0.0.1:{port}/n")}}});
    let (status, body) = call(&app, "POST", "/ngsi-ld/v1/subscriptions", Some(sub)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let mut elsewhere = route(10);
    elsewhere["stops"] = stops(&["north", "east"]);
    create(&app, elsewhere).await;
    nothing(&mut rx).await;
    let mut calling = route(11);
    calling["stops"] = json!({"objectList": [depot("east"), depot("south")]});
    create(&app, calling).await;
    let notification = next(&mut rx).await;
    assert_eq!(notification["data"][0]["id"], "urn:ngsi-ld:Route:11", "{notification}");
    assert_eq!(notification["data"][0]["stops"]["objectList"], objects(&["east", "south"]), "{notification}");
    // An update that adds the depot to the other route makes it match.
    let attr = "/ngsi-ld/v1/entities/urn:ngsi-ld:Route:10/attrs/stops";
    let (status, _) = call(&app, "PATCH", attr, Some(json!({"objectList": [depot("south")]}))).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(next(&mut rx).await["data"][0]["id"], "urn:ngsi-ld:Route:10");
}

#[tokio::test(flavor = "multi_thread")]
async fn temporal_queries_compare_each_instant_with_its_objects() {
    use crate::store::{SqliteStore, sqlite::SqliteOptions};
    let path = std::env::temp_dir().join(format!("antares-listrel-{}.db", uuid::Uuid::new_v4()));
    let options =
        SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: std::time::Duration::from_secs(30) };
    let store = Arc::new(SqliteStore::open(&path, options).unwrap());
    let app = crate::http::app(AppState::new(ld(), store, "http://localhost".into(), Limits::default(), false));
    // The route called at north and west in the morning, at south in the afternoon.
    let at = |hm: &str| format!("2026-05-02T{hm}:00Z");
    let evolution = json!({"id": "urn:ngsi-ld:Route:20", "type": "Route", "stops": [
        {"type": "ListRelationship", "objectList": objects(&["north", "west"]), "observedAt": at("08:00")},
        {"type": "ListRelationship", "objectList": [depot("south")], "observedAt": at("15:00")}]});
    let (status, body) = call(&app, "POST", "/ngsi-ld/v1/temporal/entities", Some(evolution)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let morning = format!("timerel=before&timeAt={}", at("12:00"));
    let afternoon = format!("timerel=after&timeAt={}", at("12:00"));
    for (q, window, expected) in [
        (format!(r#"stops=="{}""#, depot("west")), &morning, 1),
        (format!(r#"stops=="{}""#, depot("west")), &afternoon, 0),
        (format!(r#"stops!="{}""#, depot("west")), &afternoon, 1),
        (format!(r#"stops=="{}""#, depot("south")), &afternoon, 1),
        (r#"stops>"urn:a""#.to_string(), &morning, 0),
    ] {
        let uri = format!("/ngsi-ld/v1/temporal/entities?type=Route&q={}&{window}", enc(&q));
        let (status, body) = call(&app, "GET", &uri, None).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
        assert_eq!(body.as_array().unwrap().len(), expected, "{uri}: {body}");
    }
    let query = json!({"type": "Query", "entities": [{"type": "Route"}], "q": format!(r#"stops=="{}""#, depot("north")),
        "temporalQ": {"timerel": "before", "timeAt": at("12:00")}});
    let (status, body) = call(&app, "POST", "/ngsi-ld/v1/temporal/entityOperations/query", Some(query)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body.as_array().unwrap().len(), 1, "{body}");
    // Malformed objects are refused here too.
    let bad = json!({"id": "urn:ngsi-ld:Route:21", "type": "Route", "stops": [
        {"type": "ListRelationship", "objectList": [{"object": 4}], "observedAt": at("09:00")}]});
    let (status, _) = call(&app, "POST", "/ngsi-ld/v1/temporal/entities", Some(bad)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

/// Route 30 calls nowhere yet (an empty objectList), route 31 at north, route 32 has no stops at
/// all, route 33 an empty ListProperty of zones.
async fn sparse_routes(app: &crate::http::App) {
    let mut empty = route(30);
    empty["stops"] = json!({"type": "ListRelationship", "objectList": []});
    let mut north = route(31);
    north["stops"] = json!({"objectList": [depot("north")]});
    let mut none = route(32);
    none["depot"] = json!({"type": "Relationship", "object": depot("north")});
    let mut zoneless = route(33);
    zoneless["zones"] = json!({"type": "ListProperty", "valueList": []});
    for entity in [empty, north, none, zoneless] {
        create(app, entity).await;
    }
}

/// q terms over [`sparse_routes`]: an empty list is a target element that includes nothing.
fn sparse_cases() -> Vec<(String, Vec<&'static str>)> {
    let d = depot;
    vec![
        ("stops".to_string(), vec!["30", "31"]),
        (format!(r#"stops=="{}""#, d("north")), vec!["31"]),
        (format!(r#"stops!="{}""#, d("north")), vec!["30"]),
        (format!("stops!={}", d("south")), vec!["30", "31"]),
        (format!(r#"stops!="{}","{}""#, d("north"), d("east")), vec!["30"]),
        (r#"stops>"urn:a""#.to_string(), vec![]),
        ("stops!~=north".to_string(), vec![]),
        ("zones".to_string(), vec!["33"]),
        (r#"zones!="a""#.to_string(), vec!["33"]),
        (r#"zones=="a""#.to_string(), vec![]),
        // The route without stops is never a match for a term on stops.
        (format!(r#"stops!="{}"|depot=="{}""#, d("north"), d("north")), vec!["30", "32"]),
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_object_list_is_present_and_includes_nothing() {
    let app = app();
    sparse_routes(&app).await;
    assert_eq!(read(&app, 30, "").await["stops"], json!({"type": "ListRelationship", "objectList": []}));
    for (q, expected) in sparse_cases() {
        assert_eq!(found(&app, &q).await, expected, "GET {q}");
        let query = json!({"type": "Query", "entities": [{"type": "Route"}], "q": q});
        let (status, body) = call(&app, "POST", "/ngsi-ld/v1/entityOperations/query", Some(query)).await;
        assert_eq!(status, StatusCode::OK, "{q}: {body}");
        assert_eq!(route_numbers(&body), expected, "POST {q}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subscription_sees_an_empty_object_list() {
    let app = app();
    let (port, mut rx) = receiver().await;
    let sub = json!({"type": "Subscription", "entities": [{"type": "Route"}],
        "q": format!(r#"stops!="{}""#, depot("north")),
        "notification": {"endpoint": {"uri": format!("http://127.0.0.1:{port}/n")}}});
    let (status, body) = call(&app, "POST", "/ngsi-ld/v1/subscriptions", Some(sub)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    // No stops at all, then a list that includes north: neither matches.
    let mut none = route(40);
    none["depot"] = json!({"type": "Relationship", "object": depot("east")});
    create(&app, none).await;
    let mut north = route(41);
    north["stops"] = stops(&["north"]);
    create(&app, north).await;
    nothing(&mut rx).await;
    // An empty list includes nothing, so it does not include north.
    let mut empty = route(42);
    empty["stops"] = json!({"type": "ListRelationship", "objectList": []});
    create(&app, empty).await;
    let notification = next(&mut rx).await;
    assert_eq!(notification["data"][0]["id"], "urn:ngsi-ld:Route:42", "{notification}");
    assert_eq!(notification["data"][0]["stops"]["objectList"], json!([]), "{notification}");
    // Emptying the other route's list makes it match too.
    let attr = "/ngsi-ld/v1/entities/urn:ngsi-ld:Route:41/attrs/stops";
    let (status, _) = call(&app, "PATCH", attr, Some(json!({"objectList": []}))).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(next(&mut rx).await["data"][0]["id"], "urn:ngsi-ld:Route:41");
}

#[tokio::test(flavor = "multi_thread")]
async fn temporal_queries_see_an_instant_with_an_empty_list() {
    use crate::store::{SqliteStore, sqlite::SqliteOptions};
    let path = std::env::temp_dir().join(format!("antares-emptylist-{}.db", uuid::Uuid::new_v4()));
    let options =
        SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: std::time::Duration::from_secs(30) };
    let store = Arc::new(SqliteStore::open(&path, options).unwrap());
    let app = crate::http::app(AppState::new(ld(), store, "http://localhost".into(), Limits::default(), false));
    // The route called at north in the morning and had no stops planned in the afternoon.
    let at = |hm: &str| format!("2026-06-03T{hm}:00Z");
    let evolution = json!({"id": "urn:ngsi-ld:Route:50", "type": "Route", "stops": [
        {"type": "ListRelationship", "objectList": objects(&["north"]), "observedAt": at("07:30")},
        {"type": "ListRelationship", "objectList": [], "observedAt": at("16:45")}]});
    let (status, body) = call(&app, "POST", "/ngsi-ld/v1/temporal/entities", Some(evolution)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let morning = format!("timerel=before&timeAt={}", at("12:00"));
    let afternoon = format!("timerel=after&timeAt={}", at("12:00"));
    for (q, window, expected) in [
        ("stops".to_string(), &afternoon, 1),
        (format!(r#"stops!="{}""#, depot("north")), &afternoon, 1),
        (format!(r#"stops!="{}""#, depot("north")), &morning, 0),
        (format!(r#"stops=="{}""#, depot("north")), &afternoon, 0),
        (format!(r#"stops=="{}""#, depot("north")), &morning, 1),
        (r#"stops<"urn:z""#.to_string(), &afternoon, 0),
    ] {
        let uri = format!("/ngsi-ld/v1/temporal/entities?type=Route&q={}&{window}", enc(&q));
        let (status, body) = call(&app, "GET", &uri, None).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
        assert_eq!(body.as_array().unwrap().len(), expected, "{uri}: {body}");
    }
    let query = json!({"type": "Query", "entities": [{"type": "Route"}], "q": format!(r#"stops!="{}""#, depot("north")),
        "temporalQ": {"timerel": "after", "timeAt": at("12:00")}});
    let (status, body) = call(&app, "POST", "/ngsi-ld/v1/temporal/entityOperations/query", Some(query)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body.as_array().unwrap().len(), 1, "{body}");
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_simplified_temporal_form_lists_the_objects_as_uris() {
    use crate::store::{SqliteStore, sqlite::SqliteOptions};
    let path = std::env::temp_dir().join(format!("antares-lrsimple-{}.db", uuid::Uuid::new_v4()));
    let options =
        SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: std::time::Duration::from_secs(30) };
    let store = Arc::new(SqliteStore::open(&path, options).unwrap());
    let app = crate::http::app(AppState::new(ld(), store, "http://localhost".into(), Limits::default(), false));
    // A night route that doubles back to west, then a shorter one; the normalized temporal
    // representation keeps Relationship Objects, the simplified one URIs (clause 4.5.9).
    let at = |hm: &str| format!("2026-07-09T{hm}:00Z");
    let evolution = json!({"id": "urn:ngsi-ld:Route:60", "type": "Route", "stops": [
        {"type": "ListRelationship", "objectList": objects(&["west", "east", "west"]), "observedAt": at("01:00")},
        {"type": "ListRelationship", "objectList": [depot("south")], "observedAt": at("02:00")}]});
    let (status, body) = call(&app, "POST", "/ngsi-ld/v1/temporal/entities", Some(evolution)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let expected = json!({"type": "ListRelationship", "objectLists": [
        [[depot("west"), depot("east"), depot("west")], at("01:00")], [[depot("south")], at("02:00")]]});
    for query in ["options=temporalValues", "format=temporalValues"] {
        let uri = format!("/ngsi-ld/v1/temporal/entities/urn:ngsi-ld:Route:60?{query}");
        let (status, body) = call(&app, "GET", &uri, None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["stops"], expected, "{query}: {body}");
    }
    let uri =
        format!("/ngsi-ld/v1/temporal/entities?type=Route&format=temporalValues&timerel=after&timeAt={}", at("00:00"));
    let (_, body) = call(&app, "GET", &uri, None).await;
    assert_eq!(body[0]["stops"], expected, "{body}");
    let query = json!({"type": "Query", "entities": [{"type": "Route"}],
        "temporalQ": {"timerel": "after", "timeAt": at("00:00")}});
    let uri = "/ngsi-ld/v1/temporal/entityOperations/query?format=temporalValues";
    let (status, body) = call(&app, "POST", uri, Some(query)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body[0]["stops"], expected, "{body}");
    let (_, normalized) = call(&app, "GET", "/ngsi-ld/v1/temporal/entities/urn:ngsi-ld:Route:60", None).await;
    assert_eq!(normalized["stops"][0]["objectList"], objects(&["west", "east", "west"]), "{normalized}");
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}
