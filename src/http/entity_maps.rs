//! EntityMaps over HTTP: /entityMaps (clause 6.34), /entityMaps/{entityMapId} (clause 6.32) and
//! /temporal/entityMaps (clause 6.35), for the operations of clause 5.14. Only maps of Entities
//! held locally are created, for a request limited to local scope; see crate::entity_map.

use super::common::{self, Body, param, tenant};
use super::entities;
use crate::entity_map::{self, Held, Lifetime};
use crate::error::{NgsiError, NgsiResult};
use crate::ld::LdContext;
use crate::model::entity;
use crate::query::QuerySpec;
use crate::render::RenderOptions;
use crate::state::AppState;
use axum::{
    body::Bytes,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use chrono::Utc;
use serde_json::Value;
use std::collections::HashMap;

type Params = Query<HashMap<String, String>>;

/// The response header holding the resource URI of the EntityMap (Table 6.34.3.1-1).
pub const HEADER: &str = "NGSILD-EntityMap";

/// Query members and parameters that decide which Entities a map holds but that Antares Core does
/// not evaluate: refused (422), never ignored.
fn reject_unsupported<'a>(names: impl IntoIterator<Item = &'a str>) -> NgsiResult<()> {
    for name in names {
        match name {
            "csf" => return Err(NgsiError::not_supported("csf (context source filter)")),
            "containedBy" => return Err(NgsiError::not_supported("containedBy (linked entity retrieval)")),
            _ => {}
        }
    }
    Ok(())
}

/// GET /entityMaps: Create EntityMap for Query Entities, with the URL parameters of Query
/// Entities (clauses 5.14.4, 6.34.3.1). `limit`, `entityMap` and the NGSILD-EntityMap header are
/// ignored (clause 5.14.4.3), as is the representation, except a pick of attributes only, which
/// selects like `attrs`.
pub async fn create(State(state): State<AppState>, headers: HeaderMap, Query(params): Params) -> NgsiResult<Response> {
    let accept = common::accept(&headers)?;
    common::reject_unknown_params(params.keys().map(String::as_str), common::QUERY_ENTITIES_PARAMS, true)?;
    reject_unsupported(params.keys().map(String::as_str))?;
    // An EntityMap is never GeoJSON, so geometryProperty always lacks its Accept (5.14.4.4).
    if param(&params, "geometryProperty").is_some() {
        return Err(NgsiError::bad_data("geometryProperty needs Accept application/geo+json (clause 5.14.4.4)"));
    }
    let ctx = common::link_or_core(&state, &headers)?;
    let spec = entities::spec_from_params(&params)?;
    entities::reject_too_wide(&spec)?;
    let options = entities::with_projection(
        &state,
        &ctx,
        entities::view_options(&params)?,
        !spec.attrs.is_empty(),
        entities::projection_param(&params, "pick"),
        entities::projection_param(&params, "omit"),
        entities::join_param(&params)?,
    )
    .await?;
    split_entities(param(&params, "splitEntities"))?;
    let lifetime = param(&params, "entityMapLifetime").map(Lifetime::parse).transpose()?;
    let raw = common::link_context(&headers)?.map(Value::String);
    make(&state, &headers, accept, (&ctx, raw.as_ref()), &spec, &options, lifetime).await
}

/// POST /entityMaps: Create EntityMap for Query Entities with an NGSI-LD Query body (clauses
/// 5.14.4, 6.34.3.2); its `entityMapLifetime` member is the requested lifetime.
pub async fn create_post(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Params,
    body: Bytes,
) -> NgsiResult<Response> {
    let accept = common::accept(&headers)?;
    common::reject_unknown_params(params.keys().map(String::as_str), &[], true)?;
    let (value, ctx) = common::payload(&state, &headers, &body)?;
    let raw = super::subscriptions::request_context(&headers, &value)?;
    let object = common::as_object(&value, "query")?;
    reject_unsupported(object.keys().map(String::as_str))?;
    let spec = super::batch::body_spec(&object, &params)?;
    entities::reject_too_wide(&spec)?;
    let options = entities::with_projection(
        &state,
        &ctx,
        Default::default(),
        !spec.attrs.is_empty(),
        super::batch::string_list(&object, "pick")?,
        super::batch::string_list(&object, "omit")?,
        super::batch::join_member(&object)?,
    )
    .await?;
    let lifetime = match object.get("entityMapLifetime") {
        None => None,
        Some(Value::String(text)) => Some(Lifetime::parse(text)?),
        Some(_) => return Err(NgsiError::bad_data("entityMapLifetime must be a string (Table 5.2.23-1)")),
    };
    make(&state, &headers, accept, (&ctx, raw.as_ref()), &spec, &options, lifetime).await
}

/// `splitEntities` is a Boolean; with local scope it does not change the result (5.14.4.4).
fn split_entities(value: Option<&str>) -> NgsiResult<()> {
    match value {
        None | Some("true") | Some("false") => Ok(()),
        Some(other) => Err(NgsiError::bad_data(format!("splitEntities must be true or false, not {other}"))),
    }
}

