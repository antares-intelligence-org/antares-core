//! Request parsing and response building shared by all handlers: tenant, `@context` resolution
//! from the Link header or the body, content negotiation, and NGSI-LD response headers.

use crate::error::{ErrorKind, NgsiError, NgsiResult};
use crate::ld::LdContext;
use crate::state::AppState;
use axum::{
    body::Bytes,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Map, Value};

pub const LINK_REL: &str = "http://www.w3.org/ns/json-ld#context";
const JSON: &str = "application/json";
const JSON_LD: &str = "application/ld+json";
const GEO_JSON: &str = "application/geo+json";
const MERGE_PATCH: &str = "application/merge-patch+json";

pub fn tenant(headers: &HeaderMap) -> String {
    headers.get("NGSILD-Tenant").and_then(|v| v.to_str().ok()).map(str::trim).unwrap_or_default().to_string()
}

/// Extracts the context IRI from a `Link` header with the JSON-LD context relation.
pub fn link_context(headers: &HeaderMap) -> NgsiResult<Option<String>> {
    let Some(raw) = headers.get(header::LINK) else { return Ok(None) };
    let text = raw.to_str().map_err(|_| NgsiError::bad_data("invalid Link header"))?;
    for link in text.split(',') {
        let mut parts = link.split(';').map(str::trim);
        let target = parts.next().unwrap_or_default();
        let is_context = parts.any(|p| p.replace(' ', "") == format!("rel=\"{LINK_REL}\""));
        if is_context {
            let url = target.trim_start_matches('<').trim_end_matches('>').trim();
            return Ok(Some(url.to_string()));
        }
    }
    Ok(None)
}

fn media_type(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.split(';').next().unwrap_or_default().trim().to_ascii_lowercase())
}

/// Parses a JSON request body and returns it with the request's effective context.
pub fn payload(state: &AppState, headers: &HeaderMap, body: &Bytes) -> NgsiResult<(Value, LdContext)> {
    let media = media_type(headers);
    let value: Value =
        serde_json::from_slice(body).map_err(|e| NgsiError::invalid_request(format!("invalid JSON: {e}")))?;
    let ctx = match media.as_deref() {
        Some(JSON_LD) => {
            if link_context(headers)?.is_some() {
                return Err(NgsiError::bad_data("a Link header must not be used with application/ld+json"));
            }
            // The elements of a batch carry their own @context, checked one by one
            // (element_context); a batch of entity ids has none to carry.
            let has_context = match &value {
                Value::Object(map) => map.contains_key("@context"),
                Value::Array(_) => true,
                _ => false,
            };
            if !has_context {
                return Err(NgsiError::bad_data("@Context entry is needed"));
            }
            match &value {
                Value::Object(map) => state.ld.context(map.get("@context"))?,
                _ => state.ld.core(),
            }
        }
        Some(JSON) | Some(MERGE_PATCH) | None => {
            if matches!(&value, Value::Object(map) if map.contains_key("@context")) {
                return Err(NgsiError::bad_data(
                    "@context is not allowed in an application/json payload; use a Link header",
                ));
            }
            link_or_core(state, headers)?
        }
        Some(other) => {
            return Err(NgsiError::new(ErrorKind::UnsupportedMediaType, format!("unsupported content type {other}")));
        }
    };
    Ok((value, ctx))
}

/// Context for requests without a body (GET, DELETE): the Link header or the core context.
pub fn link_or_core(state: &AppState, headers: &HeaderMap) -> NgsiResult<LdContext> {
    match link_context(headers)? {
        Some(url) => state.ld.context(Some(&Value::String(url))),
        None => Ok(state.ld.core()),
    }
}

/// Whether the request body is application/ld+json.
pub fn is_json_ld(headers: &HeaderMap) -> bool {
    media_type(headers).as_deref() == Some(JSON_LD)
}

/// Context of one element of a batch payload. As for a single entity (clause 6.3.5), an element
/// sent as application/ld+json needs its @context, and one sent as application/json must not
/// carry one; either mistake fails that element only.
pub fn element_context(state: &AppState, element: &Value, default: &LdContext, json_ld: bool) -> NgsiResult<LdContext> {
    match (element.get("@context"), json_ld) {
        (Some(ctx), true) => state.ld.context(Some(ctx)),
        (None, true) => Err(NgsiError::bad_data("@Context entry is needed")),
        (Some(_), false) => {
            Err(NgsiError::bad_data("@context is not allowed in an application/json payload; use a Link header"))
        }
        (None, false) => Ok(default.clone()),
    }
}

