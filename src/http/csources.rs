//! /ngsi-ld/v1/csourceRegistrations endpoints (clauses 6.8, 6.9): register, retrieve, query,
//! update and delete Context Source Registrations. Registrations are kept per tenant beside the
//! subscriptions, and each change notifies the Context Source Registration Subscriptions it
//! concerns (`crate::csub`); operations are not yet forwarded to the registered Context Sources.

use super::common::{self, Body, accept, as_object, paging, param, payload, tenant};
use crate::csr;
use crate::error::{NgsiError, NgsiResult};
use crate::ld::LdContext;
use crate::model::entity::{now_timestamp, validate_uri};
use crate::state::AppState;
use crate::store;
use axum::{
    body::Bytes,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde_json::{Map, Value};
use std::collections::HashMap;

type Params = Query<HashMap<String, String>>;

/// The URL parameters of Query Context Source Registrations (Table 6.8.3.2-1, with 6.3.7, 6.3.10
/// and 6.3.13).
const QUERY_PARAMS: &[&str] = &[
    "id",
    "type",
    "idPattern",
    "attrs",
    "q",
    "csf",
    "georel",
    "geometry",
    "coordinates",
    "geoproperty",
    "geometryProperty",
    "timeproperty",
    "timerel",
    "timeAt",
    "endTimeAt",
    "lang",
    "scopeQ",
    "pick",
    "omit",
    "options",
    "limit",
    "offset",
    "count",
];

/// Registrations live in the subscription store under a key of their own per tenant.
pub fn store_key(tenant: &str) -> String {
    format!("\u{1}csourceRegistrations\u{1}{tenant}")
}

fn sys_attrs(params: &HashMap<String, String>) -> bool {
    param(params, "options").is_some_and(|o| o.split(',').any(|x| x == "sysAttrs"))
}

fn object(stored: &Value) -> Map<String, Value> {
    stored.as_object().cloned().unwrap_or_default()
}

/// POST /csourceRegistrations (Register Context Source, clause 5.9.2).
pub async fn create(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Params,
    body: Bytes,
) -> NgsiResult<Response> {
    common::reject_unknown_params(params.keys().map(String::as_str), &[], false)?;
    let (value, ctx) = payload(&state, &headers, &body)?;
    let reg =
        csr::prepare(&state.ld, &as_object(&value, "context source registration")?, &ctx, &now_timestamp()).await?;
    let id = reg.get("id").and_then(Value::as_str).unwrap_or_default().to_string();
    let key = store_key(&tenant(&headers));
    {
        let _gate = state.write_gate.lock().await;
        if state.store.sub_get(&key, &id)?.is_some() {
            return Err(NgsiError::already_exists(&id));
        }
        store::unit(state.store.as_ref(), || {
            state.store.sub_put(&key, &id, Value::Object(reg.clone()))?;
            changed_after_commit(&state, &tenant(&headers), None, Some(reg))
        })?;
    }
    Ok(common::created(&format!("/ngsi-ld/v1/csourceRegistrations/{id}")))
}

/// GET /csourceRegistrations/{id} (Retrieve Context Source Registration, clause 5.10.1).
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
        .sub_get(&store_key(&tenant(&headers)), &id)?
        .ok_or_else(|| NgsiError::not_found(format!("{id} was not found")))?;
    let view = csr::view(&state.ld, &object(&stored), &ctx, sys_attrs(&params)).await?;
    Ok(common::respond(&state, &ctx, accept, Body::One(view), &[]))
}

/// The discovery query of the request (clause 5.10.2.4).
async fn discovery(state: &AppState, ctx: &LdContext, params: &HashMap<String, String>) -> NgsiResult<csr::Discovery> {
    let spec = super::entities::spec_from_params(params)?;
    let narrowed = spec.selectors.iter().any(|s| s.types.is_some())
        || !spec.attrs.is_empty()
        || spec.q.is_some()
        || spec.geo.is_some();
    if !narrowed {
        return Err(NgsiError::bad_data("too wide query: give a type, attrs, q or a geo-query (clause 5.10.2.4)"));
    }
    let filter = crate::query::compile(&spec, &state.ld, ctx).await?;
    let mut attrs = filter.attrs.clone().unwrap_or_default();
    if let Some(text) = &spec.q {
        for name in crate::query::q::names(&crate::query::q::parse(text)?)? {
            attrs.push(state.ld.expand_term(&name, ctx).await?);
        }
    }
    if let Some(geo) = &filter.geo {
        attrs.push(geo.property.clone());
    }
    let time = crate::temporal::TimeQuery::from_params(
        param(params, "timerel"),
        param(params, "timeAt"),
        param(params, "endTimeAt"),
        param(params, "timeproperty"),
    )?;
    let csf = match param(params, "csf") {
        Some(text) => Some(csr::compile_csf(&state.ld, text, ctx).await?),
        None => None,
    };
    Ok(csr::Discovery { filter, attrs, time, csf })
}

