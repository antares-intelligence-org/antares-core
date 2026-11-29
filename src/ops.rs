//! Entity mutations as pure functions over expanded entities. Each returns a new entity; the
//! caller decides whether to persist it. Semantics follow ETSI GS CIM 009 clause 5.6, with
//! Scorpio's observable behaviour as the reference where the specification leaves room.

use crate::error::{NgsiError, NgsiResult};
use crate::intent::{Ledger, key};
use crate::model::entity::{self, Expanded, created_at, dataset_id, datetime_value, stamp_instance};
use crate::model::vocab::*;
use serde_json::{Value, json};

/// Outcome of an operation that touches several attributes (NGSI-LD UpdateResult).
#[derive(Debug, Default, Clone, PartialEq)]
pub struct UpdateResult {
    pub updated: Vec<String>,
    pub not_updated: Vec<(String, String)>,
}

impl UpdateResult {
    pub fn is_complete(&self) -> bool {
        self.not_updated.is_empty()
    }
}

fn touch(entity: &Expanded, now: &str) -> Expanded {
    let mut copy = entity.clone();
    copy.insert(MODIFIED_AT.into(), datetime_value(now));
    copy
}

/// Stamps a freshly created entity and all of its attributes.
pub fn create(entity: &Expanded, now: &str) -> Expanded {
    create_traced(entity, now).0
}

/// [`create`], with the ledger of what it wrote: every instance.
pub fn create_traced(entity: &Expanded, now: &str) -> (Expanded, Ledger) {
    let mut ledger = Ledger::new(None);
    let mut out = Expanded::new();
    for (key, value) in entity {
        if entity::is_entity_member(key) {
            if !is_system_member(key) {
                out.insert(key.clone(), value.clone());
            }
            continue;
        }
        let stamped = value
            .as_array()
            .map(|items| items.iter().map(|i| stamp_instance(i, now, now)).collect())
            .unwrap_or_default();
        for i in value.as_array().map(Vec::as_slice).unwrap_or_default() {
            ledger.wrote(crate::intent::key(key, i));
        }
        out.insert(key.clone(), Value::Array(stamped));
    }
    out.insert(CREATED_AT.into(), datetime_value(now));
    out.insert(MODIFIED_AT.into(), datetime_value(now));
    (out, ledger)
}

/// Replaces or adds the instances in `incoming`, matching them by datasetId.
fn upsert_instances(existing: &[Value], incoming: &[Value], now: &str) -> Vec<Value> {
    let mut result: Vec<Value> = existing.to_vec();
    for new in incoming {
        let ds = dataset_id(new);
        match result.iter().position(|old| dataset_id(old) == ds) {
            Some(pos) => {
                let created = created_at(&result[pos]).unwrap_or_else(|| now.to_string());
                result[pos] = stamp_instance(new, &created, now);
            }
            None => result.push(stamp_instance(new, now, now)),
        }
    }
    result
}

fn fragment_attributes(fragment: &Expanded) -> Vec<(&String, &Vec<Value>)> {
    entity::attribute_names(fragment).filter_map(|name| fragment[name].as_array().map(|items| (name, items))).collect()
}

/// The entity with the fragment's Entity Type names added to its own (clauses 5.6.2.4, 5.6.3.4,
/// 5.6.17.4).
fn with_fragment_types(existing: &Expanded, fragment: &Expanded) -> Expanded {
    let mut out = existing.clone();
    if fragment.contains_key("@type") {
        out.insert("@type".into(), json!(merge_types(existing, fragment)));
    }
    out
}

fn scopes(entity: &Expanded) -> Vec<Value> {
    entity.get(SCOPE).and_then(Value::as_array).cloned().unwrap_or_default()
}

/// The entity with the fragment's scope applied: replaced, or (`union`) added to the scopes the
/// entity already has. A fragment whose scope is NGSI-LD Null removes the scope.
fn with_fragment_scope(entity: Expanded, fragment: &Expanded, union: bool) -> Expanded {
    let incoming = scopes(fragment);
    if !fragment.contains_key(SCOPE) {
        return entity;
    }
    let mut out = entity;
    if incoming.iter().any(is_null_item) {
        out.remove(SCOPE);
        return out;
    }
    let value = if union {
        let mut all = scopes(&out);
        all.extend(incoming.into_iter().filter(|s| !scopes(&out).contains(s)));
        all
    } else {
        incoming
    };
    out.insert(SCOPE.into(), Value::Array(value));
    out
}

/// POST /entities/{id}/attrs (Append Attributes, clause 5.6.3.4): instances are matched by
/// datasetId; with `no_overwrite` an existing instance is left untouched and reported. Types in
/// the fragment are added; its scope replaces the entity's, or with `no_overwrite` is added to it.
pub fn append(existing: &Expanded, fragment: &Expanded, no_overwrite: bool, now: &str) -> (Expanded, UpdateResult) {
    let (out, result, _) = append_traced(existing, fragment, no_overwrite, now);
    (out, result)
}

