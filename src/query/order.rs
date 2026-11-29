//! Entity ordering (clause 4.23): `orderBy=name,age;desc`. Each term is `id`, `type`, or an
//! attribute path as in `q` (`name`, `name.observedAt`, `address[city]`), with `asc` (the
//! default) or `desc`. Values of mixed datatypes compare in the order of clause 4.23.2, with null
//! values and missing attributes last in either direction. Strings compare case-insensitively
//! first and then by code point, an approximation of the ICU root collation the clause names.
//!
//! Ordering by distance (`location;dist-asc`, `location;dist-desc`) measures the haversine
//! distance (clause 4.23.1) from a reference Point given by `orderFrom` to the closest point of the
//! entity's GeoProperty, as `near` does (crate::query::geo). Entities whose attribute is a
//! GeoProperty come first, then those whose attribute is not, by value, then those without it
//! (clause 4.23.2). A reference geometry other than a Point, a distance term on a sub-attribute
//! and the `collation` parameter are not supported.

use super::geo;
use super::q;
use crate::error::{NgsiError, NgsiResult};
use crate::ld::{Ld, LdContext};
use crate::model::entity::Expanded;
use crate::model::vocab::*;
use ::geo::{Geometry, Point};
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::HashMap;

/// The GeoJSON geometry types a reference geometry may name: all but GeometryCollection (Table
/// 5.2.43-1, Table 6.4.3.2-1).
const GEOMETRY_TYPES: [&str; 6] = ["Point", "MultiPoint", "LineString", "MultiLineString", "Polygon", "MultiPolygon"];

/// The ordering a request asks for: `orderBy`, `orderFrom` and `orderGeometry` (Table 6.4.3.2-1),
/// or the `orderBy`, `coordinates` and `geometry` members of a Query's `ordering` (Table 5.2.43-1).
#[derive(Debug, Clone, Default)]
pub struct Request {
    pub order_by: Option<String>,
    /// Coordinates of the reference geometry, already read as JSON.
    pub from: Option<Value>,
    pub geometry: Option<String>,
}

impl Request {
    pub fn is_empty(&self) -> bool {
        self.order_by.is_none() && self.from.is_none() && self.geometry.is_none()
    }
}

#[derive(Debug, Clone)]
enum Target {
    Id,
    Type,
    /// Attribute IRI, then sub-attribute IRIs, and member names inside a compound value.
    Path {
        path: Vec<String>,
        members: Vec<String>,
    },
}

#[derive(Debug, Clone)]
struct Key {
    target: Target,
    descending: bool,
    /// `dist-asc` or `dist-desc`: by distance from the reference Point.
    distance: bool,
}

#[derive(Debug, Clone)]
pub struct OrderBy {
    keys: Vec<Key>,
    /// The reference Point of the distance terms; set exactly when there is one.
    origin: Option<Point<f64>>,
}

fn bad(text: &str, why: &str) -> NgsiError {
    NgsiError::bad_data(format!("invalid orderBy {text:?}: {why} (clause 4.23)"))
}

/// The reference Point of ordering by distance, from its geometry type (Point by default) and
/// coordinates. A valid geometry of another type is not supported.
fn origin(from: Option<&Value>, geometry: Option<&str>) -> NgsiResult<Point<f64>> {
    let kind = geometry.unwrap_or("Point");
    if !GEOMETRY_TYPES.contains(&kind) {
        return Err(NgsiError::bad_data(format!(
            "orderGeometry {kind:?} is not a GeoJSON geometry type other than GeometryCollection (clause 4.23.3)"
        )));
    }
    let Some(from) = from else {
        return Err(NgsiError::bad_data(
            "orderBy by distance needs orderFrom, the coordinates of the reference geometry (clause 5.7.2.4)",
        ));
    };
    let invalid =
        || NgsiError::bad_data(format!("orderFrom {from} is not the coordinates of a {kind} (clause 4.23.3)"));
    match geo::geometry_from(kind, from).map_err(|_| invalid())? {
        Geometry::Point(p) if p.x().is_finite() && p.y().is_finite() => Ok(p),
        Geometry::Point(_) => Err(invalid()),
        _ => Err(NgsiError::not_supported(&format!(
            "orderBy by distance from a {kind} (only a Point reference geometry, clause 4.23)"
        ))),
    }
}

