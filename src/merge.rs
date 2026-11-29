//! The merge patch of clause 5.5.12 on one expanded attribute instance: "merges the provided
//! information with the existing information up to an arbitrary depth, e.g. including going into
//! JSON objects representing a Property value", where NGSI-LD Null removes a member. Unlike the
//! partial update patch (5.5.8), a member that is a JSON object is merged rather than replaced.
//!
//! In expanded JSON-LD a JSON object value is a node (an object without `@value`, `@id` or
//! `@list`), a JsonProperty value is a `@json` literal, and a languageMap is a list of
//! language-tagged literals; each is merged in its own way.

use crate::model::vocab::{HAS_LANGUAGE_MAP, NGSI_NULL};
use serde_json::{Map, Value};

fn is_null(value: &Value) -> bool {
    match value {
        Value::String(s) => s == NGSI_NULL,
        Value::Array(items) => items.len() == 1 && is_null(&items[0]),
        Value::Object(o) => {
            o.get("@language").is_none()
                && (o.get("@value").is_some_and(|v| v.as_str() == Some(NGSI_NULL))
                    || o.get("@id").and_then(Value::as_str) == Some(NGSI_NULL))
        }
        _ => false,
    }
}

fn single_node(value: &Value) -> Option<&Map<String, Value>> {
    let items = value.as_array()?;
    let node = items.first()?.as_object()?;
    let literal = ["@value", "@id", "@list"].iter().any(|k| node.contains_key(*k));
    (items.len() == 1 && !literal).then_some(node)
}

fn json_literal(value: &Value) -> Option<&Map<String, Value>> {
    let items = value.as_array()?;
    let literal = items.first()?.as_object()?;
    (items.len() == 1 && literal.get("@type").and_then(Value::as_str) == Some("@json"))
        .then(|| literal.get("@value").and_then(Value::as_object))
        .flatten()
}

/// RFC 7396 on plain JSON, with `urn:ngsi-ld:null` as the deletion marker.
fn merge_json(base: &Map<String, Value>, patch: &Map<String, Value>) -> Map<String, Value> {
    let mut out = base.clone();
    for (key, value) in patch {
        match (out.get(key), value) {
            (_, Value::String(s)) if s == NGSI_NULL => {
                out.remove(key);
            }
            (Some(Value::Object(old)), Value::Object(new)) => {
                let merged = merge_json(old, new);
                out.insert(key.clone(), Value::Object(merged));
            }
            _ => {
                out.insert(key.clone(), value.clone());
            }
        }
    }
    out
}

/// A languageMap is merged entry by entry: a patch entry replaces the entry with the same
/// language, and an entry set to Null removes it.
fn merge_language_map(base: &Value, patch: &Value) -> Value {
    let language = |v: &Value| v.get("@language").cloned();
    let mut out: Vec<Value> = base.as_array().cloned().unwrap_or_default();
    for entry in patch.as_array().into_iter().flatten() {
        out.retain(|old| language(old) != language(entry));
        if entry.get("@value").and_then(Value::as_str) != Some(NGSI_NULL) {
            out.push(entry.clone());
        }
    }
    Value::Array(out)
}

fn merge_member(key: &str, base: Option<&Value>, patch: &Value) -> Option<Value> {
    if key == HAS_LANGUAGE_MAP
        && let Some(base) = base
    {
        return Some(merge_language_map(base, patch));
    }
    // A member set to Null is removed, and so is a sub-attribute whose value or object is Null
    // ("for each member of the Fragment, whose value is an NGSI-LD Null ... the target member is
    // removed", clause 5.5.12).
    if is_null(patch) || single_node(patch).is_some_and(|n| crate::ops::is_null_instance(&Value::Object(n.clone()))) {
        return None;
    }
    if let Some(base) = base {
        if let (Some(old), Some(new)) = (json_literal(base), json_literal(patch)) {
            let merged = merge_json(old, new);
            return Some(serde_json::json!([{"@value": merged, "@type": "@json"}]));
        }
        if let (Some(old), Some(new)) = (single_node(base), single_node(patch)) {
            return Some(Value::Array(vec![Value::Object(merge_nodes(old, new))]));
        }
    }
    Some(patch.clone())
}

