//! Distributed operations (clause 4.3.6), consumption side: Retrieve Entity and Query Entities
//! are forwarded to the Context Sources whose registrations match the request (clause 5.12)
//! and support the operation (clause 4.20), and what they return is merged with local data
//! (clause 4.5.5).
//!
//! A forwarded request carries the requester's @context in a Link header, the registration's
//! tenant and contextSourceInfo (clause 6.3.19), and a Via header naming this broker (clause
//! 6.3.18); a registration whose contextSourceAlias is already in the incoming Via is not
//! considered. `local=true` forwards nothing. A Context Source that fails or answers with
//! something that is not NGSI-LD is left out of the result and logged. EntityMaps are not
//! implemented, so a distributed query reads `offset + limit` entities from each source and
//! pages the merged result.

use crate::csr::Discovery;
use crate::error::{NgsiError, NgsiResult};
use crate::ld::LdContext;
use crate::model::entity::{self, Expanded};
use crate::model::vocab::{DATASET_ID, MODIFIED_AT, OBSERVED_AT};
use crate::query::QuerySpec;
use crate::state::AppState;
use axum::http::HeaderMap;
use serde_json::{Map, Value, json};

/// The operation groups of Table 4.20-2.
const GROUPS: [(&str, &[&str]); 5] = [
    (
        "federationOps",
        &[
            "retrieveEntity",
            "queryEntity",
            "queryBatch",
            "retrieveEntityTypes",
            "retrieveEntityTypeDetails",
            "retrieveEntityTypeInfo",
            "retrieveAttrTypes",
            "retrieveAttrTypeDetails",
            "retrieveAttrTypeInfo",
            "createSubscription",
            "updateSubscription",
            "retrieveSubscription",
            "querySubscription",
            "deleteSubscription",
            "retrieveEntityMap",
            "updateEntityMap",
            "deleteEntityMap",
            "createEntityMapQueryEntity",
            "retrieveContextSourceIdentity",
        ],
    ),
    (
        "associationOps",
        &[
            "retrieveEntity",
            "queryEntity",
            "queryBatch",
            "retrieveEntityTypes",
            "retrieveEntityTypeDetails",
            "retrieveEntityTypeInfo",
            "retrieveAttrTypes",
            "retrieveAttrTypeDetails",
            "retrieveAttrTypeInfo",
            "createSubscription",
            "updateSubscription",
            "retrieveSubscription",
            "querySubscription",
            "deleteSubscription",
            "retrieveContextSourceIdentity",
        ],
    ),
    ("updateOps", &["updateEntity", "updateAttrs", "replaceEntity", "replaceAttrs"]),
    ("retrieveOps", &["retrieveEntity", "queryEntity"]),
    (
        "redirectionOps",
        &[
            "createEntity",
            "updateEntity",
            "appendAttrs",
            "updateAttrs",
            "deleteAttrs",
            "deleteEntity",
            "mergeEntity",
            "replaceEntity",
            "replaceAttrs",
            "retrieveEntity",
            "queryEntity",
            "purgeEntity",
            "retrieveEntityTypes",
            "retrieveEntityTypeDetails",
            "retrieveEntityTypeInfo",
            "retrieveAttrTypes",
            "retrieveAttrTypeDetails",
            "retrieveAttrTypeInfo",
            "retrieveEntityMap",
            "updateEntityMap",
            "deleteEntityMap",
            "createEntityMapQueryEntity",
            "retrieveContextSourceIdentity",
        ],
    ),
];

/// The value of a contextSourceInfo pair that is taken from the triggering request (4.3.6.5).
const FROM_REQUEST: &str = "urn:ngsi-ld:request";

/// Headers that come from the registration or from HTTP itself and that contextSourceInfo
/// cannot override (clause 6.3.19).
const RESERVED_HEADERS: [&str; 8] =
    ["accept", "content-type", "content-length", "host", "link", "via", "ngsild-tenant", "transfer-encoding"];

/// The operation mode of a registration (Table 5.2.9-1, clause 4.3.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Inclusive,
    Exclusive,
    Redirect,
    Auxiliary,
}

fn strings(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(items)) => items.iter().filter_map(|v| v.as_str().map(str::to_string)).collect(),
        _ => Vec::new(),
    }
}

