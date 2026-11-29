//! Distributed batch operations (clauses 5.6.7.4 to 5.6.10.4 and 5.6.20.4). Each matching
//! registration receives one batch request holding the parts of the entities it is concerned
//! with; a registration that does not accept the batch operation receives one single-entity
//! request per entity instead, and an exclusive or redirect registration that accepts neither
//! makes its entities fail with Conflict. What no exclusive or redirect registration claims is
//! left for the caller to process locally.

use super::{Plan, failure, keys, local_types, plan_any, send, subset, type_terms, unreachable};
use crate::error::{ErrorKind, NgsiError, NgsiResult};
use crate::forward::{self, Target};
use crate::ld::LdContext;
use crate::model::entity::{self, Expanded};
use crate::state::AppState;
use axum::http::HeaderMap;
use reqwest::Method;
use serde_json::{Map, Value, json};

/// A batch operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Create,
    Upsert { replace: bool },
    Update { no_overwrite: bool },
    Merge,
    Delete,
}

impl Kind {
    fn batch_op(self) -> &'static str {
        match self {
            Kind::Create => "createBatch",
            Kind::Upsert { .. } => "upsertBatch",
            Kind::Update { .. } => "updateBatch",
            Kind::Merge => "mergeBatch",
            Kind::Delete => "deleteBatch",
        }
    }

    fn path(self) -> &'static str {
        match self {
            Kind::Create => "create",
            Kind::Upsert { .. } => "upsert",
            Kind::Update { .. } => "update",
            Kind::Merge => "merge",
            Kind::Delete => "delete",
        }
    }

    /// The single-entity operations that stand in for the batch operation.
    fn singles(self) -> &'static [&'static str] {
        match self {
            Kind::Create => &["createEntity"],
            Kind::Upsert { replace: true } => &["createEntity", "replaceEntity"],
            Kind::Upsert { replace: false } => &["createEntity", "updateEntity"],
            Kind::Update { no_overwrite: false } => &["updateEntity"],
            Kind::Update { no_overwrite: true } => &["appendAttrs"],
            Kind::Merge => &["mergeEntity"],
            Kind::Delete => &["deleteEntity"],
        }
    }

    fn creates(self) -> bool {
        matches!(self, Kind::Create | Kind::Upsert { .. })
    }

    /// Whether a complete success answers 201 with the ids of the entities created.
    pub fn creates_ids(self) -> bool {
        self.creates()
    }
}

/// One element of a batch: the entity as sent, expanded, with the context it is read with. For
/// Batch Entity Delete, `object` is empty and `expanded` holds only the id.
pub struct Item {
    pub id: String,
    pub object: Map<String, Value>,
    pub expanded: Expanded,
    pub ctx: LdContext,
}

/// What the Context Sources did with a batch, and what is left to do locally.
pub struct Split {
    /// Per item: the part to process locally, if any.
    pub local: Vec<Option<Expanded>>,
    /// Per item: whether a Context Source took part of it.
    pub forwarded: Vec<bool>,
    /// Per item: whether an exclusive or redirect registration claims part of it, so that it may
    /// be absent locally.
    pub proxied: Vec<bool>,
    pub success: Vec<String>,
    pub created: Vec<String>,
    /// BatchEntityErrors (clause 5.2.17) naming the registration.
    pub errors: Vec<Value>,
}

/// An item of the batch (by index) with the attribute IRIs a registration receives of it.
type Member = (usize, Vec<String>);

fn error(id: &str, registration: &str, e: &NgsiError) -> Value {
    json!({"entityId": id, "registrationId": registration, "error": e.to_json()})
}

