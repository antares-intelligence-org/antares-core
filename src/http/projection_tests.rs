//! Attribute projection (pick, omit; clause 4.21) through the HTTP API.

use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::memory::MemoryStore;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;

async fn app() -> crate::http::App {
    let ld = Ld::new(false, std::time::Duration::from_secs(1), 2).unwrap();
    let state =
        AppState::new(ld, Arc::new(MemoryStore::in_memory()), "http://localhost".into(), Limits::default(), false);
    let app = crate::http::app(state);
    for (n, extra) in [(1, json!({"category": {"type": "Property", "value": "ward"}})), (2, json!({}))] {
        let mut room = json!({"id": format!("urn:ngsi-ld:Room:{n}"), "type": "Room",
            "name": {"type": "Property", "value": format!("Room {n}")}});
        room.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let (status, _) = call(&app, "POST", "/ngsi-ld/v1/entities", Some(room)).await;
        assert_eq!(status, StatusCode::CREATED);
    }
    app
}

async fn call(app: &crate::http::App, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("Content-Type", "application/json")
        .body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn keys(v: &Value) -> Vec<&str> {
    let mut k: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    k.sort();
    k
}

const ROOM: &str = "/ngsi-ld/v1/entities/urn:ngsi-ld:Room:1";

#[tokio::test(flavor = "multi_thread")]
async fn retrieve_with_pick_and_omit() {
    let app = app().await;
    for (query, expected) in [
        ("pick=name", vec!["name"]),
        ("pick=id", vec!["id"]),
        ("pick=id%2Cname", vec!["id", "name"]),
        ("pick=type|category", vec!["category", "type"]),
        ("omit=name", vec!["category", "id", "type"]),
        ("omit=id,type", vec!["category", "name"]),
        ("pick=id,name&options=keyValues", vec!["id", "name"]),
    ] {
        let (status, body) = call(&app, "GET", &format!("{ROOM}?{query}"), None).await;
        assert_eq!(status, StatusCode::OK, "{query}: {body}");
        assert_eq!(keys(&body), expected, "{query}");
    }
    let (_, kv) = call(&app, "GET", &format!("{ROOM}?pick=name&options=keyValues"), None).await;
    assert_eq!(kv, json!({"name": "Room 1"}));
}

#[tokio::test(flavor = "multi_thread")]
async fn invalid_projections_are_bad_request_data() {
    let app = app().await;
    for query in [
        "pick=name&omit=name",
        "pick=name&attrs=category",
        "omit=name&attrs=category",
        "pick=id;name",
        "pick=id,locatedAt{name",
        "pick=id,,name",
        "pick=locatedAt{name}",
        "pick=",
    ] {
        let (status, body) = call(&app, "GET", &format!("{ROOM}?{query}"), None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}: {body}");
        assert_eq!(body["type"], "https://uri.etsi.org/ngsi-ld/errors/BadRequestData", "{query}");
    }
    let (status, _) = call(&app, "GET", "/ngsi-ld/v1/temporal/entities/urn:ngsi-ld:Room:1?pick=name", None).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "the temporal API does not project yet");
}