/// Whether a registration accepts an operation (clause 4.20; federationOps by default).
pub fn supports(reg: &Map<String, Value>, op: &str) -> bool {
    let mut offered = strings(reg.get("operations"));
    if offered.is_empty() {
        offered.push("federationOps".into());
    }
    offered.iter().any(|o| o == op || GROUPS.iter().any(|(group, ops)| group == o && ops.contains(&op)))
}

/// A registration that matches a request, holding only its matching RegistrationInfo elements.
#[derive(Debug, Clone)]
pub struct Target {
    reg: Map<String, Value>,
    pub mode: Mode,
    /// The operation the request is forwarded as.
    pub op: &'static str,
}

impl Target {
    pub(crate) fn id(&self) -> &str {
        self.reg.get("id").and_then(Value::as_str).unwrap_or_default()
    }

    /// Whether the registration accepts an operation (clause 4.20).
    pub(crate) fn accepts(&self, op: &str) -> bool {
        supports(&self.reg, op)
    }

    /// The registration with only the RegistrationInfo elements that offer entity `id` of
    /// `types` (IRIs; empty when the entity's types are unknown), each with only the EntityInfo
    /// elements that offer it; `None` when no element does. An element without entities offers
    /// every entity. What the registration offers for other entities, such as attributes
    /// registered for another type, is not this entity's concern (clause 4.3.6.1).
    pub(crate) fn narrowed(&self, id: &str, types: &[String]) -> Option<Target> {
        let mut kept = Vec::new();
        for info in self.infos() {
            let Some(entities) = info.get("entities").and_then(Value::as_array).filter(|e| !e.is_empty()) else {
                kept.push(info.clone());
                continue;
            };
            let offering: Vec<Value> = entities.iter().filter(|e| offers(e, id, types)).cloned().collect();
            if !offering.is_empty() {
                let mut info = info.clone();
                info["entities"] = Value::Array(offering);
                kept.push(info);
            }
        }
        if kept.is_empty() {
            return None;
        }
        let mut reg = self.reg.clone();
        reg.insert("information".into(), Value::Array(kept));
        Some(Target { reg, ..self.clone() })
    }

    /// The entity types (IRIs) the registration offers, `None` when one of its RegistrationInfo
    /// elements is not restricted to entities, so every type is offered. A forwarded request
    /// carries no other types (clause 4.3.6.1).
    pub(crate) fn offered_types(&self) -> Option<Vec<String>> {
        let infos = self.infos();
        let unrestricted =
            infos.iter().any(|i| i.get("entities").and_then(Value::as_array).is_none_or(|e| e.is_empty()));
        (!unrestricted).then(|| self.types())
    }

    /// The attribute IRIs the registration claims; `None` claims the whole entity.
    pub(crate) fn claims(&self) -> Option<Vec<String>> {
        self.attrs()
    }

    pub(crate) fn endpoint(&self) -> String {
        self.reg.get("endpoint").and_then(Value::as_str).unwrap_or_default().trim_end_matches('/').to_string()
    }

    fn infos(&self) -> Vec<&Value> {
        self.reg.get("information").and_then(Value::as_array).map(|a| a.iter().collect()).unwrap_or_default()
    }

    fn entity_infos(&self) -> Vec<&Value> {
        self.infos()
            .into_iter()
            .flat_map(|i| i.get("entities").and_then(Value::as_array).into_iter().flatten())
            .collect()
    }

    /// The registered entity ids, when every matching RegistrationInfo names its entities by id.
    fn ids(&self) -> Option<Vec<String>> {
        let infos = self.entity_infos();
        let ids: Vec<String> =
            infos.iter().filter_map(|e| e.get("id").and_then(Value::as_str).map(str::to_string)).collect();
        (!ids.is_empty() && ids.len() == infos.len()).then_some(ids)
    }

    /// The registered entity types (IRIs).
    fn types(&self) -> Vec<String> {
        let mut types: Vec<String> = Vec::new();
        for t in self.entity_infos().iter().flat_map(|e| strings(e.get("type"))) {
            if !types.contains(&t) {
                types.push(t);
            }
        }
        types
    }

    /// The registered attribute IRIs, when every matching RegistrationInfo lists some; `None`
    /// means all attributes.
    fn attrs(&self) -> Option<Vec<String>> {
        let mut all = Vec::new();
        for info in self.infos() {
            let names: Vec<String> =
                ["propertyNames", "relationshipNames"].iter().flat_map(|k| strings(info.get(*k))).collect();
            if names.is_empty() {
                return None;
            }
            all.extend(names);
        }
        (!all.is_empty()).then_some(all)
    }
}