/// Merges two expanded nodes (an attribute instance, a sub-attribute, or a JSON object value).
pub fn merge_nodes(base: &Map<String, Value>, patch: &Map<String, Value>) -> Map<String, Value> {
    let mut out = base.clone();
    for (key, value) in patch {
        match merge_member(key, base.get(key), value) {
            Some(merged) => {
                out.insert(key.clone(), merged);
            }
            None => {
                out.remove(key);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::vocab::HAS_VALUE;
    use serde_json::json;

    const CATEGORY: &str = "https://example.org/category";
    const FLOORS: &str = "https://example.org/floors";

    #[test]
    fn json_object_values_merge_and_null_removes_a_key() {
        let base = json!({HAS_VALUE: [{CATEGORY: [{"@value": "commercial"}], FLOORS: [{"@value": 5}]}]});
        let patch = json!({HAS_VALUE: [{CATEGORY: [{"@value": "leisure"}], FLOORS: [{"@value": NGSI_NULL}]}]});
        let out = merge_nodes(base.as_object().unwrap(), patch.as_object().unwrap());
        assert_eq!(out[HAS_VALUE], json!([{CATEGORY: [{"@value": "leisure"}]}]));
    }

    #[test]
    fn json_property_and_language_map_merge() {
        let json_base =
            json!({"j": [{"@type": "@json", "@value": {"id": "x", "other": 1, "nested": {"a": 1, "b": 2}}}]});
        let json_patch = json!({"j": [{"@type": "@json", "@value": {"other": NGSI_NULL, "nested": {"b": 3}}}]});
        let out = merge_nodes(json_base.as_object().unwrap(), json_patch.as_object().unwrap());
        assert_eq!(out["j"][0]["@value"], json!({"id": "x", "nested": {"a": 1, "b": 3}}));

        let lm = |v: Value| json!({HAS_LANGUAGE_MAP: v});
        let base =
            lm(json!([{"@value": "Grand Place", "@language": "fr"}, {"@value": "Grote Markt", "@language": "nl"}]));
        let patch =
            lm(json!([{"@value": "Grosser Platz", "@language": "de"}, {"@value": NGSI_NULL, "@language": "nl"}]));
        let out = merge_nodes(base.as_object().unwrap(), patch.as_object().unwrap());
        assert_eq!(
            out[HAS_LANGUAGE_MAP],
            json!([{"@value": "Grand Place", "@language": "fr"}, {"@value": "Grosser Platz", "@language": "de"}])
        );
    }

    #[test]
    fn a_null_sub_attribute_is_removed() {
        const OBSERVED_BY: &str = "https://example.org/observedBy";
        const HAS_OBJECT: &str = "https://uri.etsi.org/ngsi-ld/hasObject";
        const RELATIONSHIP: &str = "https://uri.etsi.org/ngsi-ld/Relationship";
        let base = json!({HAS_VALUE: [{"@value": 37.2}],
            OBSERVED_BY: [{"@type": [RELATIONSHIP], HAS_OBJECT: [{"@id": "urn:ngsi-ld:Device:thermometer1"}]}]});
        let patch = json!({OBSERVED_BY: [{"@type": [RELATIONSHIP], HAS_OBJECT: [{"@id": NGSI_NULL}]}]});
        let out = merge_nodes(base.as_object().unwrap(), patch.as_object().unwrap());
        assert!(out.get(OBSERVED_BY).is_none(), "{out:?}");
        assert_eq!(out[HAS_VALUE], json!([{"@value": 37.2}]));
    }

    #[test]
    fn scalars_and_lists_are_replaced() {
        let base = json!({HAS_VALUE: [{"@value": 1}]});
        let patch = json!({HAS_VALUE: [{"@value": 2}]});
        assert_eq!(
            merge_nodes(base.as_object().unwrap(), patch.as_object().unwrap())[HAS_VALUE],
            json!([{"@value": 2}])
        );
    }
}