impl OrderBy {
    /// The ordering of a request, or none. `orderFrom` and `orderGeometry` belong to ordering by
    /// distance and are refused without a distance term rather than ignored.
    pub async fn from_request(ld: &Ld, ctx: &LdContext, request: &Request) -> NgsiResult<Option<Self>> {
        let Some(text) = request.order_by.as_deref() else {
            if request.is_empty() {
                return Ok(None);
            }
            return Err(NgsiError::bad_data(
                "orderFrom and orderGeometry apply only to orderBy by distance (clause 4.23)",
            ));
        };
        let mut order = Self::compile(ld, ctx, text).await?;
        if order.by_distance() {
            order.origin = Some(origin(request.from.as_ref(), request.geometry.as_deref())?);
        } else if request.from.is_some() || request.geometry.is_some() {
            return Err(NgsiError::bad_data(
                "orderFrom and orderGeometry apply only to orderBy by distance (dist-asc, dist-desc, clause 4.23)",
            ));
        }
        Ok(Some(order))
    }

    /// Whether a term orders by distance.
    pub fn by_distance(&self) -> bool {
        self.keys.iter().any(|k| k.distance)
    }

    async fn compile(ld: &Ld, ctx: &LdContext, text: &str) -> NgsiResult<Self> {
        let mut keys = Vec::new();
        for term in text.split(',') {
            let (path, direction) = term.split_once(';').unwrap_or((term, "asc"));
            let (descending, distance) = match direction {
                "asc" => (false, false),
                "desc" => (true, false),
                "dist-asc" => (false, true),
                "dist-desc" => (true, true),
                other => return Err(bad(text, &format!("unknown direction {other:?}"))),
            };
            let target = match path {
                "" => return Err(bad(text, "an empty term")),
                "id" => Target::Id,
                "type" => Target::Type,
                path => {
                    let parsed =
                        q::parse(path).map_err(|_| bad(text, &format!("{path:?} is not an attribute path")))?;
                    let mut iris = HashMap::new();
                    for name in q::names(&parsed)? {
                        let iri = ld.expand_term(&name, ctx).await?;
                        iris.insert(name, iri);
                    }
                    match q::compile(&parsed, &iris)? {
                        q::QExpr::Term(t) if t.comparison.is_none() => {
                            Target::Path { path: t.path, members: t.members }
                        }
                        _ => return Err(bad(text, &format!("{path:?} is not an attribute path"))),
                    }
                }
            };
            if distance {
                check_distance_target(text, &target)?;
            }
            keys.push(Key { target, descending, distance });
        }
        Ok(Self { keys, origin: None })
    }

    /// The entities sorted; entities that compare equal keep their order. Each entity's sort keys
    /// are computed once.
    pub fn sorted<E: AsRef<Expanded>>(&self, entities: Vec<E>) -> Vec<E> {
        let mut keyed: Vec<(Vec<Sortable>, E)> =
            entities.into_iter().map(|e| (self.sortables(e.as_ref()), e)).collect();
        keyed.sort_by(|(a, _), (b, _)| self.compare(a, b));
        keyed.into_iter().map(|(_, e)| e).collect()
    }

    fn sortables(&self, entity: &Expanded) -> Vec<Sortable> {
        self.keys
            .iter()
            .map(|key| {
                let measured = match (&key.target, self.origin) {
                    (Target::Path { path, .. }, Some(origin)) if key.distance => {
                        path.first().and_then(|attribute| distance(entity, attribute, origin))
                    }
                    _ => None,
                };
                measured.map_or_else(|| Sortable::Value(sort_value(entity, &key.target)), Sortable::Distance)
            })
            .collect()
    }

