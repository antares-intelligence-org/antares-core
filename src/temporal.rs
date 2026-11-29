//! The temporal evolution of entities (ETSI GS CIM 009 clauses 4.5.6 to 4.5.9, 4.11, 5.6.11 to
//! 5.6.16, 5.7.3, 5.7.4), independent of how it is stored: the temporal query, which attribute
//! instances a request selects, deletion records, and the simplified representation.

use crate::error::{NgsiError, NgsiResult};
use crate::model::entity::{self, Expanded};
use crate::model::vocab::*;
use serde_json::{Map, Value, json};
use std::collections::HashMap;

/// The Temporal Property a temporal query applies to (clause 4.11; default `observedAt`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeProperty {
    ObservedAt,
    CreatedAt,
    ModifiedAt,
    DeletedAt,
}

impl TimeProperty {
    pub fn parse(name: Option<&str>) -> NgsiResult<Self> {
        Ok(match name.unwrap_or("observedAt") {
            "observedAt" | OBSERVED_AT => Self::ObservedAt,
            "createdAt" | CREATED_AT => Self::CreatedAt,
            "modifiedAt" | MODIFIED_AT => Self::ModifiedAt,
            "deletedAt" | DELETED_AT => Self::DeletedAt,
            other => return Err(NgsiError::bad_data(format!("timeproperty {other:?} is not a Temporal Property"))),
        })
    }

    pub fn iri(self) -> &'static str {
        match self {
            Self::ObservedAt => OBSERVED_AT,
            Self::CreatedAt => CREATED_AT,
            Self::ModifiedAt => MODIFIED_AT,
            Self::DeletedAt => DELETED_AT,
        }
    }

    /// The compacted member name, as it appears in a rendered instance.
    pub fn term(self) -> &'static str {
        match self {
            Self::ObservedAt => "observedAt",
            Self::CreatedAt => "createdAt",
            Self::ModifiedAt => "modifiedAt",
            Self::DeletedAt => "deletedAt",
        }
    }

    pub fn is_system(self) -> bool {
        !matches!(self, Self::ObservedAt)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeRel {
    Before,
    After,
    Between,
}

/// A temporal query, with times in microseconds since the Unix epoch. `before` excludes `at`,
/// `after` includes it, `between` includes `at` and excludes `end` (clause 4.11).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimeQuery {
    pub rel: TimeRel,
    pub at: i64,
    pub end: Option<i64>,
    pub property: TimeProperty,
}

impl TimeQuery {
    /// Reads `timerel`, `timeAt`, `endTimeAt` and `timeproperty`. None when no `timerel` is given.
    pub fn from_params(
        timerel: Option<&str>,
        time_at: Option<&str>,
        end_time_at: Option<&str>,
        timeproperty: Option<&str>,
    ) -> NgsiResult<Option<Self>> {
        let Some(rel) = timerel else {
            if time_at.is_some() || end_time_at.is_some() {
                return Err(NgsiError::bad_data("timeAt and endTimeAt need timerel"));
            }
            return Ok(None);
        };
        let rel = match rel {
            "before" => TimeRel::Before,
            "after" => TimeRel::After,
            "between" => TimeRel::Between,
            other => {
                return Err(NgsiError::bad_data(format!("timerel must be before, after or between, not {other:?}")));
            }
        };
        let at = parse_datetime(time_at.ok_or_else(|| NgsiError::bad_data("timerel needs timeAt"))?)?;
        let end = match (rel, end_time_at) {
            (TimeRel::Between, Some(end)) => {
                let end = parse_datetime(end)?;
                if end <= at {
                    return Err(NgsiError::bad_data("endTimeAt must be after timeAt"));
                }
                Some(end)
            }
            (TimeRel::Between, None) => return Err(NgsiError::bad_data("timerel=between needs endTimeAt")),
            (_, _) => None,
        };
        Ok(Some(Self { rel, at, end, property: TimeProperty::parse(timeproperty)? }))
    }