/// [`append`], with the ledger of what it wrote: every instance not skipped by `no_overwrite`.
/// Partial success is per (attribute, datasetId). [`UpdateResult`] is per attribute (clause
/// 5.2.18): an attribute is `updated` when at least one of its instances was appended ("actually
/// appended", clause 5.6.3.5), and in `notUpdated` when at least one was skipped; an attribute
/// written in part is in both, and the reason names the instances that were skipped.
pub fn append_traced(
    existing: &Expanded,
    fragment: &Expanded,
    no_overwrite: bool,
    now: &str,
) -> (Expanded, UpdateResult, Ledger) {
    let mut ledger = Ledger::new(Some(existing));
    let mut out = with_fragment_scope(with_fragment_types(existing, fragment), fragment, no_overwrite);
    let mut result = UpdateResult::default();
    for (name, incoming) in fragment_attributes(fragment) {
        let current = entity::instances(&out, name).to_vec();
        let (kept, skipped): (Vec<Value>, Vec<Value>) = incoming
            .iter()
            .cloned()
            .partition(|new| !(no_overwrite && current.iter().any(|old| dataset_id(old) == dataset_id(new))));
        if !kept.is_empty() {
            out.insert(name.clone(), Value::Array(upsert_instances(&current, &kept, now)));
            for new in &kept {
                ledger.wrote(key(name, new));
            }
            result.updated.push(name.clone());
        }
        if !skipped.is_empty() {
            result.not_updated.push((name.clone(), skipped_reason(&skipped, !kept.is_empty())));
        }
    }
    (touch(&out, now), result, ledger)
}

/// The NotUpdatedDetails reason for instances that `noOverwrite` skipped. When others of the same
/// attribute were appended, it names the skipped ones (the default instance or each datasetId).
fn skipped_reason(skipped: &[Value], partly_written: bool) -> String {
    const REASON: &str = "attribute instance already exists and noOverwrite is set";
    if !partly_written {
        return REASON.into();
    }
    let which: Vec<&str> = skipped.iter().map(|i| dataset_id(i).unwrap_or("the default instance")).collect();
    format!("{REASON}; skipped: {}", which.join(", "))
}

/// PATCH /entities/{id}/attrs (Update Attributes, clause 5.6.2.4 of V1.9.1): an instance with the
/// same datasetId is replaced (createdAt kept), a missing one is appended, and an NGSI-LD Null
/// deletes the matching instance. Types in the fragment are added; its scope replaces the
/// entity's only when the entity has one.
pub fn update(existing: &Expanded, fragment: &Expanded, now: &str) -> (Expanded, UpdateResult) {
    let (out, result, _) = update_traced(existing, fragment, now);
    (out, result)
}

/// [`update`], with the ledger: a write per non-Null instance, a deletion per Null that removed an
/// instance. An attribute is `updated` only when one of its instances was written or deleted
/// ("actually updated", clause 5.6.2.5): a Null that matches nothing deletes nothing, so an
/// attribute holding only such Nulls is in neither list of the [`UpdateResult`].
pub fn update_traced(existing: &Expanded, fragment: &Expanded, now: &str) -> (Expanded, UpdateResult, Ledger) {
    let mut ledger = Ledger::new(Some(existing));
    let mut out = with_fragment_types(existing, fragment);
    if existing.contains_key(SCOPE) {
        out = with_fragment_scope(out, fragment, false);
    }
    let mut result = UpdateResult::default();
    for (name, incoming) in fragment_attributes(fragment) {
        let mut instances = entity::instances(&out, name).to_vec();
        let mut touched = false;
        for new in incoming {
            if is_null_instance(new) {
                let held = instances.len();
                instances.retain(|old| dataset_id(old) != dataset_id(new));
                if instances.len() < held {
                    ledger.delete(key(name, new));
                    touched = true;
                }
            } else {
                instances = upsert_instances(&instances, std::slice::from_ref(new), now);
                ledger.wrote(key(name, new));
                touched = true;
            }
        }
        if instances.is_empty() {
            out.remove(name.as_str());
        } else {
            out.insert(name.clone(), Value::Array(instances));
        }
        if touched {
            result.updated.push(name.clone());
        }
    }
    (touch(&out, now), result, ledger)
}

/// Merge patch of one instance (5.5.12): merged to any depth, Null removes a member.
fn deep_merge_instance(base: &Value, patch: &Value, now: &str) -> Value {
    let empty = serde_json::Map::new();
    let merged = crate::merge::merge_nodes(base.as_object().unwrap_or(&empty), patch.as_object().unwrap_or(&empty));
    let created = created_at(base).unwrap_or_else(|| now.to_string());
    stamp_instance(&Value::Object(merged), &created, now)
}