/// Whether an EntityInfo (clause 5.2.8) offers entity `id` of `types` (IRIs; empty when unknown).
/// id takes precedence over idPattern; an EntityInfo of several types offers an entity of any.
fn offers(info: &Value, id: &str, types: &[String]) -> bool {
    let typed = types.is_empty() || strings(info.get("type")).iter().any(|t| types.contains(t));
    let identified = match (info.get("id").and_then(Value::as_str), info.get("idPattern").and_then(Value::as_str)) {
        (Some(registered), _) => registered == id,
        (None, Some(pattern)) => regex::Regex::new(pattern).is_ok_and(|p| p.is_match(id)),
        (None, None) => true,
    };
    typed && identified
}

fn mode_of(reg: &Map<String, Value>) -> Mode {
    match reg.get("mode").and_then(Value::as_str) {
        Some("exclusive") => Mode::Exclusive,
        Some("redirect") => Mode::Redirect,
        Some("auxiliary") => Mode::Auxiliary,
        _ => Mode::Inclusive,
    }
}

/// The pseudonyms in a Via header (IETF RFC 7230 clause 5.7.1): `1.1 alias (comment), ...`.
pub fn via(headers: &HeaderMap) -> Vec<String> {
    headers
        .get_all("Via")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|hop| hop.split_whitespace().nth(1).map(str::to_string))
        .collect()
}

/// The registrations of a tenant that match `discovery`, whatever operations they accept,
/// leaving out those already on the request's Via path (clause 5.12). A request whose Via path
/// already passed through this broker has looped back to it: 508 Loop Detected (clause 6.3.17).
pub fn candidates(
    state: &AppState,
    tenant: &str,
    discovery: &Discovery,
    headers: &HeaderMap,
) -> NgsiResult<Vec<Target>> {
    scan(state, tenant, discovery, headers).map(|(found, _)| found)
}

/// [`candidates`], with the ids of the matching registrations left out because the request
/// already passed through them (a registration loop).
fn scan(
    state: &AppState,
    tenant: &str,
    discovery: &Discovery,
    headers: &HeaderMap,
) -> NgsiResult<(Vec<Target>, Vec<String>)> {
    let visited = via(headers);
    if visited.contains(&state.alias) {
        return Err(NgsiError::new(
            crate::error::ErrorKind::LoopDetected,
            format!("the request already passed through {} (Via header)", state.alias),
        ));
    }
    let now = crate::temporal::parse_datetime(&entity::now_timestamp())?;
    let (mut found, mut looped) = (Vec::new(), Vec::new());
    for stored in state.store.sub_list(&crate::http::csources::store_key(tenant))? {
        let Some(reg) = stored.as_object() else { continue };
        if crate::csr::expired(reg, now) {
            continue;
        }
        let Some(matching) = discovery.filtered(reg) else { continue };
        let alias = reg.get("contextSourceAlias").and_then(Value::as_str);
        match alias.is_some_and(|a| visited.iter().any(|v| v == a)) {
            true => looped.push(reg.get("id").and_then(Value::as_str).unwrap_or_default().to_string()),
            false => found.push(Target { mode: mode_of(reg), reg: matching, op: "" }),
        }
    }
    Ok((found, looped))
}