/// GET /csourceRegistrations (Query Context Source Registrations, clause 5.10.2).
pub async fn query(
    State(state): State<AppState>,
    headers: HeaderMap,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
    Query(params): Params,
) -> NgsiResult<Response> {
    let accept = accept(&headers)?;
    common::reject_unknown_params(params.keys().map(String::as_str), QUERY_PARAMS, false)?;
    for unsupported in ["pick", "omit", "lang", "geometryProperty"] {
        if params.contains_key(unsupported) {
            return Err(NgsiError::not_supported(&format!("{unsupported} on Query Context Source Registrations")));
        }
    }
    let ctx = common::link_or_core(&state, &headers)?;
    let discovery = discovery(&state, &ctx, &params).await?;
    let (limit, offset) = paging(&state, &params)?;
    let now = crate::temporal::parse_datetime(&now_timestamp())?;
    let matching: Vec<Map<String, Value>> = state
        .store
        .sub_list(&store_key(&tenant(&headers)))?
        .iter()
        .map(|s| object(s))
        .filter(|r| !csr::expired(r, now))
        .filter_map(|r| discovery.select(&r))
        .collect();
    let total = matching.len();
    let mut page = Vec::new();
    for reg in matching.iter().skip(offset).take(limit) {
        page.push(csr::view(&state.ld, reg, &ctx, sys_attrs(&params)).await?);
    }
    let mut extra = common::page_links(&uri, limit, offset, total, accept);
    if param(&params, "count") == Some("true") {
        extra.push(("NGSILD-Results-Count", total.to_string()));
    }
    Ok(common::respond(&state, &ctx, accept, Body::Many(page), &extra))
}

/// PATCH /csourceRegistrations/{id} (Update Context Source Registration, clause 5.9.3).
pub async fn update(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> NgsiResult<Response> {
    validate_uri(&id)?;
    let (value, ctx) = payload(&state, &headers, &body)?;
    let fragment = as_object(&value, "context source registration fragment")?;
    let tenant = tenant(&headers);
    let key = store_key(&tenant);
    {
        let _gate = state.write_gate.lock().await;
        let stored =
            state.store.sub_get(&key, &id)?.ok_or_else(|| NgsiError::not_found(format!("{id} was not found")))?;
        let before = object(&stored);
        let after = csr::patch(&state.ld, &before, &fragment, &ctx, &now_timestamp()).await?;
        store::unit(state.store.as_ref(), || {
            state.store.sub_put(&key, &id, Value::Object(after.clone()))?;
            changed_after_commit(&state, &tenant, Some(before), Some(after))
        })?;
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// DELETE /csourceRegistrations/{id} (Delete Context Source Registration, clause 5.9.4).
pub async fn delete(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<String>) -> NgsiResult<Response> {
    validate_uri(&id)?;
    let tenant = tenant(&headers);
    let _gate = state.write_gate.lock().await;
    let removed = store::unit(state.store.as_ref(), || {
        let removed = state.store.sub_remove(&store_key(&tenant), &id)?;
        if let Some(stored) = &removed {
            changed_after_commit(&state, &tenant, Some(object(stored)), None)?;
        }
        Ok(removed)
    })?;
    match removed {
        Some(_) => Ok(StatusCode::NO_CONTENT.into_response()),
        None => Err(NgsiError::not_found(format!("{id} was not found"))),
    }
}

/// Notifies Context Source subscribers of a registration change once it commits.
fn changed_after_commit(
    state: &AppState,
    tenant: &str,
    before: Option<Map<String, Value>>,
    after: Option<Map<String, Value>>,
) -> NgsiResult<()> {
    let (notifier, tenant) = (state.notifier.clone(), tenant.to_string());
    let runtime = tokio::runtime::Handle::current();
    state.store.publish(Box::new(move || {
        let _runtime = runtime.enter();
        crate::csub::registration_changed(&notifier, &tenant, before, after);
    }))
}
