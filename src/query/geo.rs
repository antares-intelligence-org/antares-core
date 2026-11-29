//! Geo-queries (NGSI-LD clause 4.10): `georel`, `geometry`, `coordinates`, `geoproperty`.
//!
//! Distances use the haversine formula against the closest point of the entity geometry
//! (planar closest point, spherical distance), which is accurate for the small areas typical of
//! `near` queries. Topological relations use the DE-9IM matrix from the `geo` crate.

use crate::error::{NgsiError, NgsiResult};
use crate::model::entity::Expanded;
use crate::model::vocab::*;
use geo::{Closest, ClosestPoint, Distance, Geometry, Haversine, Point, Relate};
use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq)]
pub enum GeoRel {
    Near { max: Option<f64>, min: Option<f64> },
    Within,
    Contains,
    Intersects,
    Equals,
    Disjoint,
    Overlaps,
}

#[derive(Debug, Clone)]
pub struct GeoFilter {
    pub rel: GeoRel,
    pub geometry: Geometry<f64>,
    /// Expanded IRI of the GeoProperty to test.
    pub property: String,
}

pub fn parse_georel(text: &str) -> NgsiResult<GeoRel> {
    let mut parts = text.split(';');
    let head = parts.next().unwrap_or_default();
    match head {
        "near" => {
            let (mut max, mut min) = (None, None);
            for modifier in parts {
                let (key, value) = modifier
                    .split_once("==")
                    .ok_or_else(|| NgsiError::bad_data(format!("invalid georel modifier {modifier}")))?;
                let distance: f64 =
                    value.parse().map_err(|_| NgsiError::bad_data(format!("invalid distance {value}")))?;
                match key {
                    "maxDistance" => max = Some(distance),
                    "minDistance" => min = Some(distance),
                    _ => return Err(NgsiError::bad_data(format!("invalid georel modifier {key}"))),
                }
            }
            if max.is_none() && min.is_none() {
                return Err(NgsiError::bad_data("near requires maxDistance or minDistance"));
            }
            Ok(GeoRel::Near { max, min })
        }
        "within" => Ok(GeoRel::Within),
        "contains" => Ok(GeoRel::Contains),
        "intersects" => Ok(GeoRel::Intersects),
        "equals" => Ok(GeoRel::Equals),
        "disjoint" => Ok(GeoRel::Disjoint),
        "overlaps" => Ok(GeoRel::Overlaps),
        other => Err(NgsiError::bad_data(format!("invalid georel {other}"))),
    }
}

/// Builds a geometry from a GeoJSON type name and its coordinates.
pub fn geometry_from(kind: &str, coordinates: &Value) -> NgsiResult<Geometry<f64>> {
    let doc = json!({"type": kind, "coordinates": coordinates});
    let parsed: geojson::Geometry =
        serde_json::from_value(doc).map_err(|e| NgsiError::bad_data(format!("invalid geometry: {e}")))?;
    Geometry::<f64>::try_from(parsed).map_err(|e| NgsiError::bad_data(format!("invalid geometry: {e}")))
}

/// Parses the `coordinates` query parameter (a JSON array, possibly without brackets).
pub fn parse_coordinates(text: &str) -> NgsiResult<Value> {
    serde_json::from_str(text)
        .or_else(|_| serde_json::from_str(&format!("[{text}]")))
        .map_err(|_| NgsiError::bad_data(format!("invalid coordinates {text}")))
}

/// Converts an expanded GeoJSON node back to plain GeoJSON.
pub fn expanded_to_geojson(node: &Value) -> Option<Value> {
    let kind = node.get("@type")?.as_array()?.first()?.as_str()?.strip_prefix(GEOJSON)?;
    let coordinates = node.get(format!("{GEOJSON}coordinates"))?.as_array()?.first()?;
    Some(json!({"type": kind, "coordinates": list_to_json(coordinates)}))
}

fn list_to_json(item: &Value) -> Value {
    if let Some(list) = item.get("@list").and_then(Value::as_array) {
        return Value::Array(list.iter().map(list_to_json).collect());
    }
    item.get("@value").cloned().unwrap_or(Value::Null)
}

/// The geometries of a GeoProperty of an entity.
pub fn entity_geometries(entity: &Expanded, property: &str) -> Vec<Geometry<f64>> {
    crate::model::entity::instances(entity, property)
        .iter()
        .filter_map(|instance| instance.get(HAS_VALUE)?.as_array()?.first().cloned())
        .filter_map(|node| expanded_to_geojson(&node))
        .filter_map(|gj| {
            let kind = gj.get("type")?.as_str()?.to_string();
            geometry_from(&kind, gj.get("coordinates")?).ok()
        })
        .collect()
}