/// The registrations that match `discovery` and accept one of `ops`, each with the first of
/// `ops` it accepts; a registration loop is reported as warning 199 (clause 6.3.17).
fn targets(
    state: &AppState,
    tenant: &str,
    discovery: &Discovery,
    ops: &[&'static str],
    headers: &HeaderMap,
    warnings: &mut Vec<String>,
) -> NgsiResult<Vec<Target>> {
    let (found, looped) = scan(state, tenant, discovery, headers)?;
    for id in looped {
        warnings.push(Warning::new(199, "registration loop, not asked".into()).value(&state.alias, &id));
    }
    Ok(found.into_iter().filter_map(|t| ops.iter().find(|op| t.accepts(op)).map(|op| Target { op, ..t })).collect())
}

/// The link to a context, as notifications send it.
fn link(state: &AppState, ctx: &LdContext) -> String {
    let url = ctx
        .single_iri()
        .map(str::to_string)
        .unwrap_or_else(|| format!("{}/ngsi-ld/v1/jsonldContexts/{}", state.base_url, ctx.served_id()));
    format!("<{url}>; rel=\"http://www.w3.org/ns/json-ld#context\"; type=\"application/ld+json\"")
}

/// A request to a Context Source with the headers of clauses 6.3.18 and 6.3.19.
pub(crate) fn request(
    state: &AppState,
    method: reqwest::Method,
    url: &str,
    target: &Target,
    ctx: &LdContext,
    incoming: &HeaderMap,
) -> reqwest::RequestBuilder {
    let mut accept = "application/json".to_string();
    let mut link_header = link(state, ctx);
    let mut extra = Vec::new();
    for pair in target.reg.get("contextSourceInfo").and_then(Value::as_array).into_iter().flatten() {
        let (Some(key), Some(value)) =
            (pair.get("key").and_then(Value::as_str), pair.get("value").and_then(Value::as_str))
        else {
            continue;
        };
        let value = match value {
            FROM_REQUEST => match incoming.get(key).and_then(|v| v.to_str().ok()) {
                Some(v) => v.to_string(),
                None => continue,
            },
            v => v.to_string(),
        };
        match key {
            "jsonldContext" => {
                link_header =
                    format!("<{value}>; rel=\"http://www.w3.org/ns/json-ld#context\"; type=\"application/ld+json\"")
            }
            "accept" if value == "application/json" || value == "application/ld+json" => accept = value,
            "contentType" | "ngsildConformance" | "accept" => {}
            k if RESERVED_HEADERS.contains(&k.to_ascii_lowercase().as_str()) => {}
            k => extra.push((k.to_string(), value)),
        }
    }
    let hop = format!("1.1 {}", state.alias);
    let via = match incoming.get("Via").and_then(|v| v.to_str().ok()) {
        Some(prior) => format!("{prior}, {hop}"),
        None => hop,
    };
    let mut builder =
        state.http.request(method, url).header("Accept", accept).header("Link", link_header).header("Via", via);
    if let Some(tenant) = target.reg.get("tenant").and_then(Value::as_str) {
        builder = builder.header("NGSILD-Tenant", tenant);
    }
    for (k, v) in extra {
        builder = builder.header(k, v);
    }
    builder
}

/// The entities of a Context Source response, expanded with the @context they come with (or
/// the one the request was sent with). Entities that are not valid NGSI-LD are left out.
async fn entities_of(
    state: &AppState,
    response: reqwest::Response,
    sent: &LdContext,
) -> Result<Vec<Expanded>, Warning> {
    let status = response.status();
    // No data and 404 is not abnormal (clause 6.3.17).
    if status == reqwest::StatusCode::NOT_FOUND {
        return Ok(Vec::new());
    }
    if !status.is_success() {
        return Err(Warning::new(299, format!("answered {status}")));
    }
    let linked = response
        .headers()
        .get("Link")
        .and_then(|v| v.to_str().ok())
        .and_then(|l| l.split(';').next())
        .map(|t| t.trim().trim_start_matches('<').trim_end_matches('>').to_string());
    let invalid = |why: String| Warning::new(111, why);
    let body: Value =
        response.json().await.map_err(|e| invalid(format!("answered something that is not JSON: {e}")))?;
    let items = match body {
        Value::Array(items) => items,
        item @ Value::Object(_) => vec![item],
        _ => return Err(invalid("did not answer with entities".into())),
    };
    let mut out = Vec::new();
    for item in items {
        let Value::Object(map) = item else { return Err(invalid("answered an item that is not an entity".into())) };
        let ctx = match (map.get("@context"), &linked) {
            (Some(inline), _) => state.ld.context(Some(inline)),
            (None, Some(url)) => state.ld.context(Some(&json!(url))),
            (None, None) => Ok(sent.clone()),
        }
        .map_err(|e| invalid(format!("answered with an unusable @context: {}", e.detail)))?;
        // Invalid non-NGSI-LD payloads are rejected and not incorporated (clause 6.3.17).
        let entity = crate::service::expand_entity(state, &map, &ctx).await;
        out.push(entity.map_err(|e| invalid(format!("answered an entity that is not valid NGSI-LD: {}", e.detail)))?);
    }
    Ok(out)
}

/// An NGSILD-Warning (clause 6.3.17, Table 6.3.17-1): 111 for an invalid payload, 199 for no
/// answer in time, 299 for an error answer.
#[derive(Debug, Clone)]
pub struct Warning {
    code: u16,
    text: String,
}

impl Warning {
    fn new(code: u16, text: String) -> Self {
        Self { code, text }
    }

    /// The warning-value of IETF RFC 7234, section 5.5, added by this broker (`agent`) about the
    /// registration `id`.
    fn value(&self, agent: &str, id: &str) -> String {
        let text: String = format!("registration {id}: {}", self.text)
            .chars()
            .map(|c| if c.is_ascii_graphic() && c != '"' && c != '\\' { c } else { ' ' })
            .collect();
        format!("{} {agent} \"{text}\"", self.code)
    }
}

/// What the Context Sources answered: the entities, with the mode of the registration they came
/// through, and an NGSILD-Warning value for each source that failed.
#[derive(Default)]
pub struct Remote {
    pub parts: Vec<(Mode, Expanded)>,
    pub warnings: Vec<String>,
}

/// Sends a request and reads the entities it answers with; a failure yields none and a warning.
async fn fetch(
    state: &AppState,
    target: &Target,
    builder: reqwest::RequestBuilder,
    ctx: &LdContext,
    warnings: &mut Vec<String>,
) -> Vec<Expanded> {
    let outcome = match builder.send().await {
        Ok(response) => entities_of(state, response, ctx).await,
        Err(e) if e.is_timeout() => Err(Warning::new(199, "no answer in time".into())),
        Err(e) => Err(Warning::new(199, format!("no answer: {e}"))),
    };
    outcome.unwrap_or_else(|w| {
        tracing::warn!(endpoint = %target.endpoint(), warning = %w.text, "distributed operation failed");
        warnings.push(w.value(&state.alias, target.id()));
        Vec::new()
    })
}

async fn compact_all(state: &AppState, iris: &[String], ctx: &LdContext) -> NgsiResult<Vec<String>> {
    let mut out = Vec::new();
    for iri in iris {
        out.push(state.ld.compact_iri(iri, ctx).await?);
    }
    Ok(out)
}

/// What a forwarded query or retrieval asks for: the requested selection narrowed to what the
/// registration offers (clause 4.3.6.1: the registration parameters are respected).
struct Selection {
    ids: Vec<String>,
    id_pattern: Option<String>,
    types: Option<String>,
    attrs: Vec<String>,
}

async fn selection(
    state: &AppState,
    target: &Target,
    requested: Selection,
    requested_attr_iris: &[String],
    ctx: &LdContext,
) -> NgsiResult<Option<Selection>> {
    let mut out = requested;
    if out.ids.is_empty()
        && out.id_pattern.is_none()
        && let Some(ids) = target.ids()
    {
        out.ids = ids;
    }
    if out.types.is_none() {
        let types = target.types();
        if !types.is_empty() {
            out.types = Some(compact_all(state, &types, ctx).await?.join(","));
        }
    }
    if let Some(offered) = target.attrs() {
        let wanted: Vec<String> = if requested_attr_iris.is_empty() {
            offered
        } else {
            requested_attr_iris.iter().filter(|a| offered.contains(a)).cloned().collect()
        };
        if wanted.is_empty() {
            return Ok(None);
        }
        out.attrs = compact_all(state, &wanted, ctx).await?;
    }
    Ok(Some(out))
}

/// The entities a target holds for a selection, by the operation the target accepts.
async fn query_target(
    state: &AppState,
    target: &Target,
    selection: &Selection,
    extra: &[(&str, String)],
    ctx: &LdContext,
    incoming: &HeaderMap,
    warnings: &mut Vec<String>,
) -> Vec<Expanded> {
    let base = target.endpoint();
    if target.op == "queryBatch" {
        let mut entity = Map::new();
        if !selection.ids.is_empty() {
            entity.insert("id".into(), json!(selection.ids.join(",")));
        }
        if let Some(p) = &selection.id_pattern {
            entity.insert("idPattern".into(), json!(p));
        }
        if let Some(t) = &selection.types {
            entity.insert("type".into(), json!(t));
        }
        let mut body = json!({"type": "Query", "entities": [entity]});
        if !selection.attrs.is_empty() {
            body["attrs"] = json!(selection.attrs);
        }
        for (k, v) in extra {
            if matches!(*k, "q" | "expandValues") {
                body[*k] = json!(v);
            }
        }
        let url = format!("{base}/ngsi-ld/v1/entityOperations/query");
        let builder = request(state, reqwest::Method::POST, &url, target, ctx, incoming).json(&body);
        return fetch(state, target, builder, ctx, warnings).await;
    }
    let mut pairs: Vec<(&str, String)> = Vec::new();
    if !selection.ids.is_empty() {
        pairs.push(("id", selection.ids.join(",")));
    }
    if let Some(p) = &selection.id_pattern {
        pairs.push(("idPattern", p.clone()));
    }
    if let Some(t) = &selection.types {
        pairs.push(("type", t.clone()));
    }
    if !selection.attrs.is_empty() {
        pairs.push(("attrs", selection.attrs.join(",")));
    }
    pairs.extend(extra.iter().cloned());
    let url = format!("{base}/ngsi-ld/v1/entities");
    let builder = request(state, reqwest::Method::GET, &url, target, ctx, incoming).query(&pairs);
    fetch(state, target, builder, ctx, warnings).await
}

/// The filters of a query that are forwarded as they are: q with expandValues, the geo-query and
/// scopeQ.
fn filters(spec: &QuerySpec) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    if let Some(q) = &spec.q {
        out.push(("q", q.clone()));
        // The values q compares are expanded with the same @context at the source (clause 4.9).
        if !spec.expand_values.is_empty() {
            out.push(("expandValues", spec.expand_values.join(",")));
        }
    }
    if let Some(geo) = &spec.geo {
        out.push(("georel", geo.georel.clone()));
        out.push(("geometry", geo.geometry.clone()));
        out.push(("coordinates", geo.coordinates.to_string()));
        if let Some(p) = &geo.geoproperty {
            out.push(("geoproperty", p.clone()));
        }
    }
    if let Some(s) = &spec.scope_q {
        out.push(("scopeQ", s.clone()));
    }
    out
}

