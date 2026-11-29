//! /ngsi-ld/v1/temporal/entities endpoints (clauses 6.18 to 6.22): provision, retrieval and query
//! of the temporal evolution of entities. Needs a store that keeps temporal evolution (the SQLite
//! store); with the memory store these endpoints answer 422 OperationNotSupported.

use super::common::{self, Body, accept, as_object, list_param, paging, param, payload, tenant};
use super::representation::{self, TemporalFormat, TemporalView};
use crate::aggregate::{self, Aggregation, Method, Period};
use crate::error::{NgsiError, NgsiResult};
use crate::ld::LdContext;
use crate::model::entity::{self, now_timestamp};
use crate::query;
use crate::render::{self, RenderOptions};
use crate::service;
use crate::state::AppState;
use crate::store::TemporalStore;
use crate::temporal::{self, EntityOrder, InstanceSelection, TemporalEntity, TimeQuery, TimeRel, format_datetime};
use axum::{
    body::Bytes,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Map, Value};
use std::collections::HashMap;

type Params = Query<HashMap<String, String>>;

/// Parameters of temporal retrieval that Antares Core does not implement yet (422 rather than
/// ignoring them). Projection, ordering and the like are shared with entity retrieval.
const UNSUPPORTED_TEMPORAL: [(&str, &str); 3] = [
    ("splitEntities", "splitEntities (distributed operations)"),
    ("join", "join on the temporal API (linked entity retrieval, clause 4.5.23)"),
    ("joinLevel", "joinLevel on the temporal API (linked entity retrieval, clause 4.5.23)"),
];

fn history(state: &AppState) -> NgsiResult<&dyn TemporalStore> {
    state.store.temporal().ok_or_else(|| {
        NgsiError::not_supported("the temporal API with the memory store (it needs ANTARES_STORE=sqlite)")
    })
}

fn reject_unsupported(params: &HashMap<String, String>) -> NgsiResult<()> {
    for name in params.keys() {
        if let Some((_, what)) = UNSUPPORTED_TEMPORAL.iter().find(|(p, _)| p == name) {
            return Err(NgsiError::not_supported(what));
        }
    }
    // datasetId selects attribute instances; temporal retrieval reads it itself.
    common::reject_unsupported(params.keys().map(String::as_str).filter(|k| *k != "datasetId"), None, None)
}

/// What a temporal retrieval or query asks for, whether it came as GET parameters or as a POST
/// Query body (clause 6.24 mirrors 6.18.3.2).
#[derive(Debug)]
pub(super) struct Request {
    /// Attribute names as the client wrote them (terms or IRIs).
    pub(super) attrs: Vec<String>,
    pub(super) time: Option<TimeQuery>,
    pub(super) last_n: Option<usize>,
    pub(super) datasets: Vec<String>,
    pub(super) view: TemporalView,
    /// `pick` and `omit` (clause 4.21), as the client wrote them.
    pub(super) pick: Option<Vec<String>>,
    pub(super) omit: Option<Vec<String>>,
    pub(super) order: EntityOrder,
    /// The Language Filter (clause 4.15), applied to each instance of a LanguageProperty.
    pub(super) lang: Option<crate::lang::LangFilter>,
    /// The aggregation of the aggregated temporal representation (clause 4.5.19).
    pub(super) aggregation: Option<Aggregation>,
}

impl Request {
    fn from_params(params: &HashMap<String, String>) -> NgsiResult<Self> {
        Self {
            attrs: list_param(params, "attrs"),
            time: time_query(params)?,
            last_n: param(params, "lastN").map(parse_last_n).transpose()?,
            datasets: list_param(params, "datasetId"),
            view: view(params)?,
            pick: params.get("pick").map(|p| vec![p.clone()]),
            omit: params.get("omit").map(|o| vec![o.clone()]),
            order: order_param(params)?,
            lang: params.get("lang").map(|l| crate::lang::LangFilter::parse(l)).transpose()?,
            aggregation: None,
        }
        .aggregated(list_param(params, "aggrMethods"), param(params, "aggrPeriodDuration"))
    }