    fn compare(&self, a: &[Sortable], b: &[Sortable]) -> Ordering {
        for ((key, x), y) in self.keys.iter().zip(a).zip(b) {
            let ordering = match (x, y) {
                (Sortable::Distance(x), Sortable::Distance(y)) if key.descending => y.total_cmp(x),
                (Sortable::Distance(x), Sortable::Distance(y)) => x.total_cmp(y),
                // A GeoProperty comes before an attribute that is not one (clause 4.23.2).
                (Sortable::Distance(_), Sortable::Value(_)) => Ordering::Less,
                (Sortable::Value(_), Sortable::Distance(_)) => Ordering::Greater,
                (Sortable::Value(x), Sortable::Value(y)) => by_value(x, y, key.descending),
            };
            if ordering != Ordering::Equal {
                return ordering;
            }
        }
        Ordering::Equal
    }
}

/// A distance term names an Attribute that may be a GeoProperty (clause 4.23.1).
fn check_distance_target(text: &str, target: &Target) -> NgsiResult<()> {
    match target {
        Target::Id | Target::Type => Err(bad(text, "ordering by distance is limited to GeoProperties, not id or type")),
        Target::Path { path, .. } if path.first().is_some_and(|p| p == SCOPE) => {
            Err(bad(text, "ordering by distance is limited to GeoProperties, not scope"))
        }
        Target::Path { members, .. } if !members.is_empty() => {
            Err(bad(text, "ordering by distance is limited to GeoProperties, not a member inside a value"))
        }
        Target::Path { path, .. } if path.len() > 1 => {
            Err(NgsiError::not_supported("orderBy by distance on a sub-attribute (clause 4.23)"))
        }
        Target::Path { .. } => Ok(()),
    }
}

/// The distance from `origin` to the first instance of an attribute when it is a GeoProperty
/// whose geometry can be read; the first instance, as ordering by value takes.
fn distance(entity: &Expanded, attribute: &str, origin: Point<f64>) -> Option<f64> {
    let first = entity.get(attribute)?.as_array()?.first()?;
    let is_geo = first.get("@type").and_then(Value::as_array).is_some_and(|t| t.iter().any(|v| v == GEOPROPERTY));
    if !is_geo {
        return None;
    }
    let node = first.get(HAS_VALUE)?.as_array()?.first()?;
    let plain = geo::expanded_to_geojson(node)?;
    let shape = geo::geometry_from(plain.get("type")?.as_str()?, plain.get("coordinates")?).ok()?;
    geo::distance_to(&shape, origin)
}

/// What one term sorts an entity by.
#[derive(Debug, Clone, PartialEq)]
enum Sortable {
    Distance(f64),
    Value(SortValue),
}

/// Values compared in the term's direction, with null and missing values last whatever the
/// direction.
fn by_value(x: &SortValue, y: &SortValue, descending: bool) -> Ordering {
    match (x.last(), y.last()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) if descending => compare_values(y, x),
        (false, false) => compare_values(x, y),
    }
}

/// A value to sort by, ranked by datatype as in clause 4.23.2.
#[derive(Debug, Clone, PartialEq)]
enum SortValue {
    Number(f64),
    String(String),
    Object(String),
    Array(String),
    Boolean(bool),
    Time(String),
    Date(String),
    DateTime(chrono::DateTime<chrono::FixedOffset>),
    Null,
    Missing,
}

impl SortValue {
    fn rank(&self) -> u8 {
        match self {
            SortValue::Number(_) => 0,
            SortValue::String(_) => 1,
            SortValue::Object(_) => 2,
            SortValue::Array(_) => 3,
            SortValue::Boolean(_) => 4,
            SortValue::Time(_) => 5,
            SortValue::Date(_) => 6,
            SortValue::DateTime(_) => 7,
            SortValue::Null => 8,
            SortValue::Missing => 9,
        }
    }

    fn last(&self) -> bool {
        matches!(self, SortValue::Null | SortValue::Missing)
    }
}

fn collate(a: &str, b: &str) -> Ordering {
    a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| b.cmp(a))
}