pub fn as_object(value: &Value, what: &str) -> NgsiResult<Map<String, Value>> {
    let mut map =
        value.as_object().cloned().ok_or_else(|| NgsiError::bad_data(format!("{what} must be a JSON object")))?;
    map.remove("@context");
    Ok(map)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Accept {
    Json,
    JsonLd,
    /// GeoJSON (clause 6.3.15); the @context goes in the body unless `Prefer: body=json` asks
    /// for a Link header instead (clause 6.3.6).
    GeoJson {
        context_in_body: bool,
    },
}

/// The representation the Accept header asks for. GeoJSON is offered by Retrieve Entity and
/// Query Entities only (`accept_geo`); elsewhere it is 406 like any other type (clause 6.3.4).
pub fn accept(headers: &HeaderMap) -> NgsiResult<Accept> {
    negotiate(headers, false)
}

/// As `accept`, for the operations that may answer GeoJSON.
pub fn accept_geo(headers: &HeaderMap) -> NgsiResult<Accept> {
    negotiate(headers, true)
}

fn prefers_body_json(headers: &HeaderMap) -> bool {
    headers
        .get_all("Prefer")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|p| p.trim().eq_ignore_ascii_case("body=json"))
}

fn negotiate(headers: &HeaderMap, geo: bool) -> NgsiResult<Accept> {
    let Some(raw) = headers.get(header::ACCEPT).and_then(|v| v.to_str().ok()) else { return Ok(Accept::Json) };
    let geo_json = Accept::GeoJson { context_in_body: !prefers_body_json(headers) };
    let mut best: Option<(f32, Accept)> = None;
    for item in raw.split(',') {
        let mut parts = item.split(';').map(str::trim);
        let media = parts.next().unwrap_or_default().to_ascii_lowercase();
        let q = parts.find_map(|p| p.strip_prefix("q=").and_then(|v| v.parse::<f32>().ok())).unwrap_or(1.0);
        let kind = match media.as_str() {
            JSON_LD => Some(Accept::JsonLd),
            JSON | "*/*" | "application/*" => Some(Accept::Json),
            GEO_JSON if geo => Some(geo_json),
            _ => None,
        };
        if let Some(kind) = kind
            && best.is_none_or(|(bq, _)| q > bq)
        {
            best = Some((q, kind));
        }
    }
    best.map(|(_, k)| k).ok_or_else(|| NgsiError::new(ErrorKind::NotAcceptable, format!("cannot produce {raw}")))
}

impl Accept {
    pub fn media_type(self) -> &'static str {
        match self {
            Accept::Json => JSON,
            Accept::JsonLd => JSON_LD,
            Accept::GeoJson { .. } => GEO_JSON,
        }
    }
}

/// Processes a query's inline @context, which the response may have to name by URL, even when the
/// query has no name to expand and no result to compact (clause 5.5.4): an invalid one is
/// BadRequestData, one that cannot be loaded LdContextNotAvailable, and a valid one is listed. A
/// single IRI or the core context is left to the query, as before.
pub async fn check_inline_context(state: &AppState, ctx: &LdContext) -> NgsiResult<()> {
    match ctx.single_iri() {
        Some(_) => Ok(()),
        None => state.ld.check(ctx).await,
    }
}

pub fn link_header(state: &AppState, ctx: &LdContext) -> String {
    let url = ctx
        .single_iri()
        .map(str::to_string)
        .unwrap_or_else(|| format!("{}/ngsi-ld/v1/jsonldContexts/{}", state.base_url, ctx.served_id()));
    format!("<{url}>; rel=\"{LINK_REL}\"; type=\"application/ld+json\"")
}

fn with_context(state: &AppState, object: Map<String, Value>, ctx: &LdContext) -> Value {
    let mut object = object;
    object.insert("@context".into(), state.ld.body_context(ctx));
    Value::Object(object)
}

