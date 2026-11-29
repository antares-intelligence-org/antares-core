//! Helpers over an entity in expanded JSON-LD form:
//! `{"@id": ..., "@type": [...], "<attr IRI>": [ {attribute instance}, ... ], ...}`.
//! All helpers return new values; nothing mutates a caller's entity in place.

use super::vocab::*;
use crate::error::{NgsiError, NgsiResult};
use serde_json::{Map, Value, json};

pub type Expanded = Map<String, Value>;

/// Timestamp in the format Scorpio emits (microsecond precision, `Z` suffix).
pub fn now_timestamp() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.6fZ").to_string()
}

pub fn datetime_value(ts: &str) -> Value {
    json!([{ "@type": DATETIME, "@value": ts }])
}

pub fn id(entity: &Expanded) -> Option<&str> {
    entity.get("@id").and_then(Value::as_str)
}

pub fn types(entity: &Expanded) -> Vec<String> {
    match entity.get("@type") {
        Some(Value::Array(items)) => items.iter().filter_map(|t| t.as_str().map(str::to_string)).collect(),
        Some(Value::String(t)) => vec![t.clone()],
        _ => Vec::new(),
    }
}

/// Entity members that are not attributes.
pub fn is_entity_member(key: &str) -> bool {
    key.starts_with('@') || is_system_member(key) || key == "https://uri.etsi.org/ngsi-ld/scope"
}

/// Names (IRIs) of the attributes of an entity.
pub fn attribute_names(entity: &Expanded) -> impl Iterator<Item = &String> {
    entity.keys().filter(|k| !is_entity_member(k))
}

/// The instances of one attribute.
pub fn instances<'a>(entity: &'a Expanded, attr: &str) -> &'a [Value] {
    entity.get(attr).and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
}

pub fn instance_type(instance: &Value) -> Option<&str> {
    match instance.get("@type") {
        Some(Value::Array(items)) => items.first().and_then(Value::as_str),
        Some(Value::String(t)) => Some(t),
        _ => None,
    }
}

pub fn dataset_id(instance: &Value) -> Option<&str> {
    instance
        .get(DATASET_ID)
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(|d| d.get("@id"))
        .and_then(Value::as_str)
}

/// The first `@value` (or `@id`) found under `key` of an expanded object.
pub fn first_scalar<'a>(object: &'a Value, key: &str) -> Option<&'a Value> {
    let first = object.get(key)?.as_array()?.first()?;
    first.get("@value").or_else(|| first.get("@id"))
}

/// Returns a copy of `instance` with system timestamps set. `created` is kept when the
/// attribute already existed.
pub fn stamp_instance(instance: &Value, created: &str, modified: &str) -> Value {
    let mut copy = instance.as_object().cloned().unwrap_or_default();
    copy.insert(CREATED_AT.into(), datetime_value(created));
    copy.insert(MODIFIED_AT.into(), datetime_value(modified));
    Value::Object(copy)
}

/// The `createdAt` timestamp of an attribute instance or entity, if present.
pub fn created_at(object: &Value) -> Option<String> {
    first_scalar(object, CREATED_AT).and_then(Value::as_str).map(str::to_string)
}

/// Validates the shape of one expanded attribute and returns its instances.
pub fn validate_attribute(name: &str, value: &Value) -> NgsiResult<Vec<Value>> {
    let instances = value.as_array().ok_or_else(|| NgsiError::bad_data(format!("attribute {name} is not valid")))?;
    if instances.is_empty() {
        return Err(NgsiError::bad_data(format!("attribute {name} has no instances")));
    }
    for instance in instances {
        let ty = instance_type(instance).ok_or_else(|| NgsiError::bad_data(format!("attribute {name} has no type")))?;
        if !ATTRIBUTE_TYPES.contains(&ty) {
            return Err(NgsiError::bad_data(format!("attribute {name} has an unknown type {ty}")));
        }
        let required = match ty {
            PROPERTY | GEOPROPERTY => Some(HAS_VALUE),
            RELATIONSHIP => Some(HAS_OBJECT),
            LANGUAGEPROPERTY => Some(HAS_LANGUAGE_MAP),
            VOCABPROPERTY => Some(HAS_VOCAB),
            LISTPROPERTY => Some(HAS_VALUE_LIST),
            LISTRELATIONSHIP => Some(HAS_OBJECT_LIST),
            JSONPROPERTY => Some(HAS_JSON),
            _ => None,
        };
        if let Some(member) = required
            && instance.get(member).is_none()
        {
            return Err(NgsiError::bad_data(format!("attribute {name} is missing its value")));
        }
        if ty == LISTRELATIONSHIP && instance.get(HAS_OBJECT).is_some() {
            return Err(NgsiError::bad_data(format!(
                "attribute {name} is a ListRelationship, which has an objectList and no object (clause 4.5.22)"
            )));
        }
        check_object_list(name, instance)?;
        check_dataset_id(name, instance)?;
    }
    Ok(instances.clone())
}

