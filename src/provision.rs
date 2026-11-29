//! Distributed operations, provision side (clause 4.3.6): the single-entity provision operations
//! are forwarded to the Context Sources whose registrations match the entity (clause 5.12), as
//! clauses 5.6.1.4 to 5.6.6.4 and 5.6.17.4 to 5.6.19.4 describe; [`batch`] does the same for the
//! batch operations.
//!
//! Exclusive and redirect registrations claim the attributes they register (the whole entity
//! when they register none): those attributes go to the registered endpoint and are not
//! processed locally. Inclusive registrations receive what remains, which is also processed
//! locally. Auxiliary registrations take no writes (clause 6.3.17). A claiming registration that
//! does not accept the operation makes its part fail with Conflict, except for Delete Entity,
//! where it simply takes no part (see docs/COMPATIBILITY.md). When some parts succeed and others
//! fail, the answer is 207 with a BatchOperationResult (entity operations) or an UpdateResult
//! (attribute operations).

pub mod batch;

use crate::error::{ErrorKind, NgsiError, NgsiResult};
use crate::forward::{self, Mode, Target};
use crate::ld::LdContext;
use crate::model::entity::{self, Expanded};
use crate::query::{QuerySpec, SelectorSpec};
use crate::state::AppState;
use axum::http::HeaderMap;
use serde_json::{Map, Value, json};
use std::collections::HashMap;

/// How a write splits between the Context Sources and local storage.
pub struct Plan {
    /// Registrations the write goes to, with the attribute IRIs each receives.
    sends: Vec<(Target, Vec<String>)>,
    /// Ids of claiming registrations that do not accept the operation.
    refused: Vec<String>,
    /// Attribute IRIs no exclusive or redirect registration claims, processed locally.
    pub local: Vec<String>,
    /// An exclusive or redirect registration claims the whole entity.
    pub whole: bool,
    /// An exclusive or redirect registration claims part of the entity, which may then be
    /// absent locally without that being an error.
    pub proxied: bool,
}

/// What became of the parts of a write.
#[derive(Default)]
pub struct Outcome {
    pub done: usize,
    /// Failed parts: the registration (or the entity id, for the local part) and the error.
    pub failed: Vec<(String, NgsiError)>,
}

