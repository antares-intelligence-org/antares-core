//! Type and attribute discovery (clause 6.25 to 6.28) and the `@context` store (6.29).

use super::common::{self, Body, accept, param, tenant};
use crate::error::{NgsiError, NgsiResult};
use crate::ld::LdContext;
use crate::state::AppState;
use crate::store::{AttrCensus, Census};
use axum::{
    extract::{Path, Query, State},
    http::HeaderMap,
    response::Response,
};
use serde_json::{Map, Value, json};
use std::collections::HashMap;

type Params = Query<HashMap<String, String>>;

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn list_id(kind: &str) -> String {
    format!("urn:ngsi-ld:{kind}:{}", uuid::Uuid::new_v4())
}

/// The tenant's type and attribute census, read off the request thread.
async fn census(state: &AppState, headers: &HeaderMap) -> NgsiResult<Census> {
    let (store, tenant) = (state.store.clone(), tenant(headers));
    tokio::task::spawn_blocking(move || store.census(&tenant))
        .await
        .map_err(|e| NgsiError::internal(format!("discovery worker failed: {e}")))?
}

async fn compact_all<'a>(
    state: &AppState,
    iris: impl Iterator<Item = &'a String>,
    ctx: &LdContext,
) -> NgsiResult<Vec<Value>> {
    let mut out = Vec::new();
    for iri in iris {
        out.push(Value::String(state.ld.compact_iri(iri, ctx).await?));
    }
    Ok(out)
}

pub async fn types(State(state): State<AppState>, headers: HeaderMap, Query(params): Params) -> NgsiResult<Response> {
    let accept = accept(&headers)?;
    // Retrieve Available Entity Types (Table 6.25.3.1-1).
    common::reject_unknown_params(params.keys().map(String::as_str), &["details"], true)?;
    let ctx = common::link_or_core(&state, &headers)?;
    let idx = census(&state, &headers).await?.types;
    if param(&params, "details") == Some("true") {
        let mut items = Vec::new();
        for (iri, slot) in &idx {
            items.push(object(json!({
                "id": iri,
                "type": "EntityType",
                "typeName": state.ld.compact_iri(iri, &ctx).await?,
                "attributeNames": compact_all(&state, slot.attrs.keys(), &ctx).await?,
            })));
        }
        return Ok(common::respond(&state, &ctx, accept, Body::Many(items), &[]));
    }
    let body = json!({
        "id": list_id("EntityTypeList"),
        "type": "EntityTypeList",
        "typeList": compact_all(&state, idx.keys(), &ctx).await?,
    });
    Ok(common::respond(&state, &ctx, accept, Body::One(object(body)), &[]))
}

pub async fn type_info(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> NgsiResult<Response> {
    let accept = accept(&headers)?;
    let ctx = common::link_or_core(&state, &headers)?;
    let iri = state.ld.expand_term(&name, &ctx).await?;
    let idx = census(&state, &headers).await?.types;
    let slot = idx.get(&iri).ok_or_else(|| NgsiError::not_found(format!("type {name} was not found")))?;
    let mut details = Vec::new();
    for (attr, kinds) in &slot.attrs {
        details.push(json!({
            "id": attr,
            "type": "Attribute",
            "attributeName": state.ld.compact_iri(attr, &ctx).await?,
            "attributeTypes": compact_all(&state, kinds.iter(), &ctx).await?,
        }));
    }
    let body = json!({
        "id": iri,
        "type": "EntityTypeInfo",
        "typeName": state.ld.compact_iri(&iri, &ctx).await?,
        "entityCount": slot.entities,
        "attributeDetails": details,
    });
    Ok(common::respond(&state, &ctx, accept, Body::One(object(body)), &[]))
}

async fn attribute_body(
    state: &AppState,
    iri: &str,
    slot: &AttrCensus,
    ctx: &LdContext,
) -> NgsiResult<Map<String, Value>> {
    Ok(object(json!({
        "id": iri,
        "type": "Attribute",
        "attributeName": state.ld.compact_iri(iri, ctx).await?,
        "attributeCount": slot.entities,
        "attributeTypes": compact_all(state, slot.kinds.iter(), ctx).await?,
        "typeNames": compact_all(state, slot.types.iter(), ctx).await?,
    })))
}

pub async fn attributes(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Params,
) -> NgsiResult<Response> {
    let accept = accept(&headers)?;
    let ctx = common::link_or_core(&state, &headers)?;
    let idx = census(&state, &headers).await?.attrs;
    if param(&params, "details") == Some("true") {
        // Clause 5.7.9.4: the Attribute data type restricted to id, type, attributeName and
        // typeNames (the count and attribute types belong to 5.7.10).
        let mut items = Vec::new();
        for (iri, slot) in &idx {
            let mut body = attribute_body(&state, iri, slot, &ctx).await?;
            body.retain(|k, _| matches!(k.as_str(), "id" | "type" | "attributeName" | "typeNames"));
            items.push(body);
        }
        return Ok(common::respond(&state, &ctx, accept, Body::Many(items), &[]));
    }
    let body = json!({
        "id": list_id("AttributeList"),
        "type": "AttributeList",
        "attributeList": compact_all(&state, idx.keys(), &ctx).await?,
    });
    Ok(common::respond(&state, &ctx, accept, Body::One(object(body)), &[]))
}

pub async fn attribute_info(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> NgsiResult<Response> {
    let accept = accept(&headers)?;
    let ctx = common::link_or_core(&state, &headers)?;
    let iri = state.ld.expand_term(&name, &ctx).await?;
    let idx = census(&state, &headers).await?.attrs;
    let slot = idx.get(&iri).ok_or_else(|| NgsiError::not_found(format!("attribute {name} was not found")))?;
    let body = attribute_body(&state, &iri, slot, &ctx).await?;
    Ok(common::respond(&state, &ctx, accept, Body::One(body), &[]))
}
