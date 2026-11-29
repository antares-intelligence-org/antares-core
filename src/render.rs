//! Turns stored (expanded) entities into response representations: attribute projection,
//! system attributes, compaction with the caller's context, and the keyValues (simplified) and
//! concise forms.

use crate::error::NgsiResult;
use crate::ld::{Ld, LdContext};
use crate::model::entity::{self, Expanded};
use crate::projection::{CORE_MEMBERS, Projection};
use serde_json::{Map, Value, json};

#[derive(Debug, Clone, Default)]
pub struct RenderOptions {
    /// Expanded attribute names to keep; `None` keeps all.
    pub attrs: Option<Vec<String>>,
    pub sys_attrs: bool,
    pub key_values: bool,
    /// The concise representation (clause 4.5, see [`crate::concise`]); `key_values` wins.
    pub concise: bool,
    /// Attribute projection (clause 4.21): the Entity members to keep, or to remove.
    pub pick: Option<Projection>,
    pub omit: Option<Projection>,
    /// Language filter (clause 4.15).
    pub lang: Option<crate::lang::LangFilter>,
    /// The datasetIds whose attribute instances are returned; "@none" names the default instance
    /// (clauses 4.5.5, 5.7.1.4, 5.7.2.4).
    pub datasets: Option<Vec<String>>,
    /// Linked Entity retrieval (clause 4.5.23). Rendering one entity ignores it; it is applied
    /// by `crate::join` where the store is at hand.
    pub join: Option<crate::join::Join>,
}

impl RenderOptions {
    /// The rendering a validated `format`/`options` pair asks for.
    pub fn from_view(view: crate::http::representation::EntityView) -> Self {
        use crate::http::representation::EntityFormat;
        Self {
            sys_attrs: view.sys_attrs,
            key_values: view.format == EntityFormat::Simplified,
            concise: view.format == EntityFormat::Concise,
            ..Self::default()
        }
    }

    /// Whether the attribute with this expanded name is part of the representation.
    pub fn shows(&self, iri: &str) -> bool {
        self.attrs.as_ref().is_none_or(|a| a.iter().any(|x| x == iri))
            && self.pick.as_ref().is_none_or(|p| p.names_attr(iri))
            && !self.omit.as_ref().is_some_and(|o| o.names_attr(iri))
    }
}

fn visible(stored: &Expanded, options: &RenderOptions) -> Expanded {
    let projected: Expanded = if options.attrs.is_none() && options.pick.is_none() && options.omit.is_none() {
        stored.clone()
    } else {
        stored
            .iter()
            .filter(|(k, _)| entity::is_entity_member(k) || options.shows(k))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    };
    let projected = match &options.datasets {
        Some(datasets) => only_datasets(&projected, datasets),
        None => projected,
    };
    let projected = match &options.lang {
        Some(filter) => filter.apply(&projected),
        None => projected,
    };
    if options.sys_attrs { projected } else { entity::strip_system(&projected) }
}

impl RenderOptions {
    /// Whether an instance with this datasetId (None for the default instance) is shown.
    pub fn shows_dataset(&self, dataset: Option<&str>) -> bool {
        self.datasets.as_ref().is_none_or(|d| d.iter().any(|d| d == dataset.unwrap_or("@none")))
    }
}

/// Keeps the attribute instances of the given datasets; an attribute left without instances is
/// not returned.
fn only_datasets(stored: &Expanded, datasets: &[String]) -> Expanded {
    let wanted = |instance: &Value| match entity::dataset_id(instance) {
        Some(id) => datasets.iter().any(|d| d == id),
        None => datasets.iter().any(|d| d == "@none"),
    };
    stored
        .iter()
        .filter_map(|(key, value)| match value {
            Value::Array(instances) if !entity::is_entity_member(key) => {
                let kept: Vec<Value> = instances.iter().filter(|i| wanted(i)).cloned().collect();
                (!kept.is_empty()).then(|| (key.clone(), Value::Array(kept)))
            }
            _ => Some((key.clone(), value.clone())),
        })
        .collect()
}

/// `id`, `type` and `scope` are kept or removed after compaction, where they have these names.
fn project_core_members(mut rendered: Map<String, Value>, options: &RenderOptions) -> Map<String, Value> {
    for member in CORE_MEMBERS {
        let dropped = options.pick.as_ref().is_some_and(|p| !p.names_member(member))
            || options.omit.as_ref().is_some_and(|o| o.names_member(member));
        if dropped {
            rendered.remove(member);
        }
    }
    rendered
}

fn finish(compacted: Map<String, Value>, options: &RenderOptions) -> Map<String, Value> {
    let rendered = match (options.key_values, options.concise) {
        (true, _) => key_values(&compacted),
        (false, true) => crate::concise::render(&compacted),
        (false, false) => compacted,
    };
    leading_members_first(project_core_members(rendered, options))
}

/// Simplifies an entity rendered in the normalized form, for a caller that changed it first.
pub fn simplify(rendered: Map<String, Value>) -> Map<String, Value> {
    leading_members_first(key_values(&rendered))
}

/// Member order carries no meaning in JSON, but readers expect `id` and `type` first; the
/// compaction algorithm emits members in no particular order.
fn leading_members_first(entity: Map<String, Value>) -> Map<String, Value> {
    const LEADING: [&str; 3] = ["@context", "id", "type"];
    let mut ordered = Map::with_capacity(entity.len());
    for key in LEADING {
        if let Some(value) = entity.get(key) {
            ordered.insert(key.to_string(), value.clone());
        }
    }
    ordered.extend(entity.into_iter().filter(|(k, _)| !LEADING.contains(&k.as_str())));
    ordered
}