    /// Reads `aggrMethods` and `aggrPeriodDuration`, which apply only to the aggregated
    /// representation (Table 6.18.3.2-1); aggrMethods is then mandatory.
    pub(super) fn aggregated(mut self, methods: Vec<String>, period: Option<&str>) -> NgsiResult<Self> {
        if self.view.format == TemporalFormat::AggregatedValues {
            let period = period.map(Period::parse).transpose()?.unwrap_or_default();
            self.aggregation = Some(Aggregation { methods: Method::parse_list(&methods)?, period });
        }
        Ok(self)
    }

    /// The `pick` and `omit` projections, compiled with the request's context; `attrs` cannot be
    /// combined with them (projection::check_combination).
    async fn projection(&self, state: &AppState, ctx: &LdContext) -> NgsiResult<RenderOptions> {
        let (pick, omit) = (self.pick.clone(), self.omit.clone());
        let base = RenderOptions { lang: self.lang.clone(), ..RenderOptions::default() };
        super::entities::with_projection(state, ctx, base, !self.attrs.is_empty(), pick, omit, None).await
    }
}

/// `format` and `options` (Table 6.3.12-1).
fn view(params: &HashMap<String, String>) -> NgsiResult<TemporalView> {
    representation::temporal_view(param(params, "options"), param(params, "format"))
}

/// `orderBy` (Table 6.18.3.2-1); `collation` and ordering by distance do not apply to it.
pub(super) fn order_param(params: &HashMap<String, String>) -> NgsiResult<EntityOrder> {
    if let Some(p) = ["orderFrom", "orderGeometry", "collation"].into_iter().find(|p| params.contains_key(*p)) {
        return Err(NgsiError::not_supported(&format!("{p} on the temporal API (entity ordering, clause 4.23)")));
    }
    param(params, "orderBy").map_or(Ok(EntityOrder::Created), EntityOrder::parse)
}

pub(super) fn parse_last_n(text: &str) -> NgsiResult<usize> {
    match text.parse::<usize>() {
        Ok(n) if n > 0 => Ok(n),
        _ => Err(NgsiError::bad_data(format!("lastN must be a positive integer, got {text:?}"))),
    }
}

async fn selection(state: &AppState, request: &Request, ctx: &LdContext) -> NgsiResult<InstanceSelection> {
    let attrs = if request.attrs.is_empty() {
        None
    } else {
        let mut iris = Vec::with_capacity(request.attrs.len());
        for a in &request.attrs {
            iris.push(state.ld.expand_term(a, ctx).await?);
        }
        Some(iris)
    };
    for d in &request.datasets {
        if d != "@none" {
            entity::validate_uri(d)?;
        }
    }
    Ok(InstanceSelection {
        attrs,
        time: request.time,
        last_n: request.last_n,
        max_instances: state.limits.temporal_max_instances,
        datasets: (!request.datasets.is_empty()).then(|| request.datasets.clone()),
        order: request.order,
    })
}

fn time_query(params: &HashMap<String, String>) -> NgsiResult<Option<TimeQuery>> {
    TimeQuery::from_params(
        param(params, "timerel"),
        param(params, "timeAt"),
        param(params, "endTimeAt"),
        param(params, "timeproperty"),
    )
}

