//! /ngsi-ld/v1/entities endpoints (clauses 6.4 to 6.7).

use super::common::{self, Body, as_object, list_param, paging, param, payload, tenant};
use crate::error::{NgsiError, NgsiResult};
use crate::model::entity;
use crate::provision;
use crate::query::{GeoSpec, QuerySpec, SelectorSpec, geo};
use crate::render::{self, RenderOptions};
use crate::service;
use crate::state::AppState;
use axum::{
    body::Bytes,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde_json::Value;
use std::collections::HashMap;

type Params = Query<HashMap<String, String>>;

pub async fn create(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Params,
    body: Bytes,
) -> NgsiResult<Response> {
    common::reject_unknown_params(params.keys().map(String::as_str), &[], true)?;
    let (value, ctx) = payload(&state, &headers, &body)?;
    let object = as_object(&value, "entity")?;
    let expanded = service::expand_entity(&state, &object, &ctx).await?;
    let tenant = tenant(&headers);
    let id = expanded.get("@id").and_then(Value::as_str).unwrap_or_default().to_string();
    let location = format!("/ngsi-ld/v1/entities/{id}");
    let attrs: Vec<String> = entity::attribute_names(&expanded).cloned().collect();
    let types: Vec<String> = expanded
        .get("@type")
        .and_then(Value::as_array)
        .map(|t| t.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    let plan = match local_param(&params)? {
        true => None,
        false => provision::plan(&state, &headers, &tenant, &id, &types, &attrs, "createEntity", &ctx).await?,
    };
    let Some(plan) = plan else {
        service::create(&state, &tenant, expanded).await?;
        return Ok(common::created(&location));
    };
    let outcome = provision::create(&state, &headers, &tenant, &object, &ctx, expanded, plan).await?;
    let mut response = partial(&id, outcome, common::created(&location))?;
    if let Ok(value) = axum::http::HeaderValue::from_str(&location) {
        response.headers_mut().insert(axum::http::header::LOCATION, value);
    }
    Ok(response)
}

/// The answer to a distributed entity operation (clause 6.3.17): `ok` when every part succeeded,
/// the first error when none did, and 207 with a BatchOperationResult otherwise.
fn partial(id: &str, outcome: provision::Outcome, ok: Response) -> NgsiResult<Response> {
    if outcome.failed.is_empty() {
        return Ok(ok);
    }
    // Nothing done: one failure is the answer; several are listed (one ProblemDetails cannot hold
    // them).
    if outcome.done == 0 && outcome.failed.len() > 1 {
        let mut result = provision::batch_result(id, &outcome);
        result["success"] = serde_json::json!([]);
        return Ok(common::json_status(StatusCode::MULTI_STATUS, result));
    }
    if outcome.done == 0 {
        return Err(outcome
            .failed
            .into_iter()
            .next()
            .map(|(_, e)| e)
            .unwrap_or_else(|| NgsiError::internal("no outcome")));
    }
    Ok(common::json_status(StatusCode::MULTI_STATUS, provision::batch_result(id, &outcome)))
}

/// Builds a QuerySpec from GET /entities parameters.
/// The rendering asked for by `format` and `options` (Table 6.3.7-1).
pub fn view_options(params: &HashMap<String, String>) -> NgsiResult<RenderOptions> {
    let view = super::representation::entity_view(param(params, "options"), param(params, "format"))?;
    let lang = params.get("lang").map(|l| crate::lang::LangFilter::parse(l)).transpose()?;
    let datasets = params.get("datasetId").map(|d| datasets(d.split(',').map(str::trim))).transpose()?;
    Ok(RenderOptions { lang, datasets, ..RenderOptions::from_view(view) })
}

/// A datasetId selection: URIs, or "@none" for the default instance (clause 4.5.5).
pub fn datasets<'a>(items: impl Iterator<Item = &'a str>) -> NgsiResult<Vec<String>> {
    let list: Vec<String> = items.map(str::to_string).collect();
    if list.is_empty() || list.iter().any(String::is_empty) {
        return Err(NgsiError::bad_data("datasetId must list URIs or @none"));
    }
    for d in list.iter().filter(|d| *d != "@none") {
        entity::validate_uri(d)?;
    }
    Ok(list)
}

/// Adds the `pick` and `omit` projections (clause 4.21), given as lists of strings, to `options`.
pub async fn with_projection(
    state: &AppState,
    ctx: &crate::ld::LdContext,
    mut options: RenderOptions,
    attrs_given: bool,
    pick: Option<Vec<String>>,
    omit: Option<Vec<String>>,
    join: Option<crate::join::Join>,
) -> NgsiResult<RenderOptions> {
    use crate::projection;
    if let Some(items) = pick {
        options.pick = Some(projection::compile(&state.ld, ctx, &items, join.is_some(), false).await?);
    }
    if let Some(items) = omit {
        options.omit = Some(projection::compile(&state.ld, ctx, &items, join.is_some(), true).await?);
    }
    options.join = join;
    projection::check_combination(attrs_given, options.pick.as_ref(), options.omit.as_ref())?;
    Ok(options)
}

/// `join` and `joinLevel` (clause 4.5.23); joinLevel alone changes nothing.
pub fn join_param(params: &HashMap<String, String>) -> NgsiResult<Option<crate::join::Join>> {
    crate::join::Join::from_params(param(params, "join"), param(params, "joinLevel"))
}

/// A projection URL parameter: present (even empty, which is refused) or absent.
pub fn projection_param(params: &HashMap<String, String>, key: &str) -> Option<Vec<String>> {
    params.get(key).map(|v| vec![v.clone()])
}

/// Clause 5.7.2.4: a query needs an entity type selector, attrs, q, a geo-query or local scope;
/// ids or an idPattern alone are a too wide query (BadRequestData).
pub fn reject_too_wide(spec: &QuerySpec) -> NgsiResult<()> {
    if spec.is_too_wide() {
        return Err(NgsiError::bad_data("too wide query: give a type, attrs, q or a geo-query (clause 5.7.2.4)"));
    }
    Ok(())
}

/// `local` (Table 6.3.18-1): a Boolean.
pub fn local_param(params: &HashMap<String, String>) -> NgsiResult<bool> {
    match param(params, "local") {
        None | Some("false") => Ok(false),
        Some("true") => Ok(true),
        Some(other) => Err(NgsiError::bad_data(format!("local must be true or false, not {other}"))),
    }
}

pub fn spec_from_params(params: &HashMap<String, String>) -> NgsiResult<QuerySpec> {
    // type=* selects every Entity Type and implies local scope (clause 5.2.33, Table 6.4.3.3-1).
    let all_types = param(params, "type") == Some("*");
    let mut local = local_param(params)?;
    if all_types {
        if param(params, "local") == Some("false") {
            return Err(NgsiError::bad_data("type=* implies local scope; local cannot be false"));
        }
        local = true;
    }
    let selector = SelectorSpec {
        ids: list_param(params, "id"),
        id_pattern: param(params, "idPattern").map(str::to_string),
        types: param(params, "type").filter(|_| !all_types).map(str::to_string),
        // Flat parameters, not an EntitySelector: both apply (clause 5.7.2.4).
        id_precedence: false,
    };
    let has_selector = !selector.ids.is_empty() || selector.id_pattern.is_some() || selector.types.is_some();
    let geo = match param(params, "georel") {
        Some(georel) => Some(GeoSpec {
            georel: georel.to_string(),
            geometry: param(params, "geometry")
                .ok_or_else(|| NgsiError::bad_data("geometry is required with georel"))?
                .to_string(),
            coordinates: geo::parse_coordinates(
                param(params, "coordinates")
                    .ok_or_else(|| NgsiError::bad_data("coordinates is required with georel"))?,
            )?,
            geoproperty: param(params, "geoproperty").map(str::to_string),
        }),
        None => None,
    };
    Ok(QuerySpec {
        selectors: if has_selector { vec![selector] } else { Vec::new() },
        attrs: list_param(params, "attrs"),
        q: param(params, "q").map(str::to_string),
        geo,
        scope_q: param(params, "scopeQ").map(str::to_string),
        // Read as given: an empty list is BadRequestData, not an absent parameter.
        expand_values: match params.get("expandValues") {
            Some(text) => crate::query::coerce::parse_list(text, "expandValues")?,
            None => Vec::new(),
        },
        json_keys: crate::query::json_keys(param(params, "jsonKeys")),
        local,
    })
}

/// The Entity ordering URL parameters of Query Entities: `orderBy`, `orderFrom` (coordinates read
/// as for `coordinates`, clause 4.10) and `orderGeometry` (Table 6.4.3.2-1).
pub fn ordering_params(params: &HashMap<String, String>) -> NgsiResult<crate::query::order::Request> {
    let from = match param(params, "orderFrom") {
        Some(text) => Some(
            crate::query::geo::parse_coordinates(text)
                .map_err(|_| NgsiError::bad_data(format!("invalid orderFrom {text} (clauses 4.10, 4.23.3)")))?,
        ),
        None => None,
    };
    Ok(crate::query::order::Request {
        order_by: param(params, "orderBy").map(str::to_string),
        from,
        geometry: param(params, "orderGeometry").map(str::to_string),
    })
}

pub async fn query(
    State(state): State<AppState>,
    headers: HeaderMap,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
    Query(params): Params,
) -> NgsiResult<Response> {
    let accept = common::accept_geo(&headers)?;
    common::reject_unknown_params(params.keys().map(String::as_str), common::QUERY_ENTITIES_PARAMS, true)?;
    // An EntityMap is used or created here (super::entity_map_query); orderFrom is read with
    // orderBy below. Elsewhere both stay unsupported.
    let map_request = super::entity_map_query::request(&headers, &params)?;
    common::reject_unsupported(
        params.keys().map(String::as_str).filter(|k| *k != "orderFrom" && *k != "entityMap"),
        param(&params, "options"),
        param(&params, "format"),
    )?;
    let ctx = common::link_or_core(&state, &headers)?;
    let spec = spec_from_params(&params)?;
    reject_too_wide(&spec)?;
    let options = with_projection(
        &state,
        &ctx,
        view_options(&params)?,
        !spec.attrs.is_empty(),
        projection_param(&params, "pick"),
        projection_param(&params, "omit"),
        join_param(&params)?,
    )
    .await?;
    let order = crate::query::order::OrderBy::from_request(&state.ld, &ctx, &ordering_params(&params)?).await?;
    let geometry = super::geojson::selection(&state, &ctx, &params, accept, options.datasets.as_deref()).await?;
    let (limit, offset) = paging(&state, &params)?;
    let counted = param(&params, "count") == Some("true");
    if let Some(request) = map_request {
        super::entity_map_query::reject_unsupported(order.is_some())?;
        let page = (limit, offset);
        let raw = common::link_context(&headers)?.map(serde_json::Value::String);
        return super::entity_map_query::respond(
            &state,
            &headers,
            &uri,
            accept,
            (&ctx, raw.as_ref()),
            &spec,
            &options,
            geometry.as_ref(),
            request,
            page,
            counted,
        )
        .await;
    }
    let outcome = common::within_budget(
        &state,
        service::query(
            &state,
            &headers,
            &tenant(&headers),
            &spec,
            &ctx,
            &options,
            limit,
            offset,
            counted,
            order.as_ref(),
        ),
    )
    .await?;
    let mut extra = common::page_links(&uri, limit, offset, outcome.total, accept);
    if counted {
        extra.push(("NGSILD-Results-Count", outcome.total.to_string()));
    }
    extra.extend(common::warning_header(&outcome.warnings));
    let entities = match &geometry {
        Some(geometry) => geometry.features(outcome.entities, options.key_values),
        None => outcome.entities,
    };
    Ok(common::respond(&state, &ctx, accept, Body::Many(entities), &extra))
}

pub async fn retrieve(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(params): Params,
) -> NgsiResult<Response> {
    let accept = common::accept_geo(&headers)?;
    common::reject_entity_map_header(&headers)?;
    common::reject_unsupported(params.keys().map(String::as_str), param(&params, "options"), param(&params, "format"))?;
    let ctx = common::link_or_core(&state, &headers)?;
    entity::validate_uri(&id)?;
    // Parameters are validated before the entity is looked up (clause 6.3.20).
    let mut options = with_projection(
        &state,
        &ctx,
        view_options(&params)?,
        !list_param(&params, "attrs").is_empty(),
        projection_param(&params, "pick"),
        projection_param(&params, "omit"),
        join_param(&params)?,
    )
    .await?;
    let geometry = super::geojson::selection(&state, &ctx, &params, accept, options.datasets.as_deref()).await?;
    let tenant = tenant(&headers);
    let attrs = list_param(&params, "attrs");
    let held = state.store.get(&tenant, &id)?;
    // Registered Context Sources holding parts of the entity are asked too (clause 5.7.1.4),
    // unless the request is local (clause 5.5.13).
    let crate::forward::Remote { parts: remote, warnings } = match local_param(&params)? {
        true => Default::default(),
        false => crate::forward::retrieve(&state, &headers, &tenant, &id, &attrs, &ctx).await?,
    };
    let stored = match remote.is_empty() {
        true => held,
        false => crate::forward::assemble(held.map(|h| (*h).clone()), remote).map(std::sync::Arc::new),
    }
    .ok_or_else(|| NgsiError::entity_not_found(&id))?;
    if !attrs.is_empty() {
        let mut iris = Vec::new();
        for a in &attrs {
            iris.push(state.ld.expand_term(a, &ctx).await?);
        }
        // An entity that has none of the listed attributes is ResourceNotFound (5.7.1.4).
        if !iris.iter().any(|iri| stored.contains_key(iri)) {
            return Err(NgsiError::not_found(format!("{id} has none of the requested attributes")));
        }
        options.attrs = Some(iris);
    }
    let body = render::entity(&state.ld, &stored, &ctx, &options).await?;
    // A projection that leaves nothing of the entity finds nothing (as attrs does, 5.7.1.4).
    if body.is_empty() {
        return Err(NgsiError::not_found(format!("{id} has none of the requested members")));
    }
    let body = match &options.join {
        None => Body::One(body),
        Some(join) => {
            let source = crate::join::Source { ld: &state.ld, store: state.store.as_ref(), tenant: &tenant, ctx: &ctx };
            let mut joined = crate::join::apply(&source, join, &[stored], vec![body], &options).await?;
            // A flat join answers with the Entity and the entities it links to, as an array (4.5.23.3).
            match join.kind {
                crate::join::Kind::Flat => Body::Many(joined),
                crate::join::Kind::Inline => Body::One(joined.remove(0)),
            }
        }
    };
    let body = match (geometry, body) {
        (None, body) => body,
        (Some(g), Body::One(entity)) => Body::One(g.feature(entity, options.key_values)),
        (Some(g), Body::Many(entities)) => Body::Many(g.features(entities, options.key_values)),
    };
    Ok(common::respond(&state, &ctx, accept, body, &common::warning_header(&warnings)))
}

/// DELETE /entities (Purge Entities, clauses 5.6.21, 6.4.3.3).
pub async fn purge(State(state): State<AppState>, headers: HeaderMap, Query(params): Params) -> NgsiResult<Response> {
    common::reject_entity_map_header(&headers)?;
    common::reject_unknown_params(params.keys().map(String::as_str), common::PURGE_PARAMS, true)?;
    common::reject_unsupported(params.keys().map(String::as_str), None, None)?;
    let ctx = common::link_or_core(&state, &headers)?;
    let (keep, drop) = (list_param(&params, "keep"), list_param(&params, "drop"));
    if !keep.is_empty() && !drop.is_empty() {
        return Err(NgsiError::bad_data("keep and drop cannot be used together (clause 5.6.21)"));
    }
    let spec = spec_from_params(&params)?;
    // keep and drop are lists of Attribute names, which narrow a purge enough (5.6.21.4 b).
    if spec.is_too_wide() && keep.is_empty() && drop.is_empty() {
        return Err(NgsiError::bad_data(
            "too wide purge: give a type, attrs to keep or drop, q, a geo-query or local=true (clause 5.6.21.4)",
        ));
    }
    let mut expand = Vec::new();
    for name in keep.iter().chain(&drop) {
        entity::validate_name(name)?;
        expand.push(state.ld.expand_term(name, &ctx).await?);
    }
    let what = match (keep.is_empty(), drop.is_empty()) {
        (false, _) => service::Purge::Keep(expand),
        (_, false) => service::Purge::Drop(expand),
        _ => service::Purge::Entities,
    };
    let tenant = tenant(&headers);
    let purged = common::within_budget(&state, service::purge(&state, &tenant, &spec, &ctx, what)).await?;
    if spec.local {
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    let query: Vec<(String, String)> = params.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let outcome = provision::purge(&state, &headers, &tenant, &spec, &ctx, &query).await?;
    if outcome.failed.is_empty() {
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    let errors: Vec<Value> = outcome
        .failed
        .iter()
        .map(|(registration, e)| serde_json::json!({"registrationId": registration, "error": e.to_json()}))
        .collect();
    // Nothing purged anywhere: the one failure is the answer (clause 5.6.21.4).
    if purged == 0 && outcome.done == 0 && errors.len() == 1 {
        return Err(outcome
            .failed
            .into_iter()
            .next()
            .map(|(_, e)| e)
            .unwrap_or_else(|| NgsiError::internal("no outcome")));
    }
    Ok(common::json_status(StatusCode::MULTI_STATUS, serde_json::json!({"success": [], "errors": errors})))
}

pub async fn delete(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(params): Params,
) -> NgsiResult<Response> {
    entity::validate_uri(&id)?;
    let tenant = tenant(&headers);
    let plan = match local_param(&params)? {
        true => None,
        false => {
            let ctx = common::link_or_core(&state, &headers)?;
            let types = provision::local_types(&state, &tenant, &id)?;
            provision::plan(&state, &headers, &tenant, &id, &types, &[], "deleteEntity", &ctx).await?.map(|p| (p, ctx))
        }
    };
    let Some((plan, ctx)) = plan else {
        service::delete(&state, &tenant, &id).await?;
        return Ok(StatusCode::NO_CONTENT.into_response());
    };
    let outcome = provision::delete(&state, &headers, &tenant, &id, &ctx, plan).await?;
    partial(&id, outcome, StatusCode::NO_CONTENT.into_response())
}

async fn update_response(
    state: &AppState,
    result: crate::ops::UpdateResult,
    ctx: &crate::ld::LdContext,
) -> NgsiResult<Response> {
    if result.is_complete() {
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    let body = service::update_result_json(&result);
    // The names are full IRIs. The application/json body still names the request's @context in
    // a Link header (clause 6.3.6; only bodiless and error responses go without).
    let mut response = common::json_status(StatusCode::MULTI_STATUS, body);
    if let Ok(link) = axum::http::HeaderValue::from_str(&common::link_header(state, ctx)) {
        response.headers_mut().insert(axum::http::header::LINK, link);
    }
    Ok(response)
}

pub async fn append(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(params): Params,
    body: Bytes,
) -> NgsiResult<Response> {
    entity::validate_uri(&id)?;
    let (value, ctx) = payload(&state, &headers, &body)?;
    let object = as_object(&value, "fragment")?;
    let fragment = service::expand_fragment(&state, &object, &ctx).await?;
    entity::validate_attributes(&fragment)?;
    let tenant = tenant(&headers);
    let plan = match local_param(&params)? {
        true => None,
        false => {
            let attrs: Vec<String> = entity::attribute_names(&fragment).cloned().collect();
            let types = provision::local_types(&state, &tenant, &id)?;
            provision::plan(&state, &headers, &tenant, &id, &types, &attrs, "appendAttrs", &ctx).await?
        }
    };
    let options = param(&params, "options");
    let result = match plan {
        None => {
            let no_overwrite = options.is_some_and(|o| o.split(',').any(|x| x == "noOverwrite"));
            service::append(&state, &tenant, &id, fragment, no_overwrite).await?
        }
        Some(plan) => {
            let keys = provision::keys_of(&state, &object, &ctx).await?;
            let query: Vec<(String, String)> =
                options.map(|o| vec![("options".into(), o.to_string())]).unwrap_or_default();
            let parts = provision::forward_parts(
                &state,
                &headers,
                &id,
                &object,
                &keys,
                &ctx,
                &plan,
                reqwest::Method::POST,
                "/attrs",
                &query,
                "appendAttrs",
            )
            .await;
            let no_overwrite = options.is_some_and(|o| o.split(',').any(|x| x == "noOverwrite"));
            let local = match provision::local_part(fragment, &plan) {
                Some(local) => Some(service::append(&state, &tenant, &id, local, no_overwrite).await),
                None => None,
            };
            provision::join_local(parts, local)?
        }
    };
    update_response(&state, result, &ctx).await
}

pub async fn update(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(params): Params,
    body: Bytes,
) -> NgsiResult<Response> {
    entity::validate_uri(&id)?;
    let (value, ctx) = payload(&state, &headers, &body)?;
    let object = as_object(&value, "fragment")?;
    let fragment = service::expand_fragment(&state, &object, &ctx).await?;
    entity::validate_attributes(&fragment)?;
    let tenant = tenant(&headers);
    let result = match fragment_plan(&state, &headers, &params, &tenant, &id, &fragment, "updateEntity", &ctx).await? {
        None => service::update(&state, &tenant, &id, fragment).await?,
        Some(plan) => {
            let keys = provision::keys_of(&state, &object, &ctx).await?;
            let parts = provision::forward_parts(
                &state,
                &headers,
                &id,
                &object,
                &keys,
                &ctx,
                &plan,
                reqwest::Method::PATCH,
                "/attrs",
                &[],
                "updateEntity",
            )
            .await;
            let local = match provision::local_part(fragment, &plan) {
                Some(local) => Some(service::update(&state, &tenant, &id, local).await),
                None => None,
            };
            provision::join_local(parts, local)?
        }
    };
    update_response(&state, result, &ctx).await
}

/// The distribution of a fragment write (clause 4.3.6), unless the request is local.
#[allow(clippy::too_many_arguments)]
async fn fragment_plan(
    state: &AppState,
    headers: &HeaderMap,
    params: &HashMap<String, String>,
    tenant: &str,
    id: &str,
    fragment: &entity::Expanded,
    op: &str,
    ctx: &crate::ld::LdContext,
) -> NgsiResult<Option<provision::Plan>> {
    if local_param(params)? {
        return Ok(None);
    }
    let attrs: Vec<String> = entity::attribute_names(fragment).cloned().collect();
    let types = provision::local_types(state, tenant, id)?;
    provision::plan(state, headers, tenant, id, &types, &attrs, op, ctx).await
}

fn check_body_id(object: &serde_json::Map<String, Value>, id: &str) -> NgsiResult<()> {
    match object.get("id").and_then(Value::as_str) {
        Some(body_id) if body_id != id => Err(NgsiError::bad_data("id in the payload does not match the URL")),
        _ => Ok(()),
    }
}

pub async fn merge(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(params): Params,
    body: Bytes,
) -> NgsiResult<Response> {
    entity::validate_uri(&id)?;
    let (value, ctx) = payload(&state, &headers, &body)?;
    let object = as_object(&value, "entity fragment")?;
    check_body_id(&object, &id)?;
    let fragment = service::expand_fragment(&state, &object, &ctx).await?;
    entity::validate_attributes(&fragment)?;
    let tenant = tenant(&headers);
    let Some(plan) = fragment_plan(&state, &headers, &params, &tenant, &id, &fragment, "mergeEntity", &ctx).await?
    else {
        service::merge(&state, &tenant, &id, fragment).await?;
        return Ok(StatusCode::NO_CONTENT.into_response());
    };
    let keys = provision::keys_of(&state, &object, &ctx).await?;
    let parts = provision::forward_parts(
        &state,
        &headers,
        &id,
        &object,
        &keys,
        &ctx,
        &plan,
        reqwest::Method::PATCH,
        "",
        &[],
        "mergeEntity",
    )
    .await;
    let local = match provision::local_part(fragment, &plan) {
        Some(local) => Some(
            service::merge(&state, &tenant, &id, local)
                .await
                .map(|()| crate::ops::UpdateResult { updated: Vec::new(), not_updated: Vec::new() }),
        ),
        None => None,
    };
    update_response(&state, provision::join_local(parts, local)?, &ctx).await
}

/// PATCH /entities/ is Merge Entity with an empty Entity ID in the path: BadRequestData
/// (clause 5.6.17.4) rather than a bare 405.
pub async fn merge_without_id() -> NgsiResult<Response> {
    Err(NgsiError::bad_data("Merge Entity needs the Entity ID in the path (clause 5.6.17.4)"))
}

/// PUT /entities/ is Replace Entity with an empty Entity ID in the path: BadRequestData
/// (clause 5.6.18.4, the same rule as Merge Entity) rather than a bare 405.
pub async fn replace_without_id() -> NgsiResult<Response> {
    Err(NgsiError::bad_data("Replace Entity needs the Entity ID in the path (clause 5.6.18.4)"))
}

pub async fn replace(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(params): Params,
    body: Bytes,
) -> NgsiResult<Response> {
    entity::validate_uri(&id)?;
    let (value, ctx) = payload(&state, &headers, &body)?;
    let mut object = as_object(&value, "entity")?;
    check_body_id(&object, &id)?;
    object.insert("id".into(), Value::String(id.clone()));
    let expanded = service::expand_entity(&state, &object, &ctx).await?;
    let tenant = tenant(&headers);
    let Some(plan) = fragment_plan(&state, &headers, &params, &tenant, &id, &expanded, "replaceEntity", &ctx).await?
    else {
        service::replace(&state, &tenant, &id, expanded).await?;
        return Ok(StatusCode::NO_CONTENT.into_response());
    };
    let keys = provision::keys_of(&state, &object, &ctx).await?;
    let parts = provision::forward_parts(
        &state,
        &headers,
        &id,
        &object,
        &keys,
        &ctx,
        &plan,
        reqwest::Method::PUT,
        "",
        &[],
        "replaceEntity",
    )
    .await;
    // The local remainder replaces the local entity, even when every attribute went elsewhere.
    let local = match plan.whole {
        true => None,
        false => {
            let local: entity::Expanded =
                expanded.into_iter().filter(|(k, _)| plan.local.contains(k) || entity::is_entity_member(k)).collect();
            Some(service::replace(&state, &tenant, &id, local).await.map(|()| empty_result()))
        }
    };
    update_response(&state, provision::join_local(parts, local)?, &ctx).await
}

fn empty_result() -> crate::ops::UpdateResult {
    crate::ops::UpdateResult { updated: Vec::new(), not_updated: Vec::new() }
}

/// Update Attribute and Replace Attribute over the registrations that claim the attribute
/// (clauses 5.6.4.4, 5.6.19.4): the payload goes unchanged; `None` when the request stays local.
#[allow(clippy::too_many_arguments)]
async fn forward_attribute(
    state: &AppState,
    headers: &HeaderMap,
    params: &HashMap<String, String>,
    tenant: &str,
    id: &str,
    attr: &str,
    iri: &str,
    body: &Bytes,
    method: reqwest::Method,
    op: &str,
) -> NgsiResult<Option<(provision::Parts, bool, crate::ld::LdContext)>> {
    if local_param(params)? {
        return Ok(None);
    }
    let (value, ctx) = payload(state, headers, body)?;
    let types = provision::local_types(state, tenant, id)?;
    let attrs = [iri.to_string()];
    let Some(plan) = provision::plan(state, headers, tenant, id, &types, &attrs, op, &ctx).await? else {
        return Ok(None);
    };
    let object = as_object(&value, "attribute")?;
    let path = format!("/attrs/{attr}");
    let parts =
        provision::forward_parts(state, headers, id, &object, &HashMap::new(), &ctx, &plan, method, &path, &[], op)
            .await;
    let local = !plan.whole && plan.local.iter().any(|a| a == iri);
    Ok(Some((parts, local, ctx)))
}

/// Expands `{attr: body}` and returns the attribute IRI with its instances. A concise payload is
/// normalized whole for Replace Attribute (`whole`), which replaces the attribute, and only in its
/// sub-attributes for Partial Attribute Update, where the stored attribute supplies the rest.
async fn attribute_payload(
    state: &AppState,
    headers: &HeaderMap,
    attr: &str,
    body: &Bytes,
    whole: bool,
) -> NgsiResult<(String, Vec<Value>)> {
    let (value, ctx) = payload(state, headers, body)?;
    let mut inner = value.clone();
    if let Some(map) = inner.as_object_mut() {
        map.remove("@context");
    }
    // Clause 5.6.19.3 calls the payload an Attribute Fragment while Figure 6.7.3.3-1 shows an Entity
    // Fragment; accept both the bare attribute and `{"<attr>": {...}}` (the form Scorpio requires).
    if let Some(keyed) = inner.as_object().filter(|m| m.len() == 1).and_then(|m| m.get(attr)).cloned()
        && (keyed.is_object() || keyed.is_array())
    {
        inner = keyed;
    }
    let mut wrapper = serde_json::Map::new();
    let inner = if whole { crate::concise::attribute(&inner) } else { crate::concise::fragment(&inner) };
    wrapper.insert(attr.to_string(), inner);
    let expanded = state.ld.expand_object(&wrapper, &ctx).await?;
    crate::model::entity::validate_name(attr)?;
    let iri = state.ld.expand_term(attr, &ctx).await?;
    // Entity members such as scope (clause 4.18) and the system timestamps are not attributes.
    if crate::model::entity::is_entity_member(&iri) {
        return Err(NgsiError::bad_data(format!("{attr} is an Entity member, not an attribute")));
    }
    let instances = expanded.get(&iri).and_then(Value::as_array).cloned().unwrap_or_default();
    if instances.is_empty() {
        return Err(NgsiError::bad_data(format!("no valid content for attribute {attr}")));
    }
    // A partial update is merged into the stored instance without whole-attribute validation, so
    // an objectList it carries is checked here (clause 4.5.22.2).
    for instance in &instances {
        crate::model::entity::check_object_list(attr, instance)?;
    }
    Ok((iri, instances))
}

pub async fn patch_attribute(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, attr)): Path<(String, String)>,
    Query(params): Params,
    body: Bytes,
) -> NgsiResult<Response> {
    entity::validate_uri(&id)?;
    let (iri, instances) = attribute_payload(&state, &headers, &attr, &body, false).await?;
    let tenant = tenant(&headers);
    let forwarded = forward_attribute(
        &state,
        &headers,
        &params,
        &tenant,
        &id,
        &attr,
        &iri,
        &body,
        reqwest::Method::PATCH,
        "updateAttrs",
    )
    .await?;
    let Some((parts, local, ctx)) = forwarded else {
        service::partial_attribute(&state, &tenant, &id, &iri, instances).await?;
        return Ok(StatusCode::NO_CONTENT.into_response());
    };
    let local = match local {
        true => Some(service::partial_attribute(&state, &tenant, &id, &iri, instances).await.map(|_| empty_result())),
        false => None,
    };
    update_response(&state, provision::join_local(parts, local)?, &ctx).await
}

pub async fn put_attribute(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, attr)): Path<(String, String)>,
    Query(params): Params,
    body: Bytes,
) -> NgsiResult<Response> {
    entity::validate_uri(&id)?;
    let (iri, instances) = attribute_payload(&state, &headers, &attr, &body, true).await?;
    entity::validate_attribute(&attr, &Value::Array(instances.clone()))?;
    let tenant = tenant(&headers);
    let forwarded = forward_attribute(
        &state,
        &headers,
        &params,
        &tenant,
        &id,
        &attr,
        &iri,
        &body,
        reqwest::Method::PUT,
        "replaceAttrs",
    )
    .await?;
    let Some((parts, local, ctx)) = forwarded else {
        service::replace_attribute(&state, &tenant, &id, &iri, instances).await?;
        return Ok(StatusCode::NO_CONTENT.into_response());
    };
    let local = match local {
        true => Some(service::replace_attribute(&state, &tenant, &id, &iri, instances).await.map(|_| empty_result())),
        false => None,
    };
    update_response(&state, provision::join_local(parts, local)?, &ctx).await
}