/// The types of an entity held locally, if any.
pub fn local_types(state: &AppState, tenant: &str, id: &str) -> NgsiResult<Vec<String>> {
    Ok(state
        .store
        .get(tenant, id)?
        .and_then(|e| e.get("@type").and_then(Value::as_array).cloned())
        .map(|t| t.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .unwrap_or_default())
}

/// The split of a write of `attrs` (IRIs; empty for a whole-entity operation) on entity `id`;
/// `None` when no registration concerns it.
#[allow(clippy::too_many_arguments)]
pub async fn plan(
    state: &AppState,
    headers: &HeaderMap,
    tenant: &str,
    id: &str,
    types: &[String],
    attrs: &[String],
    op: &str,
    ctx: &LdContext,
) -> NgsiResult<Option<Plan>> {
    plan_any(state, headers, tenant, id, types, attrs, &[op], ctx).await
}

/// [`plan`] for a registration that accepts any of `ops`.
#[allow(clippy::too_many_arguments)]
async fn plan_any(
    state: &AppState,
    headers: &HeaderMap,
    tenant: &str,
    id: &str,
    types: &[String],
    attrs: &[String],
    ops: &[&str],
    ctx: &LdContext,
) -> NgsiResult<Option<Plan>> {
    let spec = QuerySpec {
        selectors: vec![SelectorSpec { ids: vec![id.to_string()], ..Default::default() }],
        ..Default::default()
    };
    let discovery = forward::discovery(state, &spec, ctx).await?;
    let found: Vec<Target> = forward::candidates(state, tenant, &discovery, headers)?
        .into_iter()
        .filter(|t| t.mode != Mode::Auxiliary)
        .filter_map(|t| t.narrowed(id, types))
        .collect();
    if found.is_empty() {
        return Ok(None);
    }
    let mut plan = Plan { sends: Vec::new(), refused: Vec::new(), local: attrs.to_vec(), whole: false, proxied: false };
    let (proxied, inclusive): (Vec<_>, Vec<_>) =
        found.into_iter().partition(|t| matches!(t.mode, Mode::Exclusive | Mode::Redirect));
    for target in proxied {
        let claimed: Vec<String> = match target.claims() {
            None => {
                plan.whole = true;
                attrs.to_vec()
            }
            Some(registered) => {
                let claimed: Vec<String> = attrs.iter().filter(|a| registered.contains(a)).cloned().collect();
                if claimed.is_empty() && !attrs.is_empty() {
                    continue;
                }
                claimed
            }
        };
        plan.local.retain(|a| !claimed.contains(a));
        plan.proxied = true;
        if ops.iter().any(|op| target.accepts(op)) {
            plan.sends.push((target, claimed));
        } else {
            plan.refused.push(target.id().to_string());
        }
    }
    for target in inclusive.into_iter().filter(|t| ops.iter().any(|op| t.accepts(op))) {
        let part: Vec<String> = match target.claims() {
            None => plan.local.clone(),
            Some(registered) => plan.local.iter().filter(|a| registered.contains(a)).cloned().collect(),
        };
        if part.is_empty() && !attrs.is_empty() {
            continue;
        }
        plan.sends.push((target, part));
    }
    Ok(Some(plan))
}

/// Sends one forwarded write; a 2xx answer is success.
#[allow(clippy::too_many_arguments)]
async fn send(
    state: &AppState,
    target: &Target,
    method: reqwest::Method,
    url: &str,
    ctx: &LdContext,
    headers: &HeaderMap,
    body: Option<&Value>,
    query: &[(String, String)],
) -> NgsiResult<()> {
    exchange(state, target, method, url, ctx, headers, body, query).await.map(|_| ())
}

/// Sends one forwarded request; a 2xx answer comes back with its status and JSON body (Null
/// when there is none).
#[allow(clippy::too_many_arguments)]
async fn exchange(
    state: &AppState,
    target: &Target,
    method: reqwest::Method,
    url: &str,
    ctx: &LdContext,
    headers: &HeaderMap,
    body: Option<&Value>,
    query: &[(String, String)],
) -> NgsiResult<(reqwest::StatusCode, Value)> {
    let mut builder = forward::request(state, method, url, target, ctx, headers).query(query);
    if let Some(body) = body {
        builder = builder.json(body);
    }
    match builder.send().await {
        Ok(r) if r.status().is_success() => {
            let status = r.status();
            Ok((status, r.json().await.unwrap_or(Value::Null)))
        }
        Ok(r) => Err(failure(target, r.status())),
        Err(e) => Err(unreachable(target, &e)),
    }
}

/// The attributes of `part` a source answering 207 did not update, with the reason it gives
/// (its UpdateResult, clause 5.2.18, names them by term or IRI).
fn not_updated(
    answer: &Value,
    keys: &HashMap<String, String>,
    part: &[String],
    endpoint: &str,
) -> Vec<(String, String)> {
    let iri = |name: &str| keys.get(name).cloned().unwrap_or_else(|| name.to_string());
    let updated: Vec<String> = answer
        .get("updated")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(iri)
        .collect();
    let reasons: HashMap<String, String> = answer
        .get("notUpdated")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|n| Some((iri(n.get("attributeName")?.as_str()?), n.get("reason")?.as_str()?.to_string())))
        .collect();
    part.iter()
        .filter(|a| !updated.contains(a))
        .map(|a| (a.clone(), reasons.get(a).cloned().unwrap_or_else(|| format!("{endpoint} did not update it"))))
        .collect()
}