/// Forwards the parts of a batch; `None` when no registration concerns any of its entities.
pub async fn split(
    state: &AppState,
    headers: &HeaderMap,
    tenant: &str,
    kind: Kind,
    items: &[Item],
    query: &[(String, String)],
) -> NgsiResult<Option<Split>> {
    let mut ops = vec![kind.batch_op()];
    ops.extend(kind.singles());
    let mut plans = Vec::with_capacity(items.len());
    for item in items {
        let mut types = match kind.creates() {
            true => Vec::new(),
            false => local_types(state, tenant, &item.id)?,
        };
        if types.is_empty() {
            types = entity::types(&item.expanded);
        }
        let attrs: Vec<String> = entity::attribute_names(&item.expanded).cloned().collect();
        plans.push(plan_any(state, headers, tenant, &item.id, &types, &attrs, &ops, &item.ctx).await?);
    }
    if plans.iter().all(Option::is_none) {
        return Ok(None);
    }
    let mut split = Split {
        local: Vec::with_capacity(items.len()),
        forwarded: vec![false; items.len()],
        proxied: plans.iter().map(|p| p.as_ref().is_some_and(|p| p.proxied)).collect(),
        success: Vec::new(),
        created: Vec::new(),
        errors: Vec::new(),
    };
    let mut groups: Vec<(Target, Vec<Member>)> = Vec::new();
    for (i, plan) in plans.iter().enumerate() {
        let Some(plan) = plan else { continue };
        for (target, part) in &plan.sends {
            match groups.iter_mut().find(|(t, _)| t.id() == target.id()) {
                Some((_, members)) => members.push((i, part.clone())),
                None => groups.push((target.clone(), vec![(i, part.clone())])),
            }
        }
        for reg in &plan.refused {
            let refusal =
                NgsiError::new(ErrorKind::Conflict, format!("registration {reg} does not accept {}", kind.batch_op()));
            split.errors.push(error(&items[i].id, reg, &refusal));
        }
    }
    for (target, members) in &groups {
        match target.accepts(kind.batch_op()) {
            true => forward_batch(state, headers, kind, target, items, members, query, &mut split).await?,
            false => {
                for (i, part) in members {
                    let item = &items[*i];
                    match single(state, headers, kind, target, item, part).await {
                        Ok(created) => split.record(*i, &item.id, created),
                        Err(e) => split.errors.push(error(&item.id, target.id(), &e)),
                    }
                }
            }
        }
    }
    split.local = items.iter().zip(&plans).map(|(item, plan)| remainder(kind, item, plan.as_ref())).collect();
    Ok(Some(split))
}

impl Split {
    fn record(&mut self, index: usize, id: &str, created: bool) {
        self.forwarded[index] = true;
        if !self.success.iter().any(|s| s == id) {
            self.success.push(id.to_string());
        }
        if created && !self.created.iter().any(|s| s == id) {
            self.created.push(id.to_string());
        }
    }
}

/// The payload member of an item for one registration.
async fn body(state: &AppState, kind: Kind, target: &Target, item: &Item, part: &[String]) -> NgsiResult<Value> {
    if kind == Kind::Delete {
        return Ok(Value::String(item.id.clone()));
    }
    let keys = keys(state, &item.object, &item.ctx).await?;
    let types = type_terms(state, &item.object, &item.ctx).await?;
    Ok(subset(&item.object, &keys, part, Some(&types), target))
}

/// One batch request to a registration that accepts the batch operation.
#[allow(clippy::too_many_arguments)]
async fn forward_batch(
    state: &AppState,
    headers: &HeaderMap,
    kind: Kind,
    target: &Target,
    items: &[Item],
    members: &[Member],
    query: &[(String, String)],
    split: &mut Split,
) -> NgsiResult<()> {
    let mut payload = Vec::with_capacity(members.len());
    for (i, part) in members {
        payload.push(body(state, kind, target, &items[*i], part).await?);
    }
    let url = format!("{}/ngsi-ld/v1/entityOperations/{}", target.endpoint(), kind.path());
    let ctx = &items[members[0].0].ctx;
    let request = forward::request(state, Method::POST, &url, target, ctx, headers).query(query).json(&payload);
    let reply = match request.send().await {
        Ok(r) => r,
        Err(e) => {
            let e = unreachable(target, &e);
            members.iter().for_each(|(i, _)| split.errors.push(error(&items[*i].id, target.id(), &e)));
            return Ok(());
        }
    };
    let status = reply.status();
    let answer: Value = reply.json().await.unwrap_or(Value::Null);
    let sent: Vec<(usize, &str)> = members.iter().map(|(i, _)| (*i, items[*i].id.as_str())).collect();
    match status.as_u16() {
        200..=206 => {
            // 201 lists the entities created; an answer without the list covers them all.
            let listed: Option<Vec<&str>> = answer.as_array().map(|a| a.iter().filter_map(Value::as_str).collect());
            for (i, id) in sent {
                let created = status == reqwest::StatusCode::CREATED && listed.as_ref().is_none_or(|l| l.contains(&id));
                split.record(i, id, created);
            }
        }
        207 => {
            let ok: Vec<&str> = answer
                .get("success")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            for (i, id) in sent.iter().filter(|(_, id)| ok.contains(id)) {
                split.record(*i, id, kind == Kind::Create);
            }
            for e in answer.get("errors").and_then(Value::as_array).into_iter().flatten() {
                let mut e = e.clone();
                if let Some(map) = e.as_object_mut() {
                    map.insert("registrationId".into(), json!(target.id()));
                }
                split.errors.push(e);
            }
        }
        _ => {
            let e = failure(target, status);
            sent.iter().for_each(|(_, id)| split.errors.push(error(id, target.id(), &e)));
        }
    }
    Ok(())
}