/// The registration query of a request.
pub(crate) async fn discovery(state: &AppState, spec: &QuerySpec, ctx: &LdContext) -> NgsiResult<Discovery> {
    let filter = crate::query::compile(spec, &state.ld, ctx).await?;
    let attrs = filter.attrs.clone().unwrap_or_default();
    Ok(Discovery { filter, attrs, time: None, csf: None })
}

/// Whether any Context Source Registration that answers queries concerns `spec`, its `q` aside;
/// nothing is sent to a source.
pub async fn concerns_sources(
    state: &AppState,
    incoming: &HeaderMap,
    tenant: &str,
    spec: &QuerySpec,
    ctx: &LdContext,
) -> NgsiResult<bool> {
    if spec.local {
        return Ok(false);
    }
    let without_q = QuerySpec { q: None, ..spec.clone() };
    let mut warnings = Vec::new();
    let ops = ["queryEntity", "queryBatch"];
    let found = targets(state, tenant, &discovery(state, &without_q, ctx).await?, &ops, incoming, &mut warnings)?;
    Ok(!found.is_empty() || !warnings.is_empty())
}

/// Entities from the Context Sources a query concerns, with the mode of the registration they
/// came through; `None` when no registration matches. Each source is asked for `want` entities.
pub async fn query(
    state: &AppState,
    incoming: &HeaderMap,
    tenant: &str,
    spec: &QuerySpec,
    ctx: &LdContext,
    want: usize,
) -> NgsiResult<Option<Remote>> {
    if spec.local {
        return Ok(None);
    }
    let mut warnings = Vec::new();
    let ops = ["queryEntity", "queryBatch"];
    let found = targets(state, tenant, &discovery(state, spec, ctx).await?, &ops, incoming, &mut warnings)?;
    if found.is_empty() && warnings.is_empty() {
        return Ok(None);
    }
    let mut attr_iris = Vec::new();
    for a in &spec.attrs {
        attr_iris.push(state.ld.expand_term(a, ctx).await?);
    }
    let mut extra = filters(spec);
    extra.push(("limit", want.clamp(1, state.limits.max_limit).to_string()));
    let selectors = if spec.selectors.is_empty() { vec![Default::default()] } else { spec.selectors.clone() };
    let mut out = Remote { parts: Vec::new(), warnings };
    // The requests name the inline @context by URL, also where no name was expanded with it.
    if !found.is_empty() {
        crate::http::common::check_inline_context(state, ctx).await?;
    }
    for target in &found {
        for selector in &selectors {
            let requested = Selection {
                ids: selector.ids.clone(),
                // An EntitySelector's identifiers take precedence over its idPattern (Table
                // 5.2.33-1), so the request is forwarded with the identifiers alone; GET's flat
                // `id` and `idPattern` both apply (clause 5.7.2.4) and are forwarded together.
                id_pattern: selector.id_pattern.clone().filter(|_| !selector.id_precedence || selector.ids.is_empty()),
                types: selector.types.clone(),
                attrs: spec.attrs.clone(),
            };
            let Some(selection) = selection(state, target, requested, &attr_iris, ctx).await? else { continue };
            for e in query_target(state, target, &selection, &extra, ctx, incoming, &mut out.warnings).await {
                out.parts.push((target.mode, e));
            }
        }
    }
    Ok(Some(out))
}

