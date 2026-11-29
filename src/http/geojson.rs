//! GeoJSON representation of entities (clauses 4.5.16, 4.5.17, 6.3.15): each rendered entity,
//! normalized or simplified, becomes a Feature whose geometry is the value of the selected
//! GeoProperty (`geometryProperty`, default `location`) and whose properties are the entity's
//! type and attributes. Several entities form a FeatureCollection (see `common::respond`).

use super::common::{Accept, param};
use crate::error::{NgsiError, NgsiResult};
use crate::ld::LdContext;
use crate::state::AppState;
use serde_json::{Map, Value, json};
use std::collections::HashMap;

const GEOMETRY_TYPES: [&str; 6] = ["Point", "MultiPoint", "LineString", "MultiLineString", "Polygon", "MultiPolygon"];

/// Which GeoProperty supplies the geometry, and which instance of it.
#[derive(Debug, Clone)]
pub struct Geometry {
    /// The GeoProperty's name as it appears in the rendered (compacted) entity.
    key: String,
    datasets: Option<Vec<String>>,
}

/// The geometry selection of a GeoJSON request; `None` for other representations. A
/// geometryProperty without the GeoJSON Accept header is BadRequestData (clause 5.7.1.4).
pub async fn selection(
    state: &AppState,
    ctx: &LdContext,
    params: &HashMap<String, String>,
    accept: Accept,
    datasets: Option<&[String]>,
) -> NgsiResult<Option<Geometry>> {
    let given = param(params, "geometryProperty");
    if !matches!(accept, Accept::GeoJson { .. }) {
        return match given {
            Some(_) => Err(NgsiError::bad_data("geometryProperty needs Accept: application/geo+json (5.7.1.4)")),
            None => Ok(None),
        };
    }
    let name = given.unwrap_or("location");
    crate::model::entity::validate_name(name)?;
    let iri = state.ld.expand_term(name, ctx).await?;
    let key = state.ld.compact_iri(&iri, ctx).await?;
    Ok(Some(Geometry { key, datasets: datasets.map(<[String]>::to_vec) }))
}

/// Whether a value is a GeoJSON geometry object (IETF RFC 7946).
pub fn is_geometry(value: &Value) -> bool {
    let Some(kind) = value.get("type").and_then(Value::as_str) else { return false };
    match kind {
        "GeometryCollection" => value.get("geometries").is_some_and(Value::is_array),
        _ => GEOMETRY_TYPES.contains(&kind) && value.get("coordinates").is_some_and(Value::is_array),
    }
}

/// The instance of a (possibly multi-instance) attribute that clause 4.5.16.1 selects: the one of
/// the requested datasetId, or else the default instance.
fn chosen_instance<'a>(attribute: &'a Value, datasets: Option<&[String]>) -> Option<&'a Value> {
    let Value::Array(instances) = attribute else { return Some(attribute) };
    let dataset = |i: &Value| i.get("datasetId").and_then(Value::as_str).map(str::to_string);
    let wanted = datasets.and_then(|d| d.iter().find(|d| *d != "@none"));
    match wanted {
        Some(id) => instances.iter().find(|i| dataset(i).as_ref() == Some(id)),
        None => instances.iter().find(|i| dataset(i).is_none()),
    }
}

impl Geometry {
    /// A selection by the GeoProperty's rendered name.
    pub fn new(key: String, datasets: Option<Vec<String>>) -> Self {
        Self { key, datasets }
    }

    /// The geometry of a rendered entity, or null when it lacks the GeoProperty or its value is
    /// not a GeoJSON geometry.
    fn of(&self, entity: &Map<String, Value>, simplified: bool) -> Value {
        let Some(attribute) = entity.get(&self.key) else { return Value::Null };
        let value = if simplified {
            match attribute {
                // The simplified multi-attribute form: {"dataset": {"@none": geometry, ...}}.
                Value::Object(map) if map.contains_key("dataset") => {
                    let sets = &map["dataset"];
                    let wanted = self.datasets.as_ref().and_then(|d| d.first()).map_or("@none", String::as_str);
                    sets.get(wanted).cloned()
                }
                Value::Array(values) => values.iter().find(|v| is_geometry(v)).cloned(),
                other => Some(other.clone()),
            }
        } else {
            // A concise GeoProperty without sub-attributes is the geometry itself (clause 4.7.3).
            chosen_instance(attribute, self.datasets.as_deref())
                .and_then(|i| if is_geometry(i) { Some(i) } else { i.get("value") })
                .cloned()
        };
        value.filter(is_geometry).unwrap_or(Value::Null)
    }