/// Compacts temporal entities with the caller's context and applies the requested view.
/// `shown` carries the `pick` and `omit` projections (clause 4.21). An entity that projection
/// leaves without any member is dropped.
async fn render_all(
    state: &AppState,
    entities: &[TemporalEntity],
    ctx: &LdContext,
    request: &Request,
    selection: &InstanceSelection,
    shown: &RenderOptions,
) -> NgsiResult<Vec<Map<String, Value>>> {
    let view = &request.view;
    let temporal_values = view.format != TemporalFormat::Normalized;
    let property = selection.property();
    // The simplified form pairs each value with its time, so system times are needed for it.
    let sys = view.sys_attrs || (temporal_values && property.is_system());
    let options = RenderOptions { sys_attrs: sys, ..shown.clone() };
    let stored: Vec<std::sync::Arc<entity::Expanded>> =
        entities.iter().map(|e| std::sync::Arc::new(e.entity.clone())).collect();
    let compacted = render::entities(&state.ld, &stored, ctx, &options).await?;
    Ok(compacted
        .into_iter()
        .map(|c| {
            if !temporal_values {
                return temporal::instance_arrays(c);
            }
            let mut out = match &request.aggregation {
                Some(aggregation) => {
                    // The Scope is not aggregated; it keeps its simplified form (clause 4.5.6).
                    let mut out = aggregate::entity(&c, aggregation, property.term(), selection.time.as_ref());
                    let scope: Map<String, Value> =
                        c.get("scope").map(|s| ("scope".to_string(), s.clone())).into_iter().collect();
                    out.extend(temporal::simplified(&scope, property.term()));
                    out
                }
                None => temporal::simplified(&c, property.term()),
            };
            if !view.sys_attrs {
                for key in ["createdAt", "modifiedAt", "deletedAt"] {
                    out.remove(key);
                }
            }
            out
        })
        .filter(|rendered| !rendered.is_empty())
        .collect())
}

/// `Content-Range` for a partial temporal response (clause 6.3.10), when instances were cut.
fn content_range(entities: &[TemporalEntity], selection: &InstanceSelection) -> Option<String> {
    if !entities.iter().any(|e| e.truncated) {
        return None;
    }
    let (lo, hi) = entities
        .iter()
        .filter_map(|e| e.span)
        .fold(None, |acc: Option<(i64, i64)>, (a, b)| Some(acc.map_or((a, b), |(x, y)| (x.min(a), y.max(b)))))?;
    let (start, end, size) = match (selection.last_n, selection.time) {
        (Some(n), time) => {
            let start = match time {
                Some(TimeQuery { rel: TimeRel::Before, at, .. }) => at,
                Some(TimeQuery { rel: TimeRel::Between, end: Some(end), .. }) => end,
                _ => hi,
            };
            (start, lo, n.to_string())
        }
        (None, time) => {
            let start = match time {
                Some(TimeQuery { rel: TimeRel::After | TimeRel::Between, at, .. }) => at,
                _ => lo,
            };
            (start, hi, "*".to_string())
        }
    };
    Some(format!("DateTime {}-{}/{size}", format_datetime(start), format_datetime(end)))
}

fn partial(mut response: Response, range: Option<String>) -> Response {
    if let Some(range) = range
        && let Ok(value) = HeaderValue::from_str(&range)
    {
        *response.status_mut() = StatusCode::PARTIAL_CONTENT;
        response.headers_mut().insert(header::CONTENT_RANGE, value);
    }
    response
}

/// POST /temporal/entities: create or add to the temporal evolution of an entity (5.6.11).
pub async fn upsert(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
    body: Bytes,
) -> NgsiResult<Response> {
    common::reject_unknown_params(params.keys().map(String::as_str), &[], true)?;
    let history = history(&state)?;
    let (value, ctx) = payload(&state, &headers, &body)?;
    let mut expanded = service::expand_entity(&state, &as_object(&value, "temporal entity")?, &ctx).await?;
    let now = now_timestamp();
    crate::scope_history::temporal_payload(&mut expanded, &now)?;
    let id = entity::id(&expanded).unwrap_or_default().to_string();
    let created = {
        let _gate = state.write_gate.lock().await;
        history.add_instances(&tenant(&headers), &id, &entity::types(&expanded), &expanded, &now, false)?
    };
    Ok(if created {
        common::created(&format!("/ngsi-ld/v1/temporal/entities/{id}"))
    } else {
        StatusCode::NO_CONTENT.into_response()
    })
}