/// The NGSILD-Warning header of a distributed GET, one comma-separated warning list (clause
/// 6.3.17; IETF RFC 7234, section 5.5).
pub fn warning_header(warnings: &[String]) -> Vec<(&'static str, String)> {
    match warnings.is_empty() {
        true => Vec::new(),
        false => vec![("NGSILD-Warning", warnings.join(", "))],
    }
}

/// A 200 response carrying one compacted object or a list of them. List bodies larger than
/// `ANTARES_MAX_RESPONSE_BYTES` are refused with TooManyResults rather than truncated.
pub fn respond(state: &AppState, ctx: &LdContext, accept: Accept, body: Body, extra: &[(&str, String)]) -> Response {
    let is_list = matches!(body, Body::Many(_));
    let payload = match (body, accept) {
        (Body::One(obj), Accept::JsonLd) => with_context(state, obj, ctx),
        (Body::One(obj), Accept::Json) => Value::Object(obj),
        (Body::Many(items), Accept::JsonLd) => {
            Value::Array(items.into_iter().map(|o| with_context(state, o, ctx)).collect())
        }
        (Body::Many(items), Accept::Json) => Value::Array(items.into_iter().map(Value::Object).collect()),
        (Body::One(feature), Accept::GeoJson { context_in_body: true }) => with_context(state, feature, ctx),
        (Body::One(feature), Accept::GeoJson { context_in_body: false }) => Value::Object(feature),
        // Clause 4.5.16.3: one FeatureCollection, with a single @context.
        (Body::Many(features), Accept::GeoJson { context_in_body }) => {
            let mut collection = Map::new();
            collection.insert("type".into(), Value::String("FeatureCollection".into()));
            collection.insert("features".into(), Value::Array(features.into_iter().map(Value::Object).collect()));
            if context_in_body { with_context(state, collection, ctx) } else { Value::Object(collection) }
        }
    };
    let text = payload.to_string();
    if is_list && text.len() > state.limits.max_response_bytes {
        return NgsiError::new(
            ErrorKind::TooManyResults,
            format!(
                "the response would be {} bytes, above the configured maximum of {} bytes; use a smaller limit",
                text.len(),
                state.limits.max_response_bytes
            ),
        )
        .into_response();
    }
    let mut response = (StatusCode::OK, text).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(accept.media_type()));
    let link_wanted = matches!(accept, Accept::Json | Accept::GeoJson { context_in_body: false });
    if link_wanted && let Ok(link) = HeaderValue::from_str(&link_header(state, ctx)) {
        headers.insert(header::LINK, link);
    }
    for (name, value) in extra {
        if let (Ok(name), Ok(value)) = (header::HeaderName::from_bytes(name.as_bytes()), HeaderValue::from_str(value)) {
            headers.append(name, value);
        }
    }
    response
}

pub enum Body {
    One(Map<String, Value>),
    Many(Vec<Map<String, Value>>),
}

pub fn created(location: &str) -> Response {
    let mut response = StatusCode::CREATED.into_response();
    if let Ok(value) = HeaderValue::from_str(location) {
        response.headers_mut().insert(header::LOCATION, value);
    }
    response
}

pub fn json_status(status: StatusCode, body: Value) -> Response {
    (status, [(header::CONTENT_TYPE, JSON)], body.to_string()).into_response()
}

/// Query parameters (and POST query members) that change what a retrieval returns but that
/// Antares Core does not implement yet. Answering 422 OperationNotSupported (5.5.6) is better than silently ignoring them and
/// returning a result the client did not ask for.
const UNSUPPORTED_PARAMS: [(&str, &str); 5] = [
    ("orderFrom", "orderFrom (entity ordering, clause 4.23)"),
    ("collation", "collation (entity ordering, clause 4.23)"),
    ("csf", "csf (context source filter)"),
    ("containedBy", "containedBy (linked entity retrieval)"),
    ("entityMap", "entityMap (pagination with entity maps, clause 5.5.9.3)"),
];

/// Parameters every operation on /entities, /types, /attributes, /entityOperations and
/// /temporal accepts (clause 6.3.18).
const COMMON_PARAMS: [&str; 1] = ["local"];

