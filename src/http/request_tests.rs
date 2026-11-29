//! Request checks through the HTTP API: the @context of batch elements (clause 6.3.5) and
//! parameters an operation does not define (clause 6.3.20). Synthetic entities only.

use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::memory::MemoryStore;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;

const CORE: &str = "https://uri.etsi.org/ngsi-ld/v1/ngsi-ld-core-context-v1.9.jsonld";
const INVALID_REQUEST: &str = "https://uri.etsi.org/ngsi-ld/errors/InvalidRequest";

fn app() -> crate::http::App {
    let ld = Ld::new(false, std::time::Duration::from_secs(1), 2).unwrap();
    let state =
        AppState::new(ld, Arc::new(MemoryStore::in_memory()), "http://localhost".into(), Limits::default(), false);
    crate::http::app(state)
}

async fn call(
    app: &crate::http::App,
    method: &str,
    uri: &str,
    media: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("Content-Type", media)
        .body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn ward(n: u32) -> Value {
    json!({"id": format!("urn:ngsi-ld:Ward:{n}"), "type": "Ward"})
}

fn with_context(mut entity: Value) -> Value {
    entity["@context"] = json!(CORE);
    entity
}

#[tokio::test(flavor = "multi_thread")]
async fn batch_elements_carry_their_own_context() {
    let app = app();
    let create = "/ngsi-ld/v1/entityOperations/create";
    // As JSON-LD, an element without @context fails alone; the others are created.
    let (status, body) =
        call(&app, "POST", create, "application/ld+json", Some(json!([with_context(ward(1)), ward(2)]))).await;
    assert_eq!(status, StatusCode::MULTI_STATUS, "{body}");
    assert_eq!(body["success"], json!(["urn:ngsi-ld:Ward:1"]));
    assert_eq!(body["errors"][0]["entityId"], "urn:ngsi-ld:Ward:2");
    // As JSON, an element that carries @context fails alone.
    let (status, body) =
        call(&app, "POST", create, "application/json", Some(json!([with_context(ward(3)), ward(4)]))).await;
    assert_eq!(status, StatusCode::MULTI_STATUS, "{body}");
    assert_eq!(body["success"], json!(["urn:ngsi-ld:Ward:4"]));
    // A batch delete lists ids, which carry no @context, whatever the media type.
    let ids = json!(["urn:ngsi-ld:Ward:1", "urn:ngsi-ld:Ward:4"]);
    let (status, body) =
        call(&app, "POST", "/ngsi-ld/v1/entityOperations/delete", "application/ld+json", Some(ids)).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let twice = json!(["urn:ngsi-ld:Ward:3", "urn:ngsi-ld:Ward:3"]);
    call(&app, "POST", create, "application/json", Some(json!([ward(3)]))).await;
    let (status, body) =
        call(&app, "POST", "/ngsi-ld/v1/entityOperations/delete", "application/ld+json", Some(twice)).await;
    assert_eq!(status, StatusCode::MULTI_STATUS, "{body}");
}

#[tokio::test(flavor = "multi_thread")]
async fn parameters_an_operation_does_not_define_are_invalid_requests() {
    let app = app();
    let entity = Some(ward(9));
    for (method, uri, body) in [
        ("POST", "/ngsi-ld/v1/entities?invalidParams=x", entity.clone()),
        ("GET", "/ngsi-ld/v1/entities?invalidParams=x&%20type=Ward", None),
        ("POST", "/ngsi-ld/v1/subscriptions?invalidParams=x", Some(json!({"type": "Subscription"}))),
        ("POST", "/ngsi-ld/v1/temporal/entities?invalidParams=x", entity.clone()),
        ("GET", "/ngsi-ld/v1/temporal/entities?invalidParams=x&type=Ward", None),
        ("GET", "/ngsi-ld/v1/types?invalidParams=x", None),
        ("GET", "/ngsi-ld/v1/subscriptions?invalidParams=x", None),
    ] {
        let (status, error) = call(&app, method, uri, "application/json", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}: {error}");
        assert_eq!(error["type"], INVALID_REQUEST, "{uri}");
    }
    for uri in [
        "/ngsi-ld/v1/entities?type=Ward&local=true&count=true",
        "/ngsi-ld/v1/types?details=true&local=true",
        "/ngsi-ld/v1/subscriptions?limit=5&offset=0&count=true",
    ] {
        let (status, body) = call(&app, "GET", uri, "application/json", None).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
    }
    let (status, _) = call(&app, "POST", "/ngsi-ld/v1/entities?local=true", "application/json", entity).await;
    assert_eq!(status, StatusCode::CREATED);
}

#[tokio::test(flavor = "multi_thread")]
async fn fragments_add_types_and_set_scopes() {
    let app = app();
    let entity = json!({"id": "urn:ngsi-ld:Ward:7", "type": "Ward", "scope": "/SiteA"});
    call(&app, "POST", "/ngsi-ld/v1/entities", "application/json", Some(entity)).await;
    let attrs = "/ngsi-ld/v1/entities/urn:ngsi-ld:Ward:7/attrs";
    let (status, body) = call(&app, "PATCH", attrs, "application/json", Some(json!({"type": "Unit"}))).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let uri = format!("{attrs}?options=noOverwrite");
    call(&app, "POST", &uri, "application/json", Some(json!({"scope": "/SiteB"}))).await;
    let (_, got) = call(&app, "GET", "/ngsi-ld/v1/entities/urn:ngsi-ld:Ward:7", "application/json", None).await;
    assert_eq!(got["type"], json!(["Ward", "Unit"]));
    assert_eq!(got["scope"], json!(["/SiteA", "/SiteB"]));
    call(&app, "PATCH", attrs, "application/json", Some(json!({"scope": "/SiteC"}))).await;
    let (_, got) = call(&app, "GET", "/ngsi-ld/v1/entities/urn:ngsi-ld:Ward:7", "application/json", None).await;
    assert_eq!(got["scope"], "/SiteC");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_temporal_instance_is_modified_from_a_fragment_or_the_instance_alone() {
    use crate::store::{SqliteStore, sqlite::SqliteOptions};
    let path = std::env::temp_dir().join(format!("antares-instance-{}.db", uuid::Uuid::new_v4()));
    let options =
        SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: std::time::Duration::from_secs(30) };
    let store = Arc::new(SqliteStore::open(&path, options).unwrap());
    let ld = Ld::new(false, std::time::Duration::from_secs(1), 2).unwrap();
    let app = crate::http::app(AppState::new(ld, store, "http://localhost".into(), Limits::default(), false));
    let reading = |v: u32| json!({"type": "Property", "value": v, "observedAt": "2026-01-01T08:00:00Z"});
    let monitor = json!({"id": "urn:ngsi-ld:Monitor:m1", "type": "Monitor", "systolic": [reading(150)]});
    let (status, body) = call(&app, "POST", "/ngsi-ld/v1/temporal/entities", "application/json", Some(monitor)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let history = "/ngsi-ld/v1/temporal/entities/urn:ngsi-ld:Monitor:m1";
    let instance = |body: &Value| body["systolic"][0]["instanceId"].as_str().unwrap().to_string();
    let (_, got) = call(&app, "GET", history, "application/json", None).await;
    let uri = format!("{history}/attrs/systolic/{}", instance(&got));
    for (body, expected) in [(json!({"systolic": [reading(140)]}), 140), (reading(128), 128)] {
        let (status, error) = call(&app, "PATCH", &uri, "application/json", Some(body)).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{error}");
        let (_, got) = call(&app, "GET", history, "application/json", None).await;
        assert_eq!(got["systolic"][0]["value"], expected);
    }
    let (status, _) = call(&app, "PATCH", &uri, "application/json", Some(json!({"other": 1}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn merge_without_an_entity_id_is_bad_request_data() {
    let app = app();
    for uri in ["/ngsi-ld/v1/entities", "/ngsi-ld/v1/entities/"] {
        let body = Some(json!({"id": "", "type": "Ward"}));
        let (status, error) = call(&app, "PATCH", uri, "application/json", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}: {error}");
        assert_eq!(error["type"], "https://uri.etsi.org/ngsi-ld/errors/BadRequestData");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn local_scope_is_enough_to_query() {
    let app = app();
    call(&app, "POST", "/ngsi-ld/v1/entities", "application/json", Some(ward(5))).await;
    let (status, body) = call(&app, "GET", "/ngsi-ld/v1/entities?local=true", "application/json", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body[0]["id"], "urn:ngsi-ld:Ward:5");
    for uri in ["/ngsi-ld/v1/entities", "/ngsi-ld/v1/entities?local=false", "/ngsi-ld/v1/entities?local=yes"] {
        let (status, _) = call(&app, "GET", uri, "application/json", None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}");
    }
    let query = json!({"type": "Query"});
    let (status, body) =
        call(&app, "POST", "/ngsi-ld/v1/entityOperations/query?local=true", "application/json", Some(query)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// A receiver for one notification: its port, and the raw request it will have received.
async fn receive_one() -> (u16, tokio::task::JoinHandle<String>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let received = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut raw = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            let text = String::from_utf8_lossy(&raw).to_string();
            if let Some((head, body)) = text.split_once("\r\n\r\n") {
                let length = head
                    .lines()
                    .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length: ").map(str::to_string))
                    .and_then(|v| v.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                if body.len() >= length {
                    break;
                }
            }
            let n = socket.read(&mut buf).await.unwrap();
            raw.extend_from_slice(&buf[..n]);
        }
        socket.write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n").await.unwrap();
        String::from_utf8_lossy(&raw).to_string()
    });
    (port, received)
}

async fn received(handle: tokio::task::JoinHandle<String>) -> (String, Value) {
    let raw = tokio::time::timeout(std::time::Duration::from_secs(10), handle).await.unwrap().unwrap();
    let (head, body) = raw.split_once("\r\n\r\n").unwrap();
    (head.to_string(), serde_json::from_str(body).unwrap_or(Value::Null))
}

#[tokio::test(flavor = "multi_thread")]
async fn notifications_send_receiver_info_headers_in_title_case() {
    let (port, handle) = receive_one().await;
    let app = app();
    let subscription = json!({"type": "Subscription", "entities": [{"type": "Ward"}],
        "notification": {"endpoint": {"uri": format!("http://127.0.0.1:{port}/notify"),
            "receiverInfo": [{"key": "X-Ward-Key", "value": "w-1"}]}}});
    let (status, body) = call(&app, "POST", "/ngsi-ld/v1/subscriptions", "application/json", Some(subscription)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    call(&app, "POST", "/ngsi-ld/v1/entities", "application/json", Some(ward(11))).await;
    let (head, _) = received(handle).await;
    assert!(head.contains("\r\nX-Ward-Key: w-1"), "{head}");
    assert!(head.contains("\r\nLink: <"), "{head}");
}

#[tokio::test(flavor = "multi_thread")]
async fn geojson_notifications_carry_a_feature_collection() {
    let (port, handle) = receive_one().await;
    let app = app();
    let endpoint = |accept: &str| json!({"uri": format!("http://127.0.0.1:{port}/notify"), "accept": accept});
    let subscription = |accept: &str| json!({"type": "Subscription", "entities": [{"type": "Ward"}], "notification": {"endpoint": endpoint(accept)}});
    let (status, _) =
        call(&app, "POST", "/ngsi-ld/v1/subscriptions", "application/json", Some(subscription("text/csv"))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "endpoint.accept is one of three media types");
    let (status, body) =
        call(&app, "POST", "/ngsi-ld/v1/subscriptions", "application/json", Some(subscription("application/geo+json")))
            .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let mut located = ward(12);
    located["location"] = json!({"type": "GeoProperty", "value": {"type": "Point", "coordinates": [2.35, 48.85]}});
    call(&app, "POST", "/ngsi-ld/v1/entities", "application/json", Some(located)).await;
    let (head, notification) = received(handle).await;
    assert!(head.contains("Content-Type: application/geo+json"), "{head}");
    let data = &notification["data"];
    assert_eq!(data["type"], "FeatureCollection", "{notification}");
    assert_eq!(data["features"][0]["geometry"]["coordinates"], json!([2.35, 48.85]));
    assert!(data.get("@context").is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn geojson_for_retrieval_and_queries_only() {
    let app = app();
    let ward = json!({"id": "urn:ngsi-ld:Ward:g1", "type": "Ward",
        "name": {"type": "Property", "value": "east wing"},
        "location": {"type": "GeoProperty", "value": {"type": "Point", "coordinates": [2.35, 48.85]}},
        "entrance": {"type": "GeoProperty", "value": {"type": "Point", "coordinates": [2.36, 48.86]}}});
    call(&app, "POST", "/ngsi-ld/v1/entities", "application/json", Some(ward)).await;
    let geo = |uri: &str, prefer: Option<&str>| {
        let mut request =
            Request::builder().method("GET").uri(uri.to_string()).header("Accept", "application/geo+json");
        if let Some(p) = prefer {
            request = request.header("Prefer", p);
        }
        let app = app.clone();
        async move {
            let response = app.oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
            let status = response.status();
            let headers = response.headers().clone();
            let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
            (status, headers, serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null))
        }
    };
    let (status, headers, feature) = geo("/ngsi-ld/v1/entities/urn:ngsi-ld:Ward:g1", None).await;
    assert_eq!(status, StatusCode::OK, "{feature}");
    assert_eq!(headers["content-type"], "application/geo+json");
    assert_eq!(feature["type"], "Feature");
    assert_eq!(feature["geometry"]["coordinates"], json!([2.35, 48.85]));
    assert_eq!(feature["properties"]["name"]["value"], "east wing");
    assert!(feature.get("@context").is_some(), "the @context is in the body by default");

    let uri = "/ngsi-ld/v1/entities/urn:ngsi-ld:Ward:g1?geometryProperty=entrance&options=keyValues";
    let (_, headers, feature) = geo(uri, Some("body=json")).await;
    assert_eq!(feature["geometry"]["coordinates"], json!([2.36, 48.86]));
    assert_eq!(feature["properties"]["name"], "east wing");
    assert!(feature.get("@context").is_none() && headers.contains_key("link"), "Prefer: body=json");

    let (_, _, none) = geo("/ngsi-ld/v1/entities/urn:ngsi-ld:Ward:g1?geometryProperty=exit", None).await;
    assert_eq!(none["geometry"], Value::Null);

    let (status, _, collection) = geo("/ngsi-ld/v1/entities?type=Ward", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(collection["type"], "FeatureCollection");
    assert_eq!(collection["features"][0]["id"], "urn:ngsi-ld:Ward:g1");

    let (status, _, _) = geo("/ngsi-ld/v1/types", None).await;
    assert_eq!(status, StatusCode::NOT_ACCEPTABLE, "GeoJSON is for entity retrieval only");
    let (status, error) = call(
        &app,
        "GET",
        "/ngsi-ld/v1/entities/urn:ngsi-ld:Ward:g1?geometryProperty=entrance",
        "application/json",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn attribute_details_hold_only_the_listed_members() {
    let app = app();
    let ward =
        json!({"id": "urn:ngsi-ld:Ward:9", "type": "Ward", "beds": {"type": "Property", "value": 9}, "@context": CORE});
    assert_eq!(
        call(&app, "POST", "/ngsi-ld/v1/entities", "application/ld+json", Some(ward)).await.0,
        StatusCode::CREATED
    );
    let (status, body) = call(&app, "GET", "/ngsi-ld/v1/attributes?details=true", "application/json", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut keys: Vec<&str> = body[0].as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort();
    assert_eq!(keys, vec!["attributeName", "id", "type", "typeNames"], "clause 5.7.9.4");
    // The single attribute keeps its count and attribute types (clause 5.7.10).
    let (_, one) = call(&app, "GET", "/ngsi-ld/v1/attributes/beds", "application/json", None).await;
    assert_eq!(one["attributeCount"], 1);
}
