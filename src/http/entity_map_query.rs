//! Query Entities over an EntityMap, local scope only, in both HTTP bindings of clause 5.7.2:
//! GET /entities (Tables 6.4.3.2-1 to 6.4.3.2-3) and POST /entityOperations/query (clause 6.23,
//! Table 6.23.3.1-1, with the `entityMap` and `entityMapLifetime` members of the Query, Table
//! 5.2.23-1). Clauses 5.5.9.3, 5.5.14, 5.7.2.4, 6.3.10. See crate::entity_map_paging for how pages
//! and links are formed.
//!
//! - The map is named by the NGSILD-EntityMap request header in both bindings. Table 6.4.3.2-2
//!   defines it for GET; clause 6.23.3.1 gives POST no header table, but clause 6.23.1 says POST
//!   "mirrors" the GET behaviour of clause 6.4.3.2, and clause 4.3.6.7 lets "the reuse of a
//!   previously created EntityMap" be requested "by passing the same specific field into a
//!   request", the field being the header of Table 6.4.3.2-2.
//! - A header naming a live map of the request's tenant uses that map (200).
//! - A header naming anything else (unknown, expired, another tenant's map, another broker's
//!   location) asks for a map that "cannot be found", so a new one is created (201), as is one
//!   for the `entityMap` flag without a header (clause 5.7.2.4). Creating needs `local=true`, as
//!   Create EntityMap does here (clause 5.14.4.4).
//! - A request over a live map uses the @context and the filters of the request that created it,
//!   Entity identifiers and pagination aside (clauses 5.5.14, 5.5.9.1); one that does not is
//!   BadRequestData and leaves the map unchanged. The comparison is of the operation's
//!   parameters (clause 5.7.2.3), not of their binding, so a map serves GET and POST alike. See
//!   crate::entity_map_origin.
//! - Every response carries the map's location in NGSILD-EntityMap.
//! - `count` reports the map's targeted Entities that fit now; see crate::entity_map_paging::tally
//!   for what it checks and removes.
//! - Not offered with a map, and refused rather than ignored (422): Entity ordering, since the
//!   map fixes the order.
//! - The links keep every URL parameter with `limit` and `offset`. Like the `@context` Link
//!   header and the tenant, the NGSILD-EntityMap header is not part of a URI, so the client sends
//!   it again with each link (clause 5.5.14: subsequent requests reference the map); a POST
//!   client also sends the same Query again.

use super::common::{self, Body, param, tenant};
use super::entity_maps::{self, HEADER};
use crate::entity_map::Lifetime;
use crate::entity_map_paging::{id_from_location, location};
use crate::error::{NgsiError, NgsiResult};
use crate::ld::LdContext;
use crate::query::QuerySpec;
use crate::render::RenderOptions;
use crate::state::AppState;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::Response;
use chrono::Utc;
use serde_json::{Map, Value};
use std::collections::HashMap;

/// What a Query Entities request asks of EntityMaps.
pub struct MapRequest {
    /// The NGSILD-EntityMap request header (Table 6.4.3.2-2).
    header: Option<String>,
    /// `entityMapLifetime`, for a map this request creates (Tables 6.4.3.2-1, 5.2.23-1).
    lifetime: Option<Lifetime>,
}

/// GET: reads the `entityMap` and `entityMapLifetime` URL parameters and the NGSILD-EntityMap
/// header. None when the request uses no map: no header and `entityMap` absent or false.
pub fn request(headers: &HeaderMap, params: &HashMap<String, String>) -> NgsiResult<Option<MapRequest>> {
    let flag = match param(params, "entityMap") {
        None | Some("false") => false,
        Some("true") => true,
        Some(other) => return Err(NgsiError::bad_data(format!("entityMap must be true or false, not {other}"))),
    };
    let lifetime = param(params, "entityMapLifetime").map(Lifetime::parse).transpose()?;
    if lifetime.is_some() && !flag {
        return Err(NgsiError::bad_data("entityMapLifetime applies only with entityMap=true (Table 6.4.3.2-1)"));
    }
    with_header(headers, flag, lifetime)
}

