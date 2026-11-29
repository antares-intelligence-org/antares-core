//! Linked Entity Retrieval (clause 4.5.23): `join=inline` adds each linked entity to the
//! Relationship that links it (`entity`, or `entityList` for a ListRelationship; in the simplified
//! representation the linked entity replaces the object URI); `join=flat` appends the linked
//! entities to the array of linking entities, each once. `joinLevel` (default 1) bounds the depth.
//! Only Relationships whose object is an entity stored locally, in the same tenant, are followed;
//! an entity already on the path is not followed again, so loops end. Linked entities are
//! rendered like the linking ones, with the projection the Linked Entity term of pick or omit
//! gives them (clause 4.21).

use crate::error::{NgsiError, NgsiResult};
use crate::ld::{Ld, LdContext};
use crate::model::entity::{self, Expanded};
use crate::model::vocab::*;
use crate::render::{self, RenderOptions};
use crate::store::EntityStore;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Inline,
    Flat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Join {
    pub kind: Kind,
    pub level: usize,
}

impl Join {
    /// Reads `join` ("flat", "inline" or "@none") and `joinLevel` (a positive integer, default 1).
    pub fn from_params(join: Option<&str>, level: Option<&str>) -> NgsiResult<Option<Self>> {
        let kind = match join {
            None | Some("@none") => return Ok(None),
            Some("inline") => Kind::Inline,
            Some("flat") => Kind::Flat,
            Some(other) => {
                return Err(NgsiError::bad_data(format!("join must be flat, inline or @none, not {other}")));
            }
        };
        let level = match level {
            None => 1,
            Some(text) => text
                .parse::<usize>()
                .ok()
                .filter(|l| *l >= 1)
                .ok_or_else(|| NgsiError::bad_data(format!("joinLevel must be a positive integer, not {text}")))?,
        };
        Ok(Some(Self { kind, level }))
    }
}

/// Where the linked entities come from.
pub struct Source<'a> {
    pub ld: &'a Ld,
    pub store: &'a dyn EntityStore,
    pub tenant: &'a str,
    pub ctx: &'a LdContext,
}

/// Every `@id` under an expanded `hasObject` (a Relationship may have several objects).
fn object_ids(items: Option<&Value>) -> Vec<String> {
    let items = items.and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    items.iter().filter_map(|i| i.get("@id").and_then(Value::as_str)).map(str::to_string).collect()
}

/// The visible Relationships of an entity and the entity ids each one links to.
fn links(entity: &Expanded, options: &RenderOptions) -> Vec<(String, Vec<String>)> {
    let mut out = Vec::new();
    for name in entity::attribute_names(entity).filter(|n| options.shows(n)) {
        let mut ids = Vec::new();
        for instance in entity::instances(entity, name) {
            match entity::instance_type(instance) {
                Some(t) if t == RELATIONSHIP => ids.extend(object_ids(instance.get(HAS_OBJECT))),
                Some(t) if t == LISTRELATIONSHIP => {
                    let list = instance
                        .get(HAS_OBJECT_LIST)
                        .and_then(Value::as_array)
                        .and_then(|a| a.first())
                        .and_then(|l| l.get("@list"))
                        .and_then(Value::as_array);
                    for item in list.into_iter().flatten() {
                        ids.extend(item.get("@id").and_then(Value::as_str).map(str::to_string));
                        ids.extend(object_ids(item.get(HAS_OBJECT)));
                    }
                }
                _ => {}
            }
        }
        if !ids.is_empty() {
            out.push((name.clone(), ids));
        }
    }
    out
}

/// The rendering of entities linked through `relationship`: the linking options with the
/// projection of the Linked Entity term, if any.
fn linked_options(options: &RenderOptions, relationship: &str) -> RenderOptions {
    RenderOptions {
        attrs: None,
        pick: options.pick.as_ref().and_then(|p| p.linked.get(relationship)).cloned(),
        omit: options.omit.as_ref().and_then(|o| o.linked.get(relationship)).cloned(),
        join: None,
        ..options.clone()
    }
}

fn load(source: &Source<'_>, id: &str) -> NgsiResult<Option<Arc<Expanded>>> {
    source.store.get(source.tenant, id)
}