/// The entity `id` as the Context Sources that register it hold it, with the mode of each
/// registration.
pub async fn retrieve(
    state: &AppState,
    incoming: &HeaderMap,
    tenant: &str,
    id: &str,
    attrs: &[String],
    ctx: &LdContext,
) -> NgsiResult<Remote> {
    let spec = QuerySpec {
        selectors: vec![crate::query::SelectorSpec { ids: vec![id.to_string()], ..Default::default() }],
        attrs: attrs.to_vec(),
        ..Default::default()
    };
    let ops = ["retrieveEntity", "queryEntity", "queryBatch"];
    let mut warnings = Vec::new();
    let found = targets(state, tenant, &discovery(state, &spec, ctx).await?, &ops, incoming, &mut warnings)?;
    let mut attr_iris = Vec::new();
    for a in attrs {
        attr_iris.push(state.ld.expand_term(a, ctx).await?);
    }
    let mut out = Remote { parts: Vec::new(), warnings };
    for target in &found {
        let requested = Selection { ids: vec![id.to_string()], id_pattern: None, types: None, attrs: attrs.to_vec() };
        let Some(selection) = selection(state, target, requested, &attr_iris, ctx).await? else { continue };
        let entities = if target.op == "retrieveEntity" {
            let mut pairs: Vec<(&str, String)> = Vec::new();
            if !selection.attrs.is_empty() {
                pairs.push(("attrs", selection.attrs.join(",")));
            }
            let url = format!("{}/ngsi-ld/v1/entities/{id}", target.endpoint());
            let builder = request(state, reqwest::Method::GET, &url, target, ctx, incoming).query(&pairs);
            fetch(state, target, builder, ctx, &mut out.warnings).await
        } else {
            query_target(state, target, &selection, &[], ctx, incoming, &mut out.warnings).await
        };
        out.parts.extend(
            entities.into_iter().filter(|e| e.get("@id").and_then(Value::as_str) == Some(id)).map(|e| (target.mode, e)),
        );
    }
    Ok(out)
}