pub async fn delete_attribute(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, attr)): Path<(String, String)>,
    Query(params): Params,
) -> NgsiResult<Response> {
    entity::validate_uri(&id)?;
    let ctx = common::link_or_core(&state, &headers)?;
    crate::model::entity::validate_name(&attr)?;
    let iri = state.ld.expand_term(&attr, &ctx).await?;
    let delete_all = param(&params, "deleteAll") == Some("true");
    let tenant = tenant(&headers);
    let plan = match local_param(&params)? {
        true => None,
        false => {
            let types = provision::local_types(&state, &tenant, &id)?;
            let attrs = [iri.clone()];
            provision::plan(&state, &headers, &tenant, &id, &types, &attrs, "deleteAttrs", &ctx).await?
        }
    };
    let Some(plan) = plan else {
        service::delete_attribute(&state, &tenant, &id, &iri, param(&params, "datasetId"), delete_all).await?;
        return Ok(StatusCode::NO_CONTENT.into_response());
    };
    let query: Vec<(String, String)> = ["datasetId", "deleteAll"]
        .iter()
        .filter_map(|k| param(&params, k).map(|v| (k.to_string(), v.to_string())))
        .collect();
    let outcome = provision::delete_attribute(&state, &headers, &tenant, &id, &attr, &iri, &query, &ctx, plan).await?;
    partial(&id, outcome, StatusCode::NO_CONTENT.into_response())
}