#[tokio::test(flavor = "multi_thread")]
async fn queries_project_without_filtering_entities() {
    let app = app().await;
    let (status, list) = call(&app, "GET", "/ngsi-ld/v1/entities?type=Room&pick=id,category", None).await;
    assert_eq!(status, StatusCode::OK);
    let rooms: Vec<Vec<&str>> = list.as_array().unwrap().iter().map(keys).collect();
    assert_eq!(rooms, vec![vec!["category", "id"], vec!["id"]], "pick selects members, not entities");
    let query = json!({"type": "Query", "entities": [{"type": "Room"}], "omit": ["type", "name"]});
    let (status, list) = call(&app, "POST", "/ngsi-ld/v1/entityOperations/query", Some(query)).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    let rooms: Vec<Vec<&str>> = list.as_array().unwrap().iter().map(keys).collect();
    assert_eq!(rooms, vec![vec!["category", "id"], vec!["id"]]);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_language_filter_returns_one_language() {
    let app = app().await;
    let street =
        json!({"street": {"type": "LanguageProperty", "languageMap": {"fr": "Grand Place", "nl": "Grote Markt"}}});
    assert_eq!(call(&app, "POST", &format!("{ROOM}/attrs"), Some(street)).await.0, StatusCode::NO_CONTENT);
    let (status, body) = call(&app, "GET", &format!("{ROOM}?lang=nl-BE,fr;q=0.5&pick=street"), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({"street": {"type": "Property", "value": "Grote Markt", "lang": "nl"}}));
    let (_, kv) = call(&app, "GET", &format!("{ROOM}?lang=*&pick=street&options=keyValues"), None).await;
    assert_eq!(kv, json!({"street": "Grand Place"}));
    let (_, list) = call(&app, "GET", "/ngsi-ld/v1/entities?type=Room&lang=fr&attrs=street", None).await;
    assert_eq!(list.as_array().map(Vec::len), Some(1));
    let (status, _) = call(&app, "GET", &format!("{ROOM}?lang=fr;q=7"), None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_dataset_filter_selects_attribute_instances() {
    let app = app().await;
    let wards = json!({"ward": [{"type": "Property", "value": "default"},
        {"type": "Property", "value": "north", "datasetId": "urn:ngsi-ld:Dataset:north"}]});
    assert_eq!(call(&app, "POST", &format!("{ROOM}/attrs"), Some(wards)).await.0, StatusCode::NO_CONTENT);
    let (status, body) = call(&app, "GET", &format!("{ROOM}?datasetId=urn:ngsi-ld:Dataset:north"), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(keys(&body), vec!["id", "type", "ward"], "attributes without that dataset are not returned");
    assert_eq!(body["ward"]["value"], "north");
    let (_, body) = call(&app, "GET", &format!("{ROOM}?datasetId=@none&pick=ward"), None).await;
    assert_eq!(body, json!({"ward": {"type": "Property", "value": "default"}}));
    let (_, body) =
        call(&app, "GET", &format!("{ROOM}?datasetId=@none,urn:ngsi-ld:Dataset:north&pick=ward"), None).await;
    assert_eq!(body["ward"].as_array().map(Vec::len), Some(2));
    let (status, _) = call(&app, "GET", &format!("{ROOM}?datasetId=not%20a%20uri"), None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test(flavor = "multi_thread")]
async fn queries_order_before_paging() {
    let ld = Ld::new(false, std::time::Duration::from_secs(1), 2).unwrap();
    let limits = Limits { order_max_entities: 3, ..Limits::default() };
    let state = AppState::new(ld, Arc::new(MemoryStore::in_memory()), "http://localhost".into(), limits, false);
    let app = crate::http::app(state);
    for (n, name) in [(1, "beta"), (2, "Alpha"), (3, "gamma")] {
        let room =
            json!({"id": format!("urn:ngsi-ld:Room:{n}"), "type": "Room", "name": {"type": "Property", "value": name}});
        call(&app, "POST", "/ngsi-ld/v1/entities", Some(room)).await;
    }
    let ids =
        |v: &Value| v.as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    let (status, page) = call(&app, "GET", "/ngsi-ld/v1/entities?type=Room&orderBy=name&limit=2", None).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(ids(&page), ["urn:ngsi-ld:Room:2", "urn:ngsi-ld:Room:1"]);
    let (_, page) = call(&app, "GET", "/ngsi-ld/v1/entities?type=Room&orderBy=name;desc&limit=2&offset=1", None).await;
    assert_eq!(ids(&page), ["urn:ngsi-ld:Room:1", "urn:ngsi-ld:Room:2"]);
    let (_, page) = call(&app, "GET", "/ngsi-ld/v1/entities?type=Room&orderBy=type,id;desc", None).await;
    assert_eq!(ids(&page), ["urn:ngsi-ld:Room:3", "urn:ngsi-ld:Room:2", "urn:ngsi-ld:Room:1"]);
    for (query, status) in [
        ("orderBy=name;sideways", StatusCode::BAD_REQUEST),
        // Ordering by distance without a location is BadRequestData (clause 5.7.2.4).
        ("orderBy=location;dist-asc", StatusCode::BAD_REQUEST),
        ("orderBy=name&collation=und-u-ks-identic", StatusCode::UNPROCESSABLE_ENTITY),
    ] {
        assert_eq!(
            call(&app, "GET", &format!("/ngsi-ld/v1/entities?type=Room&{query}"), None).await.0,
            status,
            "{query}"
        );
    }
    let room = json!({"id": "urn:ngsi-ld:Room:4", "type": "Room"});
    call(&app, "POST", "/ngsi-ld/v1/entities", Some(room)).await;
    let (status, body) = call(&app, "GET", "/ngsi-ld/v1/entities?type=Room&orderBy=name", None).await;
    assert_eq!(
        (status, body["type"].as_str()),
        (StatusCode::FORBIDDEN, Some("https://uri.etsi.org/ngsi-ld/errors/TooManyResults"))
    );
    // The memory store keeps no temporal evolution: the temporal API is OperationNotSupported
    // whatever the parameters.
    let (status, _) = call(&app, "GET", "/ngsi-ld/v1/temporal/entities?type=Room&orderBy=name", None).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_projection_that_leaves_nothing_finds_nothing() {
    let app = app().await;
    assert_eq!(call(&app, "GET", &format!("{ROOM}?pick=unknown"), None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(call(&app, "GET", &format!("{ROOM}?omit=id,type,name,category"), None).await.0, StatusCode::NOT_FOUND);
    let (_, list) = call(&app, "GET", "/ngsi-ld/v1/entities?type=Room&pick=category&count=true", None).await;
    assert_eq!(list, json!([{"category": {"type": "Property", "value": "ward"}}]), "only rooms with a category");
}

#[tokio::test(flavor = "multi_thread")]
async fn scope_queries_select_entities() {
    let app = app().await;
    for (n, scope) in [
        (10, json!("/Madrid/Gardens/ParqueNorte")),
        (11, json!(["/Madrid/Sights", "/CompanyA"])),
        (12, json!("/Paris")),
    ] {
        let room = json!({"id": format!("urn:ngsi-ld:Room:{n}"), "type": "Room", "scope": scope});
        assert_eq!(call(&app, "POST", "/ngsi-ld/v1/entities", Some(room)).await.0, StatusCode::CREATED);
    }
    let ids =
        |v: &Value| v.as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    for (q, expected) in [
        ("/Madrid/%23", vec!["urn:ngsi-ld:Room:10", "urn:ngsi-ld:Room:11"]),
        ("/Madrid/%2B/ParqueNorte", vec!["urn:ngsi-ld:Room:10"]),
        ("(/Madrid/Sights;/CompanyA),/Paris", vec!["urn:ngsi-ld:Room:11", "urn:ngsi-ld:Room:12"]),
        ("/%23", vec!["urn:ngsi-ld:Room:10", "urn:ngsi-ld:Room:11", "urn:ngsi-ld:Room:12"]),
    ] {
        let (status, list) = call(&app, "GET", &format!("/ngsi-ld/v1/entities?type=Room&scopeQ={q}"), None).await;
        assert_eq!(status, StatusCode::OK, "{q}: {list}");
        assert_eq!(ids(&list), expected, "{q}");
    }
    let (status, _) = call(&app, "GET", "/ngsi-ld/v1/entities?type=Room&scopeQ=Madrid", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let bad = json!({"id": "urn:ngsi-ld:Room:13", "type": "Room", "scope": "/1st/floor"});
    assert_eq!(call(&app, "POST", "/ngsi-ld/v1/entities", Some(bad)).await.0, StatusCode::BAD_REQUEST);
    let query = json!({"type": "Query", "entities": [{"type": "Room"}], "scopeQ": "/Paris"});
    let (_, list) = call(&app, "POST", "/ngsi-ld/v1/entityOperations/query", Some(query)).await;
    assert_eq!(ids(&list), ["urn:ngsi-ld:Room:12"]);
}