/// The error for a Context Source answer that is not a success (clause 6.3.17).
fn failure(target: &Target, status: reqwest::StatusCode) -> NgsiError {
    match status {
        reqwest::StatusCode::NOT_FOUND => NgsiError::not_found(format!("{} answered 404", target.endpoint())),
        reqwest::StatusCode::CONFLICT => {
            NgsiError::new(ErrorKind::Conflict, format!("{} answered 409", target.endpoint()))
        }
        _ => NgsiError::new(ErrorKind::BadGateway, format!("{} answered {status}", target.endpoint())),
    }
}

/// The error for a Context Source that could not be reached or did not answer in time.
fn unreachable(target: &Target, e: &reqwest::Error) -> NgsiError {
    match e.is_timeout() {
        true => NgsiError::new(ErrorKind::GatewayTimeout, format!("{} did not answer in time", target.endpoint())),
        false => NgsiError::new(ErrorKind::BadGateway, format!("{}: {e}", target.endpoint())),
    }
}

/// The IRI of each attribute member of a payload.
async fn keys(state: &AppState, object: &Map<String, Value>, ctx: &LdContext) -> NgsiResult<HashMap<String, String>> {
    let mut out = HashMap::new();
    for key in object.keys().filter(|k| !matches!(k.as_str(), "id" | "@id" | "type" | "@type" | "@context" | "scope")) {
        out.insert(key.clone(), state.ld.expand_term(key, ctx).await?);
    }
    Ok(out)
}

