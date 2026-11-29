//! /ngsi-ld/v1/entityOperations endpoints (clause 6.14 to 6.18 and 6.31).
//!
//! Response shapes follow Scorpio: 201 with the created ids, 204 when nothing new was created,
//! and 207 with `{"success": [...], "errors": [{"entityId", "error"}]}` on partial failure.

use super::common::{self, Body, element_context, paging, param, payload, tenant};
use crate::error::{ErrorKind, NgsiError, NgsiResult};
use crate::ld::LdContext;
use crate::model::entity;
use crate::provision::{
    self,
    batch::{Item, Kind},
};
use crate::query::QuerySpec;
use crate::service;
use crate::state::AppState;
use axum::{
    body::Bytes,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde_json::{Map, Value, json};
use std::collections::HashMap;

type Params = Query<HashMap<String, String>>;

#[derive(Default)]
struct BatchOutcome {
    success: Vec<String>,
    created: Vec<String>,
    errors: Vec<Value>,
}

impl BatchOutcome {
    fn done(&mut self, id: &str, created: bool) {
        if !self.success.iter().any(|s| s == id) {
            self.success.push(id.to_string());
        }
        if created && !self.created.iter().any(|s| s == id) {
            self.created.push(id.to_string());
        }
    }

    fn fail(&mut self, id: Option<&str>, error: &NgsiError) {
        self.errors.push(json!({"entityId": id, "error": error.to_json()}));
    }

    /// `created_status`: answer 201 with created ids when everything succeeded and something was created.
    fn into_response(self, created_status: bool) -> Response {
        if !self.errors.is_empty() {
            return common::json_status(
                StatusCode::MULTI_STATUS,
                json!({"success": self.success, "errors": self.errors}),
            );
        }
        if created_status && !self.created.is_empty() {
            return common::json_status(StatusCode::CREATED, json!(self.created));
        }
        StatusCode::NO_CONTENT.into_response()
    }
}

/// Clauses 5.6.7.4 to 5.6.10.4: the payload is a non-empty array without null items.
fn elements(value: &Value) -> NgsiResult<&Vec<Value>> {
    let items = value.as_array().ok_or_else(|| NgsiError::bad_data("batch payload must be a JSON array"))?;
    if items.is_empty() {
        return Err(NgsiError::bad_data("batch payload must not be empty"));
    }
    if items.iter().any(Value::is_null) {
        return Err(NgsiError::bad_data("batch payload must not contain null items"));
    }
    Ok(items)
}

fn object_of(element: &Value) -> NgsiResult<Map<String, Value>> {
    common::as_object(element, "batch element")
}

fn element_id(element: &Value) -> Option<&str> {
    element.get("id").and_then(Value::as_str)
}

pub async fn create(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Params,
    body: Bytes,
) -> NgsiResult<Response> {
    run(&state, &headers, &params, &body, Kind::Create).await
}

pub async fn upsert(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Params,
    body: Bytes,
) -> NgsiResult<Response> {
    let replace = param(&params, "options") != Some("update");
    run(&state, &headers, &params, &body, Kind::Upsert { replace }).await
}

pub async fn update(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Params,
    body: Bytes,
) -> NgsiResult<Response> {
    let no_overwrite = param(&params, "options") == Some("noOverwrite");
    run(&state, &headers, &params, &body, Kind::Update { no_overwrite }).await
}

pub async fn merge(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Params,
    body: Bytes,
) -> NgsiResult<Response> {
    run(&state, &headers, &params, &body, Kind::Merge).await
}

pub async fn delete(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Params,
    body: Bytes,
) -> NgsiResult<Response> {
    run(&state, &headers, &params, &body, Kind::Delete).await
}

/// One batch element read as an [`Item`].
async fn item(state: &AppState, element: &Value, ctx: &LdContext, json_ld: bool, kind: Kind) -> NgsiResult<Item> {
    if kind == Kind::Delete {
        let id = element.as_str().ok_or_else(|| NgsiError::bad_data("batch delete expects entity ids"))?;
        let mut expanded = entity::Expanded::new();
        expanded.insert("@id".into(), Value::String(id.to_string()));
        return Ok(Item { id: id.to_string(), object: Map::new(), expanded, ctx: ctx.clone() });
    }
    let ctx = element_context(state, element, ctx, json_ld)?;
    let object = object_of(element)?;
    let expanded = service::expand_entity(state, &object, &ctx).await?;
    let id = entity::id(&expanded).unwrap_or_default().to_string();
    Ok(Item { id, object, expanded, ctx })
}

/// The local part of one element; `true` when it created the entity.
async fn local(state: &AppState, tenant: &str, kind: Kind, id: &str, expanded: entity::Expanded) -> NgsiResult<bool> {
    match kind {
        Kind::Create => service::create(state, tenant, expanded).await.map(|_| true),
        Kind::Upsert { replace } => service::upsert(state, tenant, expanded, replace).await,
        // Clause 5.6.9.4: Update Attributes (5.6.2) per entity, or Append Attributes (5.6.3)
        // with overwrite disabled when noOverwrite is set.
        Kind::Update { no_overwrite } => {
            let result = match no_overwrite {
                true => service::append(state, tenant, id, expanded, true).await?,
                false => service::update(state, tenant, id, expanded).await?,
            };
            match result.is_complete() {
                true => Ok(false),
                false => Err(NgsiError::bad_data(format!("some attributes of {id} were not updated"))),
            }
        }
        Kind::Merge => service::merge(state, tenant, id, expanded).await.map(|()| false),
        Kind::Delete => service::delete(state, tenant, id).await.map(|()| false),
    }
}

/// A batch operation: its parts go to the matching Context Sources (clause 4.3.6, unless
/// `local=true`) and the rest is processed here.
async fn run(
    state: &AppState,
    headers: &HeaderMap,
    params: &HashMap<String, String>,
    body: &Bytes,
    kind: Kind,
) -> NgsiResult<Response> {
    let (value, ctx) = payload(state, headers, body)?;
    let tenant = tenant(headers);
    let mut outcome = BatchOutcome::default();
    let mut items = Vec::new();
    for element in elements(&value)? {
        match item(state, element, &ctx, common::is_json_ld(headers), kind).await {
            Ok(item) => items.push(item),
            Err(e) => outcome.fail(element_id(element), &e),
        }
    }
    let split = match super::entities::local_param(params)? {
        true => None,
        false => {
            let query: Vec<(String, String)> =
                param(params, "options").map(|o| vec![("options".into(), o.to_string())]).unwrap_or_default();
            provision::batch::split(state, headers, &tenant, kind, &items, &query).await?
        }
    };
    let (parts, tolerated): (Vec<_>, Vec<bool>) = match split {
        None => (items.iter().map(|i| Some(i.expanded.clone())).collect(), vec![false; items.len()]),
        Some(split) => {
            outcome.success = split.success;
            outcome.created = split.created;
            outcome.errors.extend(split.errors);
            let tolerated = split.forwarded.iter().zip(&split.proxied).map(|(f, p)| *f && *p).collect();
            (split.local, tolerated)
        }
    };
    for ((item, part), tolerated) in items.iter().zip(parts).zip(tolerated) {
        let Some(part) = part else { continue };
        match local(state, &tenant, kind, &item.id, part).await {
            Ok(created) => outcome.done(&item.id, created),
            // Held at an exclusive or redirect source, the entity may be absent here.
            Err(e) if tolerated && e.kind == ErrorKind::ResourceNotFound => {}
            Err(e) => outcome.fail(Some(&item.id), &e),
        }
    }
    // Answer in the order of the request.
    let order = |id: &String| items.iter().position(|i| &i.id == id).unwrap_or(usize::MAX);
    outcome.success.sort_by_key(order);
    outcome.created.sort_by_key(order);
    Ok(outcome.into_response(kind.creates_ids()))
}

/// The `join` and `joinLevel` members of a Query (clause 5.2.23).
pub fn join_member(object: &serde_json::Map<String, Value>) -> NgsiResult<Option<crate::join::Join>> {
    let join = match object.get("join") {
        None => None,
        Some(Value::String(s)) => Some(s.as_str()),
        Some(_) => return Err(NgsiError::bad_data("join must be a string")),
    };
    let level = match object.get("joinLevel") {
        None => None,
        Some(Value::Number(n)) => Some(n.to_string()),
        Some(_) => return Err(NgsiError::bad_data("joinLevel must be a positive integer")),
    };
    crate::join::Join::from_params(join, level.as_deref())
}

/// The `ordering` member of a Query, an OrderingParams (clause 5.2.43): `orderBy` (one term per
/// string), `coordinates`, `geometry` and `collation`, which is not supported. Another member is
/// BadRequestData rather than ignored.
fn ordering_member(object: &serde_json::Map<String, Value>) -> NgsiResult<Option<crate::query::order::Request>> {
    let Some(value) = object.get("ordering") else { return Ok(None) };
    let ordering = value.as_object().ok_or_else(|| NgsiError::bad_data("ordering must be an OrderingParams object"))?;
    if ordering.contains_key("collation") {
        return Err(NgsiError::not_supported("collation (entity ordering, clause 4.23)"));
    }
    if let Some(other) = ordering.keys().find(|k| !["orderBy", "coordinates", "geometry"].contains(&k.as_str())) {
        return Err(NgsiError::bad_data(format!("ordering has no member {other:?} (Table 5.2.43-1)")));
    }
    let terms = string_list(ordering, "orderBy")?
        .ok_or_else(|| NgsiError::bad_data("ordering.orderBy is required (Table 5.2.43-1)"))?;
    if terms.is_empty() || terms.iter().any(|t| t.is_empty() || t.contains(',')) {
        return Err(NgsiError::bad_data("ordering.orderBy must hold one or more terms, one per string"));
    }
    let from = match ordering.get("coordinates") {
        None => None,
        Some(coordinates @ Value::Array(_)) => Some(coordinates.clone()),
        Some(_) => return Err(NgsiError::bad_data("ordering.coordinates must be a JSON array (Table 5.2.43-1)")),
    };
    let geometry = match ordering.get("geometry") {
        None => None,
        Some(Value::String(kind)) => Some(kind.clone()),
        Some(_) => return Err(NgsiError::bad_data("ordering.geometry must be a string (Table 5.2.43-1)")),
    };
    Ok(Some(crate::query::order::Request { order_by: Some(terms.join(",")), from, geometry }))
}

/// The selection of an NGSI-LD Query body (clause 5.2.23), with the `local` URL parameter.
pub fn body_spec(object: &serde_json::Map<String, Value>, params: &HashMap<String, String>) -> NgsiResult<QuerySpec> {
    crate::query::check_selector_ids(object)?;
    let mut spec = QuerySpec::from_body(object)?;
    spec.local = super::entities::local_param(params)?;
    spec.attrs = object
        .get("attrs")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    Ok(spec)
}

/// A Query member holding one string or an array of strings (pick, omit).
pub fn string_list(object: &serde_json::Map<String, Value>, key: &str) -> NgsiResult<Option<Vec<String>>> {
    match object.get(key) {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(vec![s.clone()])),
        Some(Value::Array(items)) => items
            .iter()
            .map(|v| {
                v.as_str().map(str::to_string).ok_or_else(|| NgsiError::bad_data(format!("{key} must hold strings")))
            })
            .collect::<NgsiResult<Vec<String>>>()
            .map(Some),
        Some(_) => Err(NgsiError::bad_data(format!("{key} must be an array of strings"))),
    }
}