fn compare_values(a: &SortValue, b: &SortValue) -> Ordering {
    use SortValue::*;
    match (a, b) {
        (Number(x), Number(y)) => x.total_cmp(y),
        (String(x), String(y)) => collate(x, y),
        (Boolean(x), Boolean(y)) => x.cmp(y),
        (DateTime(x), DateTime(y)) => x.cmp(y),
        (Object(x), Object(y)) | (Array(x), Array(y)) | (Time(x), Time(y)) | (Date(x), Date(y)) => x.cmp(y),
        _ => a.rank().cmp(&b.rank()),
    }
}

fn from_literal(literal: &Value) -> SortValue {
    if let Some(id) = literal.get("@id").and_then(Value::as_str) {
        return SortValue::String(id.to_string());
    }
    if literal.get("@list").is_some() {
        return SortValue::Array(literal.to_string());
    }
    let Some(value) = literal.get("@value") else { return SortValue::Object(literal.to_string()) };
    let typed = literal.get("@type").and_then(Value::as_str).unwrap_or_default();
    if let Some(text) = value.as_str() {
        if text == NGSI_NULL {
            return SortValue::Null;
        }
        if typed.ends_with("DateTime") {
            return chrono::DateTime::parse_from_rfc3339(text)
                .map(SortValue::DateTime)
                .unwrap_or_else(|_| SortValue::String(text.to_string()));
        }
        if typed.ends_with("Date") {
            return SortValue::Date(text.to_string());
        }
        if typed.ends_with("Time") {
            return SortValue::Time(text.to_string());
        }
    }
    match value {
        Value::Number(n) => SortValue::Number(n.as_f64().unwrap_or(0.0)),
        Value::String(s) => SortValue::String(s.clone()),
        Value::Bool(b) => SortValue::Boolean(*b),
        Value::Null => SortValue::Null,
        Value::Array(_) => SortValue::Array(value.to_string()),
        Value::Object(_) => SortValue::Object(value.to_string()),
    }
}

/// The first literal an element holds: itself when it is a literal, or its value member.
fn literal_of(element: &Value) -> Option<Value> {
    if element.get("@value").is_some() || element.get("@id").is_some() || element.get("@list").is_some() {
        return Some(element.clone());
    }
    for key in [HAS_VALUE, HAS_OBJECT, HAS_VOCAB, HAS_LANGUAGE_MAP, HAS_VALUE_LIST, HAS_OBJECT_LIST, HAS_JSON] {
        if let Some(first) = element.get(key).and_then(Value::as_array).and_then(|a| a.first()) {
            return Some(first.clone());
        }
    }
    None
}

fn member(value: &Value, name: &str) -> Option<Value> {
    let map = value.as_object()?;
    let (_, found) =
        map.iter().find(|(k, _)| *k == name || k.ends_with(&format!("/{name}")) || k.ends_with(&format!("#{name}")))?;
    match found {
        Value::Array(items) => items.first().cloned(),
        other => Some(other.clone()),
    }
}