/// Overlays the members of `patch` onto `base` (one attribute instance).
fn merge_instance(base: &Value, patch: &Value, now: &str) -> Value {
    let mut merged = base.as_object().cloned().unwrap_or_default();
    if let Some(members) = patch.as_object() {
        for (key, value) in members {
            if is_null_member(value) {
                merged.remove(key);
            } else {
                merged.insert(key.clone(), value.clone());
            }
        }
    }
    let created = created_at(base).unwrap_or_else(|| now.to_string());
    stamp_instance(&Value::Object(merged), &created, now)
}

fn with_instances(existing: &Expanded, name: &str, instances: Vec<Value>, now: &str) -> Expanded {
    let mut out = existing.clone();
    if instances.is_empty() {
        out.remove(name);
    } else {
        out.insert(name.into(), Value::Array(instances));
    }
    touch(&out, now)
}

/// PATCH /entities/{id}/attrs/{attr} (Partial Attribute Update, clause 5.6.4.4). Each patch
/// targets the instance with its datasetId (the default instance without one), which must exist.
/// A patch whose value is NGSI-LD Null deletes that instance: V1.9.1 says the operation "supports
/// the deletion of sub-Attributes but not the deletion of the whole Attribute itself" (5.6.4.1)
/// yet applies the partial update patch of 5.5.8, whose Example 3 deletes on a Null value; an
/// instance without a value is not a valid Property (4.5.2), so the targeted instance is removed
/// and the other instances are kept.
pub fn partial_update_attribute(existing: &Expanded, name: &str, patch: &[Value], now: &str) -> NgsiResult<Expanded> {
    partial_update_attribute_traced(existing, name, patch, now).map(|(out, _)| out)
}

/// [`partial_update_attribute`], with the ledger; all or nothing, so a failure reports nothing.
pub fn partial_update_attribute_traced(
    existing: &Expanded,
    name: &str,
    patch: &[Value],
    now: &str,
) -> NgsiResult<(Expanded, Ledger)> {
    let mut ledger = Ledger::new(Some(existing));
    // Invalid input is reported before a missing attribute.
    for p in patch {
        entity::check_dataset_id(name, p)?;
    }
    let current = entity::instances(existing, name);
    if current.is_empty() {
        return Err(attribute_not_found(existing, name));
    }
    let mut instances = current.to_vec();
    for p in patch {
        let pos = instances
            .iter()
            .position(|old| dataset_id(old) == dataset_id(p))
            .ok_or_else(|| attribute_not_found(existing, name))?;
        if is_null_instance(p) {
            instances.remove(pos);
            ledger.delete(key(name, p));
        } else {
            // Clause 5.6.4.4: "it is not allowed to change the type of an Attribute".
            if let (Some(new), Some(old)) = (p.get("@type"), instances[pos].get("@type"))
                && new != old
            {
                return Err(NgsiError::bad_data(format!(
                    "the type of attribute {name} cannot be changed by a partial update (clause 5.6.4.4)"
                )));
            }
            instances[pos] = merge_instance(&instances[pos], p, now);
            ledger.wrote(key(name, p));
        }
    }
    Ok((with_instances(existing, name, instances, now), ledger))
}

/// PUT /entities/{id}/attrs/{attr} (Replace Attribute, clause 5.6.19.4): each new instance replaces
/// the existing instance with the same datasetId (the default instance without one), keeping its
/// createdAt; other instances are untouched. A missing target instance is ResourceNotFound.
pub fn replace_attribute(existing: &Expanded, name: &str, incoming: &[Value], now: &str) -> NgsiResult<Expanded> {
    replace_attribute_traced(existing, name, incoming, now).map(|(out, _)| out)
}

/// [`replace_attribute`], with the ledger: a write per replaced instance; all or nothing.
pub fn replace_attribute_traced(
    existing: &Expanded,
    name: &str,
    incoming: &[Value],
    now: &str,
) -> NgsiResult<(Expanded, Ledger)> {
    let mut ledger = Ledger::new(Some(existing));
    let mut instances = entity::instances(existing, name).to_vec();
    for new in incoming {
        let pos = instances
            .iter()
            .position(|old| dataset_id(old) == dataset_id(new))
            .ok_or_else(|| attribute_not_found(existing, name))?;
        let created = created_at(&instances[pos]).unwrap_or_else(|| now.to_string());
        instances[pos] = stamp_instance(new, &created, now);
        ledger.wrote(key(name, new));
    }
    Ok((with_instances(existing, name, instances, now), ledger))
}

/// DELETE /entities/{id}/attrs/{attr}.
pub fn delete_attribute(
    existing: &Expanded,
    name: &str,
    dataset: Option<&str>,
    delete_all: bool,
    now: &str,
) -> NgsiResult<Expanded> {
    delete_attribute_traced(existing, name, dataset, delete_all, now).map(|(out, _)| out)
}