/// POST /entityOperations/query with an NGSI-LD Query body.
pub async fn query(
    State(state): State<AppState>,
    headers: HeaderMap,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
    Query(params): Params,
    body: Bytes,
) -> NgsiResult<Response> {
    let accept = common::accept_geo(&headers)?;
    let (value, ctx) = payload(&state, &headers, &body)?;
    let object = common::as_object(&value, "query")?;
    // The Query's entityMap and entityMapLifetime members (Table 5.2.23-1) and the
    // NGSILD-EntityMap header use or create a map (super::entity_map_query); the entityMap URL
    // parameter, which belongs to the GET binding (Table 6.4.3.2-1), stays unsupported here.
    let map_request = super::entity_map_query::request_from_query(&headers, &object)?;
    common::reject_unsupported(
        params
            .keys()
            .map(String::as_str)
            .filter(|k| *k != "orderFrom")
            .chain(object.keys().map(String::as_str).filter(|k| *k != "entityMap")),
        param(&params, "options"),
        param(&params, "format"),
    )?;
    let spec = body_spec(&object, &params)?;
    super::entities::reject_too_wide(&spec)?;
    let strings = |key: &str| string_list(&object, key);
    let mut view = super::entities::view_options(&params)?;
    if let Some(lang) = object.get("lang") {
        let text = lang.as_str().ok_or_else(|| NgsiError::bad_data("lang must be a string"))?;
        view.lang = Some(crate::lang::LangFilter::parse(text)?);
    }
    let options = super::entities::with_projection(
        &state,
        &ctx,
        view,
        !spec.attrs.is_empty(),
        strings("pick")?,
        strings("omit")?,
        join_member(&object)?,
    )
    .await?;
    let url_ordering = super::entities::ordering_params(&params)?;
    let ordering = match ordering_member(&object)? {
        Some(_) if !url_ordering.is_empty() => {
            return Err(NgsiError::bad_data("ordering is given both in the Query and as URL parameters"));
        }
        Some(member) => member,
        None => url_ordering,
    };
    let order = crate::query::order::OrderBy::from_request(&state.ld, &ctx, &ordering).await?;
    let geometry = super::geojson::selection(&state, &ctx, &params, accept, options.datasets.as_deref()).await?;
    let (limit, offset) = paging(&state, &params)?;
    let counted = param(&params, "count") == Some("true");
    if let Some(request) = map_request {
        super::entity_map_query::reject_unsupported(order.is_some())?;
        let raw = super::subscriptions::request_context(&headers, &value)?;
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
            (limit, offset),
            counted,
        )
        .await;
    }
    let tenant = tenant(&headers);
    let outcome = common::within_budget(&state, async {
        let order = order.as_ref();
        let found = service::query(&state, &headers, &tenant, &spec, &ctx, &options, limit, offset, counted, order);
        let found = found.await?;
        // Last, so that every error of the query itself comes first.
        common::check_inline_context(&state, &ctx).await?;
        NgsiResult::Ok(found)
    })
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

#[cfg(test)]
mod tests {
    use super::elements;
    use serde_json::json;

    #[test]
    fn an_empty_batch_or_a_null_item_is_bad_request_data() {
        for payload in [json!([]), json!([{"id": "urn:ngsi-ld:A:1"}, null]), json!({"id": "urn:ngsi-ld:A:1"})] {
            let err = elements(&payload).unwrap_err();
            assert_eq!(err.kind, crate::error::ErrorKind::BadRequestData, "{payload}");
        }
        assert_eq!(elements(&json!([{"id": "urn:ngsi-ld:A:1"}])).unwrap().len(), 1);
    }
}