    pub fn matches(&self, t: i64) -> bool {
        match self.rel {
            TimeRel::Before => t < self.at,
            TimeRel::After => t >= self.at,
            TimeRel::Between => t >= self.at && self.end.is_some_and(|end| t < end),
        }
    }
}

/// Parses an NGSI-LD DateTime (ISO 8601 / RFC 3339 with a zone) to microseconds since the epoch.
pub fn parse_datetime(text: &str) -> NgsiResult<i64> {
    chrono::DateTime::parse_from_rfc3339(text.trim())
        .map(|t| t.timestamp_micros())
        .map_err(|_| NgsiError::bad_data(format!("{text:?} is not a valid DateTime")))
}

pub fn format_datetime(micros: i64) -> String {
    chrono::DateTime::from_timestamp_micros(micros)
        .map(|t| t.format("%Y-%m-%dT%H:%M:%S%.6fZ").to_string())
        .unwrap_or_default()
}

/// The time of an attribute instance for a Temporal Property, if it carries one.
pub fn instance_time(instance: &Value, property: TimeProperty) -> Option<i64> {
    entity::first_scalar(instance, property.iri()).and_then(Value::as_str).and_then(|t| parse_datetime(t).ok())
}

/// The order of the entities of a temporal query: creation order unless `orderBy` asks for the
/// entity id (Table 6.18.3.2-1 allows only "id", with "asc" or "desc").
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum EntityOrder {
    #[default]
    Created,
    IdAscending,
    IdDescending,
}

impl EntityOrder {
    /// Reads `orderBy` of Query Temporal Evolution of Entities.
    pub fn parse(text: &str) -> crate::error::NgsiResult<Self> {
        let (member, style) = text.trim().split_once(';').unwrap_or((text.trim(), "asc"));
        match (member.trim(), style.trim()) {
            ("id", "asc") => Ok(Self::IdAscending),
            ("id", "desc") => Ok(Self::IdDescending),
            ("id", other) => Err(crate::error::NgsiError::bad_data(format!(
                "orderBy sorting style {other:?} is not asc or desc (clause 4.23, Table 6.18.3.2-1)"
            ))),
            _ => Err(crate::error::NgsiError::bad_data(format!(
                "orderBy {text:?}: temporal entities are ordered by the entity member id only, with asc or desc \
                 (Table 6.18.3.2-1)"
            ))),
        }
    }

    /// The SQL ordering of temporal entities (alias `te`).
    pub fn sql(self) -> &'static str {
        match self {
            Self::Created => "te.tseq",
            Self::IdAscending => "te.id ASC",
            Self::IdDescending => "te.id DESC",
        }
    }
}

/// Which instances a retrieval or query returns.
#[derive(Debug, Clone)]
pub struct InstanceSelection {
    /// Expanded attribute names to return; None returns all.
    pub attrs: Option<Vec<String>>,
    pub time: Option<TimeQuery>,
    /// Only the last n instances per attribute (by the time property, latest first).
    pub last_n: Option<usize>,
    /// Instances returned per attribute at most; above it the response is partial (206).
    pub max_instances: usize,
    /// datasetIds to keep (`@none` for the default instance); None keeps all.
    pub datasets: Option<Vec<String>>,
    /// The order of the entities of a query.
    pub order: EntityOrder,
}

impl InstanceSelection {
    pub fn property(&self) -> TimeProperty {
        self.time.map(|t| t.property).unwrap_or(TimeProperty::ObservedAt)
    }

    /// How many instances per attribute to return before the response is cut.
    pub fn per_attribute(&self) -> usize {
        self.last_n.unwrap_or(self.max_instances).min(self.max_instances)
    }
}

/// The temporal evolution of one entity as stored: an expanded entity whose attributes hold all
/// selected instances, plus whether some instances were left out (and over what time range the
/// returned ones extend, for `Content-Range`).
#[derive(Debug, Clone)]
pub struct TemporalEntity {
    pub entity: Expanded,
    pub truncated: bool,
    /// Earliest and latest time (by the time property) of the returned instances.
    pub span: Option<(i64, i64)>,
}