/// GET /temporal/entities/{id} (5.7.3).
pub async fn retrieve(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(params): Params,
) -> NgsiResult<Response> {
    let history = history(&state)?;
    let accept = accept(&headers)?;
    common::reject_entity_map_header(&headers)?;
    reject_unsupported(&params)?;
    let request = Request::from_params(&params)?;
    entity::validate_uri(&id)?;
    let ctx = common::link_or_core(&state, &headers)?;
    let shown = request.projection(&state, &ctx).await?;
    let selection = selection(&state, &request, &ctx).await?;
    let found =
        history.evolution(&tenant(&headers), &id, &selection)?.ok_or_else(|| NgsiError::entity_not_found(&id))?;
    // With a temporal query or an attribute list, an entity none of whose concerned attributes
    // has a matching instance is removed from the result (clause 5.7.3.4), so there is nothing
    // to return.
    let filtered = selection.time.is_some() || selection.attrs.is_some();
    let recorded = |k: &String| k == crate::model::vocab::SCOPE || !entity::is_entity_member(k);
    if filtered && !found.entity.keys().any(recorded) {
        return Err(NgsiError::not_found(format!("{id} has no attribute instances matching the query")));
    }
    let range = content_range(std::slice::from_ref(&found), &selection);
    let mut rendered = render_all(&state, std::slice::from_ref(&found), &ctx, &request, &selection, &shown).await?;
    // A pick that matches no member, or an omit of every member, leaves nothing (clause 5.7.3.4).
    let body =
        rendered.pop().ok_or_else(|| NgsiError::not_found(format!("{id} has no member left by pick or omit")))?;
    Ok(partial(common::respond(&state, &ctx, accept, Body::One(body), &[]), range))
}

/// GET /temporal/entities (5.7.4).
pub async fn query(
    State(state): State<AppState>,
    headers: HeaderMap,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
    Query(params): Params,
) -> NgsiResult<Response> {
    let accept = accept(&headers)?;
    common::reject_entity_map_header(&headers)?;
    common::reject_unknown_params(params.keys().map(String::as_str), common::QUERY_TEMPORAL_PARAMS, true)?;
    history(&state)?;
    reject_unsupported(&params)?;
    let request = Request::from_params(&params)?;
    let ctx = common::link_or_core(&state, &headers)?;
    let spec = super::entities::spec_from_params(&params)?;
    run_query(&state, &headers, &uri, &params, accept, &ctx, spec, request).await
}

/// POST /temporal/entityOperations/query (5.7.4, 6.24): the query in a Query body (5.2.23).
pub async fn query_post(
    State(state): State<AppState>,
    headers: HeaderMap,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
    Query(params): Params,
    body: Bytes,
) -> NgsiResult<Response> {
    history(&state)?;
    let accept = accept(&headers)?;
    common::reject_entity_map_header(&headers)?;
    reject_unsupported(&params)?;
    let (value, ctx) = payload(&state, &headers, &body)?;
    let object = as_object(&value, "query")?;
    let (spec, request) = super::temporal_query::from_body(&object, &params, view(&params)?)?;
    run_query(&state, &headers, &uri, &params, accept, &ctx, spec, request).await
}