/// POST: reads the `entityMap` (Boolean) and `entityMapLifetime` (String) members of the Query
/// (Table 5.2.23-1) and the NGSILD-EntityMap header. None when the request uses no map.
pub fn request_from_query(headers: &HeaderMap, query: &Map<String, Value>) -> NgsiResult<Option<MapRequest>> {
    let flag = match query.get("entityMap") {
        None | Some(Value::Bool(false)) => false,
        Some(Value::Bool(true)) => true,
        Some(other) => {
            return Err(NgsiError::bad_data(format!("entityMap must be a Boolean (Table 5.2.23-1), not {other}")));
        }
    };
    let lifetime = match query.get("entityMapLifetime") {
        None => None,
        Some(Value::String(text)) => Some(Lifetime::parse(text)?),
        Some(_) => return Err(NgsiError::bad_data("entityMapLifetime must be a string (Table 5.2.23-1)")),
    };
    if lifetime.is_some() && !flag {
        return Err(NgsiError::bad_data("entityMapLifetime applies only with entityMap true (Table 5.2.23-1)"));
    }
    with_header(headers, flag, lifetime)
}

fn with_header(headers: &HeaderMap, flag: bool, lifetime: Option<Lifetime>) -> NgsiResult<Option<MapRequest>> {
    let mut values = headers.get_all(HEADER).iter();
    let header = match (values.next(), values.next()) {
        (None, _) => None,
        (Some(value), None) => Some(
            value
                .to_str()
                .map_err(|_| NgsiError::bad_data("NGSILD-EntityMap must be the URI of an EntityMap"))?
                .to_string(),
        ),
        (Some(_), Some(_)) => return Err(NgsiError::bad_data("NGSILD-EntityMap is given more than once")),
    };
    Ok((flag || header.is_some()).then_some(MapRequest { header, lifetime }))
}

/// Refuses what is not offered with a map (422): Entity ordering, since the map fixes the order
/// in which its Entities are paged (clause 5.5.9.3) and no text says how a requested order would
/// combine with it.
pub fn reject_unsupported(ordered: bool) -> NgsiResult<()> {
    if ordered {
        return Err(NgsiError::not_supported("Entity ordering together with an EntityMap, which fixes the order"));
    }
    Ok(())
}

/// One page over the map the request names or creates. `context` is the request's effective
/// @context and its @context as sent: the Link header's target, or the `@context` of an
/// application/ld+json body.
#[allow(clippy::too_many_arguments)]
pub async fn respond(
    state: &AppState,
    headers: &HeaderMap,
    uri: &Uri,
    accept: common::Accept,
    (ctx, raw): (&LdContext, Option<&Value>),
    spec: &QuerySpec,
    options: &RenderOptions,
    geometry: Option<&super::geojson::Geometry>,
    request: MapRequest,
    (limit, offset): (usize, usize),
    counted: bool,
) -> NgsiResult<Response> {
    let tenant = tenant(headers);
    let found = match &request.header {
        Some(value) => {
            id_from_location(value, &state.base_url)?.and_then(|id| state.entity_maps.get(&tenant, &id, Utc::now()))
        }
        None => None,
    };
    let (map, status) = match found {
        Some(map) => {
            // Checked before any candidate is, so a refused request leaves the map unchanged.
            crate::entity_map_origin::check_context(&map.id, &map.origin, raw)?;
            let origin = crate::entity_map_origin::origin(&state.ld, ctx, raw, spec, options).await?;
            crate::entity_map_origin::check(&map.id, &map.origin, &origin)?;
            (map, StatusCode::OK)
        }
        None => {
            let context = (ctx, raw);
            (
                entity_maps::create_held(state, &tenant, context, spec, options, request.lifetime).await?,
                StatusCode::CREATED,
            )
        }
    };
    let fresh = status == StatusCode::CREATED;
    let (entities, more, total_count) = common::within_budget(
        state,
        crate::service::map_page(state, &tenant, &map, spec, ctx, options, (limit, offset), (fresh, counted)),
    )
    .await?;
    // page_links offers `next` when offset + limit < total.
    let total = if more { offset + limit + 1 } else { offset + entities.len() };
    let mut extra = common::page_links(uri, limit, offset, total, accept);
    extra.push((HEADER, location(&map.id)));
    if let Some(total) = total_count {
        extra.push(("NGSILD-Results-Count", total.to_string()));
    }
    let entities = match geometry {
        Some(geometry) => geometry.features(entities, options.key_values),
        None => entities,
    };
    let mut response = common::respond(state, ctx, accept, Body::Many(entities), &extra);
    *response.status_mut() = status;
    Ok(response)
}
