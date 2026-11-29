//! Replace Entity (PUT) and Merge Entity (PATCH) without an Entity ID. Both are bound to
//! `/entities/{entityId}` (clauses 6.5.3.3, 6.5.3.4); with the identifier left out the path is
//! `/entities/`. Clauses 5.6.18.4 and 5.6.17.4 of V1.9.1 say the same: "If the target Entity ID is
//! not a valid URI or it is not present, then an error of type BadRequestData shall be raised."
//! Merge answered so since 0c610b8; Replace answered 405 until now. Neither may touch the stored
//! entity. A verb no operation binds to a resource stays 405 (clause 6.3.2), shown here on the
//! subscriptions collection. Generated identifiers and values.

use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::memory::MemoryStore;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;

fn app() -> crate::http::App {
    let ld = Ld::new(false, std::time::Duration::from_secs(1), 2).unwrap();
    let store = Arc::new(MemoryStore::in_memory());
    crate::http::app(AppState::new(ld, store, "http://localhost".into(), Limits::default(), false))
}

async fn call(
    app: &crate::http::App,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Option<String>, Value) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("Content-Type", "application/json")
        .body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let allow = response.headers().get(header::ALLOW).map(|v| v.to_str().unwrap().to_string());
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, allow, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn methods(allow: &str) -> Vec<String> {
    let mut m: Vec<String> = allow.split(',').map(|s| s.trim().to_ascii_uppercase()).collect();
    m.sort();
    m
}

#[tokio::test]
async fn replace_or_merge_without_an_entity_id_is_bad_request_data_and_changes_nothing() {
    let app = app();
    for n in [7_u32, 40_961, 3_000_017] {
        let id = format!("urn:ngsi-ld:Hive:{n:x}");
        let entity = json!({"id": id, "type": "Hive", "weight": {"type": "Property", "value": n}});
        assert_eq!(call(&app, "POST", "/ngsi-ld/v1/entities", Some(entity)).await.0, StatusCode::CREATED);
        let fragment = json!({"id": id, "type": "Hive", "weight": {"type": "Property", "value": n + 1}});
        for method in ["PUT", "PATCH"] {
            for path in ["/ngsi-ld/v1/entities/", "/ngsi-ld/v1/entities"] {
                let (status, _, problem) = call(&app, method, path, Some(fragment.clone())).await;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{method} {path}: {problem}");
                assert_eq!(problem["type"], "https://uri.etsi.org/ngsi-ld/errors/BadRequestData", "{method} {path}");
            }
            let (status, _, problem) =
                call(&app, method, "/ngsi-ld/v1/entities/not%20a%20uri", Some(fragment.clone())).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{method} not a URI: {problem}");
            assert_eq!(problem["type"], "https://uri.etsi.org/ngsi-ld/errors/BadRequestData");
            let unknown = format!("/ngsi-ld/v1/entities/{id}0");
            let without_id = json!({"type": "Hive", "weight": {"type": "Property", "value": n + 1}});
            let (status, _, problem) = call(&app, method, &unknown, Some(without_id)).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{method} unknown: {problem}");
        }
        let (status, _, stored) = call(&app, "GET", &format!("/ngsi-ld/v1/entities/{id}"), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(stored["weight"]["value"], n, "the stored entity is unchanged");
        // Control: with the identifier the entity is replaced.
        let (status, _, body) = call(&app, "PUT", &format!("/ngsi-ld/v1/entities/{id}"), Some(fragment)).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
        let (_, _, stored) = call(&app, "GET", &format!("/ngsi-ld/v1/entities/{id}"), None).await;
        assert_eq!(stored["weight"]["value"], n + 1);
    }
    // A verb that no operation binds to a resource is still a wrong verb (clause 6.3.2).
    let (status, allow, _) = call(&app, "PUT", "/ngsi-ld/v1/subscriptions/", Some(json!({}))).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    let allowed = methods(&allow.expect("Allow header"));
    assert!(allowed.contains(&"GET".into()) && allowed.contains(&"POST".into()) && !allowed.contains(&"PUT".into()));
}