/// [`delete_attribute`], with the ledger: a deletion per removed instance.
pub fn delete_attribute_traced(
    existing: &Expanded,
    name: &str,
    dataset: Option<&str>,
    delete_all: bool,
    now: &str,
) -> NgsiResult<(Expanded, Ledger)> {
    let mut ledger = Ledger::new(Some(existing));
    let current = entity::instances(existing, name);
    let remaining: Vec<Value> =
        if delete_all { Vec::new() } else { current.iter().filter(|i| dataset_id(i) != dataset).cloned().collect() };
    if current.is_empty() || remaining.len() == current.len() {
        return Err(attribute_not_found(existing, name));
    }
    for i in current.iter().filter(|i| delete_all || dataset_id(i) == dataset) {
        ledger.delete(key(name, i));
    }
    let mut out = existing.clone();
    if remaining.is_empty() {
        out.remove(name);
    } else {
        out.insert(name.into(), Value::Array(remaining));
    }
    Ok((touch(&out, now), ledger))
}

/// The literal `urn:ngsi-ld:null` as a value or an IRI. A language-tagged string is not Null: in a
/// languageMap only the `@none` entry encodes NGSI-LD Null (clause 4.5.18); `{"nl": "urn:ngsi-ld:null"}`
/// is an entry of the map.
fn is_null_literal(value: &Value) -> bool {
    value.get("@language").is_none()
        && (value.get("@value").and_then(Value::as_str) == Some(NGSI_NULL)
            || value.get("@id").and_then(Value::as_str) == Some(NGSI_NULL))
}

/// One item of an attribute's main member: the literal itself, a one-item list holding it
/// (ListProperty, clause 4.5.21), or a one-item object list whose object is Null (ListRelationship).
fn is_null_item(value: &Value) -> bool {
    if is_null_literal(value) {
        return true;
    }
    match value.get("@list").and_then(Value::as_array) {
        Some(list) => list.len() == 1 && (is_null_item(&list[0]) || is_null_instance(&list[0])),
        None => false,
    }
}

/// Whether an expanded attribute instance carries an NGSI-LD Null (clause 3.1, 4.5.0) as its
/// value, object, languageMap (`{"@none": "urn:ngsi-ld:null"}`, clause 4.5.18), vocab, json,
/// valueList or objectList.
pub(crate) fn is_null_instance(instance: &Value) -> bool {
    is_null_literal(instance)
        || ATTRIBUTE_VALUE_MEMBERS.iter().any(|member| {
            instance
                .get(*member)
                .and_then(Value::as_array)
                .is_some_and(|items| items.len() == 1 && is_null_item(&items[0]))
        })
}

/// A member of an attribute fragment in a merge (sub-attribute or value) set to NGSI-LD Null.
fn is_null_member(value: &Value) -> bool {
    match value {
        Value::Array(items) => items.iter().any(|i| is_null_item(i) || is_null_instance(i)),
        other => is_null_literal(other),
    }
}

fn contains_null(value: &Value) -> bool {
    match value {
        Value::Array(items) => items.iter().any(contains_null),
        Value::Object(members) => is_null_literal(value) || members.values().any(contains_null),
        _ => false,
    }
}

fn null_error(name: &str) -> NgsiError {
    NgsiError::bad_data(format!(
        "attribute {name} holds an NGSI-LD Null, which is only allowed in partial update and merge operations \
         (clause 5.5.4)"
    ))
}

/// Clause 5.5.4: outside the Fragments of partial update and merge operations, an NGSI-LD Null
/// anywhere in an attribute (its value, object or languageMap, a sub-attribute, or a key of a
/// JSON object value) is BadRequestData. Applies to create, append, replace and batch create.
pub fn reject_nulls(entity: &Expanded) -> NgsiResult<()> {
    match entity::attribute_names(entity).find(|name| contains_null(&entity[name.as_str()])) {
        Some(name) => Err(null_error(name)),
        None => Ok(()),
    }
}

/// [`reject_nulls`] for the instances of one attribute (Replace Attribute, clause 5.6.19).
pub fn reject_null_instances(name: &str, instances: &[Value]) -> NgsiResult<()> {
    if instances.iter().any(contains_null) { Err(null_error(name)) } else { Ok(()) }
}

/// PATCH /entities/{id} (Merge Entity, clause 5.6.17.4): adds new attributes, merges existing
/// instances matched by datasetId, and deletes the matching instance where the fragment's value is
/// NGSI-LD Null (a Null with no matching instance is not appended).
pub fn merge(existing: &Expanded, fragment: &Expanded, now: &str) -> Expanded {
    merge_traced(existing, fragment, now).0
}