/// The URL parameters of Query Entities (Table 6.4.3.2-1, with clauses 6.3.7, 6.3.10, 6.3.13).
pub const QUERY_ENTITIES_PARAMS: &[&str] = &[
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
    "lang",
    "scopeQ",
    "pick",
    "omit",
    "join",
    "joinLevel",
    "containedBy",
    "datasetId",
    "entityMap",
    "entityMapLifetime",
    "expandValues",
    "jsonKeys",
    "orderBy",
    "orderFrom",
    "orderGeometry",
    "collation",
    "providing",
    "splitEntities",
    "options",
    "format",
    "limit",
    "offset",
    "count",
];

/// The URL parameters of Purge Entities (Table 6.4.3.3-1).
pub const PURGE_PARAMS: &[&str] = &[
    "id",
    "type",
    "idPattern",
    "q",
    "csf",
    "georel",
    "geometry",
    "coordinates",
    "geoproperty",
    "geometryProperty",
    "scopeQ",
    "keep",
    "drop",
];

/// The URL parameters of Query Temporal Evolution of Entities (Table 6.18.3.2-1).
pub const QUERY_TEMPORAL_PARAMS: &[&str] = &[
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
    "timerel",
    "timeAt",
    "endTimeAt",
    "timeproperty",
    "lastN",
    "aggrMethods",
    "aggrPeriodDuration",
    "lang",
    "scopeQ",
    "pick",
    "omit",
    "datasetId",
    "entityMap",
    "entityMapLifetime",
    "expandValues",
    "jsonKeys",
    "orderBy",
    "collation",
    "splitEntities",
    "options",
    "format",
    "limit",
    "offset",
    "count",
];

/// Clause 6.3.20: a parameter the operation does not define is InvalidRequest. `allowed` lists the
/// operation's own parameters; `local` is added where clause 6.3.18 applies.
pub fn reject_unknown_params<'a>(
    names: impl IntoIterator<Item = &'a str>,
    allowed: &[&str],
    local: bool,
) -> NgsiResult<()> {
    for name in names {
        if !allowed.contains(&name) && !(local && COMMON_PARAMS.contains(&name)) {
            return Err(NgsiError::invalid_request(format!(
                "{name:?} is not a parameter of this operation (clause 6.3.20)"
            )));
        }
    }
    Ok(())
}

/// Representation options Antares Core does not produce yet.
const UNSUPPORTED_FORMATS: [(&str, &str); 1] = [("entityMap", "entity maps (clause 5.5.9.3)")];

/// Rejects retrieval parameters whose meaning Antares Core cannot honour (422 OperationNotSupported).
pub fn reject_unsupported<'a>(
    names: impl IntoIterator<Item = &'a str>,
    options: Option<&str>,
    format: Option<&str>,
) -> NgsiResult<()> {
    for name in names {
        if let Some((_, what)) = UNSUPPORTED_PARAMS.iter().find(|(p, _)| *p == name) {
            return Err(NgsiError::not_supported(what));
        }
    }
    let tokens = options.into_iter().flat_map(|o| o.split(',')).chain(format).map(str::trim);
    for token in tokens {
        if let Some((_, what)) = UNSUPPORTED_FORMATS.iter().find(|(f, _)| *f == token) {
            return Err(NgsiError::not_supported(what));
        }
    }
    Ok(())
}

/// The NGSILD-EntityMap request header (Tables 6.4.3.2-2, 6.4.3.3-2 and 6.5.3.1-2) asks for the
/// operation to consider only the Entities of an EntityMap. Only Query Entities (GET and POST,
/// super::entity_map_query) uses EntityMaps; retrievals, purges and the temporal queries refuse
/// the header (422) rather than ignore it, which would answer for, or delete, Entities outside
/// the map.
pub fn reject_entity_map_header(headers: &HeaderMap) -> NgsiResult<()> {
    match headers.contains_key("NGSILD-EntityMap") {
        true => Err(NgsiError::not_supported("using an EntityMap (the NGSILD-EntityMap header, clause 4.3.6.7)")),
        false => Ok(()),
    }
}

pub fn param<'a>(params: &'a std::collections::HashMap<String, String>, key: &str) -> Option<&'a str> {
    params.get(key).map(String::as_str).filter(|v| !v.is_empty())
}

