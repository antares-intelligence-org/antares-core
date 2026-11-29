//! Ordering by distance (clause 4.23) on synthetic sites. The expected orders are read off the
//! geometry, not computed: points on the meridian lon 0 grow further from [0,0] with latitude, and
//! [1.5,0] and [-1.5,0] are mirror images, so they tie exactly.

use super::*;
use crate::error::ErrorKind;
use serde_json::json;
use std::sync::Arc;

const SITE: &str = "https://example.org/Site";
const LABEL: &str = "https://example.org/label";

fn point(lon: f64, lat: f64) -> Value {
    json!([{"@type": [GEOPROPERTY], HAS_VALUE: [{
        "@type": [format!("{GEOJSON}Point")],
        format!("{GEOJSON}coordinates"): [{"@list": [{"@value": lon}, {"@value": lat}]}]
    }]}])
}

fn line(a: [f64; 2], b: [f64; 2]) -> Value {
    let position = |p: [f64; 2]| json!({"@list": [{"@value": p[0]}, {"@value": p[1]}]});
    json!([{"@type": [GEOPROPERTY], HAS_VALUE: [{
        "@type": [format!("{GEOJSON}LineString")],
        format!("{GEOJSON}coordinates"): [{"@list": [position(a), position(b)]}]
    }]}])
}

fn plain(value: Value) -> Value {
    json!([{"@type": [PROPERTY], HAS_VALUE: [{"@value": value}]}])
}

fn site(name: &str, location: Option<Value>) -> Arc<Expanded> {
    let mut entity = json!({"@id": format!("urn:ngsi-ld:Site:{name}"), "@type": [SITE],
        LABEL: plain(json!(name))});
    if let Some(location) = location {
        entity[LOCATION] = location;
    }
    Arc::new(entity.as_object().unwrap().clone())
}

fn by_distance(descending: bool, origin: [f64; 2]) -> OrderBy {
    let target = Target::Path { path: vec![LOCATION.to_string()], members: Vec::new() };
    OrderBy { keys: vec![Key { target, descending, distance: true }], origin: Some(Point::new(origin[0], origin[1])) }
}

fn names(list: &[Arc<Expanded>]) -> Vec<String> {
    list.iter().map(|e| e["@id"].as_str().unwrap().rsplit(':').next().unwrap().to_string()).collect()
}

/// Created out of distance order: P3, E, P1, W, P2.
fn meridian_and_mirror() -> Vec<Arc<Expanded>> {
    vec![
        site("P3", Some(point(0.0, 3.0))),
        site("E", Some(point(1.5, 0.0))),
        site("P1", Some(point(0.0, 1.0))),
        site("W", Some(point(-1.5, 0.0))),
        site("P2", Some(point(0.0, 2.0))),
    ]
}

#[test]
fn nearest_first_farthest_first_and_ties_keep_their_order() {
    let asc = by_distance(false, [0.0, 0.0]).sorted(meridian_and_mirror());
    assert_eq!(names(&asc), ["P1", "E", "W", "P2", "P3"]);
    let desc = by_distance(true, [0.0, 0.0]).sorted(meridian_and_mirror());
    assert_eq!(names(&desc), ["P3", "P2", "E", "W", "P1"], "the tie keeps its order in both directions");
    let mut swapped = meridian_and_mirror();
    swapped.swap(1, 3);
    assert_eq!(names(&by_distance(false, [0.0, 0.0]).sorted(swapped)), ["P1", "W", "E", "P2", "P3"]);
}

#[test]
fn the_order_follows_the_reference_point() {
    // From [0,3] the meridian points come in reverse, and the mirror pair (at least 3 degrees of
    // latitude away) after them.
    let list = by_distance(false, [0.0, 3.0]).sorted(meridian_and_mirror());
    assert_eq!(names(&list), ["P3", "P2", "P1", "E", "W"]);
}

#[test]
fn a_line_is_as_near_as_its_closest_point() {
    let mut list = meridian_and_mirror();
    list.push(site("L", Some(line([-1.0, 0.5], [1.0, 0.5]))));
    assert_eq!(names(&by_distance(false, [0.0, 0.0]).sorted(list)), ["L", "P1", "E", "W", "P2", "P3"]);
}

#[test]
fn geoproperties_come_first_then_other_attributes_by_value_then_none() {
    let list = vec![
        site("M", None),
        site("N", Some(plain(json!("near-dock")))),
        site("P2", Some(point(0.0, 2.0))),
        site("K", Some(plain(json!(7)))),
        site("P1", Some(point(0.0, 1.0))),
    ];
    let asc = by_distance(false, [0.0, 0.0]).sorted(list.clone());
    assert_eq!(names(&asc), ["P1", "P2", "K", "N", "M"], "numbers before strings, missing last");
    let desc = by_distance(true, [0.0, 0.0]).sorted(list);
    assert_eq!(names(&desc), ["P2", "P1", "N", "K", "M"], "GeoProperties still first, missing still last");
}

#[test]
fn a_later_term_breaks_a_distance_tie() {
    let mut order = by_distance(false, [0.0, 0.0]);
    order.keys.push(Key { target: Target::Id, descending: true, distance: false });
    assert_eq!(names(&order.sorted(meridian_and_mirror())), ["P1", "W", "E", "P2", "P3"]);
}

#[test]
fn the_reference_geometry_is_a_point() {
    let kind = |from: Option<Value>, geometry: Option<&str>| origin(from.as_ref(), geometry).map_err(|e| e.kind);
    assert_eq!(kind(Some(json!([8, 40])), None), Ok(Point::new(8.0, 40.0)));
    assert_eq!(kind(Some(json!([8, 40, 120])), Some("Point")), Ok(Point::new(8.0, 40.0)), "altitude plays no part");
    let refused = [
        (None, None, ErrorKind::BadRequestData),
        (Some(json!([8])), None, ErrorKind::BadRequestData),
        (Some(json!("8,40")), None, ErrorKind::BadRequestData),
        (Some(json!([8, 40])), Some("Circle"), ErrorKind::BadRequestData),
        (Some(json!([[8, 40]])), Some("GeometryCollection"), ErrorKind::BadRequestData),
        (Some(json!([8, 40])), Some("LineString"), ErrorKind::BadRequestData),
        (Some(json!([[8, 40], [9, 42]])), Some("LineString"), ErrorKind::OperationNotSupported),
        (Some(json!([[[0, 0], [1, 0], [1, 1], [0, 0]]])), Some("Polygon"), ErrorKind::OperationNotSupported),
    ];
    for (from, geometry, expected) in refused {
        assert_eq!(kind(from.clone(), geometry), Err(expected), "{from:?} {geometry:?}");
    }
}

#[test]
fn a_distance_term_names_an_attribute() {
    let path = |p: &[&str], m: &[&str]| Target::Path {
        path: p.iter().map(|s| s.to_string()).collect(),
        members: m.iter().map(|s| s.to_string()).collect(),
    };
    let kind = |t: Target| check_distance_target("t", &t).map_err(|e| e.kind);
    assert_eq!(kind(path(&[LOCATION], &[])), Ok(()));
    assert_eq!(kind(Target::Id), Err(ErrorKind::BadRequestData));
    assert_eq!(kind(Target::Type), Err(ErrorKind::BadRequestData));
    assert_eq!(kind(path(&[SCOPE], &[])), Err(ErrorKind::BadRequestData));
    assert_eq!(kind(path(&[LOCATION], &["x"])), Err(ErrorKind::BadRequestData));
    assert_eq!(kind(path(&[LOCATION, LABEL], &[])), Err(ErrorKind::OperationNotSupported));
}