/// [`merge`], with the ledger: a write per patched or added instance (a patch that changes
/// nothing is still a write), a deletion per Null that matched an instance.
pub fn merge_traced(existing: &Expanded, fragment: &Expanded, now: &str) -> (Expanded, Ledger) {
    let mut ledger = Ledger::new(Some(existing));
    // Overwrite is allowed in Merge Entity, so a scope in the fragment becomes the entity's
    // scope, and NGSI-LD Null removes it (clause 5.6.17.4).
    let mut out = with_fragment_scope(existing.clone(), fragment, false);
    let merged_types = merge_types(existing, fragment);
    if !merged_types.is_empty() {
        out.insert("@type".into(), json!(merged_types));
    }
    for (name, incoming) in fragment_attributes(fragment) {
        let mut instances = entity::instances(existing, name).to_vec();
        for patch in incoming {
            let pos = instances.iter().position(|old| dataset_id(old) == dataset_id(patch));
            match (pos, is_null_instance(patch)) {
                (Some(pos), true) => {
                    instances.remove(pos);
                    ledger.delete(key(name, patch));
                }
                (None, true) => {}
                (Some(pos), false) => {
                    instances[pos] = deep_merge_instance(&instances[pos], patch, now);
                    ledger.wrote(key(name, patch));
                }
                (None, false) => {
                    instances.push(stamp_instance(patch, now, now));
                    ledger.wrote(key(name, patch));
                }
            }
        }
        if instances.is_empty() {
            out.remove(name.as_str());
        } else {
            out.insert(name.clone(), Value::Array(instances));
        }
    }
    (touch(&out, now), ledger)
}

fn merge_types(existing: &Expanded, fragment: &Expanded) -> Vec<String> {
    let mut types = entity::types(existing);
    for t in entity::types(fragment) {
        if !types.contains(&t) {
            types.push(t);
        }
    }
    types
}

/// The entity without the attributes `keep` rejects, or `None` when it keeps them all (Purge
/// Entities with `drop` or `keep`, clause 5.6.21.4).
pub fn retain_attributes(existing: &Expanded, keep: impl Fn(&str) -> bool, now: &str) -> Option<Expanded> {
    retain_attributes_traced(existing, keep, now).map(|(out, _)| out)
}

/// [`retain_attributes`], with the ledger: a deletion per instance of every removed attribute.
pub fn retain_attributes_traced(
    existing: &Expanded,
    keep: impl Fn(&str) -> bool,
    now: &str,
) -> Option<(Expanded, Ledger)> {
    let mut ledger = Ledger::new(Some(existing));
    for k in crate::intent::keys_in_order(existing).into_iter().filter(|k| !keep(&k.0)) {
        ledger.delete(k);
    }
    let out: Expanded = existing
        .iter()
        .filter(|(k, _)| entity::is_entity_member(k) || keep(k))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    (out.len() < existing.len()).then(|| (touch(&out, now), ledger))
}

/// PUT /entities/{id} (Replace Entity): new content, original creation time.
pub fn replace_entity(existing: &Expanded, replacement: &Expanded, now: &str) -> Expanded {
    replace_entity_traced(existing, replacement, now).0
}

/// [`replace_entity`], with the ledger: a write per replacement instance (identical content
/// included), a deletion per earlier instance the replacement lacks.
pub fn replace_entity_traced(existing: &Expanded, replacement: &Expanded, now: &str) -> (Expanded, Ledger) {
    let (mut out, written) = create_traced(replacement, now);
    let mut ledger = Ledger::new(Some(existing));
    let kept: std::collections::BTreeSet<crate::intent::Key> = written.entries().into_iter().map(|(k, _)| k).collect();
    for (k, _) in written.entries() {
        ledger.wrote(k);
    }
    for k in crate::intent::keys_in_order(existing).into_iter().filter(|k| !kept.contains(k)) {
        ledger.delete(k);
    }
    if let Some(created) = existing.get(CREATED_AT) {
        out.insert(CREATED_AT.into(), created.clone());
    }
    (out, ledger)
}

