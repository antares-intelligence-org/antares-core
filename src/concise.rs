//! The concise representation of attributes (ETSI GS CIM 009 V1.9.1 clauses 4.5.2.3, 4.5.3.3,
//! 4.5.18.3, 4.5.20.3, 4.5.21.3, 4.5.22.3, 4.5.24.3 and 4.7.3), on compacted JSON.
//!
//! Input: [`entity`] and [`fragment`] turn concise attributes into normalized ones before JSON-LD
//! expansion, so every later step sees the normalized form. A normalized attribute (one with a
//! `type`) is left as it is, sub-attributes included, since the clauses treat "the whole
//! Attribute" as normalized then. Otherwise the type is inferred from the one member that carries
//! the value (`value`, `object`, `objectList`, `valueList`, `languageMap`, `vocab`, `json`), with
//! GeoProperty for a `value` that is a GeoJSON geometry. A GeoJSON geometry given directly is a
//! GeoProperty value, and anything else a Property value. An array is several instances (clause 4.5.5)
//! when every item is an object with a type or a value member, and otherwise one Property value.
//!
//! Output: [`render`] turns a compacted entity in the normalized representation into the concise
//! one: types are dropped where the input rules infer them back, a Property or GeoProperty with
//! nothing but its value becomes that value, and a ListRelationship's objects become URIs. Where
//! dropping the type would change what the input rules read (a Property whose value is a GeoJSON
//! geometry, or a bare value that would be read as an attribute or as several instances), the
//! longer form is kept, so that the representation stays lossless.

use serde_json::{Map, Value};

/// Members of an entity that are not attributes.
const ENTITY_MEMBERS: [&str; 9] =
    ["id", "@id", "type", "@type", "@context", "scope", "createdAt", "modifiedAt", "deletedAt"];

/// The members that hold an attribute's value, each with the type it implies.
const VALUE_MEMBERS: [(&str, &str); 7] = [
    ("value", "Property"),
    ("object", "Relationship"),
    ("objectList", "ListRelationship"),
    ("valueList", "ListProperty"),
    ("languageMap", "LanguageProperty"),
    ("vocab", "VocabProperty"),
    ("json", "JsonProperty"),
];

/// Members of an attribute instance that are not sub-attributes.
const INSTANCE_MEMBERS: [&str; 26] = [
    "type",
    "value",
    "object",
    "objectList",
    "valueList",
    "languageMap",
    "vocab",
    "json",
    "datasetId",
    "observedAt",
    "unitCode",
    "valueType",
    "objectType",
    "expiresAt",
    "createdAt",
    "modifiedAt",
    "deletedAt",
    "instanceId",
    "lang",
    "previousValue",
    "previousObject",
    "previousObjectList",
    "previousValueList",
    "previousLanguageMap",
    "previousVocab",
    "previousJson",
];

/// Members added by Linked Entity retrieval (clause 4.5.23), already in the requested form.
const LINKED_MEMBERS: [&str; 2] = ["entity", "entityList"];

/// GeoJSON geometry types (clause 4.7.1, IETF RFC 7946).
const GEOMETRIES: [&str; 6] = ["Point", "MultiPoint", "LineString", "MultiLineString", "Polygon", "MultiPolygon"];

/// Whether a value is a GeoJSON geometry (clause 4.7).
fn is_geometry(value: &Value) -> bool {
    value.get("type").and_then(Value::as_str).is_some_and(|t| GEOMETRIES.contains(&t))
        && value.get("coordinates").is_some_and(Value::is_array)
}

/// Whether an array item reads as an attribute instance rather than as part of a value.
fn is_instance(item: &Value) -> bool {
    item.as_object().is_some_and(|m| m.contains_key("type") || VALUE_MEMBERS.iter().any(|(k, _)| m.contains_key(*k)))
}

/// The normalized form of the attributes of an entity or entity fragment, as received.
pub fn entity(object: &Map<String, Value>) -> Map<String, Value> {
    object
        .iter()
        .map(|(key, value)| match ENTITY_MEMBERS.contains(&key.as_str()) {
            true => (key.clone(), value.clone()),
            false => (key.clone(), attribute(value)),
        })
        .collect()
}

/// The normalized form of an Attribute Fragment (Partial Attribute Update, clause 5.6.4): its own
/// members stay as sent, since the stored attribute supplies what they leave out; concise
/// sub-attributes become normalized.
pub fn fragment(value: &Value) -> Value {
    match value {
        Value::Object(map) if !map.contains_key("type") => Value::Object(with_object_list(with_sub_attributes(map))),
        Value::Object(map) if lists_objects(map) => Value::Object(with_object_list(map.clone())),
        other => other.clone(),
    }
}

/// Whether a typed instance is a ListRelationship, whose objectList may hold URIs in the concise
/// representation even when the type is given (clause 5.2.37).
fn lists_objects(map: &Map<String, Value>) -> bool {
    map.get("type").and_then(Value::as_str) == Some("ListRelationship")
}

fn with_object_list(map: Map<String, Value>) -> Map<String, Value> {
    map.into_iter()
        .map(|(key, item)| match key.as_str() {
            "objectList" => (key, object_list(&item)),
            _ => (key, item),
        })
        .collect()
}

/// An attribute: one instance or an array of instances (an empty array is left for validation).
pub fn attribute(value: &Value) -> Value {
    match value {
        Value::Array(items) if items.is_empty() => value.clone(),
        Value::Array(items) if items.iter().all(is_instance) => Value::Array(items.iter().map(instance).collect()),
        other => instance(other),
    }
}

fn property(value: &Value) -> Value {
    let kind = if is_geometry(value) { "GeoProperty" } else { "Property" };
    let mut out = Map::new();
    out.insert("type".into(), Value::String(kind.into()));
    out.insert("value".into(), value.clone());
    Value::Object(out)
}