/// Query Temporal Evolution of Entities, however it was asked (clause 5.7.4).
#[allow(clippy::too_many_arguments)]
async fn run_query(
    state: &AppState,
    headers: &HeaderMap,
    uri: &axum::http::Uri,
    params: &HashMap<String, String>,
    accept: common::Accept,
    ctx: &LdContext,
    mut spec: query::QuerySpec,
    request: Request,
) -> NgsiResult<Response> {
    let history = history(state)?;
    if request.time.is_none() {
        return Err(NgsiError::bad_data("a temporal query (timerel and timeAt) is required"));
    }
    spec.attrs = request.attrs.clone();
    if spec.is_too_wide() {
        return Err(NgsiError::bad_data(
            "too wide query: give a type, attrs, q, a geo-query or local=true (clause 5.7.4.4)",
        ));
    }
    refuse_linked_q(&spec)?;
    let shown = request.projection(state, ctx).await?;
    let filter = query::compile(&spec, &state.ld, ctx).await?;
    let selection = selection(state, &request, ctx).await?;
    let (limit, offset) = paging(state, params)?;
    let counted = param(params, "count") == Some("true");
    let tenant = tenant(headers);
    let page = common::within_budget(state, async {
        let page = history.query_evolutions(&tenant, &filter, &selection, limit, offset, counted)?;
        // Last, so that every error of the query itself comes first.
        common::check_inline_context(state, ctx).await?;
        NgsiResult::Ok(page)
    })
    .await?;
    let range = content_range(&page.entities, &selection);
    let rendered = render_all(state, &page.entities, ctx, &request, &selection, &shown).await?;
    let mut extra = common::page_links(uri, limit, offset, page.total, accept);
    if counted {
        extra.push(("NGSILD-Results-Count", page.total.to_string()));
    }
    Ok(partial(common::respond(state, ctx, accept, Body::Many(rendered), &extra), range))
}

/// Clause 5.7.4.4: "If projection attributes or filter conditions indicate the use of Linked
/// Entity retrieval, an error of type BadRequestData shall be raised." A `q` term through a
/// Relationship (`rel{attr}`, clause 4.9) is such a filter condition, so it is BadRequestData here
/// rather than the OperationNotSupported the evaluator gives for a linked term it cannot follow.
/// Linked projection (`pick`/`omit` with `{}`) is already refused as BadRequestData.
fn refuse_linked_q(spec: &query::QuerySpec) -> NgsiResult<()> {
    let Some(text) = spec.q.as_deref() else { return Ok(()) };
    if query::q::linked_terms(&query::q::parse(text)?).is_empty() {
        return Ok(());
    }
    Err(NgsiError::bad_data(
        "q through a Relationship (Linked Entity retrieval, clause 4.5.23) is not allowed on Query Temporal \
         Evolution of Entities (clause 5.7.4.4)",
    ))
}

/// DELETE /temporal/entities/{id} (5.6.16).
pub async fn delete(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<String>) -> NgsiResult<Response> {
    let history = history(&state)?;
    entity::validate_uri(&id)?;
    let _gate = state.write_gate.lock().await;
    if history.delete_evolution(&tenant(&headers), &id)? {
        Ok(StatusCode::NO_CONTENT.into_response())
    } else {
        Err(NgsiError::entity_not_found(&id))
    }
}