/// Puts the rendered linked entities into the rendered Relationship `key`.
fn attach(
    rendered: &mut Map<String, Value>,
    key: &str,
    linked: &HashMap<String, Map<String, Value>>,
    simplified: bool,
) {
    let lookup = |id: &str| linked.get(id).map(|e| Value::Object(e.clone()));
    let Some(value) = rendered.get_mut(key) else { return };
    let instances: Vec<&mut Value> = match value {
        Value::Array(items) => items.iter_mut().collect(),
        other => vec![other],
    };
    for instance in instances {
        if simplified {
            if let Some(found) = instance.as_str().and_then(lookup) {
                *instance = found;
            }
            continue;
        }
        let Some(map) = instance.as_object_mut() else { continue };
        match map.get("object") {
            Some(Value::String(id)) => {
                if let Some(found) = lookup(id) {
                    map.insert("entity".into(), found);
                }
            }
            // A Relationship with several objects links to several entities, in the same order.
            Some(Value::Array(ids)) => {
                let entities: Vec<Value> = ids.iter().filter_map(Value::as_str).filter_map(lookup).collect();
                if !entities.is_empty() {
                    map.insert("entity".into(), Value::Array(entities));
                }
            }
            _ => {}
        }
        if let Some(list) = map.get("objectList").and_then(Value::as_array) {
            let entities: Vec<Value> = list
                .iter()
                .filter_map(|o| o.get("object").or(Some(o)).and_then(Value::as_str))
                .filter_map(lookup)
                .collect();
            if !entities.is_empty() {
                map.insert("entityList".into(), Value::Array(entities));
            }
        }
    }
}

async fn inline(
    source: &Source<'_>,
    entity: &Expanded,
    mut rendered: Map<String, Value>,
    options: &RenderOptions,
    level: usize,
    path: &mut Vec<String>,
) -> NgsiResult<Map<String, Value>> {
    if level == 0 {
        return Ok(rendered);
    }
    for (relationship, ids) in links(entity, options) {
        let key = source.ld.compact_iri(&relationship, source.ctx).await?;
        let child_options = linked_options(options, &relationship);
        let mut linked = HashMap::new();
        for id in ids {
            if path.contains(&id) || linked.contains_key(&id) {
                continue;
            }
            let Some(target) = load(source, &id)? else { continue };
            let child = render::entity(source.ld, &target, source.ctx, &child_options).await?;
            path.push(id.clone());
            let child = Box::pin(inline(source, &target, child, &child_options, level - 1, path)).await;
            path.pop();
            let child = child?;
            if !child.is_empty() {
                linked.insert(id, child);
            }
        }
        attach(&mut rendered, &key, &linked, options.key_values);
    }
    Ok(rendered)
}

async fn flat(
    source: &Source<'_>,
    linking: &[Arc<Expanded>],
    mut rendered: Vec<Map<String, Value>>,
    options: &RenderOptions,
    level: usize,
) -> NgsiResult<Vec<Map<String, Value>>> {
    let mut seen: HashSet<String> = linking.iter().filter_map(|e| entity::id(e).map(str::to_string)).collect();
    let mut frontier: Vec<(Arc<Expanded>, RenderOptions)> =
        linking.iter().map(|e| (e.clone(), options.clone())).collect();
    for _ in 0..level {
        let mut next = Vec::new();
        for (entity, entity_options) in &frontier {
            for (relationship, ids) in links(entity, entity_options) {
                let child_options = linked_options(entity_options, &relationship);
                for id in ids {
                    if !seen.insert(id.clone()) {
                        continue;
                    }
                    let Some(target) = load(source, &id)? else { continue };
                    let child = render::entity(source.ld, &target, source.ctx, &child_options).await?;
                    if !child.is_empty() {
                        rendered.push(child);
                    }
                    next.push((target, child_options.clone()));
                }
            }
        }
        frontier = next;
    }
    Ok(rendered)
}

/// Applies Linked Entity retrieval to rendered entities (`rendered[i]` renders `linking[i]`).
pub async fn apply(
    source: &Source<'_>,
    join: &Join,
    linking: &[Arc<Expanded>],
    rendered: Vec<Map<String, Value>>,
    options: &RenderOptions,
) -> NgsiResult<Vec<Map<String, Value>>> {
    match join.kind {
        Kind::Flat => flat(source, linking, rendered, options, join.level).await,
        Kind::Inline => {
            let mut out = Vec::with_capacity(rendered.len());
            for (entity, one) in linking.iter().zip(rendered) {
                let mut path: Vec<String> = entity::id(entity).map(str::to_string).into_iter().collect();
                out.push(inline(source, entity, one, options, join.level, &mut path).await?);
            }
            Ok(out)
        }
    }
}