/// One single-entity request standing in for the batch operation; `true` when it created the
/// entity.
async fn single(
    state: &AppState,
    headers: &HeaderMap,
    kind: Kind,
    target: &Target,
    item: &Item,
    part: &[String],
) -> NgsiResult<bool> {
    let entities = format!("{}/ngsi-ld/v1/entities", target.endpoint());
    let one = format!("{entities}/{}", item.id);
    let attrs_url = format!("{one}/attrs");
    let body = body(state, kind, target, item, part).await?;
    let mut fragment = body.clone();
    if let Some(map) = fragment.as_object_mut() {
        map.retain(|k, _| !matches!(k.as_str(), "id" | "@id" | "type" | "@type"));
    }
    let ctx = &item.ctx;
    let go = |method: Method, url: &str, payload: Option<&Value>, query: Vec<(String, String)>| {
        let url = url.to_string();
        let payload = payload.cloned();
        async move { send(state, target, method, &url, ctx, headers, payload.as_ref(), &query).await }
    };
    match kind {
        Kind::Create => go(Method::POST, &entities, Some(&body), Vec::new()).await.map(|()| true),
        Kind::Upsert { replace } => {
            if target.accepts("createEntity") {
                match go(Method::POST, &entities, Some(&body), Vec::new()).await {
                    Err(e) if e.kind == ErrorKind::Conflict => {}
                    result => return result.map(|()| true),
                }
            }
            match replace {
                true if target.accepts("replaceEntity") => go(Method::PUT, &one, Some(&body), Vec::new()).await,
                false if target.accepts("updateEntity") => {
                    go(Method::PATCH, &attrs_url, Some(&fragment), Vec::new()).await
                }
                _ => Err(NgsiError::new(
                    ErrorKind::OperationNotSupported,
                    format!("registration {} cannot update an existing entity", target.id()),
                )),
            }
            .map(|()| false)
        }
        Kind::Update { no_overwrite: false } => {
            go(Method::PATCH, &attrs_url, Some(&fragment), Vec::new()).await.map(|()| false)
        }
        Kind::Update { no_overwrite: true } => {
            let query = vec![("options".to_string(), "noOverwrite".to_string())];
            go(Method::POST, &attrs_url, Some(&fragment), query).await.map(|()| false)
        }
        Kind::Merge => go(Method::PATCH, &one, Some(&fragment), Vec::new()).await.map(|()| false),
        Kind::Delete => go(Method::DELETE, &one, None, Vec::new()).await.map(|()| false),
    }
}

/// The part of an item processed locally (clauses 5.6.7.4 to 5.6.10.4, "limited to a local
/// operation"): the attributes no exclusive or redirect registration claims. An entity some of
/// whose attributes went elsewhere and none of which remain is not created locally; deletion is
/// always attempted locally.
fn remainder(kind: Kind, item: &Item, plan: Option<&Plan>) -> Option<Expanded> {
    let Some(plan) = plan else { return Some(item.expanded.clone()) };
    if kind == Kind::Delete {
        return Some(item.expanded.clone());
    }
    if plan.whole {
        return None;
    }
    let attrs = entity::attribute_names(&item.expanded).count();
    let keep = match kind.creates() {
        true => !plan.local.is_empty() || plan.local.len() == attrs,
        false => !plan.local.is_empty(),
    };
    keep.then(|| {
        item.expanded
            .iter()
            .filter(|(k, _)| plan.local.contains(k) || entity::is_entity_member(k))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    })
}