/// The entity types a payload names, as (term, IRI) pairs.
pub(crate) async fn type_terms(
    state: &AppState,
    object: &Map<String, Value>,
    ctx: &LdContext,
) -> NgsiResult<Vec<(String, String)>> {
    let named = object.get("type").or_else(|| object.get("@type"));
    let terms: Vec<&str> = match named {
        Some(Value::String(t)) => vec![t.as_str()],
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    let mut out = Vec::with_capacity(terms.len());
    for term in terms {
        out.push((term.to_string(), state.ld.expand_term(term, ctx).await?));
    }
    Ok(out)
}

/// The payload `target` receives: the attributes in `part`, the id and scope, and, for an entity
/// payload, of its types (`types`, from [`type_terms`]) only those the registration offers, so that a source
/// registered for some types is not sent others (clause 4.3.6.1). The type member is left out
/// when the registration offers none of them.
fn subset(
    object: &Map<String, Value>,
    keys: &HashMap<String, String>,
    part: &[String],
    types: Option<&[(String, String)]>,
    target: &Target,
) -> Value {
    // Sources are sent the normalized representation, which they all support (clause 4.3.6.1).
    let object = match types {
        Some(_) => crate::concise::entity(object),
        None => object.clone(),
    };
    let mut kept: Map<String, Value> = object
        .into_iter()
        .filter(|(k, _)| match keys.get(k) {
            Some(iri) => part.contains(iri),
            None => k.as_str() != "@context",
        })
        .collect();
    if let (Some(types), Some(offered)) = (types, target.offered_types()) {
        let member = if kept.contains_key("type") { "type" } else { "@type" };
        if kept.contains_key(member) {
            let terms: Vec<Value> = types
                .iter()
                .filter(|(_, iri)| offered.contains(iri))
                .map(|(term, _)| Value::String(term.clone()))
                .collect();
            match terms.len() {
                0 => kept.remove(member),
                1 => kept.insert(member.into(), terms[0].clone()),
                _ => kept.insert(member.into(), Value::Array(terms)),
            };
        }
    }
    Value::Object(kept)
}

fn refusals(plan: &Plan, op: &str, outcome: &mut Outcome) {
    for id in &plan.refused {
        outcome
            .failed
            .push((id.clone(), NgsiError::new(ErrorKind::Conflict, format!("registration {id} does not accept {op}"))));
    }
}

/// Records a deletion part. Data an exclusive or redirect registration claims may be held at
/// only one of the places asked, so its absence is counted, not reported (`tolerated`); with
/// inclusive registrations the data is expected both locally and at the source, so its absence
/// is a failed part (ETSI D002_02_01_inc, D002_02_02_inc).
fn absent(outcome: &mut Outcome, missing: &mut usize, who: &str, result: NgsiResult<()>, tolerated: bool) {
    match result {
        Err(e) if tolerated && e.kind == ErrorKind::ResourceNotFound => *missing += 1,
        result => record(outcome, who, result),
    }
}

fn record(outcome: &mut Outcome, who: &str, result: NgsiResult<()>) {
    match result {
        Ok(()) => outcome.done += 1,
        Err(e) => outcome.failed.push((who.to_string(), e)),
    }
}

/// The BatchOperationResult of a partially successful entity operation (clause 5.2.16).
pub fn batch_result(id: &str, outcome: &Outcome) -> Value {
    let errors: Vec<Value> = outcome
        .failed
        .iter()
        .map(|(who, e)| {
            let mut error = json!({"entityId": id, "error": e.to_json()});
            if who != id {
                error["registrationId"] = json!(who);
            }
            error
        })
        .collect();
    json!({"success": [id], "errors": errors})
}

/// Create Entity over the registrations that claim it (clause 5.6.1.4).
pub async fn create(
    state: &AppState,
    headers: &HeaderMap,
    tenant: &str,
    object: &Map<String, Value>,
    ctx: &LdContext,
    expanded: Expanded,
    plan: Plan,
) -> NgsiResult<Outcome> {
    let id = expanded.get("@id").and_then(Value::as_str).unwrap_or_default().to_string();
    let keys = keys(state, object, ctx).await?;
    let types = type_terms(state, object, ctx).await?;
    let mut outcome = Outcome::default();
    for (target, part) in &plan.sends {
        let url = format!("{}/ngsi-ld/v1/entities", target.endpoint());
        let body = subset(object, &keys, part, Some(&types), target);
        record(
            &mut outcome,
            target.id(),
            send(state, target, reqwest::Method::POST, &url, ctx, headers, Some(&body), &[]).await,
        );
    }
    refusals(&plan, "createEntity", &mut outcome);
    let attrs: Vec<String> = entity::attribute_names(&expanded).cloned().collect();
    let claimed_some = plan.local.len() < attrs.len();
    if !plan.whole && (!plan.local.is_empty() || !claimed_some) {
        let local: Expanded =
            expanded.into_iter().filter(|(k, _)| entity::is_entity_member(k) || plan.local.contains(k)).collect();
        record(&mut outcome, &id, crate::service::create(state, tenant, local).await.map(|_| ()));
    }
    Ok(outcome)
}

/// Delete Entity over the registrations of the entity (clause 5.6.6.4). Missing everywhere is
/// ResourceNotFound.
pub async fn delete(
    state: &AppState,
    headers: &HeaderMap,
    tenant: &str,
    id: &str,
    ctx: &LdContext,
    plan: Plan,
) -> NgsiResult<Outcome> {
    let mut outcome = Outcome::default();
    let mut missing = 0;
    for (target, _) in &plan.sends {
        let url = format!("{}/ngsi-ld/v1/entities/{id}", target.endpoint());
        let result = send(state, target, reqwest::Method::DELETE, &url, ctx, headers, None, &[]).await;
        absent(&mut outcome, &mut missing, target.id(), result, target.mode != Mode::Inclusive);
    }
    let result = crate::service::delete(state, tenant, id).await;
    absent(&mut outcome, &mut missing, id, result, plan.proxied);
    if outcome.done == 0 && outcome.failed.is_empty() && missing > 0 {
        return Err(NgsiError::entity_not_found(id));
    }
    Ok(outcome)
}

/// The forwarded parts of an attribute write, as an UpdateResult over attribute IRIs.
pub struct Parts {
    pub result: crate::ops::UpdateResult,
    /// Forwards that succeeded.
    pub sent: usize,
    /// A claiming registration does not accept the operation.
    refused: bool,
    /// See [`Plan::proxied`].
    proxied: bool,
    /// The attribute IRIs processed locally.
    local: Vec<String>,
}

/// Forwards the parts of an attribute write: each target receives the payload members it is
/// sent (`keys` maps payload members to IRIs; members without a key, such as id and type, always
/// go) at `{endpoint}/ngsi-ld/v1/entities/{id}{path}`.
#[allow(clippy::too_many_arguments)]
pub async fn forward_parts(
    state: &AppState,
    headers: &HeaderMap,
    id: &str,
    object: &Map<String, Value>,
    keys: &HashMap<String, String>,
    ctx: &LdContext,
    plan: &Plan,
    method: reqwest::Method,
    path: &str,
    query: &[(String, String)],
    op: &str,
) -> Parts {
    let mut parts = Parts {
        result: crate::ops::UpdateResult { updated: Vec::new(), not_updated: Vec::new() },
        sent: 0,
        refused: !plan.refused.is_empty(),
        proxied: plan.proxied,
        local: plan.local.clone(),
    };
    // An attribute payload (`/attrs/{name}`) has the attribute's type, not the entity's.
    let entity_payload = !path.starts_with("/attrs/");
    let types = match entity_payload {
        true => type_terms(state, object, ctx).await,
        false => Ok(Vec::new()),
    };
    let types = match types {
        Ok(types) => types,
        Err(e) => {
            for (_, part) in &plan.sends {
                parts.result.not_updated.extend(part.iter().map(|a| (a.clone(), e.detail.clone())));
            }
            return parts;
        }
    };
    for (target, part) in &plan.sends {
        let url = format!("{}/ngsi-ld/v1/entities/{id}{path}", target.endpoint());
        let body = subset(object, keys, part, entity_payload.then_some(types.as_slice()), target);
        match exchange(state, target, method.clone(), &url, ctx, headers, Some(&body), query).await {
            Ok((reqwest::StatusCode::MULTI_STATUS, answer)) => {
                let failed = not_updated(&answer, keys, part, &target.endpoint());
                for a in part.iter().filter(|a| !failed.iter().any(|(f, _)| f == *a)) {
                    if !parts.result.updated.contains(a) {
                        parts.result.updated.push(a.clone());
                    }
                }
                parts.sent += usize::from(failed.len() < part.len());
                parts.result.not_updated.extend(failed);
            }
            Ok(_) => {
                parts.sent += 1;
                for a in part {
                    if !parts.result.updated.contains(a) {
                        parts.result.updated.push(a.clone());
                    }
                }
            }
            Err(e) => parts.result.not_updated.extend(part.iter().map(|a| (a.clone(), e.detail.clone()))),
        }
    }
    for reg in &plan.refused {
        parts.result.not_updated.push((reg.clone(), format!("registration {reg} does not accept {op}")));
    }
    parts
}

/// The local part of a fragment: entity members and the attributes `plan` leaves local.
pub fn local_part(fragment: Expanded, plan: &Plan) -> Option<Expanded> {
    let local: Expanded =
        fragment.into_iter().filter(|(k, _)| plan.local.contains(k) || entity::is_entity_member(k)).collect();
    (!plan.whole && entity::attribute_names(&local).next().is_some()).then_some(local)
}

/// Joins the result of the local part to the forwarded parts; a local entity that does not
/// exist is no failure when a forward succeeded.
pub fn join_local(
    mut parts: Parts,
    local: Option<NgsiResult<crate::ops::UpdateResult>>,
) -> NgsiResult<crate::ops::UpdateResult> {
    match local {
        None => {}
        Some(Ok(result)) => {
            parts.result.updated.extend(result.updated);
            parts.result.not_updated.extend(result.not_updated);
        }
        // An entity part of which is held at a source: absent locally is no failure when the
        // source is an exclusive or redirect one, and a failed local part with inclusive ones.
        Some(Err(e)) if e.kind == ErrorKind::ResourceNotFound && parts.sent > 0 => {
            if !parts.proxied {
                parts.result.not_updated.extend(parts.local.iter().map(|a| (a.clone(), e.detail.clone())));
            }
        }
        Some(Err(e)) => return Err(e),
    }
    // Nothing done because the registrations that claim the data do not accept the operation:
    // Conflict (clauses 5.6.2.4 to 5.6.4.4, 5.6.17.4 to 5.6.19.4).
    if parts.refused && parts.sent == 0 && parts.result.updated.is_empty() {
        let reason = parts.result.not_updated.first().map(|(_, r)| r.clone()).unwrap_or_default();
        return Err(NgsiError::new(ErrorKind::Conflict, reason));
    }
    Ok(parts.result)
}

pub async fn keys_of(
    state: &AppState,
    object: &Map<String, Value>,
    ctx: &LdContext,
) -> NgsiResult<HashMap<String, String>> {
    keys(state, object, ctx).await
}

/// Delete Attribute over the registrations that claim it (clause 5.6.5.4).
#[allow(clippy::too_many_arguments)]
pub async fn delete_attribute(
    state: &AppState,
    headers: &HeaderMap,
    tenant: &str,
    id: &str,
    name: &str,
    iri: &str,
    query: &[(String, String)],
    ctx: &LdContext,
    plan: Plan,
) -> NgsiResult<Outcome> {
    let mut outcome = Outcome::default();
    let mut missing = 0;
    for (target, _) in &plan.sends {
        let url = format!("{}/ngsi-ld/v1/entities/{id}/attrs/{name}", target.endpoint());
        let result = send(state, target, reqwest::Method::DELETE, &url, ctx, headers, None, query).await;
        absent(&mut outcome, &mut missing, target.id(), result, target.mode != Mode::Inclusive);
    }
    refusals(&plan, "deleteAttrs", &mut outcome);
    if plan.local.iter().any(|a| a == iri) {
        let dataset = query.iter().find(|(k, _)| k == "datasetId").map(|(_, v)| v.as_str());
        let all = query.iter().any(|(k, v)| k == "deleteAll" && v == "true");
        let result = crate::service::delete_attribute(state, tenant, id, iri, dataset, all).await;
        absent(&mut outcome, &mut missing, id, result, plan.proxied);
    }
    if outcome.done == 0 && outcome.failed.is_empty() && missing > 0 {
        return Err(NgsiError::not_found(format!("{id} has no attribute {name}")));
    }
    Ok(outcome)
}

/// Purge Entities at the registrations that match the query (clause 5.6.21.4): each one that
/// accepts purgeEntity receives the request with the same parameters; an exclusive or redirect
/// one that does not is a failed part (Conflict). Auxiliary registrations take no writes.
pub async fn purge(
    state: &AppState,
    headers: &HeaderMap,
    tenant: &str,
    spec: &QuerySpec,
    ctx: &LdContext,
    query: &[(String, String)],
) -> NgsiResult<Outcome> {
    let discovery = forward::discovery(state, spec, ctx).await?;
    let targets = forward::candidates(state, tenant, &discovery, headers)?;
    let mut outcome = Outcome::default();
    for target in targets.iter().filter(|t| t.mode != Mode::Auxiliary) {
        if !target.accepts("purgeEntity") {
            if target.mode != Mode::Inclusive {
                let refusal = format!("registration {} does not accept purgeEntity", target.id());
                outcome.failed.push((target.id().to_string(), NgsiError::new(ErrorKind::Conflict, refusal)));
            }
            continue;
        }
        let url = format!("{}/ngsi-ld/v1/entities", target.endpoint());
        let result = send(state, target, reqwest::Method::DELETE, &url, ctx, headers, None, query).await;
        record(&mut outcome, target.id(), result);
    }
    Ok(outcome)
}
