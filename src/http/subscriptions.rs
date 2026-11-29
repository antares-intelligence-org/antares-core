//! /ngsi-ld/v1/subscriptions endpoints (clause 6.10 and 6.11).

use super::common::{self, Body, accept, as_object, paging, param, payload, tenant};
use crate::error::{NgsiError, NgsiResult};
use crate::ld::LdContext;
use crate::model::entity::{now_timestamp, validate_uri};
use crate::state::AppState;
use crate::subs;
use axum::{
    body::Bytes,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde_json::{Map, Value};
use std::collections::HashMap;

fn context_url(state: &AppState, sub: &Map<String, Value>) -> Option<String> {
    let entries = sub.get(subs::INTERNAL_CONTEXT)?.as_array()?;
    let ctx = state.ld.context_from_entries(entries).ok()?;
    Some(
        ctx.single_iri()
            .map(str::to_string)
            .unwrap_or_else(|| format!("{}/ngsi-ld/v1/jsonldContexts/{}", state.base_url, ctx.served_id())),
    )
}

/// A stored subscription as the request sees it: its names compacted with the request's
/// @context (`ctx`).
async fn view(state: &AppState, stored: &Value, sys_attrs: bool, ctx: &LdContext) -> NgsiResult<Map<String, Value>> {
    let mut sub = stored.as_object().cloned().unwrap_or_default();
    let written_in = subs::stored_context(&sub, &state.ld)?;
    subs::recontext(&mut sub, &state.ld, &written_in, ctx).await?;
    // An inline context whose URL is named below is served there once it has been processed.
    if subs::shows_served_context(&sub) {
        common::check_inline_context(state, &written_in).await?;
    }
    Ok(subs::public_view(&sub, context_url(state, &sub), sys_attrs))
}

/// The @context a subscription request was written with, as sent: the body's `@context`
/// (application/ld+json) or the Link header's target (application/json). `body` is the request
/// as parsed, before `as_object` removes its `@context`.
pub(super) fn request_context(headers: &HeaderMap, body: &Value) -> NgsiResult<Option<Value>> {
    match body.get("@context") {
        Some(context) => Ok(Some(context.clone())),
        None => Ok(common::link_context(headers)?.map(Value::String)),
    }
}

/// A jsonldContext that cannot be fetched is LdContextNotAvailable, an invalid one
/// BadRequestData (clauses 5.8.1.4, 5.8.2.4); loading it also caches it for the notifications.
pub(super) async fn check_notification_context(state: &AppState, url: &str) -> NgsiResult<()> {
    let notify_ctx = state.ld.context(Some(&serde_json::json!(url)))?;
    state.ld.check(&notify_ctx).await
}

pub(super) fn sys_attrs(params: &HashMap<String, String>) -> bool {
    param(params, "options").is_some_and(|o| o.split(',').any(|x| x == "sysAttrs"))
}

pub async fn create(
    State(state): State<AppState>,
    headers: HeaderMap,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
    body: Bytes,
) -> NgsiResult<Response> {
    // Create Subscription defines no URL parameters (clause 6.10.3.1).
    common::reject_unknown_params(params.keys().map(String::as_str), &[], false)?;
    let (value, ctx) = payload(&state, &headers, &body)?;
    let object = as_object(&value, "subscription")?;
    crate::sub_editions::check_create_context(request_context(&headers, &value)?.as_ref(), &object)?;
    let sub = subs::prepare(&object, &ctx, &now_timestamp())?;
    // The subscription's context is processed now, so a context that cannot be used (BadRequestData,
    // clause 4.4) or loaded (LdContextNotAvailable) is refused here rather than at every change.
    state.ld.check(&ctx).await?;
    if let Some(url) = sub.get("jsonldContext").and_then(Value::as_str) {
        check_notification_context(&state, url).await?;
    }
    let id = sub.get("id").and_then(Value::as_str).unwrap_or_default().to_string();
    let tenant = tenant(&headers);
    {
        let _gate = state.write_gate.lock().await;
        if state.store.sub_get(&tenant, &id)?.is_some() {
            return Err(NgsiError::already_exists(&id));
        }
        state.store.sub_put(&tenant, &id, Value::Object(sub))?;
    }
    Ok(common::created(&format!("/ngsi-ld/v1/subscriptions/{id}")))
}

pub async fn list(
    State(state): State<AppState>,
    headers: HeaderMap,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
    Query(params): Query<HashMap<String, String>>,
) -> NgsiResult<Response> {
    // Query Subscriptions (Table 6.10.3.2-1, with the pagination of clauses 6.3.10 and 6.3.13).
    common::reject_unknown_params(params.keys().map(String::as_str), &["limit", "offset", "count"], false)?;
    let accept = accept(&headers)?;
    let ctx = common::link_or_core(&state, &headers)?;
    let (limit, offset) = paging(&state, &params)?;
    let all = state.store.sub_list(&tenant(&headers))?;
    let total = all.len();
    let mut page = Vec::new();
    for stored in all.iter().skip(offset).take(limit) {
        page.push(view(&state, stored, sys_attrs(&params), &ctx).await?);
    }
    let mut extra = common::page_links(&uri, limit, offset, total, accept);
    if param(&params, "count") == Some("true") {
        extra.push(("NGSILD-Results-Count", total.to_string()));
    }
    Ok(common::respond(&state, &ctx, accept, Body::Many(page), &extra))
}

pub async fn retrieve(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> NgsiResult<Response> {
    let accept = accept(&headers)?;
    validate_uri(&id)?;
    let ctx = common::link_or_core(&state, &headers)?;
    let stored = state.store.sub_get(&tenant(&headers), &id)?.ok_or_else(|| NgsiError::entity_not_found(&id))?;
    let body = view(&state, &stored, sys_attrs(&params), &ctx).await?;
    Ok(common::respond(&state, &ctx, accept, Body::One(body), &[]))
}

pub async fn update(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> NgsiResult<Response> {
    validate_uri(&id)?;
    let (value, written_in) = payload(&state, &headers, &body)?;
    let mut patch = as_object(&value, "subscription fragment")?;
    let tenant = tenant(&headers);
    // Clause 5.8.2.4, in its order: an unknown target, then the fragment, then whether the
    // jsonldContext it sets can be loaded and used. Nothing is stored before all of them pass.
    if state.store.sub_get(&tenant, &id)?.is_none() {
        return Err(NgsiError::entity_not_found(&id));
    }
    crate::sub_editions::check_write(&patch)?;
    if let Some(url) = patch.get("jsonldContext").and_then(Value::as_str) {
        check_notification_context(&state, url).await?;
    }
    let _gate = state.write_gate.lock().await;
    let stored = state.store.sub_get(&tenant, &id)?.ok_or_else(|| NgsiError::entity_not_found(&id))?;
    let current = stored.as_object().cloned().unwrap_or_default();
    // The fragment's names are kept in the @context the subscription is stored with.
    let stored_in = subs::stored_context(&current, &state.ld)?;
    subs::recontext(&mut patch, &state.ld, &written_in, &stored_in).await?;
    let updated = subs::patch(&current, &patch, &now_timestamp())?;
    state.store.sub_put(&tenant, &id, Value::Object(updated))?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

pub async fn delete(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<String>) -> NgsiResult<Response> {
    validate_uri(&id)?;
    let _gate = state.write_gate.lock().await;
    match state.store.sub_remove(&tenant(&headers), &id)? {
        Some(_) => Ok(StatusCode::NO_CONTENT.into_response()),
        None => Err(NgsiError::entity_not_found(&id)),
    }
}

#[cfg(test)]
mod tests {
    use crate::config::Limits;
    use crate::ld::Ld;
    use crate::state::AppState;
    use crate::store::memory::MemoryStore;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use serde_json::{Value, json};
    use std::sync::Arc;
    use tower::ServiceExt;

    const OTHER: &str = "https://example.org/contexts/other.jsonld";

    fn app() -> (crate::http::App, Ld) {
        let ld = Ld::new(false, std::time::Duration::from_secs(1), 2).unwrap();
        ld.loader().insert(OTHER, json!({"@context": {"temperature": "https://example.org/temperature"}}));
        let state = AppState::new(
            ld.clone(),
            Arc::new(MemoryStore::in_memory()),
            "http://localhost".into(),
            Limits::default(),
            false,
        );
        (crate::http::app(state), ld)
    }

    async fn create(app: &crate::http::App, body: Value) -> (StatusCode, Value) {
        let request = Request::post("/ngsi-ld/v1/subscriptions")
            .header("Content-Type", "application/ld+json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    fn subscription(n: u32, context: Value, extra: Value) -> Value {
        let mut sub = json!({"id": format!("urn:ngsi-ld:Subscription:t{n}"), "type": "Subscription",
            "entities": [{"type": "Building"}],
            "notification": {"endpoint": {"uri": "http://127.0.0.1:9/notify"}}, "@context": context});
        sub.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        sub
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn subscription_contexts_are_checked_at_creation() {
        let (app, _) = app();
        let core = json!(crate::ld::CORE_CONTEXT_URL);
        let older = json!("https://uri.etsi.org/ngsi-ld/v1/ngsi-ld-core-context-v1.8.jsonld");
        assert_eq!(create(&app, subscription(1, core.clone(), json!({}))).await.0, StatusCode::CREATED);
        assert_eq!(
            create(&app, subscription(2, core.clone(), json!({"jsonldContext": OTHER}))).await.0,
            StatusCode::CREATED,
            "a jsonldContext that loads"
        );
        // Without jsonldContext the subscription's @context becomes the notifications' (clause
        // 5.8.1.4); another edition's core context there is refused, not replaced (sub_editions).
        assert_eq!(
            create(&app, subscription(3, older, json!({}))).await.0,
            StatusCode::BAD_REQUEST,
            "another core edition is refused"
        );
        let (status, body) = create(
            &app,
            subscription(4, json!([{"@version": 1.1, "@protected": true, "type": "https://example.org/t"}]), json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "a context redefining a protected core term: {body}");
        let (status, body) = create(
            &app,
            subscription(5, core, json!({"jsonldContext": "https://example.org/contexts/missing.jsonld"})),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::GATEWAY_TIMEOUT,
            "a jsonldContext that cannot be loaded (Table 6.3.2-1): {body}"
        );
        assert_eq!(body["type"], json!("https://uri.etsi.org/ngsi-ld/errors/LdContextNotAvailable"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn names_are_read_and_patched_in_the_request_context() {
        let (app, _) = app();
        let hospital =
            json!({"Ward": "https://example.org/hospital#Ward", "beds": "https://example.org/hospital#beds"});
        let sub =
            subscription(7, hospital.clone(), json!({"entities": [{"type": "Ward"}], "watchedAttributes": ["beds"]}));
        assert_eq!(create(&app, sub).await.0, StatusCode::CREATED);
        let get = |link: Option<&'static str>| {
            let app = app.clone();
            async move {
                let mut request = Request::get("/ngsi-ld/v1/subscriptions/urn:ngsi-ld:Subscription:t7");
                if let Some(link) = link {
                    request = request.header(
                        "Link",
                        format!("<{link}>; rel=\"http://www.w3.org/ns/json-ld#context\"; type=\"application/ld+json\""),
                    );
                }
                let response = app.oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
                let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
                serde_json::from_slice::<Value>(&bytes).unwrap()
            }
        };
        // Read with the core @context, the names keep their meaning as IRIs.
        let read = get(None).await;
        assert_eq!(read["entities"][0]["type"], "https://example.org/hospital#Ward");
        assert_eq!(read["watchedAttributes"], json!(["https://example.org/hospital#beds"]));

        // A fragment written with another @context is kept in the subscription's own.
        let fragment = json!({"entities": [{"type": "https://example.org/hospital#Ward"}],
            "watchedAttributes": ["temperature"], "@context": OTHER});
        let request = Request::patch("/ngsi-ld/v1/subscriptions/urn:ngsi-ld:Subscription:t7")
            .header("Content-Type", "application/ld+json")
            .body(Body::from(fragment.to_string()))
            .unwrap();
        assert_eq!(app.clone().oneshot(request).await.unwrap().status(), StatusCode::NO_CONTENT);
        let read = get(None).await;
        assert_eq!(read["entities"][0]["type"], "https://example.org/hospital#Ward");
        assert_eq!(read["watchedAttributes"], json!(["https://example.org/temperature"]));
        let read = get(Some(OTHER)).await;
        assert_eq!(read["watchedAttributes"], json!(["temperature"]));
    }
}