pub struct TemporalPage {
    pub total: usize,
    pub entities: Vec<TemporalEntity>,
}

/// The record of an attribute deletion (clauses 4.5.7, 4.5.8): its value or object is
/// `urn:ngsi-ld:null` and `deletedAt` is set. A ListProperty's valueList and a ListRelationship's
/// objectList are "an array consisting of a single NGSI-LD Null", which encodes the deleted
/// attribute "in temporal evolutions" (clauses 4.5.21.2, 4.5.22.2; a ListProperty never has
/// "value"). A LanguageProperty's languageMap is `{"@none": "urn:ngsi-ld:null"}`, the encoding
/// clauses 4.5.18.2 and 4.5.18.3 use "in temporal evolutions for encoding a deleted
/// LanguageProperty"; it never has "value" either. `like` is a former instance, for its type and
/// datasetId.
pub fn deletion_instance(like: &Value, now: &str) -> Value {
    let kind = entity::instance_type(like).unwrap_or(PROPERTY).to_string();
    let mut out = Map::new();
    out.insert("@type".into(), json!([kind]));
    if kind == RELATIONSHIP {
        out.insert(HAS_OBJECT.into(), json!([{"@id": NGSI_NULL}]));
    } else if kind == LISTRELATIONSHIP {
        out.insert(HAS_OBJECT_LIST.into(), json!([{"@list": [{"@value": NGSI_NULL}]}]));
    } else if kind == LISTPROPERTY {
        out.insert(HAS_VALUE_LIST.into(), json!([{"@list": [{"@value": NGSI_NULL}]}]));
    } else if kind == LANGUAGEPROPERTY {
        // {"@none": "urn:ngsi-ld:null"} once compacted: the language map's default-language entry.
        out.insert(HAS_LANGUAGE_MAP.into(), json!([{"@value": NGSI_NULL}]));
    } else {
        out.insert(HAS_VALUE.into(), json!([{"@value": NGSI_NULL}]));
    }
    if let Some(ds) = like.get(DATASET_ID) {
        out.insert(DATASET_ID.into(), ds.clone());
    }
    out.insert(DELETED_AT.into(), entity::datetime_value(now));
    out.insert(CREATED_AT.into(), entity::datetime_value(now));
    out.insert(MODIFIED_AT.into(), entity::datetime_value(now));
    Value::Object(out)
}

/// The change to record in the temporal evolution after a write through the core API: the
/// instances of `attrs` as they are now, and a deletion record for every instance the write
/// removed, whether its whole attribute went or only that dataset instance (clause 4.5.5: a
/// deletion with a datasetId affects only that instance; clauses 4.5.7, 4.5.8: a deleted Property
/// or Relationship is recorded as an instance with NGSI-LD Null and deletedAt).
pub fn history_of_change(before: Option<&Expanded>, after: &Expanded, attrs: &[String], now: &str) -> Expanded {
    let mut record = Expanded::new();
    for attr in attrs {
        let current = entity::instances(after, attr);
        if !current.is_empty() {
            record.insert(attr.clone(), Value::Array(current.to_vec()));
        }
    }
    let Some(before) = before else { return record };
    for attr in entity::attribute_names(before) {
        let remaining = entity::instances(after, attr);
        let deleted: Vec<Value> = entity::instances(before, attr)
            .iter()
            .filter(|old| !remaining.iter().any(|n| entity::dataset_id(n) == entity::dataset_id(old)))
            .map(|old| deletion_instance(old, now))
            .collect();
        if deleted.is_empty() {
            continue;
        }
        match record.get_mut(attr) {
            Some(Value::Array(items)) => items.extend(deleted),
            _ => {
                record.insert(attr.clone(), Value::Array(deleted));
            }
        }
    }
    record
}

