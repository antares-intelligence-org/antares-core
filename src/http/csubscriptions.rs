//! /ngsi-ld/v1/csourceSubscriptions endpoints (clauses 6.12, 6.13): Context Source Registration
//! Subscriptions. Validation, matching and notifications are in `crate::csub`.

use super::common::{self, Body, accept, as_object, paging, param, payload, tenant};
use super::subscriptions::sys_attrs;
use crate::csub;
use crate::error::{NgsiError, NgsiResult};
use crate::model::entity::{now_timestamp, validate_uri};
use crate::state::AppState;
use crate::store;
use axum::{
    body::Bytes,
    extract::{OriginalUri, Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde_json::{Map, Value};
use std::collections::HashMap;

type Params = Query<HashMap<String, String>>;

/// The subscription as stored, with its status. Unlike an entity subscription's, the
/// representation does not add the default jsonldContext, which the client did not set (Table
/// 5.2.12-1 only says what notifications use when it is absent).
fn view(stored: &Value, sys_attrs: bool) -> Map<String, Value> {
    crate::subs::public_view(stored.as_object().unwrap_or(&Map::new()), None, sys_attrs)
}

/// POST /csourceSubscriptions (Create Context Source Registration Subscription, clause 5.11.2).
pub async fn create(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Params,
    body: Bytes,
) -> NgsiResult<Response> {
    common::reject_unknown_params(params.keys().map(String::as_str), &[], false)?;
    let (value, ctx) = payload(&state, &headers, &body)?;
    let object = as_object(&value, "subscription")?;
    let request_context = super::subscriptions::request_context(&headers, &value)?;
    crate::sub_editions::check_create_context(request_context.as_ref(), &object)?;
    state.ld.check(&ctx).await?;
    let sub = csub::prepare(&state.ld, &object, &ctx, &now_timestamp()).await?;
    if let Some(url) = sub.get("jsonldContext").and_then(Value::as_str) {
        super::subscriptions::check_notification_context(&state, url).await?;
    }
    let id = sub.get("id").and_then(Value::as_str).unwrap_or_default().to_string();
    let tenant = tenant(&headers);
    let key = csub::store_key(&tenant);
    {
        let _gate = state.write_gate.lock().await;
        if state.store.sub_get(&key, &id)?.is_some() {
            return Err(NgsiError::already_exists(&id));
        }
        store::unit(state.store.as_ref(), || {
            state.store.sub_put(&key, &id, Value::Object(sub.clone()))?;
            notify_after_commit(&state, &tenant, sub)
        })?;
    }
    Ok(common::created(&format!("/ngsi-ld/v1/csourceSubscriptions/{id}")))
}

/// GET /csourceSubscriptions (Query Context Source Registration Subscriptions, clause 5.11.5).
pub async fn list(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Query(params): Params,
) -> NgsiResult<Response> {
    common::reject_unknown_params(params.keys().map(String::as_str), &["limit", "offset", "count", "options"], false)?;
    let accept = accept(&headers)?;
    let ctx = common::link_or_core(&state, &headers)?;
    let (limit, offset) = paging(&state, &params)?;
    let all = state.store.sub_list(&csub::store_key(&tenant(&headers)))?;
    let total = all.len();
    let page = all.iter().skip(offset).take(limit).map(|s| view(s, sys_attrs(&params))).collect();
    let mut extra = common::page_links(&uri, limit, offset, total, accept);
    if param(&params, "count") == Some("true") {
        extra.push(("NGSILD-Results-Count", total.to_string()));
    }
    Ok(common::respond(&state, &ctx, accept, Body::Many(page), &extra))
}

/// GET /csourceSubscriptions/{id} (clause 5.11.4).
pub async fn retrieve(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(params): Params,
) -> NgsiResult<Response> {
    let accept = accept(&headers)?;
    validate_uri(&id)?;
    let ctx = common::link_or_core(&state, &headers)?;
    let stored = state
        .store
        .sub_get(&csub::store_key(&tenant(&headers)), &id)?
        .ok_or_else(|| NgsiError::not_found(format!("{id} was not found")))?;
    Ok(common::respond(&state, &ctx, accept, Body::One(view(&stored, sys_attrs(&params))), &[]))
}

/// PATCH /csourceSubscriptions/{id} (clause 5.11.3): the subscription is updated, then notified
/// of every registration that matches it.
pub async fn update(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> NgsiResult<Response> {
    validate_uri(&id)?;
    let (value, _) = payload(&state, &headers, &body)?;
    let fragment = as_object(&value, "subscription fragment")?;
    let tenant = tenant(&headers);
    let key = csub::store_key(&tenant);
    // As for Update Subscription (clause 5.8.2.4): unknown target, fragment, then its jsonldContext.
    if state.store.sub_get(&key, &id)?.is_none() {
        return Err(NgsiError::not_found(format!("{id} was not found")));
    }
    crate::sub_editions::check_write(&fragment)?;
    if let Some(url) = fragment.get("jsonldContext").and_then(Value::as_str) {
        super::subscriptions::check_notification_context(&state, url).await?;
    }
    {
        let _gate = state.write_gate.lock().await;
        let stored =
            state.store.sub_get(&key, &id)?.ok_or_else(|| NgsiError::not_found(format!("{id} was not found")))?;
        let current = stored.as_object().cloned().unwrap_or_default();
        let updated = csub::patch(&state.ld, &current, &fragment, &now_timestamp()).await?;
        store::unit(state.store.as_ref(), || {
            state.store.sub_put(&key, &id, Value::Object(updated.clone()))?;
            notify_after_commit(&state, &tenant, updated)
        })?;
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// Sends a Context Source subscription its matching registrations once it commits.
fn notify_after_commit(state: &AppState, tenant: &str, sub: Map<String, Value>) -> NgsiResult<()> {
    let (notifier, tenant) = (state.notifier.clone(), tenant.to_string());
    let runtime = tokio::runtime::Handle::current();
    state.store.publish(Box::new(move || {
        let _runtime = runtime.enter();
        csub::spawn_notify_matching(&notifier, &tenant, sub);
    }))
}

/// DELETE /csourceSubscriptions/{id} (clause 5.11.6).
pub async fn delete(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<String>) -> NgsiResult<Response> {
    validate_uri(&id)?;
    let _gate = state.write_gate.lock().await;
    match state.store.sub_remove(&csub::store_key(&tenant(&headers)), &id)? {
        Some(_) => Ok(StatusCode::NO_CONTENT.into_response()),
        None => Err(NgsiError::not_found(format!("{id} was not found"))),
    }
}