/// POST /temporal/entities/{id}/attrs (5.6.12).
pub async fn append(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> NgsiResult<Response> {
    let history = history(&state)?;
    entity::validate_uri(&id)?;
    let (value, ctx) = payload(&state, &headers, &body)?;
    let mut object = as_object(&value, "fragment")?;
    object.remove("@context");
    object.insert("id".into(), Value::String(id.clone()));
    // A fragment may carry `type` (to add types) or not; give expansion one either way.
    let has_type = object.contains_key("type");
    if !has_type {
        object.insert("type".into(), Value::String("urn:antares:no-type".into()));
    }
    let mut expanded = state.ld.expand_object(&crate::concise::entity(&object), &ctx).await?;
    entity::validate_attributes(&expanded)?;
    let now = now_timestamp();
    crate::scope_history::temporal_payload(&mut expanded, &now)?;
    let types = if has_type { entity::types(&expanded) } else { Vec::new() };
    let _gate = state.write_gate.lock().await;
    history.add_instances(&tenant(&headers), &id, &types, &expanded, &now, true)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// DELETE /temporal/entities/{id}/attrs/{attr} (5.6.13).
pub async fn delete_attribute(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, attr)): Path<(String, String)>,
    Query(params): Params,
) -> NgsiResult<Response> {
    let history = history(&state)?;
    entity::validate_uri(&id)?;
    let ctx = common::link_or_core(&state, &headers)?;
    crate::model::entity::validate_name(&attr)?;
    let iri = state.ld.expand_term(&attr, &ctx).await?;
    let all = param(&params, "deleteAll") == Some("true");
    let _gate = state.write_gate.lock().await;
    history.delete_attribute(&tenant(&headers), &id, &iri, param(&params, "datasetId"), all, &now_timestamp())?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// An attribute instance rather than a fragment: its `type` names an attribute type.
fn is_bare_instance(object: &Map<String, Value>) -> bool {
    const ATTRIBUTE_TYPES: [&str; 8] = [
        "Property",
        "Relationship",
        "GeoProperty",
        "LanguageProperty",
        "VocabProperty",
        "ListProperty",
        "ListRelationship",
        "JsonProperty",
    ];
    object.get("type").and_then(Value::as_str).is_some_and(|t| ATTRIBUTE_TYPES.contains(&t))
}

/// PATCH /temporal/entities/{id}/attrs/{attr}/{instanceId} (5.6.14).
pub async fn patch_instance(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, attr, instance_id)): Path<(String, String, String)>,
    body: Bytes,
) -> NgsiResult<Response> {
    let history = history(&state)?;
    entity::validate_uri(&id)?;
    entity::validate_uri(&instance_id)?;
    let (value, ctx) = payload(&state, &headers, &body)?;
    crate::model::entity::validate_name(&attr)?;
    let mut object = as_object(&value, "fragment")?;
    object.remove("@context");
    // Clause 5.6.14.3 asks for an EntityTemporal Fragment (`{"<attr>": [instance]}`); the
    // instance alone, which clients and the ETSI suite send, is accepted too. The path and the
    // fragment name the same attribute when they expand to the same IRI with the call's @context
    // (clause 5.5.7), whether either uses the term or the IRI.
    let iri = state.ld.expand_term(&attr, &ctx).await?;
    let mut naming = Vec::new();
    for key in object.keys() {
        if *key == attr || state.ld.expand_term(key, &ctx).await.ok().as_deref() == Some(iri.as_str()) {
            naming.push(key.clone());
        }
    }
    let inner = match naming.as_slice() {
        [key] => object.remove(key).unwrap_or(Value::Null),
        [] if is_bare_instance(&object) => Value::Object(object),
        [] => {
            return Err(NgsiError::bad_data(format!(
                "the fragment must contain the attribute {attr} with exactly one instance"
            )));
        }
        _ => return Err(NgsiError::bad_data(format!("the fragment names the attribute {attr} more than once"))),
    };
    let mut wrapper = Map::new();
    wrapper.insert(attr.clone(), crate::concise::attribute(&inner));
    let expanded = state.ld.expand_object(&wrapper, &ctx).await?;
    let instances = entity::validate_attribute(&attr, expanded.get(&iri).unwrap_or(&Value::Null))?;
    let [instance] = <[Value; 1]>::try_from(instances)
        .map_err(|_| NgsiError::bad_data("exactly one attribute instance is expected"))?;
    let _gate = state.write_gate.lock().await;
    history.replace_instance(&tenant(&headers), &id, &iri, &instance_id, instance, &now_timestamp())?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// DELETE /temporal/entities/{id}/attrs/{attr}/{instanceId} (5.6.15).
pub async fn delete_instance(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, attr, instance_id)): Path<(String, String, String)>,
) -> NgsiResult<Response> {
    let history = history(&state)?;
    entity::validate_uri(&id)?;
    entity::validate_uri(&instance_id)?;
    let ctx = common::link_or_core(&state, &headers)?;
    crate::model::entity::validate_name(&attr)?;
    let iri = state.ld.expand_term(&attr, &ctx).await?;
    let _gate = state.write_gate.lock().await;
    history.delete_instance(&tenant(&headers), &id, &iri, &instance_id, &now_timestamp())?;
    Ok(StatusCode::NO_CONTENT.into_response())
}