/// Instance members whose value forms the first element of a simplified data point, by
/// attribute type: (member in the instance, key of the list in the simplified form, wrapper key).
fn simplified_shape(kind: &str) -> (&'static str, &'static str, Option<&'static str>) {
    match kind {
        "Relationship" => ("object", "objects", None),
        "LanguageProperty" => ("languageMap", "languageMaps", Some("languageMap")),
        "ListProperty" => ("valueList", "valueLists", None),
        "ListRelationship" => ("objectList", "objectLists", None),
        "JsonProperty" => ("json", "jsons", Some("json")),
        "VocabProperty" => ("vocab", "vocabs", Some("vocab")),
        _ => ("value", "values", None),
    }
}

/// The first element of a simplified data point whose instance lacks its type's member. A deletion
/// record of a VocabProperty keeps NGSI-LD Null in `value` (clause 4.5.7), while its data point is
/// `{"vocab": <String>}` (clause 4.5.9, Table 5.2.35-1) and no member admits JSON null (clause
/// 5.2.1), so the vocab is the NGSI-LD Null URI (clause 4.5.0). A JsonProperty's raw JSON could
/// hold that URI as a string, so which Null it takes is left open (docs/COMPATIBILITY.md).
fn absent_member(kind: &str, instance: &Map<String, Value>) -> Value {
    let deleted = instance.get("value").and_then(Value::as_str) == Some(NGSI_NULL);
    if kind == "VocabProperty" && deleted { json!(NGSI_NULL) } else { Value::Null }
}

/// The simplified temporal representation (clause 4.5.9) of a compacted temporal entity, using
/// `time` (a compacted Temporal Property name) as the second element of each data point.
pub fn simplified(compacted: &Map<String, Value>, time: &str) -> Map<String, Value> {
    let mut out = Map::new();
    for (key, value) in compacted {
        let instances: Vec<&Map<String, Value>> = match value {
            Value::Array(items) => items.iter().filter_map(Value::as_object).collect(),
            Value::Object(one) if one.contains_key("type") => vec![one],
            other => {
                out.insert(key.clone(), other.clone());
                continue;
            }
        };
        if instances.is_empty() || ENTITY_MEMBERS.contains(&key.as_str()) {
            out.insert(key.clone(), value.clone());
            continue;
        }
        let kind = instances[0].get("type").and_then(Value::as_str).unwrap_or("Property").to_string();
        let (member, list, wrapper) = simplified_shape(&kind);
        // One object per datasetId (clause 4.5.9), in the order the instances first show them.
        let mut groups: Vec<(Option<&Value>, Vec<Value>)> = Vec::new();
        for i in &instances {
            let v = i.get(member).cloned().unwrap_or_else(|| absent_member(&kind, i));
            // Clause 4.5.9: a ListRelationship data point holds "an ordered array of Relationship
            // objects (URIs)", not the normalized Relationship Objects.
            let v = if kind == "ListRelationship" { crate::concise::uris(&v) } else { v };
            let v = match wrapper {
                Some(w) => json!({ w: v }),
                None => v,
            };
            let point = json!([v, i.get(time).cloned().unwrap_or(Value::Null)]);
            let dataset = i.get("datasetId");
            match groups.iter_mut().find(|(d, _)| *d == dataset) {
                Some((_, points)) => points.push(point),
                None => groups.push((dataset, vec![point])),
            }
        }
        let mut objects: Vec<Value> = groups
            .into_iter()
            .map(|(dataset, points)| {
                let mut object = json!({"type": kind, list: points});
                if let Some(d) = dataset {
                    object["datasetId"] = d.clone();
                }
                object
            })
            .collect();
        let rendered = if objects.len() == 1 { objects.remove(0) } else { Value::Array(objects) };
        out.insert(key.clone(), rendered);
    }
    out
}