/// Clause 4.5.22.2: a ListRelationship's objectList is an ordered array of Relationship Objects,
/// each a JSON object whose single member is `object`, holding a URI. Concise strings are already
/// turned into such objects (clause 4.5.22.3), so the expanded instance holds one `@list` of nodes
/// with a single `hasObject` reference each. An instance without an objectList is left to the
/// caller (it is mandatory for a whole ListRelationship, optional in a partial update).
pub fn check_object_list(name: &str, instance: &Value) -> NgsiResult<()> {
    let Some(lists) = instance.get(HAS_OBJECT_LIST) else { return Ok(()) };
    let bad = |why: &str| NgsiError::bad_data(format!("the objectList of attribute {name} {why} (clause 4.5.22)"));
    let items = match lists.as_array().map(Vec::as_slice) {
        Some([list]) => list.get("@list").and_then(Value::as_array).ok_or_else(|| bad("is not an ordered array"))?,
        _ => return Err(bad("is not an ordered array")),
    };
    items.iter().try_for_each(|item| list_object(item).map_err(bad))
}

/// One Relationship Object of an objectList: `{"object": URI}` and nothing else.
fn list_object(item: &Value) -> Result<(), &'static str> {
    let map = item.as_object().ok_or("holds an entry that is not an object with a URI")?;
    let objects = map.get(HAS_OBJECT).and_then(Value::as_array).ok_or("holds an entry without an object")?;
    if map.len() != 1 {
        return Err("holds an entry with members other than object");
    }
    let [object] = objects.as_slice() else { return Err("holds an entry with more than one object") };
    match object.get("@id").and_then(Value::as_str) {
        Some(uri) if validate_uri(uri).is_ok() => Ok(()),
        _ => Err("holds an object that is not a URI"),
    }
}

/// A datasetId names an instance; NGSI-LD Null is the encoding of null (clause 4.5.0), so it
/// cannot be one, and an instance's datasetId cannot be removed (clause 4.5.5).
pub fn check_dataset_id(name: &str, instance: &Value) -> NgsiResult<()> {
    if dataset_id(instance) == Some(NGSI_NULL) {
        return Err(NgsiError::bad_data(format!("the datasetId of attribute {name} cannot be NGSI-LD Null")));
    }
    Ok(())
}

/// Checks that an expanded payload is a well-formed entity (id, type, valid attributes).
pub fn validate_entity(entity: &Expanded) -> NgsiResult<()> {
    let entity_id = id(entity).ok_or_else(|| NgsiError::bad_data("An entity id is mandatory"))?;
    validate_uri(entity_id)?;
    if types(entity).is_empty() {
        return Err(NgsiError::bad_data("An entity type is mandatory"));
    }
    validate_attributes(entity)
}

pub fn validate_attributes(fragment: &Expanded) -> NgsiResult<()> {
    for name in attribute_names(fragment) {
        validate_attribute(name, &fragment[name])?;
    }
    for scope in crate::query::scope::scopes_of(fragment) {
        crate::query::scope::validate_scope(&scope)?;
    }
    Ok(())
}

/// An entity id must be an absolute URI (it needs a scheme).
pub fn validate_uri(candidate: &str) -> NgsiResult<()> {
    let valid = candidate.split_once(':').is_some_and(|(scheme, rest)| {
        !rest.is_empty()
            && scheme.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
            && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
    }) && !candidate.chars().any(|c| c.is_whitespace() || "<>\"{}|\\^`".contains(c));
    if valid { Ok(()) } else { Err(NgsiError::bad_data(format!("id is not a URI: {candidate}"))) }
}

fn is_term(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(char::is_alphabetic) && chars.all(|c| c.is_alphanumeric() || c == '_')
}

/// Clause 4.6.2: an attribute or type name is a term (a letter, then letters, digits or `_`),
/// optionally `prefix:term`, or a full IRI. Anything else is BadRequestData.
pub fn validate_name(name: &str) -> NgsiResult<()> {
    let prefixed = name.split_once(':').is_some_and(|(prefix, term)| is_term(prefix) && is_term(term));
    if is_term(name) || prefixed || (name.contains("://") && validate_uri(name).is_ok()) {
        Ok(())
    } else {
        Err(NgsiError::bad_data(format!("{name:?} is not a valid attribute name (clause 4.6.2)")))
    }
}

/// Returns a copy of the entity with every system timestamp removed (entity and attributes,
/// including sub-attributes).
pub fn strip_system(entity: &Expanded) -> Expanded {
    entity.iter().filter(|(k, _)| !is_system_member(k)).map(|(k, v)| (k.clone(), strip_system_value(k, v))).collect()
}

fn strip_system_value(key: &str, value: &Value) -> Value {
    if key.starts_with('@') || key == HAS_VALUE || key == HAS_JSON {
        return value.clone();
    }
    match value {
        Value::Array(items) => Value::Array(items.iter().map(|i| strip_system_value("", i)).collect()),
        Value::Object(map) => Value::Object(strip_system(map)),
        other => other.clone(),
    }
}

/// Keeps only the requested attributes (by IRI). `None` keeps everything.
pub fn project(entity: &Expanded, attrs: Option<&[String]>) -> Expanded {
    match attrs {
        None => entity.clone(),
        Some(keep) => entity
            .iter()
            .filter(|(k, _)| is_entity_member(k) || keep.iter().any(|a| a == *k))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_follow_clause_4_6_2() {
        for ok in ["speed", "fuel_level", "Größe", "ex:speed", "https://example.org/speed", "a1"] {
            assert!(validate_name(ok).is_ok(), "{ok}");
        }
        for bad in ["invalid(Name", "1speed", "", "sp eed", "a:b(", "_x"] {
            assert!(validate_name(bad).is_err(), "{bad}");
        }
    }
}