fn instance(value: &Value) -> Value {
    let Some(map) = value.as_object() else {
        // A JSON null is not a value (clause 4.5.0); validation rejects it as sent.
        return if value.is_null() { Value::Null } else { property(value) };
    };
    if map.contains_key("type") {
        // A GeoJSON geometry has a type too; it is a GeoProperty value (clause 4.7.3), since no
        // attribute type is a geometry type.
        return if is_geometry(value) && !map.contains_key("value") {
            property(value)
        } else if lists_objects(map) {
            Value::Object(with_object_list(map.clone()))
        } else {
            value.clone()
        };
    }
    let present: Vec<&(&str, &str)> = VALUE_MEMBERS.iter().filter(|(k, _)| map.contains_key(*k)).collect();
    let [(member, kind)] = present.as_slice() else {
        // No value member: the object is the value. Several: not an attribute; left for
        // validation to reject.
        return if present.is_empty() { property(value) } else { value.clone() };
    };
    let kind = match *member {
        "value" if map.get("value").is_some_and(is_geometry) => "GeoProperty",
        _ => kind,
    };
    let mut out = Map::new();
    out.insert("type".into(), Value::String(kind.into()));
    out.extend(with_object_list(with_sub_attributes(map)));
    Value::Object(out)
}

/// The members of an instance, with its sub-attributes normalized.
fn with_sub_attributes(map: &Map<String, Value>) -> Map<String, Value> {
    map.iter()
        .map(|(key, item)| {
            let normalized = INSTANCE_MEMBERS.contains(&key.as_str()) || LINKED_MEMBERS.contains(&key.as_str());
            (key.clone(), if normalized { item.clone() } else { attribute(item) })
        })
        .collect()
}

/// A concise objectList holds URIs or `{"object": URI}` objects (clause 4.5.22.3); the
/// normalized one holds the objects.
fn object_list(value: &Value) -> Value {
    let item = |v: &Value| match v {
        Value::String(uri) => {
            let mut object = Map::new();
            object.insert("object".into(), Value::String(uri.clone()));
            Value::Object(object)
        }
        other => other.clone(),
    };
    match value {
        Value::Array(items) => Value::Array(items.iter().map(item).collect()),
        other => item(other),
    }
}

/// The concise representation of a compacted entity in the normalized representation.
pub fn render(entity: &Map<String, Value>) -> Map<String, Value> {
    entity
        .iter()
        .map(|(key, value)| match ENTITY_MEMBERS.contains(&key.as_str()) {
            true => (key.clone(), value.clone()),
            false => (key.clone(), concise_attribute(value)),
        })
        .collect()
}

fn concise_attribute(value: &Value) -> Value {
    match value {
        // Each instance keeps its object form: a bare value among them would make the array
        // read as one Property value.
        Value::Array(items) => Value::Array(items.iter().map(|i| concise_instance(i, false)).collect()),
        other => concise_instance(other, true),
    }
}

/// Whether a Property value can stand alone without being read back as something else.
fn stands_alone(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Object(_) => !is_instance(value),
        Value::Array(items) => !items.iter().any(Value::is_object),
        _ => true,
    }
}

fn concise_instance(value: &Value, alone: bool) -> Value {
    let Some(map) = value.as_object() else { return value.clone() };
    let kind = map.get("type").and_then(Value::as_str).unwrap_or_default();
    let mut out = Map::new();
    for (key, item) in map {
        let item = match key.as_str() {
            "type" => continue,
            "objectList" | "previousObjectList" => uris(item),
            k if INSTANCE_MEMBERS.contains(&k) || LINKED_MEMBERS.contains(&k) => item.clone(),
            _ => concise_attribute(item),
        };
        out.insert(key.clone(), item);
    }
    let held = map.get("value");
    let geometry = held.is_some_and(is_geometry);
    match kind {
        // Only its value: the value itself (clauses 4.5.2.3 and 4.7.3).
        "Property" | "GeoProperty" if alone && out.len() == 1 && held.is_some() => {
            let held = held.cloned().unwrap_or_default();
            let bare = if kind == "GeoProperty" { geometry } else { !geometry && stands_alone(&held) };
            if bare {
                return held;
            }
        }
        _ => {}
    }
    // The type is inferred back from the value member, except where that would infer another.
    let inferred = match kind {
        "Property" => held.is_some() && !geometry,
        "GeoProperty" => geometry,
        "Relationship" => map.contains_key("object"),
        "ListRelationship" => map.contains_key("objectList"),
        "ListProperty" => map.contains_key("valueList"),
        "LanguageProperty" => map.contains_key("languageMap"),
        "VocabProperty" => map.contains_key("vocab"),
        "JsonProperty" => map.contains_key("json"),
        _ => false,
    };
    if !inferred && !kind.is_empty() {
        out.insert("type".into(), Value::String(kind.into()));
    }
    Value::Object(out)
}

/// A ListRelationship's objects as URIs (clause 4.5.22.3; compaction leaves a one-item list as
/// the object itself).
/// The URIs of an objectList: each Relationship Object `{"object": URI}` becomes its URI, in
/// order and with repeats kept; a string (a URI, or NGSI-LD Null) stays as it is.
pub(crate) fn uris(value: &Value) -> Value {
    let uri = |v: &Value| v.get("object").cloned().unwrap_or_else(|| v.clone());
    match value {
        Value::Array(items) => Value::Array(items.iter().map(uri).collect()),
        Value::Object(_) => Value::Array(vec![uri(value)]),
        other => other.clone(),
    }
}

#[cfg(test)]
#[path = "concise_tests.rs"]
mod tests;