pub async fn entity(
    ld: &Ld,
    stored: &Expanded,
    ctx: &LdContext,
    options: &RenderOptions,
) -> NgsiResult<Map<String, Value>> {
    let compacted = ld.compact_object(&visible(stored, options), ctx).await?;
    Ok(finish(compacted, options))
}

/// Renders several entities with one JSON-LD worker round trip.
pub async fn entities<E: AsRef<Expanded>>(
    ld: &Ld,
    stored: &[E],
    ctx: &LdContext,
    options: &RenderOptions,
) -> NgsiResult<Vec<Map<String, Value>>> {
    let nodes = stored.iter().map(|e| visible(e.as_ref(), options)).collect();
    let compacted = ld.compact_many(nodes, ctx).await?;
    Ok(compacted.into_iter().map(|c| finish(c, options)).collect())
}

const ENTITY_MEMBERS: [&str; 6] = ["id", "type", "@context", "createdAt", "modifiedAt", "scope"];

/// The simplified representation of a compacted entity.
pub fn key_values(entity: &Map<String, Value>) -> Map<String, Value> {
    entity
        .iter()
        .map(|(key, value)| {
            if ENTITY_MEMBERS.contains(&key.as_str()) {
                return (key.clone(), value.clone());
            }
            let simplified = match value {
                Value::Array(instances) => dataset_map(instances),
                other => simplify_attribute(other),
            };
            (key.clone(), simplified)
        })
        .collect()
}

/// The simplified form of a multi-attribute (clause 4.5.4): `{"dataset": {...}}` with one member
/// per datasetId, the default instance under `@none`.
fn dataset_map(instances: &[Value]) -> Value {
    let dataset: Map<String, Value> = instances
        .iter()
        .map(|instance| {
            let id = instance.get("datasetId").and_then(Value::as_str).unwrap_or("@none");
            (id.to_string(), simplify_attribute(instance))
        })
        .collect();
    json!({ "dataset": dataset })
}

fn simplify_attribute(attribute: &Value) -> Value {
    let Some(map) = attribute.as_object() else { return attribute.clone() };
    let member = match map.get("type").and_then(Value::as_str) {
        Some("Relationship") => "object",
        Some("LanguageProperty") => "languageMap",
        Some("VocabProperty") => "vocab",
        Some("ListProperty") => "valueList",
        Some("ListRelationship") => "objectList",
        Some("JsonProperty") => "json",
        _ => "value",
    };
    let value = map.get(member).cloned().unwrap_or(Value::Null);
    // A LanguageProperty, VocabProperty or JsonProperty keeps its member name, so that its value
    // is not read as a Property value (clause 4.5.4).
    if matches!(member, "languageMap" | "vocab" | "json") {
        return json!({ member: value });
    }
    if member != "objectList" {
        return value;
    }
    // A ListRelationship is the ordered array of its objects, as URIs (clause 4.5.4).
    let objects = |items: &Vec<Value>| -> Value {
        Value::Array(items.iter().map(|o| o.get("object").cloned().unwrap_or_else(|| o.clone())).collect())
    };
    match &value {
        Value::Array(items) => objects(items),
        Value::Object(_) => objects(&vec![value.clone()]),
        _ => value,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn simplifies_attributes() {
        let compact = json!({
            "id": "urn:x", "type": "T",
            "a": {"type": "Property", "value": 1},
            "r": {"type": "Relationship", "object": "urn:y"},
            "l": {"type": "LanguageProperty", "languageMap": {"en": "hi"}},
            "v": {"type": "VocabProperty", "vocab": "Female"},
            "j": {"type": "JsonProperty", "json": {"id": 1}},
            "lr": {"type": "ListRelationship", "objectList": [{"object": "urn:a"}, {"object": "urn:b"}]},
            "one": {"type": "ListRelationship", "objectList": {"object": "urn:c"}}
        });
        let kv = key_values(compact.as_object().unwrap());
        assert_eq!(
            Value::Object(kv),
            json!({"id": "urn:x", "type": "T", "a": 1, "r": "urn:y", "l": {"languageMap": {"en": "hi"}},
                "v": {"vocab": "Female"}, "j": {"json": {"id": 1}}, "lr": ["urn:a", "urn:b"], "one": ["urn:c"]})
        );
    }

    #[test]
    fn a_multi_attribute_simplifies_to_a_dataset_map() {
        let compact = json!({"id": "urn:x", "type": "T", "pulse": [
            {"type": "Property", "value": 72},
            {"type": "Property", "value": 75, "datasetId": "urn:ngsi-ld:Dataset:monitor"}]});
        let kv = key_values(compact.as_object().unwrap());
        assert_eq!(kv["pulse"], json!({"dataset": {"@none": 72, "urn:ngsi-ld:Dataset:monitor": 75}}));
    }

    #[test]
    fn id_and_type_come_first() {
        let compact = json!({"a": 1, "type": "T", "b": 2, "id": "urn:x"});
        let ordered = leading_members_first(compact.as_object().cloned().unwrap());
        let keys: Vec<&str> = ordered.keys().map(String::as_str).collect();
        assert_eq!(keys, vec!["id", "type", "a", "b"]);
    }
}