/// The time of an instance's sub-property (observedAt, modifiedAt), in microseconds.
fn time_of(instance: &Value, key: &str) -> Option<i64> {
    let text = instance.get(key)?.as_array()?.first()?.get("@value")?.as_str()?;
    crate::temporal::parse_datetime(text).ok()
}

/// Whether `candidate` is more current than `held` (clause 4.5.5.3): the most recent observedAt,
/// otherwise the most recent modifiedAt; without either, the held instance stays.
fn more_current(candidate: &Value, held: &Value) -> bool {
    for key in [OBSERVED_AT, MODIFIED_AT] {
        if let (Some(c), Some(h)) = (time_of(candidate, key), time_of(held, key)) {
            return c > h;
        }
    }
    false
}

/// Merges an entity received from a Context Source into `base` (clause 4.5.5): types and
/// scopes are united; each attribute instance is added, or replaces the instance of the same
/// datasetId when it is more current. From an auxiliary registration only attributes `base`
/// does not have are added.
pub fn merge(base: &mut Expanded, remote: Expanded, auxiliary: bool) {
    for (key, value) in remote {
        if key == "@id" {
            continue;
        }
        if key == "@type" || key == "https://uri.etsi.org/ngsi-ld/scope" {
            let held = base.entry(key).or_insert_with(|| json!([]));
            if let (Value::Array(held), Value::Array(new)) = (held, value) {
                for v in new {
                    if !held.contains(&v) {
                        held.push(v);
                    }
                }
            }
            continue;
        }
        if entity::is_entity_member(&key) {
            base.entry(key).or_insert(value);
            continue;
        }
        let Value::Array(instances) = value else { continue };
        if auxiliary && base.contains_key(&key) {
            continue;
        }
        let held = base.entry(key).or_insert_with(|| json!([]));
        let Value::Array(held) = held else { continue };
        for instance in instances {
            let dataset = |i: &Value| i.get(DATASET_ID).cloned();
            match held.iter_mut().find(|h| dataset(h) == dataset(&instance)) {
                Some(h) if more_current(&instance, h) => *h = instance,
                Some(_) => {}
                None => held.push(instance),
            }
        }
    }
}