fn attribute_not_found(entity: &Expanded, name: &str) -> NgsiError {
    let id = entity::id(entity).unwrap_or_default();
    NgsiError::not_found(format!("Attribute {name} on Entity {id} was not found.")).with_instance("Attribute")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prop(v: Value) -> Value {
        json!([{ "@type": [PROPERTY], HAS_VALUE: [{ "@value": v }] }])
    }

    fn entity_with(attr: &str, v: Value) -> Expanded {
        let mut e = Expanded::new();
        e.insert("@id".into(), json!("urn:ngsi-ld:T:1"));
        e.insert("@type".into(), json!(["https://example.org/T"]));
        e.insert(attr.into(), prop(v));
        create(&e, "2026-01-01T00:00:00.000000Z")
    }

    #[test]
    fn update_appends_missing_attributes_and_keeps_created_at() {
        let e = entity_with("https://example.org/a", json!(1));
        let mut frag = Expanded::new();
        frag.insert("https://example.org/a".into(), prop(json!(2)));
        frag.insert("https://example.org/new".into(), prop(json!(3)));
        let (out, result) = update(&e, &frag, "2026-01-02T00:00:00.000000Z");
        assert!(result.is_complete());
        assert_eq!(out["https://example.org/new"][0][HAS_VALUE][0]["@value"], json!(3));
        assert_eq!(out["https://example.org/a"][0][HAS_VALUE][0]["@value"], json!(2));
        let created = created_at(&out["https://example.org/a"][0]).unwrap();
        assert_eq!(created, "2026-01-01T00:00:00.000000Z");
    }

    #[test]
    fn update_with_null_deletes_the_instance() {
        let e = entity_with("https://example.org/a", json!(1));
        let mut frag = Expanded::new();
        frag.insert("https://example.org/a".into(), prop(json!(NGSI_NULL)));
        let (out, _) = update(&e, &frag, "2026-01-02T00:00:00.000000Z");
        assert!(out.get("https://example.org/a").is_none());
    }

    #[test]
    fn append_no_overwrite_keeps_existing() {
        let e = entity_with("https://example.org/a", json!(1));
        let mut frag = Expanded::new();
        frag.insert("https://example.org/a".into(), prop(json!(9)));
        let (out, result) = append(&e, &frag, true, "2026-01-02T00:00:00.000000Z");
        assert!(!result.is_complete());
        assert_eq!(out["https://example.org/a"][0][HAS_VALUE][0]["@value"], json!(1));
    }

    /// Clause 5.6.2.5: `updated` lists the attributes "actually updated". A Null that matches no
    /// instance updates nothing, so its attribute is in neither list; a value or a Null that
    /// removed an instance makes it updated.
    #[test]
    fn update_lists_only_attributes_it_wrote_or_deleted() {
        let (a, b, c) = ("https://example.org/a", "https://example.org/b", "https://example.org/c");
        let mut e = entity_with(a, json!(1));
        e.insert(c.into(), prop(json!(3)));
        let null = || json!([{"@type": [PROPERTY], HAS_VALUE: [{"@value": NGSI_NULL}]}]);
        let null_in =
            |ds: &str| json!({"@type": [PROPERTY], HAS_VALUE: [{"@value": NGSI_NULL}], DATASET_ID: [{"@id": ds}]});
        let mut frag = Expanded::new();
        frag.insert(b.into(), null());
        frag.insert(a.into(), json!([null_in("urn:ngsi-ld:Dataset:none"), prop(json!(5))[0].clone()]));
        frag.insert(c.into(), null());
        let (out, result, ledger) = update_traced(&e, &frag, "2026-01-02T00:00:00.000000Z");
        assert_eq!(result.updated, vec![a.to_string(), c.to_string()], "b's Null matched nothing");
        assert!(result.not_updated.is_empty());
        assert!(out.get(b).is_none() && out.get(c).is_none());
        let acts: Vec<_> = ledger.entries().into_iter().map(|((n, _), act)| (n, act)).collect();
        assert_eq!(
            acts,
            vec![(a.to_string(), crate::intent::Act::Wrote), (c.to_string(), crate::intent::Act::Deleted)]
        );
    }

    /// Clause 5.6.3.5: `updated` lists the attributes "actually appended". An attribute whose new
    /// instance was appended while an existing one was skipped is in both lists, and the reason
    /// names what was skipped; a wholly skipped attribute keeps the plain reason.
    #[test]
    fn append_no_overwrite_names_a_partly_written_attribute_in_both_lists() {
        let (a, b) = ("https://example.org/a", "https://example.org/b");
        let mut e = entity_with(a, json!(1));
        e.insert(b.into(), prop(json!(2)));
        let lidar = "urn:ngsi-ld:Dataset:lidar";
        let mut frag = Expanded::new();
        frag.insert(
            a.into(),
            json!([prop(json!(7))[0].clone(), {"@type": [PROPERTY], HAS_VALUE: [{"@value": 8}], DATASET_ID: [{"@id": lidar}]}]),
        );
        frag.insert(b.into(), prop(json!(9)));
        let (out, result, ledger) = append_traced(&e, &frag, true, "2026-01-02T00:00:00.000000Z");
        assert_eq!(result.updated, vec![a.to_string()]);
        assert_eq!(
            result.not_updated,
            vec![
                (
                    a.to_string(),
                    "attribute instance already exists and noOverwrite is set; skipped: the default instance"
                        .to_string()
                ),
                (b.to_string(), "attribute instance already exists and noOverwrite is set".to_string()),
            ]
        );
        assert!(!result.is_complete(), "still a 207");
        assert_eq!(out[a].as_array().unwrap().len(), 2);
        assert_eq!(ledger.entries().len(), 1, "only the lidar instance was written");
    }

    #[test]
    fn ngsi_ld_null_is_not_a_dataset_id() {
        let e = entity_with("https://example.org/a", json!(1));
        let null_set = json!({"@type": [PROPERTY], HAS_VALUE: [{"@value": 2}], DATASET_ID: [{"@id": NGSI_NULL}]});
        let err = partial_update_attribute(
            &e,
            "https://example.org/a",
            std::slice::from_ref(&null_set),
            "2026-01-02T00:00:00Z",
        );
        assert!(err.is_err());
        assert!(entity::validate_attribute("a", &json!([null_set])).is_err());
        let named = json!([{"@type": [PROPERTY], HAS_VALUE: [{"@value": 2}], DATASET_ID: [{"@id": "urn:ngsi-ld:Dataset:ward"}]}]);
        assert!(entity::validate_attribute("a", &named).is_ok());
    }

    #[test]
    fn merge_deletes_with_null_sentinel() {
        let e = entity_with("https://example.org/a", json!(1));
        let mut frag = Expanded::new();
        frag.insert("https://example.org/a".into(), prop(json!(NGSI_NULL)));
        let out = merge(&e, &frag, "2026-01-02T00:00:00.000000Z");
        assert!(out.get("https://example.org/a").is_none());
    }

    /// Expands compacted NGSI-LD with the vendored core context, offline, as a request would be.
    async fn expand(compacted: Value) -> Expanded {
        let ld = crate::ld::Ld::new(false, std::time::Duration::from_secs(1), 1).unwrap();
        ld.expand_object(compacted.as_object().unwrap(), &ld.core()).await.unwrap()
    }

    fn building() -> Value {
        json!({
            "id": "urn:ngsi-ld:Building:1", "type": "Building",
            "name": {"type": "Property", "value": "Clinic A"},
            "street": {"type": "LanguageProperty", "languageMap": {"fr": "Grand Place", "nl": "Grote Markt"}},
            "ward": [{"type": "Property", "value": "north"},
                     {"type": "Property", "value": "south", "datasetId": "urn:ngsi-ld:Dataset:b"}]
        })
    }

    const T0: &str = "2026-01-01T00:00:00.000000Z";
    const T1: &str = "2026-01-02T00:00:00.000000Z";
    const STREET: &str = "https://uri.etsi.org/ngsi-ld/default-context/street";
    const WARD: &str = "https://uri.etsi.org/ngsi-ld/default-context/ward";

    #[tokio::test(flavor = "multi_thread")]
    async fn null_is_detected_in_every_place_clause_5_5_4_names() {
        let nulls = [
            json!({"name": {"type": "Property", "value": NGSI_NULL}}),
            json!({"owner": {"type": "Relationship", "object": NGSI_NULL}}),
            json!({"street": {"type": "LanguageProperty", "languageMap": {"@none": NGSI_NULL}}}),
            json!({"name": {"type": "Property", "value": 1, "source": {"type": "Property", "value": NGSI_NULL}}}),
            json!({"address": {"type": "Property", "value": {"city": "Berlin", "country": NGSI_NULL}}}),
        ];
        for fragment in nulls {
            let err = reject_nulls(&expand(fragment.clone()).await).unwrap_err();
            assert_eq!(err.kind, crate::error::ErrorKind::BadRequestData, "{fragment}");
        }
        reject_nulls(&expand(building()).await).unwrap();
        // The literal as part of a longer string, or as an ordinary language entry, is not Null.
        reject_nulls(&expand(json!({"note": {"type": "Property", "value": "see urn:ngsi-ld:null docs"}})).await)
            .unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_language_map_null_deletes_in_update_and_merge() {
        let entity = create(&expand(building()).await, T0);
        let fragment =
            expand(json!({"street": {"type": "LanguageProperty", "languageMap": {"@none": NGSI_NULL}}})).await;
        let (updated, _) = update(&entity, &fragment, T1);
        assert!(updated.get(STREET).is_none(), "Update Attributes, clause 5.6.2.4");
        let merged = merge(&entity, &fragment, T1);
        assert!(merged.get(STREET).is_none(), "Merge Entity, clause 5.6.17.4");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_tagged_language_entry_set_to_null_is_not_an_attribute_null() {
        let entity = create(&expand(building()).await, T0);
        let fragment = expand(json!({"street": {"type": "LanguageProperty", "languageMap": {"nl": NGSI_NULL}}})).await;
        assert!(update(&entity, &fragment, T1).0.get(STREET).is_some(), "only {{\"@none\": ...}} deletes");
        assert!(merge(&entity, &fragment, T1).get(STREET).is_some());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn merge_null_deletes_only_the_matching_dataset_instance() {
        let entity = create(&expand(building()).await, T0);
        let fragment = expand(json!({"ward": {"type": "Property", "value": NGSI_NULL,
                                               "datasetId": "urn:ngsi-ld:Dataset:b"}}))
        .await;
        let merged = merge(&entity, &fragment, T1);
        let wards = merged[WARD].as_array().unwrap();
        assert_eq!(wards.len(), 1);
        assert_eq!(dataset_id(&wards[0]), None);
        // A Null for an instance that does not exist is not appended.
        let absent = expand(json!({"ward": {"type": "Property", "value": NGSI_NULL,
                                             "datasetId": "urn:ngsi-ld:Dataset:z"}}))
        .await;
        assert_eq!(merge(&entity, &absent, T1)[WARD].as_array().unwrap().len(), 2);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn instance_operations_keep_the_other_datasets() {
        let entity = create(&expand(building()).await, T0);
        let replaced = replace_attribute(
            &entity,
            WARD,
            &expand(json!({"ward": {"type": "Property", "value": "east"}})).await[WARD].as_array().unwrap().clone(),
            T1,
        )
        .unwrap();
        let wards = replaced[WARD].as_array().unwrap();
        assert_eq!(wards.len(), 2, "Replace Attribute without datasetId replaces the default instance only");
        assert!(wards.iter().any(|w| w[HAS_VALUE][0]["@value"] == json!("east") && dataset_id(w).is_none()));
        assert_eq!(created_at(&wards[0]).as_deref(), Some(T0), "createdAt is kept");
        let missing =
            expand(json!({"ward": {"type": "Property", "value": 1, "datasetId": "urn:ngsi-ld:Dataset:z"}})).await;
        assert!(replace_attribute(&entity, WARD, missing[WARD].as_array().unwrap(), T1).is_err());

        let null_b =
            expand(json!({"ward": {"type": "Property", "value": NGSI_NULL, "datasetId": "urn:ngsi-ld:Dataset:b"}}))
                .await;
        let patched = partial_update_attribute(&entity, WARD, null_b[WARD].as_array().unwrap(), T1).unwrap();
        let wards = patched[WARD].as_array().unwrap();
        assert_eq!(wards.len(), 1, "a Null value deletes the targeted instance");
        assert_eq!(dataset_id(&wards[0]), None);
        let null_default = expand(json!({"ward": {"type": "Property", "value": NGSI_NULL}})).await;
        let gone = partial_update_attribute(&patched, WARD, null_default[WARD].as_array().unwrap(), T1).unwrap();
        assert!(gone.get(WARD).is_none(), "the last instance gone, the attribute is gone");

        let relationship = expand(json!({"ward": {"type": "Relationship", "object": "urn:ngsi-ld:Ward:east"}})).await;
        let changed = partial_update_attribute(&entity, WARD, relationship[WARD].as_array().unwrap(), T1);
        assert!(changed.is_err(), "a partial update cannot change the type of an attribute (5.6.4.4)");
    }

    #[test]
    fn delete_missing_attribute_is_not_found() {
        let e = entity_with("https://example.org/a", json!(1));
        let err = delete_attribute(&e, "https://example.org/b", None, false, "x").unwrap_err();
        assert_eq!(err.status().as_u16(), 404);
    }

    fn with_type_and_scope(types: &[&str], scope: &[&str]) -> Expanded {
        let mut e = Expanded::new();
        e.insert("@id".into(), json!("urn:ngsi-ld:T:1"));
        e.insert("@type".into(), json!(types));
        if !scope.is_empty() {
            e.insert(SCOPE.into(), json!(scope.iter().map(|s| json!({"@value": s})).collect::<Vec<_>>()));
        }
        e
    }

    fn fragment(types: &[&str], scope: &[&str]) -> Expanded {
        let mut f = with_type_and_scope(types, scope);
        f.remove("@id");
        if types.is_empty() {
            f.remove("@type");
        }
        f
    }

    fn scope_of(e: &Expanded) -> Vec<&str> {
        e.get(SCOPE)
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v["@value"].as_str()).collect())
            .unwrap_or_default()
    }

    #[test]
    fn append_and_update_add_types() {
        let e = with_type_and_scope(&["ex:Building"], &[]);
        let f = fragment(&["ex:Vehicle", "ex:Building"], &[]);
        for out in [append(&e, &f, false, "t").0, update(&e, &f, "t").0, append(&e, &f, true, "t").0] {
            assert_eq!(entity::types(&out), ["ex:Building", "ex:Vehicle"]);
        }
    }

    #[test]
    fn scope_follows_clauses_5_6_2_and_5_6_3() {
        let e = with_type_and_scope(&["ex:B"], &["/Madrid"]);
        let f = fragment(&[], &["/CompanyA"]);
        assert_eq!(scope_of(&append(&e, &f, false, "t").0), ["/CompanyA"], "append overwrites");
        assert_eq!(scope_of(&append(&e, &f, true, "t").0), ["/Madrid", "/CompanyA"], "noOverwrite adds");
        assert_eq!(scope_of(&update(&e, &f, "t").0), ["/CompanyA"], "update replaces");
        let bare = with_type_and_scope(&["ex:B"], &[]);
        assert!(scope_of(&update(&bare, &f, "t").0).is_empty(), "update ignores a scope the entity lacks");
        assert_eq!(scope_of(&append(&bare, &f, false, "t").0), ["/CompanyA"], "append adds one");
        let same = fragment(&[], &["/Madrid"]);
        assert_eq!(scope_of(&append(&e, &same, true, "t").0), ["/Madrid"], "no duplicate scope");
        let null = fragment(&[], &[NGSI_NULL]);
        assert!(!update(&e, &null, "t").0.contains_key(SCOPE), "Null removes the scope");
    }
}