/// Members of a temporal entity that are not attributes. The Scope is not one of them here: its
/// temporal evolution is reified like a Property's (clause 4.5.6).
const ENTITY_MEMBERS: [&str; 6] = ["id", "type", "@context", "createdAt", "modifiedAt", "deletedAt"];

/// The normalized temporal representation gives every attribute as an array of instances, also
/// when there is only one (clauses 4.5.7, 4.5.8); JSON-LD compaction turns a one-item array into
/// the item itself, so this puts the array back.
pub fn instance_arrays(compacted: Map<String, Value>) -> Map<String, Value> {
    compacted
        .into_iter()
        .map(|(key, value)| match value {
            Value::Object(one) if !ENTITY_MEMBERS.contains(&key.as_str()) && one.contains_key("type") => {
                (key, Value::Array(vec![Value::Object(one)]))
            }
            other => (key, other),
        })
        .collect()
}

/// Groups instances by attribute, in the order given (used by stores to assemble an entity).
pub fn group_instances(rows: impl IntoIterator<Item = (String, Value)>) -> HashMap<String, Vec<Value>> {
    let mut by_attr: HashMap<String, Vec<Value>> = HashMap::new();
    for (attr, instance) in rows {
        by_attr.entry(attr).or_default().push(instance);
    }
    by_attr
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(text: &str) -> i64 {
        parse_datetime(text).unwrap()
    }

    #[test]
    fn a_single_instance_stays_an_array_in_the_normalized_form() {
        let compacted = json!({
            "id": "urn:ngsi-ld:Vehicle:1", "type": "Vehicle", "createdAt": "2026-01-01T00:00:00Z",
            "speed": {"type": "Property", "value": 80, "observedAt": "2026-01-01T00:00:00Z"},
            "fuel": [{"type": "Property", "value": 1}, {"type": "Property", "value": 2}],
        });
        let out = instance_arrays(compacted.as_object().cloned().unwrap());
        assert_eq!(out["speed"], json!([{"type": "Property", "value": 80, "observedAt": "2026-01-01T00:00:00Z"}]));
        assert_eq!(out["fuel"].as_array().unwrap().len(), 2);
        assert_eq!(out["type"], json!("Vehicle"));
        assert_eq!(out["createdAt"], json!("2026-01-01T00:00:00Z"));
    }

    #[test]
    fn temporal_relations_use_the_bounds_of_clause_4_11() {
        let q = |rel, end| TimeQuery::from_params(Some(rel), Some("2026-01-01T00:00:00Z"), end, None).unwrap().unwrap();
        let before = q("before", None);
        assert!(before.matches(t("2025-12-31T23:59:59Z")));
        assert!(!before.matches(t("2026-01-01T00:00:00Z")), "before excludes timeAt");
        let after = q("after", None);
        assert!(after.matches(t("2026-01-01T00:00:00Z")), "after includes timeAt");
        let between = q("between", Some("2026-01-02T00:00:00Z"));
        assert!(between.matches(t("2026-01-01T00:00:00Z")));
        assert!(!between.matches(t("2026-01-02T00:00:00Z")), "between excludes endTimeAt");
        assert_eq!(between.property, TimeProperty::ObservedAt);
    }

    #[test]
    fn rejects_incomplete_or_invalid_temporal_queries() {
        let p = |rel, at, end, prop| TimeQuery::from_params(rel, at, end, prop);
        assert!(p(Some("between"), Some("2026-01-01T00:00:00Z"), None, None).is_err());
        assert!(p(Some("before"), None, None, None).is_err());
        assert!(p(Some("during"), Some("2026-01-01T00:00:00Z"), None, None).is_err());
        assert!(p(Some("after"), Some("yesterday"), None, None).is_err());
        assert!(p(Some("after"), Some("2026-01-01T00:00:00Z"), None, Some("speed")).is_err());
        assert!(p(None, Some("2026-01-01T00:00:00Z"), None, None).is_err());
        assert!(p(None, None, None, None).unwrap().is_none());
    }

    #[test]
    fn simplified_form_keeps_one_object_per_dataset() {
        let compacted = json!({"id": "urn:ngsi-ld:Monitor:m1", "type": "Monitor", "heartRate": [
            {"type": "Property", "value": 70, "observedAt": "2026-01-01T00:00:00Z"},
            {"type": "Property", "value": 81, "observedAt": "2026-01-01T00:00:00Z", "datasetId": "urn:ngsi-ld:Dataset:ecg"},
            {"type": "Property", "value": 72, "observedAt": "2026-01-01T00:01:00Z"}]});
        let out = simplified(compacted.as_object().unwrap(), "observedAt");
        assert_eq!(
            out["heartRate"],
            json!([
                {"type": "Property", "values": [[70, "2026-01-01T00:00:00Z"], [72, "2026-01-01T00:01:00Z"]]},
                {"type": "Property", "values": [[81, "2026-01-01T00:00:00Z"]], "datasetId": "urn:ngsi-ld:Dataset:ecg"}
            ])
        );
        let single = json!({"id": "urn:ngsi-ld:Monitor:m1", "type": "Monitor", "heartRate": [
            {"type": "Property", "value": 81, "observedAt": "2026-01-01T00:00:00Z", "datasetId": "urn:ngsi-ld:Dataset:ecg"}]});
        let out = simplified(single.as_object().unwrap(), "observedAt");
        assert_eq!(out["heartRate"]["datasetId"], "urn:ngsi-ld:Dataset:ecg");
    }

    #[test]
    fn a_list_relationship_data_point_holds_its_uris_in_order() {
        // Clause 4.5.9: "an ordered array of Relationship objects (URIs)". A tour that visits the
        // same hall twice keeps both visits, in order; a dataset keeps its own object; a
        // ListProperty and a Relationship keep their own shapes.
        let hall = |n: &str| format!("urn:ngsi-ld:Hall:{n}");
        let compacted = json!({"id": "urn:ngsi-ld:Tour:t1", "type": "Tour",
            "visits": [
                {"type": "ListRelationship", "objectList": [{"object": hall("east")}, {"object": hall("atrium")},
                    {"object": hall("east")}], "observedAt": "2026-02-01T09:00:00Z"},
                {"type": "ListRelationship", "objectList": [{"object": "hall:north"}],
                    "observedAt": "2026-02-01T09:00:00Z", "datasetId": "urn:ngsi-ld:Dataset:audio"},
                {"type": "ListRelationship", "objectList": [], "observedAt": "2026-02-02T09:00:00Z"},
                {"type": "ListRelationship", "objectList": [NGSI_NULL], "observedAt": "2026-02-03T09:00:00Z"}],
            "themes": {"type": "ListProperty", "valueList": [{"object": "not a relationship"}, "glass"],
                "observedAt": "2026-02-01T09:00:00Z"},
            "guide": {"type": "Relationship", "object": "urn:ngsi-ld:Person:g4", "observedAt": "2026-02-01T09:00:00Z"}
        });
        let out = simplified(compacted.as_object().unwrap(), "observedAt");
        assert_eq!(
            out["visits"],
            json!([
                {"type": "ListRelationship", "objectLists": [
                    [[hall("east"), hall("atrium"), hall("east")], "2026-02-01T09:00:00Z"],
                    [[], "2026-02-02T09:00:00Z"],
                    [[NGSI_NULL], "2026-02-03T09:00:00Z"]]},
                {"type": "ListRelationship", "objectLists": [[["hall:north"], "2026-02-01T09:00:00Z"]],
                    "datasetId": "urn:ngsi-ld:Dataset:audio"}
            ])
        );
        assert_eq!(
            out["themes"],
            json!({"type": "ListProperty", "valueLists": [[[{"object": "not a relationship"}, "glass"],
                "2026-02-01T09:00:00Z"]]}),
            "a ListProperty value that looks like a Relationship Object is a value"
        );
        assert_eq!(
            out["guide"],
            json!({"type": "Relationship", "objects": [["urn:ngsi-ld:Person:g4", "2026-02-01T09:00:00Z"]]})
        );
    }

    #[test]
    fn simplified_form_pairs_values_with_their_time() {
        let compacted = json!({
            "id": "urn:ngsi-ld:V:1", "type": "V",
            "speed": [
                {"type": "Property", "value": 10, "observedAt": "2026-01-01T00:00:00Z", "instanceId": "urn:a"},
                {"type": "Property", "value": 12, "observedAt": "2026-01-01T00:01:00Z", "instanceId": "urn:b"}
            ],
            "owner": {"type": "Relationship", "object": "urn:ngsi-ld:P:1", "observedAt": "2026-01-01T00:00:00Z"}
        });
        let out = simplified(compacted.as_object().unwrap(), "observedAt");
        assert_eq!(
            out["speed"],
            json!({"type": "Property", "values": [[10, "2026-01-01T00:00:00Z"], [12, "2026-01-01T00:01:00Z"]]})
        );
        assert_eq!(
            out["owner"],
            json!({"type": "Relationship", "objects": [["urn:ngsi-ld:P:1", "2026-01-01T00:00:00Z"]]})
        );
        assert_eq!(out["id"], json!("urn:ngsi-ld:V:1"));
    }

    #[test]
    fn a_change_records_current_instances_and_deletions() {
        let before = json!({"@id": "urn:x", "@type": ["T"],
            "https://e.org/a": [{"@type": [PROPERTY], HAS_VALUE: [{"@value": 1}]}],
            "https://e.org/r": [{"@type": [RELATIONSHIP], HAS_OBJECT: [{"@id": "urn:y"}]}]});
        let after = json!({"@id": "urn:x", "@type": ["T"],
            "https://e.org/a": [{"@type": [PROPERTY], HAS_VALUE: [{"@value": 2}]}]});
        let record = history_of_change(
            before.as_object(),
            after.as_object().unwrap(),
            &["https://e.org/a".to_string()],
            "2026-01-01T00:00:00Z",
        );
        assert_eq!(record["https://e.org/a"][0][HAS_VALUE][0]["@value"], json!(2));
        let deleted = &record["https://e.org/r"][0];
        assert_eq!(deleted[HAS_OBJECT][0]["@id"], json!(NGSI_NULL));
        assert_eq!(instance_time(deleted, TimeProperty::DeletedAt), Some(t("2026-01-01T00:00:00Z")));
    }

    #[test]
    fn a_removed_dataset_instance_is_recorded_beside_its_surviving_sibling() {
        let named =
            |v: i64, ds: &str| json!({"@type": [PROPERTY], HAS_VALUE: [{"@value": v}], DATASET_ID: [{"@id": ds}]});
        let default = json!({"@type": [PROPERTY], HAS_VALUE: [{"@value": 1}]});
        let before = json!({"@id": "urn:x", "https://e.org/a": [default.clone(), named(2, "urn:d:n")]});
        let after = json!({"@id": "urn:x", "https://e.org/a": [default]});
        let a = "https://e.org/a".to_string();
        let record = history_of_change(
            before.as_object(),
            after.as_object().unwrap(),
            std::slice::from_ref(&a),
            "2026-01-01T00:00:00Z",
        );
        let instances = record[&a].as_array().unwrap();
        assert_eq!(instances.len(), 2, "{instances:?}");
        assert_eq!(instances[0][HAS_VALUE][0]["@value"], json!(1), "the survivor, recorded again");
        assert_eq!(instances[1][HAS_VALUE][0]["@value"], json!(NGSI_NULL));
        assert_eq!(instances[1][DATASET_ID][0]["@id"], json!("urn:d:n"));
        assert_eq!(instance_time(&instances[1], TimeProperty::DeletedAt), Some(t("2026-01-01T00:00:00Z")));
    }
}