/// An entity assembled from its local part (if any) and the parts Context Sources returned:
/// non-auxiliary parts first, auxiliary ones only for what is still missing.
pub fn assemble(local: Option<Expanded>, remote: Vec<(Mode, Expanded)>) -> Option<Expanded> {
    let (auxiliary, primary): (Vec<_>, Vec<_>) = remote.into_iter().partition(|(m, _)| *m == Mode::Auxiliary);
    let mut parts = primary.into_iter().chain(auxiliary);
    let mut out = match local {
        Some(e) => e,
        None => parts.next()?.1,
    };
    for (mode, part) in parts {
        merge(&mut out, part, mode == Mode::Auxiliary);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(v: Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap()
    }

    const SPEED: &str = "https://example.org/speed";

    fn speed(value: f64, dataset: Option<&str>, observed: Option<&str>) -> Value {
        let mut i = json!({"@type": ["https://uri.etsi.org/ngsi-ld/Property"],
            "https://uri.etsi.org/ngsi-ld/hasValue": [{"@value": value}]});
        if let Some(d) = dataset {
            i[DATASET_ID] = json!([{"@id": d}]);
        }
        if let Some(t) = observed {
            i[OBSERVED_AT] = json!([{"@value": t, "@type": "https://uri.etsi.org/ngsi-ld/DateTime"}]);
        }
        i
    }

    #[test]
    fn operations_default_to_federation_ops_and_groups_expand() {
        assert!(supports(&map(json!({})), "queryEntity"));
        assert!(!supports(&map(json!({})), "createEntity"));
        assert!(supports(&map(json!({"operations": ["redirectionOps"]})), "deleteEntity"));
        assert!(supports(&map(json!({"operations": ["queryBatch"]})), "queryBatch"));
        assert!(!supports(&map(json!({"operations": ["queryBatch"]})), "queryEntity"));
    }

    #[test]
    fn via_lists_the_pseudonyms() {
        let mut headers = HeaderMap::new();
        headers.insert("Via", "1.1 broker-a, HTTP/1.1 broker-b (Antares)".parse().unwrap());
        assert_eq!(via(&headers), ["broker-a", "broker-b"]);
    }

    #[test]
    fn instances_merge_by_dataset_and_recency() {
        let mut base = map(json!({"@id": "urn:x", "@type": ["https://example.org/Car"],
            SPEED: [speed(1.0, None, Some("2026-01-01T00:00:00Z"))]}));
        let remote = map(json!({"@id": "urn:x", "@type": ["https://example.org/Vehicle"],
            SPEED: [speed(2.0, None, Some("2026-01-02T00:00:00Z")), speed(3.0, Some("urn:ds:gps"), None)]}));
        merge(&mut base, remote, false);
        let held = base[SPEED].as_array().unwrap();
        assert_eq!(held.len(), 2);
        assert_eq!(held[0], speed(2.0, None, Some("2026-01-02T00:00:00Z")), "the more recent observation wins");
        assert_eq!(base["@type"].as_array().unwrap().len(), 2);
        let older = map(json!({"@id": "urn:x", SPEED: [speed(9.0, None, Some("2025-01-01T00:00:00Z"))]}));
        merge(&mut base, older, false);
        assert_eq!(base[SPEED][0], speed(2.0, None, Some("2026-01-02T00:00:00Z")));
        let aux = map(json!({"@id": "urn:x", SPEED: [speed(5.0, Some("urn:ds:other"), None)],
            "https://example.org/brand": [speed(7.0, None, None)]}));
        merge(&mut base, aux, true);
        assert_eq!(base[SPEED].as_array().unwrap().len(), 2, "auxiliary data never adds to a held attribute");
        assert!(base.contains_key("https://example.org/brand"));
    }

    #[test]
    fn an_entity_is_assembled_from_remote_parts_alone() {
        let part = map(json!({"@id": "urn:x", "@type": ["T"], SPEED: [speed(1.0, None, None)]}));
        let aux = map(json!({"@id": "urn:x", "@type": ["T"], SPEED: [speed(2.0, None, None)]}));
        let whole = assemble(None, vec![(Mode::Auxiliary, aux), (Mode::Redirect, part)]).unwrap();
        assert_eq!(whole[SPEED], json!([speed(1.0, None, None)]), "primary data first, auxiliary only fills gaps");
        assert!(assemble(None, Vec::new()).is_none());
    }
}