pub fn list_param(params: &std::collections::HashMap<String, String>, key: &str) -> Vec<String> {
    param(params, key)
        .map(|v| v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect())
        .unwrap_or_default()
}

/// Reads `limit`/`offset` using the configured default and ceiling (clause 6.3.10: both are
/// integers >= 0, and `limit=0` is only allowed together with `count`).
pub fn paging(state: &AppState, params: &std::collections::HashMap<String, String>) -> NgsiResult<(usize, usize)> {
    let parse = |key: &str, default: usize| -> NgsiResult<usize> {
        match param(params, key) {
            None => Ok(default),
            Some(v) => {
                // Table 6.3.10-1 restricts the values; a value outside them is BadRequestData.
                v.parse().map_err(|_| NgsiError::bad_data(format!("{key} must be an integer >= 0, got {v:?}")))
            }
        }
    };
    let limit = parse("limit", state.limits.default_limit)?;
    if limit == 0 && param(params, "count") != Some("true") {
        return Err(NgsiError::bad_data("limit=0 is only allowed together with count=true (clause 6.3.13)"));
    }
    if limit > state.limits.max_limit {
        return Err(NgsiError::new(
            ErrorKind::TooManyResults,
            format!("limit {limit} exceeds the configured maximum of {}", state.limits.max_limit),
        ));
    }
    Ok((limit, parse("offset", 0)?))
}

/// Pagination `Link` headers (clause 5.5.9.1 and 6.3.10): `next` while elements remain, `prev`
/// on every page but the first. The link keeps every original parameter and the request's media
/// type, with `limit` and `offset` appended. A count-only request (`limit=0`, clause 6.3.13)
/// retrieves no elements and has no next or previous page: any link that kept `limit=0` would be
/// the request itself, and one with another `limit` would invent a parameter the client did not
/// send, so it carries no pagination links.
pub fn page_links(
    uri: &axum::http::Uri,
    limit: usize,
    offset: usize,
    total: usize,
    accept: Accept,
) -> Vec<(&'static str, String)> {
    let kept: Vec<&str> = uri
        .query()
        .unwrap_or_default()
        .split('&')
        .filter(|p| !p.is_empty() && !p.starts_with("limit=") && !p.starts_with("offset="))
        .collect();
    let link = |rel: &str, target_offset: usize| {
        let mut query = kept.clone().into_iter().map(str::to_string).collect::<Vec<_>>();
        query.push(format!("limit={limit}"));
        query.push(format!("offset={target_offset}"));
        ("Link", format!("<{}?{}>; rel=\"{rel}\"; type=\"{}\"", uri.path(), query.join("&"), accept.media_type()))
    };
    let mut links = Vec::new();
    if limit == 0 {
        return links;
    }
    if offset + limit < total {
        links.push(link("next", offset + limit));
    }
    if offset > 0 {
        links.push(link("prev", offset.saturating_sub(limit)));
    }
    links
}

/// Runs `work` within the configured query time budget (403 TooComplexQuery when exceeded).
pub async fn within_budget<T>(
    state: &AppState,
    work: impl std::future::Future<Output = NgsiResult<T>>,
) -> NgsiResult<T> {
    match tokio::time::timeout(state.limits.query_timeout, work).await {
        Ok(result) => result,
        Err(_) => Err(NgsiError::new(
            ErrorKind::TooComplexQuery,
            format!(
                "the query did not finish within {} ms; narrow it or lower limit",
                state.limits.query_timeout.as_millis()
            ),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsupported_retrieval_parameters_are_refused() {
        assert!(
            reject_unsupported(
                [
                    "type",
                    "q",
                    "attrs",
                    "options",
                    "pick",
                    "omit",
                    "lang",
                    "datasetId",
                    "orderBy",
                    "scopeQ",
                    "join",
                    "joinLevel"
                ],
                Some("keyValues,sysAttrs"),
                None
            )
            .is_ok()
        );
        for name in ["orderFrom", "containedBy"] {
            let err = reject_unsupported([name], None, None).unwrap_err();
            assert_eq!(err.kind, ErrorKind::OperationNotSupported, "{name}");
        }
        assert!(reject_unsupported([], Some("keyValues,entityMap"), None).is_err());
        assert!(reject_unsupported([], Some("concise"), Some("concise")).is_ok());
    }
}
