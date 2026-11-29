//! /ngsi-ld/v1/jsonldContexts endpoints (clauses 5.13, 6.29 and 6.30): the @contexts the broker
//! stores. Hosted ones are added by clients and kept in the store; Cached ones are remote
//! documents the broker downloaded (with the vendored core context among them); ImplicitlyCreated
//! ones are contexts the broker made to reference a caller's @context by one URL. The optional
//! members lastUsage, numberOfHits, expiresAt and extraInfo of clause 5.13.3.5 are not kept.

use super::common::{self, param};
use crate::error::{ErrorKind, NgsiError, NgsiResult};
use crate::ld::loader::{Kind, LOCAL_ID_PREFIX, SERVED_PATH, Stored};
use crate::ld::{CORE_CONTEXT_URL, Ld, LocalContextCheck, is_core_context};
use crate::model::entity::now_timestamp;
use crate::state::AppState;
use axum::{
    body::Bytes,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use std::collections::HashMap;

fn flag(params: &HashMap<String, String>, name: &str) -> NgsiResult<bool> {
    match param(params, name) {
        None | Some("false") => Ok(false),
        Some("true") => Ok(true),
        Some(other) => Err(NgsiError::bad_data(format!("{name} must be true or false, not {other}"))),
    }
}

/// Any version of the core context is the core context the broker uses (clause 4.4).
fn canonical(id: &str) -> &str {
    if is_core_context(id) { CORE_CONTEXT_URL } else { id }
}

/// A Cached @context is listed under the URL it was downloaded from (clause 5.13.3.1); the others
/// under the URL the broker serves them from.
fn url_of(state: &AppState, id: &str, stored: &Stored) -> String {
    match stored.kind {
        Kind::Cached => id.to_string(),
        Kind::Hosted | Kind::ImplicitlyCreated => format!("{}{SERVED_PATH}{id}", state.base_url),
    }
}

fn details(state: &AppState, id: &str, stored: &Stored) -> Value {
    json!({
        "URL": url_of(state, id, stored),
        "localId": id,
        "kind": stored.kind.name(),
        "createdAt": stored.created_at,
    })
}

/// GET /jsonldContexts (List @contexts, 5.13.3).
pub async fn list(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> NgsiResult<Response> {
    let detailed = flag(&params, "details")?;
    let kind = match param(&params, "kind") {
        None => None,
        Some(name) => Some(Kind::parse(name).ok_or_else(|| {
            NgsiError::bad_data(format!("kind must be Cached, Hosted or ImplicitlyCreated, not {name}"))
        })?),
    };
    let items: Vec<Value> = state
        .ld
        .loader()
        .stored_all()
        .into_iter()
        .filter(|(_, stored)| kind.is_none_or(|k| k == stored.kind))
        .map(|(id, stored)| if detailed { details(&state, &id, &stored) } else { json!(url_of(&state, &id, &stored)) })
        .collect();
    Ok(common::json_status(StatusCode::OK, Value::Array(items)))
}

/// The @context member of an Add @context body (5.13.2.3); everything else is discarded.
fn local_context(body: &[u8]) -> NgsiResult<Value> {
    let value: Value =
        serde_json::from_slice(body).map_err(|e| NgsiError::invalid_request(format!("invalid JSON: {e}")))?;
    match value.get("@context") {
        Some(ctx @ (Value::String(_) | Value::Object(_) | Value::Array(_))) => Ok(json!({ "@context": ctx })),
        Some(_) => Err(NgsiError::bad_data("@context must be a string, an object or an array")),
        None => Err(NgsiError::bad_data("the body must be a JSON object with an @context member")),
    }
}

/// POST /jsonldContexts (Add @context, 5.13.2): stored as Hosted under a new local id. An invalid
/// @context is refused with BadRequestData before anything is stored (5.13.2.4, 5.5.4).
pub async fn add(State(state): State<AppState>, body: Bytes) -> NgsiResult<Response> {
    let doc = local_context(&body)?;
    if let LocalContextCheck::Deferred(reason) = state.ld.check_local_context(&doc).await? {
        tracing::info!(%reason, "added @context names a document the broker does not hold; it is checked on first use");
    }
    let id = format!("{LOCAL_ID_PREFIX}hosted:{}", uuid::Uuid::new_v4());
    let now = now_timestamp();
    {
        let _gate = state.write_gate.lock().await;
        crate::store::unit(state.store.as_ref(), || {
            state.store.context_put(&id, json!({ "id": id, "createdAt": now, "body": doc }))?;
            // Served once the context is committed.
            let (ld, id, doc, now) = (state.ld.clone(), id.clone(), doc.clone(), now.clone());
            state.store.publish(Box::new(move || ld.loader().store(&id, doc, Kind::Hosted, &now)))
        })?;
    }
    Ok(common::created(&format!("{SERVED_PATH}{id}")))
}

/// Restores the hosted @contexts kept in the store, at startup.
pub fn restore(ld: &Ld, store: &dyn crate::store::EntityStore) -> NgsiResult<usize> {
    let records = store.context_list()?;
    for record in &records {
        let id = record.get("id").and_then(Value::as_str);
        let created = record.get("createdAt").and_then(Value::as_str);
        if let (Some(id), Some(created), Some(body)) = (id, created, record.get("body")) {
            ld.loader().store(id, body.clone(), Kind::Hosted, created);
        }
    }
    Ok(records.len())
}

/// Restores the inline @contexts of the stored (Context Source) subscriptions, at startup, so the
/// URLs by which they were named before the restart resolve. Nothing is processed or loaded.
pub fn restore_subscription_contexts(ld: &Ld, store: &dyn crate::store::EntityStore) -> NgsiResult<()> {
    for key in store.sub_tenants()?.into_iter().filter(|key| crate::csub::holds_subscriptions(key)) {
        for stored in store.sub_list(&key)? {
            let Some(sub) = stored.as_object() else { continue };
            match crate::subs::stored_context(sub, ld) {
                Ok(ctx) => ld.restore_context(&ctx),
                Err(e) => tracing::warn!(error = %e, "the @context of a stored subscription was not restored"),
            }
        }
    }
    Ok(())
}

/// GET /jsonldContexts/{id} (Serve @context, 5.13.4). Read-only: nothing is processed or loaded.
pub async fn serve(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> NgsiResult<Response> {
    let detailed = flag(&params, "details")?;
    let id = canonical(&id);
    let loader = state.ld.loader();
    let stored = loader.stored(id).ok_or_else(|| NgsiError::not_found(format!("@context {id} was not found")))?;
    if detailed {
        return Ok(common::json_status(StatusCode::OK, details(&state, id, &stored)));
    }
    if stored.kind == Kind::Cached {
        return Err(NgsiError::new(
            ErrorKind::OperationNotSupported,
            format!("{id} is a Cached @context, which is not served (clause 5.13.4); details=true gives its metadata"),
        ));
    }
    let doc = loader.get(id).ok_or_else(|| NgsiError::not_found(format!("@context {id} was not found")))?;
    Ok(common::json_status(StatusCode::OK, doc))
}

/// DELETE /jsonldContexts/{id} (Delete and Reload @context, 5.13.5).
pub async fn delete(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> NgsiResult<Response> {
    let reload = flag(&params, "reload")?;
    let id = canonical(&id);
    if Ld::is_builtin(id) {
        // The core context is built in and immutable (clause 4.4), and so is the context it
        // references; reloading keeps the built-in copy, deleting is refused.
        if reload {
            return Ok(StatusCode::NO_CONTENT.into_response());
        }
        return Err(NgsiError::bad_data(format!("{id} is built into the broker and cannot be deleted")));
    }
    let loader = state.ld.loader();
    let stored = loader.stored(id).ok_or_else(|| NgsiError::not_found(format!("@context {id} was not found")))?;
    if reload {
        if stored.kind != Kind::Cached {
            return Err(NgsiError::bad_data(format!(
                "only a Cached @context can be reloaded; {id} is {}",
                stored.kind.name()
            )));
        }
        loader.reload(id).await.map_err(|e| {
            NgsiError::new(
                ErrorKind::LdContextNotAvailable,
                format!("reloading {id} failed, the stored copy is kept: {e}"),
            )
        })?;
    } else {
        if stored.kind == Kind::Hosted {
            let _gate = state.write_gate.lock().await;
            crate::store::unit(state.store.as_ref(), || {
                state.store.context_remove(id)?;
                // Unserved once the removal is committed.
                let (ld, id) = (state.ld.clone(), id.to_string());
                state.store.publish(Box::new(move || {
                    ld.loader().remove(&id);
                    ld.forget_processed();
                }))
            })?;
            return Ok(StatusCode::NO_CONTENT.into_response());
        }
        loader.remove(id);
    }
    state.ld.forget_processed();
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[cfg(test)]
mod tests {
    use crate::config::Limits;
    use crate::ld::Ld;
    use crate::state::AppState;
    use crate::store::EntityStore;
    use crate::store::memory::MemoryStore;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use serde_json::{Value, json};
    use std::sync::Arc;
    use tower::ServiceExt;

    const BASE: &str = "http://broker.example";
    const REMOTE: &str = "https://example.org/contexts/remote.jsonld";

    fn setup() -> (crate::http::App, Ld, Arc<MemoryStore>) {
        let ld = Ld::new(false, std::time::Duration::from_secs(1), 2).unwrap();
        let store = Arc::new(MemoryStore::in_memory());
        let state = AppState::new(ld.clone(), store.clone(), BASE.into(), Limits::default(), false);
        (crate::http::app(state), ld, store)
    }

    async fn call(app: &crate::http::App, method: &str, uri: &str, body: Option<&str>) -> (StatusCode, Value, String) {
        let mut request = Request::builder().method(method).uri(uri);
        if body.is_some() {
            request = request.header("Content-Type", "application/json");
        }
        let response =
            app.clone().oneshot(request.body(Body::from(body.unwrap_or("").to_string())).unwrap()).await.unwrap();
        let status = response.status();
        let location = response.headers().get("Location").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null), location)
    }

    fn error_type(body: &Value) -> &str {
        body["type"].as_str().unwrap_or_default().rsplit('/').next().unwrap_or_default()
    }

    const ADDED: &str = r#"{"@context": {"ward": "https://example.org/ward"}, "ignored": true}"#;

    #[tokio::test(flavor = "multi_thread")]
    async fn a_hosted_context_is_added_served_used_and_deleted() {
        let (app, _, _) = setup();
        let (status, _, location) = call(&app, "POST", "/ngsi-ld/v1/jsonldContexts", Some(ADDED)).await;
        assert_eq!(status, StatusCode::CREATED);
        assert!(location.starts_with("/ngsi-ld/v1/jsonldContexts/urn:antares:hosted:"), "{location}");
        let (status, body, _) = call(&app, "GET", &location, None).await;
        assert_eq!((status, body), (StatusCode::OK, json!({"@context": {"ward": "https://example.org/ward"}})));
        let (_, details, _) = call(&app, "GET", &format!("{location}?details=true"), None).await;
        assert_eq!(details["kind"], "Hosted");
        assert_eq!(details["URL"], json!(format!("{BASE}{location}")));
        let keys: Vec<&str> = details.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(keys.len(), 4, "URL, localId, kind, createdAt: {keys:?}");

        // A request referencing the hosted context by this broker's URL resolves it locally
        // (remote fetching is off in this test).
        let entity = json!({"id": "urn:ngsi-ld:Room:1", "type": "Room", "ward": {"type": "Property", "value": 3},
            "@context": format!("{BASE}{location}")});
        let request = Request::post("/ngsi-ld/v1/entities")
            .header("Content-Type", "application/ld+json")
            .body(Body::from(entity.to_string()))
            .unwrap();
        assert_eq!(app.clone().oneshot(request).await.unwrap().status(), StatusCode::CREATED);
        let (_, room, _) = call(&app, "GET", "/ngsi-ld/v1/entities/urn:ngsi-ld:Room:1", None).await;
        assert!(room.get("https://example.org/ward").is_some(), "ward expanded through the hosted context: {room}");

        let (_, hosted, _) = call(&app, "GET", "/ngsi-ld/v1/jsonldContexts?kind=Hosted", None).await;
        assert_eq!(hosted, json!([format!("{BASE}{location}")]));
        let (status, _, _) = call(&app, "DELETE", &format!("{location}?reload=true"), None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "only a Cached @context can be reloaded");
        assert_eq!(call(&app, "DELETE", &location, None).await.0, StatusCode::NO_CONTENT);
        assert_eq!(call(&app, "GET", &location, None).await.0, StatusCode::NOT_FOUND);
        assert_eq!(call(&app, "DELETE", &location, None).await.0, StatusCode::NOT_FOUND);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn invalid_requests_are_refused() {
        let (app, _, _) = setup();
        let (status, body, _) = call(&app, "POST", "/ngsi-ld/v1/jsonldContexts", Some(r#"{"ward": "x"}"#)).await;
        assert_eq!((status, error_type(&body)), (StatusCode::BAD_REQUEST, "BadRequestData"));
        let (status, body, _) = call(&app, "POST", "/ngsi-ld/v1/jsonldContexts", Some(r#"{"ward" "x"}"#)).await;
        assert_eq!((status, error_type(&body)), (StatusCode::BAD_REQUEST, "InvalidRequest"));
        for query in ["kind=other", "details=other", "details=true&kind=other"] {
            let (status, _, _) = call(&app, "GET", &format!("/ngsi-ld/v1/jsonldContexts?{query}"), None).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
        }
        let (status, _, _) = call(&app, "DELETE", "/ngsi-ld/v1/jsonldContexts/unknown?reload=xxx", None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "the flag is checked first");
        let (status, _, _) = call(&app, "DELETE", "/ngsi-ld/v1/jsonldContexts/unknown", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_core_context_is_cached_built_in_and_kept() {
        let (app, _, _) = setup();
        let older = "https%3A%2F%2Furi.etsi.org%2Fngsi-ld%2Fv1%2Fngsi-ld-core-context-v1.6.jsonld";
        let (status, details, _) =
            call(&app, "GET", &format!("/ngsi-ld/v1/jsonldContexts/{older}?details=true"), None).await;
        assert_eq!(status, StatusCode::OK, "another core version names the core context");
        assert_eq!(
            (details["kind"].as_str(), details["URL"].as_str()),
            (Some("Cached"), Some(crate::ld::CORE_CONTEXT_URL))
        );
        let (status, body, _) = call(&app, "GET", &format!("/ngsi-ld/v1/jsonldContexts/{older}"), None).await;
        assert_eq!((status, error_type(&body)), (StatusCode::UNPROCESSABLE_ENTITY, "OperationNotSupported"));
        let (status, body, _) = call(&app, "DELETE", &format!("/ngsi-ld/v1/jsonldContexts/{older}"), None).await;
        assert_eq!((status, error_type(&body)), (StatusCode::BAD_REQUEST, "BadRequestData"));
        assert_eq!(
            call(&app, "DELETE", &format!("/ngsi-ld/v1/jsonldContexts/{older}?reload=true"), None).await.0,
            StatusCode::NO_CONTENT
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cached_and_implicit_contexts_are_listed_with_their_kind() {
        let (app, ld, _) = setup();
        ld.loader().store(
            REMOTE,
            json!({"@context": {"bed": "https://example.org/bed"}}),
            super::Kind::Cached,
            "2026-01-01T00:00:00Z",
        );
        let encoded = "https%3A%2F%2Fexample.org%2Fcontexts%2Fremote.jsonld";
        let (status, body, _) =
            call(&app, "DELETE", &format!("/ngsi-ld/v1/jsonldContexts/{encoded}?reload=true"), None).await;
        assert_eq!((status, error_type(&body)), (StatusCode::GATEWAY_TIMEOUT, "LdContextNotAvailable"));
        let (_, cached, _) = call(&app, "GET", "/ngsi-ld/v1/jsonldContexts?kind=Cached", None).await;
        assert!(cached.as_array().unwrap().contains(&json!(REMOTE)), "a failed reload keeps the copy: {cached}");

        let ctx = ld.context(Some(&json!([REMOTE, {"cot": "https://example.org/cot"}]))).unwrap();
        // Listed once an operation has processed it without error, as a request would.
        ld.check(&ctx).await.unwrap();
        let (_, implicit, _) =
            call(&app, "GET", "/ngsi-ld/v1/jsonldContexts?kind=ImplicitlyCreated&details=true", None).await;
        assert_eq!(implicit.as_array().unwrap().len(), 1);
        assert_eq!(implicit[0]["localId"], json!(ctx.key));
        let (status, served, _) = call(&app, "GET", &format!("/ngsi-ld/v1/jsonldContexts/{}", ctx.key), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(served["@context"][0], json!(REMOTE));
        ld.context(Some(&json!(REMOTE))).unwrap();
        let (_, implicit, _) = call(&app, "GET", "/ngsi-ld/v1/jsonldContexts?kind=ImplicitlyCreated", None).await;
        assert_eq!(
            implicit.as_array().unwrap().len(),
            1,
            "a single IRI is referenced as it is, not implicitly created"
        );

        assert_eq!(
            call(&app, "DELETE", &format!("/ngsi-ld/v1/jsonldContexts/{encoded}"), None).await.0,
            StatusCode::NO_CONTENT
        );
        assert!(ld.loader().get(REMOTE).is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn hosted_contexts_are_restored_from_the_store() {
        let (app, _, store) = setup();
        let (_, _, location) = call(&app, "POST", "/ngsi-ld/v1/jsonldContexts", Some(ADDED)).await;
        assert_eq!(store.context_list().unwrap().len(), 1);
        let fresh = Ld::new(false, std::time::Duration::from_secs(1), 1).unwrap();
        assert_eq!(super::restore(&fresh, store.as_ref()).unwrap(), 1);
        let id = location.rsplit('/').next().unwrap();
        assert_eq!(fresh.loader().stored(id).map(|s| s.kind), Some(super::Kind::Hosted));
        assert!(store.sub_list("").unwrap().is_empty(), "not visible as a subscription of the default tenant");
    }
}