    /// One rendered entity as a GeoJSON Feature (clauses 4.5.16.2, 4.5.17.1).
    pub fn feature(&self, entity: Map<String, Value>, simplified: bool) -> Map<String, Value> {
        let geometry = self.of(&entity, simplified);
        let id = entity.get("id").cloned().unwrap_or(Value::Null);
        let properties: Map<String, Value> = entity.into_iter().filter(|(k, _)| k != "id" && k != "@context").collect();
        let feature = json!({"id": id, "type": "Feature", "geometry": geometry, "properties": properties});
        feature.as_object().cloned().unwrap_or_default()
    }

    pub fn features(&self, entities: Vec<Map<String, Value>>, simplified: bool) -> Vec<Map<String, Value>> {
        entities.into_iter().map(|e| self.feature(e, simplified)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn geometry(key: &str, datasets: Option<Vec<String>>) -> Geometry {
        Geometry { key: key.into(), datasets }
    }

    fn point(x: f64) -> Value {
        json!({"type": "Point", "coordinates": [x, 1.0]})
    }

    fn map(v: Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap()
    }

    #[test]
    fn a_feature_carries_the_selected_geometry() {
        let entity = map(json!({"id": "urn:ngsi-ld:Ward:1", "type": "Ward",
            "location": {"type": "GeoProperty", "value": point(1.0)},
            "zone": {"type": "GeoProperty", "value": point(2.0)},
            "name": {"type": "Property", "value": "ward"}}));
        let feature = geometry("location", None).feature(entity.clone(), false);
        assert_eq!(feature["type"], "Feature");
        assert_eq!(feature["id"], "urn:ngsi-ld:Ward:1");
        assert_eq!(feature["geometry"], point(1.0));
        assert_eq!(feature["properties"]["type"], "Ward");
        assert_eq!(feature["properties"]["zone"]["value"], point(2.0));
        assert!(feature["properties"].get("id").is_none());
        assert_eq!(geometry("zone", None).feature(entity.clone(), false)["geometry"], point(2.0));
        assert_eq!(geometry("missing", None).feature(entity, false)["geometry"], Value::Null);
        // The concise representation: the bare geometry, or its value with sub-attributes.
        let concise = map(json!({"id": "urn:x", "type": "T", "location": point(6.0),
            "zone": {"value": point(7.0), "observedAt": "2026-11-19T08:00:00Z"}}));
        assert_eq!(geometry("location", None).feature(concise.clone(), false)["geometry"], point(6.0));
        assert_eq!(geometry("zone", None).feature(concise, false)["geometry"], point(7.0));
    }

    #[test]
    fn simplified_and_multi_instance_geometries() {
        let simple = map(json!({"id": "urn:x", "type": "T", "location": point(3.0), "bad": {"type": "Point"}}));
        assert_eq!(geometry("location", None).feature(simple.clone(), true)["geometry"], point(3.0));
        assert_eq!(geometry("bad", None).feature(simple, true)["geometry"], Value::Null);
        let multi = map(json!({"id": "urn:x", "type": "T", "location": [
            {"type": "GeoProperty", "value": point(4.0), "datasetId": "urn:ds:gps"},
            {"type": "GeoProperty", "value": point(5.0)}]}));
        assert_eq!(geometry("location", None).feature(multi.clone(), false)["geometry"], point(5.0));
        let gps = geometry("location", Some(vec!["urn:ds:gps".into()]));
        assert_eq!(gps.feature(multi, false)["geometry"], point(4.0));
    }
}