fn sort_value(entity: &Expanded, target: &Target) -> SortValue {
    let first_string = |key: &str| match entity.get(key) {
        Some(Value::String(s)) => SortValue::String(s.clone()),
        Some(Value::Array(items)) => items
            .first()
            .and_then(Value::as_str)
            .map(|s| SortValue::String(s.to_string()))
            .unwrap_or(SortValue::Missing),
        _ => SortValue::Missing,
    };
    match target {
        Target::Id => first_string("@id"),
        Target::Type => first_string("@type"),
        Target::Path { path, members } => {
            let Some((head, rest)) = path.split_first() else { return SortValue::Missing };
            let mut element = entity.get(head).and_then(Value::as_array).and_then(|a| a.first()).cloned();
            for sub in rest {
                element = element.and_then(|e| e.get(sub).and_then(Value::as_array).and_then(|a| a.first()).cloned());
            }
            let mut literal = element.as_ref().and_then(literal_of);
            for name in members {
                literal = literal.and_then(|l| {
                    let node = l.get("@value").cloned().unwrap_or(l);
                    member(&node, name)
                });
            }
            literal.map(|l| from_literal(&l)).unwrap_or(SortValue::Missing)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Arc;

    const NAME: &str = "https://example.org/name";
    const SUB: &str = "https://example.org/subProperty";

    fn building(id: &str, name: Value, sub: Option<i64>, created: &str) -> Expanded {
        let mut attr = json!({"@type": [PROPERTY], HAS_VALUE: [{"@value": name}]});
        if let Some(s) = sub {
            attr[SUB] = json!([{"@type": [PROPERTY], HAS_VALUE: [{"@value": s}]}]);
        }
        json!({"@id": id, "@type": ["https://example.org/Building"], NAME: [attr],
            CREATED_AT: [{"@type": "https://uri.etsi.org/ngsi-ld/DateTime", "@value": created}]})
        .as_object()
        .unwrap()
        .clone()
    }

    fn order(keys: Vec<(Target, bool)>) -> OrderBy {
        let keys = keys.into_iter().map(|(target, descending)| Key { target, descending, distance: false }).collect();
        OrderBy { keys, origin: None }
    }

    fn path(p: &[&str]) -> Target {
        Target::Path { path: p.iter().map(|s| s.to_string()).collect(), members: Vec::new() }
    }

    fn ids(list: &[Arc<Expanded>]) -> Vec<&str> {
        list.iter().map(|e| e["@id"].as_str().unwrap()).collect()
    }

    #[test]
    fn sorts_by_values_ids_and_times() {
        let entities: Vec<Arc<Expanded>> = [
            building("urn:b:2", json!("beta"), Some(2), "2026-01-01T00:00:01Z"),
            building("urn:b:1", json!("Alpha"), Some(1), "2026-01-01T00:00:02Z"),
            building("urn:b:3", json!("gamma"), Some(3), "2026-01-01T00:00:00.5Z"),
        ]
        .into_iter()
        .map(Arc::new)
        .collect();
        let sorted = |o: OrderBy| {
            let list = o.sorted(entities.clone());
            ids(&list).into_iter().map(str::to_string).collect::<Vec<_>>()
        };
        assert_eq!(sorted(order(vec![(path(&[NAME]), false)])), ["urn:b:1", "urn:b:2", "urn:b:3"], "case-insensitive");
        assert_eq!(sorted(order(vec![(path(&[NAME]), true)])), ["urn:b:3", "urn:b:2", "urn:b:1"]);
        assert_eq!(sorted(order(vec![(Target::Id, false)])), ["urn:b:1", "urn:b:2", "urn:b:3"]);
        assert_eq!(sorted(order(vec![(path(&[CREATED_AT]), false)])), ["urn:b:3", "urn:b:2", "urn:b:1"], "DateTime");
        assert_eq!(sorted(order(vec![(path(&[NAME, SUB]), true)])), ["urn:b:3", "urn:b:2", "urn:b:1"]);
        assert_eq!(
            sorted(order(vec![(Target::Type, false), (path(&[NAME, SUB]), true), (path(&[NAME]), false)])),
            ["urn:b:3", "urn:b:2", "urn:b:1"]
        );
    }

    #[test]
    fn datatypes_rank_and_missing_values_come_last() {
        let mut missing = building("urn:b:missing", json!(null), None, "2026-01-01T00:00:00Z");
        missing.remove(NAME);
        let list: Vec<Arc<Expanded>> = [
            missing,
            building("urn:b:text", json!("x"), None, "2026-01-01T00:00:00Z"),
            building("urn:b:number", json!(5), None, "2026-01-01T00:00:00Z"),
            building("urn:b:flag", json!(true), None, "2026-01-01T00:00:00Z"),
        ]
        .into_iter()
        .map(Arc::new)
        .collect();
        let list = order(vec![(path(&[NAME]), false)]).sorted(list);
        assert_eq!(ids(&list), ["urn:b:number", "urn:b:text", "urn:b:flag", "urn:b:missing"]);
        let list = order(vec![(path(&[NAME]), true)]).sorted(list);
        assert_eq!(ids(&list), ["urn:b:flag", "urn:b:text", "urn:b:number", "urn:b:missing"], "missing stays last");
    }
}

#[cfg(test)]
#[path = "order_distance_tests.rs"]
mod distance_tests;