/// Validates the selection, then creates the map of the local matches. A request not limited to
/// local scope is refused: its map would need the deployment's split-Entities default and the
/// Context Sources that support createEntityMapQueryEntity (clause 5.14.4.4), which Antares Core
/// does not implement.
async fn make(
    state: &AppState,
    headers: &HeaderMap,
    accept: common::Accept,
    context: (&LdContext, Option<&Value>),
    spec: &QuerySpec,
    options: &RenderOptions,
    lifetime: Option<Lifetime>,
) -> NgsiResult<Response> {
    let ctx = context.0;
    let held = create_held(state, &tenant(headers), context, spec, options, lifetime).await?;
    let location = crate::entity_map_paging::location(&held.id);
    let mut response = common::respond(state, ctx, accept, Body::One(entity_map::render(&held)), &[(HEADER, location)]);
    *response.status_mut() = StatusCode::CREATED;
    Ok(response)
}

/// Creates and stores the map of the local Entities `spec` selects in `tenant`; also used by
/// Query Entities when it needs a new map (clause 5.7.2.4). `context` is the effective @context
/// and the @context as sent; with `spec` and the selection by `options`, it is recorded as the
/// map's origin (crate::entity_map_origin).
pub async fn create_held(
    state: &AppState,
    tenant: &str,
    (ctx, raw): (&LdContext, Option<&Value>),
    spec: &QuerySpec,
    options: &RenderOptions,
    lifetime: Option<Lifetime>,
) -> NgsiResult<Held> {
    let join = options.join.as_ref();
    let linked = crate::linked_q::terms(spec)?;
    crate::linked_q::check(&linked, join)?;
    let plain = QuerySpec { q: if linked.is_empty() { spec.q.clone() } else { None }, ..spec.clone() };
    crate::query::compile(&plain, &state.ld, ctx).await?;
    let origin = crate::entity_map_origin::origin(&state.ld, ctx, raw, spec, options).await?;
    if !spec.local {
        return Err(NgsiError::not_supported(
            "creating an EntityMap without local=true (split Entities and Context Source forwarding, clause 5.14.4.4)",
        ));
    }
    // A full tenant or process is refused before any Entity is selected; the store checks again
    // when the map is added, so concurrent creations cannot exceed either limit.
    state.entity_maps.admit(tenant, Utc::now())?;
    let cap = state.limits.entity_map_max_entities;
    let entities = common::within_budget(state, async {
        let ids = crate::service::local_ids(state, tenant, spec, ctx, options, cap).await?;
        // After admission and the selection's own errors, before the map is stored.
        common::check_inline_context(state, ctx).await?;
        NgsiResult::Ok(ids)
    })
    .await?;
    let now = Utc::now();
    let limits = &state.limits;
    let expires_at = entity_map::expiry(now, lifetime, limits.entity_map_lifetime, limits.entity_map_max_lifetime);
    let held = Held { id: entity_map::new_id(), expires_at, entities, origin };
    state.entity_maps.insert(tenant, held.clone(), now)?;
    Ok(held)
}

fn unknown(id: &str) -> NgsiError {
    NgsiError::not_found(format!("EntityMap {id} is not known")).with_instance(id)
}

/// GET /entityMaps/{entityMapId}: Retrieve EntityMap (clauses 5.14.1, 6.32.3.1).
pub async fn retrieve(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(params): Params,
) -> NgsiResult<Response> {
    let accept = common::accept(&headers)?;
    common::reject_unknown_params(params.keys().map(String::as_str), &[], false)?;
    entity::validate_uri(&id)?;
    let ctx = common::link_or_core(&state, &headers)?;
    let held = state.entity_maps.get(&tenant(&headers), &id, Utc::now()).ok_or_else(|| unknown(&id))?;
    Ok(common::respond(&state, &ctx, accept, Body::One(entity_map::render(&held)), &[]))
}

/// PATCH /entityMaps/{entityMapId}: Update EntityMap (clauses 5.14.2, 6.32.3.2). Only the expiry
/// changes; the fragment is validated before the map is looked up.
pub async fn update(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(params): Params,
    body: Bytes,
) -> NgsiResult<Response> {
    common::reject_unknown_params(params.keys().map(String::as_str), &[], false)?;
    entity::validate_uri(&id)?;
    let (value, _) = common::payload(&state, &headers, &body)?;
    let fragment = common::as_object(&value, "EntityMap fragment")?;
    let now = Utc::now();
    let expiry = entity_map::update_expiry(&fragment, &id, now, state.limits.entity_map_max_lifetime)?;
    let tenant = tenant(&headers);
    let known = match expiry {
        Some(at) => state.entity_maps.set_expiry(&tenant, &id, at, now),
        None => state.entity_maps.get(&tenant, &id, now).is_some(),
    };
    if !known {
        return Err(unknown(&id));
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// DELETE /entityMaps/{entityMapId}: Delete EntityMap (clauses 5.14.3, 6.32.3.3).
pub async fn delete(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(params): Params,
) -> NgsiResult<Response> {
    common::reject_unknown_params(params.keys().map(String::as_str), &[], false)?;
    entity::validate_uri(&id)?;
    if !state.entity_maps.remove(&tenant(&headers), &id, Utc::now()) {
        return Err(unknown(&id));
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// GET and POST /temporal/entityMaps: Create EntityMap for Query Temporal Evolution of Entities
/// (clauses 5.14.5, 6.35) is not implemented.
pub async fn temporal() -> NgsiResult<Response> {
    Err(NgsiError::not_supported("Create EntityMap for Query Temporal Evolution of Entities (clause 5.14.5)"))
}