/// The haversine distance in metres from a point to the closest point of a geometry.
pub fn distance_to(geometry: &Geometry<f64>, point: Point<f64>) -> Option<f64> {
    match geometry.closest_point(&point) {
        Closest::Intersection(p) | Closest::SinglePoint(p) => Some(Haversine.distance(p, point)),
        Closest::Indeterminate => None,
    }
}

impl GeoFilter {
    /// A box (min_x, min_y, max_x, max_y in degrees) that contains every geometry this filter can
    /// match, for index prefiltering; `None` when no finite box exists (disjoint, minDistance only).
    /// Deliberately conservative: an entity outside the box can never match.
    pub fn search_box(&self) -> Option<[f64; 4]> {
        use geo::BoundingRect;
        match &self.rel {
            GeoRel::Disjoint => None,
            GeoRel::Near { max: None, .. } => None,
            GeoRel::Near { max: Some(meters), .. } => {
                let Geometry::Point(p) = self.geometry else { return None };
                // 110 km per degree is below the true length of a degree of latitude everywhere,
                // so the box is never too small; longitude degrees shrink with cos(latitude).
                let dlat = meters / 110_000.0 * 1.01;
                let lat_edge = p.y().abs() + dlat;
                if lat_edge >= 89.0 {
                    return Some([-180.0, (p.y() - dlat).max(-90.0), 180.0, (p.y() + dlat).min(90.0)]);
                }
                let dlon = dlat / lat_edge.to_radians().cos();
                let (west, east) = (p.x() - dlon, p.x() + dlon);
                let (west, east) = if west < -180.0 || east > 180.0 { (-180.0, 180.0) } else { (west, east) };
                Some([west, p.y() - dlat, east, p.y() + dlat])
            }
            _ => {
                let r = self.geometry.bounding_rect()?;
                Some([r.min().x, r.min().y, r.max().x, r.max().y])
            }
        }
    }

    /// Whether an area may hold a location that this filter matches: the test a Context Source
    /// Registration's location gets (clause 5.10.2.4). Near: the area comes within the distance
    /// bounds; disjoint: some of the area lies outside the geometry; any other relation: the area
    /// meets the geometry.
    pub fn possibly_matches(&self, area: &Geometry<f64>) -> bool {
        match &self.rel {
            GeoRel::Near { max, .. } => {
                let Geometry::Point(point) = self.geometry else { return false };
                distance_to(area, point).is_some_and(|d| max.is_none_or(|m| d <= m))
            }
            GeoRel::Disjoint => !area.relate(&self.geometry).is_within(),
            _ => area.relate(&self.geometry).is_intersects(),
        }
    }

    pub fn matches(&self, entity: &Expanded) -> bool {
        entity_geometries(entity, &self.property).iter().any(|g| self.test(g))
    }

    fn test(&self, target: &Geometry<f64>) -> bool {
        match &self.rel {
            GeoRel::Near { max, min } => {
                let Geometry::Point(point) = self.geometry else { return false };
                let Some(d) = distance_to(target, point) else { return false };
                max.is_none_or(|m| d <= m) && min.is_none_or(|m| d >= m)
            }
            rel => {
                let matrix = target.relate(&self.geometry);
                match rel {
                    GeoRel::Within => matrix.is_within(),
                    GeoRel::Contains => matrix.is_contains(),
                    GeoRel::Intersects => matrix.is_intersects(),
                    GeoRel::Equals => matrix.is_equal_topo(),
                    GeoRel::Disjoint => matrix.is_disjoint(),
                    GeoRel::Overlaps => matrix.is_overlaps(),
                    GeoRel::Near { .. } => false,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entity_at(lon: f64, lat: f64) -> Expanded {
        json!({
            "@id": "urn:x",
            LOCATION: [{"@type": [GEOPROPERTY], HAS_VALUE: [{
                "@type": [format!("{GEOJSON}Point")],
                format!("{GEOJSON}coordinates"): [{"@list": [{"@value": lon}, {"@value": lat}]}]
            }]}]
        })
        .as_object()
        .cloned()
        .unwrap()
    }

    #[test]
    fn near_and_within() {
        let e = entity_at(13.4, 52.5);
        let near = GeoFilter {
            rel: parse_georel("near;maxDistance==2000").unwrap(),
            geometry: geometry_from("Point", &json!([13.41, 52.5])).unwrap(),
            property: LOCATION.into(),
        };
        assert!(near.matches(&e));
        let far = GeoFilter { rel: parse_georel("near;maxDistance==100").unwrap(), ..near.clone() };
        assert!(!far.matches(&e));
        let within = GeoFilter {
            rel: GeoRel::Within,
            geometry: geometry_from(
                "Polygon",
                &json!([[[13.0, 52.0], [14.0, 52.0], [14.0, 53.0], [13.0, 53.0], [13.0, 52.0]]]),
            )
            .unwrap(),
            property: LOCATION.into(),
        };
        assert!(within.matches(&e));
    }
}
