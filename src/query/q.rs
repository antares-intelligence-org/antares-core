//! Evaluation of the NGSI-LD Query Language (`q`, clause 4.9) over expanded entities.
//! Parsing is done by the `ngsi-ld` crate; this module resolves attribute names to IRIs and
//! evaluates the resulting tree.

use super::coerce::{Coercion, Expansions, effective};
use crate::error::{NgsiError, NgsiResult};
use crate::model::entity::Expanded;
use crate::model::vocab::*;
use ngsi_ld::query::q::{AttributePath, ComparableValue, Comparison, EqualityValue, Query, Value as QValue};
use serde_json::Value;
use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
    sync::Arc,
};

/// A parsed `q` expression whose attribute names are already expanded IRIs.
#[derive(Debug, Clone)]
pub enum QExpr {
    And(Vec<QExpr>),
    Or(Vec<QExpr>),
    Term(Box<QTerm>),
}

#[derive(Debug, Clone)]
pub struct QTerm {
    /// Attribute IRI followed by sub-attribute IRIs.
    pub path: Vec<String>,
    /// Member names addressing into a compound value (`attr[member]`).
    pub members: Vec<String>,
    pub comparison: Option<Comparison>,
    pub patterns: Option<regex::Regex>,
    /// For a term on an attribute listed in `expandValues`, its compared strings expanded with
    /// the request's @context (see [`super::coerce`]).
    pub expansions: Option<Expansions>,
    /// For a term through a Relationship (`rel{path}`, clause 4.9), the ids of the local entities
    /// that meet `path` and its comparison: the term holds when an object of `rel` is one of them.
    pub linked: Option<Arc<HashSet<String>>>,
}

/// A Query Term that addresses an attribute of the entity a Relationship targets.
#[derive(Debug, Clone)]
pub struct LinkedTerm {
    /// The term as written, which keys its resolution.
    pub key: String,
    /// The number of Relationships followed.
    pub depth: usize,
    /// Whether an Entity Type hint is given for a targeted entity.
    pub typed: bool,
    /// The Relationships followed, outermost first (compact names); `depth` of them.
    pub links: Vec<String>,
    /// The first attribute of the path in the entity the last Relationship targets (compact).
    pub target_attribute: String,
    /// The term evaluated on the entity the last Relationship targets.
    pub inner: String,
}

/// The terms of a query that go through a Relationship.
pub fn linked_terms(query: &Query) -> Vec<LinkedTerm> {
    let mut out = Vec::new();
    collect_linked(query, &mut out);
    out
}

fn collect_linked(query: &Query, out: &mut Vec<LinkedTerm>) {
    match query {
        Query::Term(term) => {
            if let AttributePath::Linked(path) = &term.path {
                let target = path.target();
                let inner = ngsi_ld::query::q::QueryTerm {
                    path: AttributePath::Value(target.clone()),
                    comparison: term.comparison.clone(),
                };
                out.push(LinkedTerm {
                    key: term.to_string(),
                    depth: path.links().len(),
                    typed: path.links().iter().any(|l| !l.entity_types().is_empty()),
                    links: path.links().iter().map(|l| l.relationship().to_string()).collect(),
                    target_attribute: target.attributes().first().map(|a| a.to_string()).unwrap_or_default(),
                    inner: inner.to_string(),
                });
            }
        }
        Query::And(ops) | Query::Or(ops) => ops.as_slice().iter().for_each(|q| collect_linked(q, out)),
    }
}

/// A term that holds for the entities whose Relationship or ListRelationship `relationship` (an
/// IRI) targets one of `targets`.
pub fn links_to_any(relationship: String, targets: Arc<HashSet<String>>) -> QExpr {
    QExpr::Term(Box::new(QTerm {
        path: vec![relationship],
        members: Vec::new(),
        comparison: None,
        patterns: None,
        expansions: None,
        linked: Some(targets),
    }))
}

/// The ids of the targeted entities of each resolved linked term, by [`LinkedTerm::key`].
pub type LinkedTargets = HashMap<String, Arc<HashSet<String>>>;

pub fn parse(text: &str) -> NgsiResult<Query> {
    // A query that is not syntactically valid is BadRequestData (clauses 5.7.2.4, 5.10.2.4).
    text.parse::<Query>().map_err(|e| NgsiError::bad_data(format!("invalid q expression: {e}")))
}

/// All attribute and sub-attribute names used by a query, in compact form.
pub fn names(query: &Query) -> NgsiResult<Vec<String>> {
    let mut out = Vec::new();
    collect_names(query, &mut out)?;
    Ok(out)
}

fn value_path(path: &AttributePath) -> NgsiResult<&ngsi_ld::query::q::ValuePath> {
    match path {
        AttributePath::Value(value) => Ok(value),
        AttributePath::Linked(_) => Err(NgsiError::not_supported("q over linked entities (relationship traversal)")),
    }
}

/// [`names`], where a term through a Relationship contributes the Relationship's name; its path
/// in the targeted entity is resolved separately.
pub fn names_linked(query: &Query) -> NgsiResult<Vec<String>> {
    let mut out = Vec::new();
    collect_names_linked(query, &mut out);
    Ok(out)
}

fn collect_names_linked(query: &Query, out: &mut Vec<String>) {
    match query {
        Query::Term(term) => match &term.path {
            AttributePath::Value(value) => out.extend(value.attributes().iter().map(|a| a.to_string())),
            AttributePath::Linked(path) => out.extend(path.links().first().map(|l| l.relationship().to_string())),
        },
        Query::And(ops) | Query::Or(ops) => ops.as_slice().iter().for_each(|q| collect_names_linked(q, out)),
    }
}

fn collect_names(query: &Query, out: &mut Vec<String>) -> NgsiResult<()> {
    match query {
        Query::Term(term) => {
            for attr in value_path(&term.path)?.attributes() {
                out.push(attr.to_string());
            }
            Ok(())
        }
        Query::And(ops) | Query::Or(ops) => ops.as_slice().iter().try_for_each(|q| collect_names(q, out)),
    }
}

/// Builds the evaluable expression, mapping names through `iris` (compact name -> IRI).
pub fn compile(query: &Query, iris: &HashMap<String, String>) -> NgsiResult<QExpr> {
    compile_coerced(query, iris, &[], &Expansions::new())
}

/// The IRI of the attribute whose value a term compares (the last of its path).
pub fn trailing_iri(term: &ngsi_ld::query::q::QueryTerm, iris: &HashMap<String, String>) -> NgsiResult<String> {
    let name = value_path(&term.path)?.attributes().last().map(|a| a.to_string()).unwrap_or_default();
    Ok(iris.get(&name).cloned().unwrap_or(name))
}

/// [`compile`], where the terms on the attributes in `listed` (IRIs) compare with `expansions`.
pub fn compile_coerced(
    query: &Query,
    iris: &HashMap<String, String>,
    listed: &[String],
    expansions: &Expansions,
) -> NgsiResult<QExpr> {
    compile_linked(query, iris, listed, expansions, &LinkedTargets::new())
}

/// [`compile_coerced`], where each term through a Relationship found in `linked` holds for the
/// entities whose Relationship targets one of its ids; any other such term is not supported.
pub fn compile_linked(
    query: &Query,
    iris: &HashMap<String, String>,
    listed: &[String],
    expansions: &Expansions,
    linked: &LinkedTargets,
) -> NgsiResult<QExpr> {
    match query {
        Query::Term(term) => {
            if let AttributePath::Linked(path) = &term.path {
                let Some(targets) = linked.get(&term.to_string()).cloned() else {
                    return Err(NgsiError::not_supported("q over linked entities (relationship traversal) here"));
                };
                let name = path.links()[0].relationship().to_string();
                let iri = iris.get(&name).cloned().unwrap_or(name);
                return Ok(links_to_any(iri, targets));
            }
            let vp = value_path(&term.path)?;
            let path: Vec<String> = vp
                .attributes()
                .iter()
                .map(|a| {
                    let name = a.to_string();
                    iris.get(&name).cloned().unwrap_or(name)
                })
                .collect();
            let coerced = path.last().is_some_and(|iri| listed.contains(iri));
            let members = vp.members().iter().map(|m| m.to_string()).collect();
            let patterns = match &term.comparison {
                Some(Comparison::Matches(p) | Comparison::NotMatches(p)) => Some(
                    regex::Regex::new(unquote(p.as_ref()))
                        .map_err(|e| NgsiError::bad_data(format!("invalid pattern in q: {e}")))?,
                ),
                _ => None,
            };
            let expansions = coerced.then(|| expansions.clone());
            Ok(QExpr::Term(Box::new(QTerm {
                path,
                members,
                comparison: term.comparison.clone(),
                patterns,
                expansions,
                linked: None,
            })))
        }
        Query::And(ops) => Ok(QExpr::And(
            ops.as_slice()
                .iter()
                .map(|q| compile_linked(q, iris, listed, expansions, linked))
                .collect::<NgsiResult<_>>()?,
        )),
        Query::Or(ops) => Ok(QExpr::Or(
            ops.as_slice()
                .iter()
                .map(|q| compile_linked(q, iris, listed, expansions, linked))
                .collect::<NgsiResult<_>>()?,
        )),
    }
}

/// Patterns are unquoted in the grammar; a quoted pattern is accepted and its quotes dropped.
fn unquote(pattern: &str) -> &str {
    pattern.strip_prefix('"').and_then(|p| p.strip_suffix('"')).unwrap_or(pattern)
}

impl QExpr {
    /// The top-level members (IRIs) the expression reads.
    pub fn members<'a>(&'a self, out: &mut Vec<&'a str>) {
        match self {
            QExpr::And(items) | QExpr::Or(items) => items.iter().for_each(|q| q.members(out)),
            QExpr::Term(term) => out.extend(term.path.first().map(String::as_str)),
        }
    }

    pub fn matches(&self, entity: &Expanded) -> bool {
        match self {
            QExpr::And(items) => items.iter().all(|q| q.matches(entity)),
            QExpr::Or(items) => items.iter().any(|q| q.matches(entity)),
            QExpr::Term(term) => term.matches(entity),
        }
    }
}

/// A value found at the end of an attribute path.
struct Target {
    value: Value,
    /// How the member the value comes from was coerced.
    coercion: Coercion,
    /// Whether the value is an object of a ListRelationship, which only equality and inequality
    /// compare (clause 4.9).
    list_object: bool,
}

/// The values found at the end of an attribute path, or `None` when the entity does not define
/// the target element (clause 4.9). The element can exist and hold no value to compare: an empty
/// valueList or objectList is an array that includes nothing.
fn targets(entity: &Expanded, term: &QTerm) -> Option<Vec<Target>> {
    let (first, rest) = term.path.split_first()?;
    let mut elements: Vec<Value> = entity.get(first).and_then(Value::as_array).cloned().unwrap_or_default();
    for sub in rest {
        elements =
            elements.iter().flat_map(|e| e.get(sub).and_then(Value::as_array).cloned().unwrap_or_default()).collect();
    }
    if elements.is_empty() {
        return None;
    }
    // A sub-attribute path ending at `valueType` reaches the IRI the core @context made of it with
    // `@type: @vocab` (clause 4.5.2: "shall be type coerced into a datatype URI"), so it is labelled
    // as `vocab` is and, when `expandValues` lists valueType, compares with the query value expanded
    // the same way. Without expandValues nothing is expanded, whatever the label (coerce::effective).
    let value_type = rest.last().is_some_and(|iri| iri == HAS_VALUE_TYPE) && term.members.is_empty();
    let values: Vec<Target> = elements
        .iter()
        .flat_map(|element| {
            let list_object = is_type(element, LISTRELATIONSHIP);
            // On a LanguageProperty the bracket names the target language (clause 4.9).
            let (mut values, members) = match term.members.split_first() {
                Some((tag, rest)) if is_type(element, LANGUAGEPROPERTY) => (language_values(element, tag), rest),
                _ => (terminal_values(element), term.members.as_slice()),
            };
            for member in members {
                values = values.iter().flat_map(|(v, _)| member_values(v, member)).collect();
            }
            values.into_iter().map(move |(value, coercion)| {
                let coercion = if value_type && coercion == Coercion::Id { Coercion::Vocab } else { coercion };
                Target { value, coercion, list_object }
            })
        })
        .collect();
    // A trailing path that does not resolve to a defined value makes the target element
    // non-existent "for the purpose of query resolution" (clause 4.9).
    if !term.members.is_empty() && values.is_empty() {
        return None;
    }
    Some(values)
}

/// The strings of a LanguageProperty's languageMap held under the language `tag`, or under any
/// language for `*` (clause 4.9: "the Value associated to the matching key-value pair ... where the
/// key matches the target language"). Tags compare without regard to case (IETF RFC 5646 clause
/// 2.1.1). A key with an array of strings contributes each of them.
fn language_values(element: &Value, tag: &str) -> Vec<(Value, Coercion)> {
    let entries = element.get(HAS_LANGUAGE_MAP).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    entries
        .iter()
        .filter(|entry| {
            tag == "*" || entry.get("@language").and_then(Value::as_str).is_some_and(|l| l.eq_ignore_ascii_case(tag))
        })
        .filter_map(|entry| entry.get("@value").map(|v| (v.clone(), Coercion::Literal)))
        .collect()
}

/// Whether an instance of the Relationship or ListRelationship `rel` of `entity` targets one of
/// `targets`. A Property of that name is not followed.
fn links_to(entity: &Expanded, rel: &str, targets: &HashSet<String>) -> bool {
    let instances = entity.get(rel).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    instances
        .iter()
        .filter(|i| is_type(i, RELATIONSHIP) || is_type(i, LISTRELATIONSHIP))
        .flat_map(terminal_values)
        .any(|(object, _)| object.as_str().is_some_and(|id| targets.contains(id)))
}

fn is_type(element: &Value, ty: &str) -> bool {
    element.get("@type").and_then(Value::as_array).is_some_and(|types| types.iter().any(|t| t == ty))
}

/// The comparable values of an attribute instance or a typed literal.
pub(super) fn terminal_values(element: &Value) -> Vec<(Value, Coercion)> {
    if let Some(v) = element.get("@value") {
        return vec![(v.clone(), Coercion::Literal)];
    }
    if let Some(id) = element.get("@id") {
        return vec![(id.clone(), Coercion::Id)];
    }
    for key in [HAS_VALUE, HAS_OBJECT, HAS_VOCAB, HAS_LANGUAGE_MAP, HAS_VALUE_LIST, HAS_OBJECT_LIST, HAS_JSON] {
        if let Some(items) = element.get(key).and_then(Value::as_array) {
            // The core @context coerces `vocab` with @vocab; any other IRI is a node reference.
            let iri = if key == HAS_VOCAB { Coercion::Vocab } else { Coercion::Id };
            if key == HAS_OBJECT_LIST {
                return items.iter().flat_map(list_objects).collect();
            }
            return items.iter().flat_map(|i| unwrap_literal(i, iri)).collect();
        }
    }
    Vec::new()
}

fn unwrap_literal(item: &Value, iri: Coercion) -> Vec<(Value, Coercion)> {
    if let Some(list) = item.get("@list").and_then(Value::as_array) {
        return list.iter().flat_map(|i| unwrap_literal(i, iri)).collect();
    }
    match (item.get("@value"), item.get("@id")) {
        (Some(v), _) => vec![(v.clone(), Coercion::Literal)],
        (None, Some(id)) => vec![(id.clone(), iri)],
        (None, None) => vec![(item.clone(), Coercion::Literal)],
    }
}

/// The objects of an objectList, in order (clause 4.9: "If the target element is a
/// ListRelationship, the target object is defined as the array of objects"). Each Relationship
/// Object of the list holds its object as a node reference, read as a Relationship's object is.
fn list_objects(item: &Value) -> Vec<(Value, Coercion)> {
    let Some(list) = item.get("@list").and_then(Value::as_array) else { return unwrap_literal(item, Coercion::Id) };
    list.iter()
        .flat_map(|entry| match entry.get(HAS_OBJECT).and_then(Value::as_array) {
            Some(objects) => objects.iter().flat_map(|o| unwrap_literal(o, Coercion::Id)).collect(),
            None => unwrap_literal(entry, Coercion::Id),
        })
        .collect()
}

/// Members of a compound (expanded node) value whose key is `member` or ends with it.
fn member_values(value: &Value, member: &str) -> Vec<(Value, Coercion)> {
    let Some(map) = value.as_object() else { return Vec::new() };
    map.iter()
        .filter(|(k, _)| {
            member == "*" || *k == member || k.ends_with(&format!("/{member}")) || k.ends_with(&format!("#{member}"))
        })
        .flat_map(|(_, v)| match v {
            Value::Array(items) => items.iter().flat_map(|i| unwrap_literal(i, Coercion::Id)).collect(),
            other => unwrap_literal(other, Coercion::Id),
        })
        .collect()
}

impl QTerm {
    fn matches(&self, entity: &Expanded) -> bool {
        if let Some(targets) = &self.linked {
            return self.path.first().is_some_and(|rel| links_to(entity, rel, targets));
        }
        // Every operator, existence included, needs the target element (clause 4.9); a missing
        // attribute, sub-attribute or member never matches.
        let Some(targets) = targets(entity, self) else { return false };
        let Some(comparison) = &self.comparison else { return true };
        if targets.is_empty() {
            return Self::empty_array(comparison);
        }
        // Clause 4.9: a ListRelationship combined with any operator other than equal or unequal
        // does not match. (A Relationship's object is still ordered and matched by pattern; see
        // docs/COMPATIBILITY.md.)
        let equality = matches!(comparison, Comparison::Equal(_) | Comparison::Unequal(_));
        let values: Vec<(Value, Coercion)> =
            targets.into_iter().filter(|t| equality || !t.list_object).map(|t| (t.value, t.coercion)).collect();
        if values.is_empty() {
            // Every value was a ListRelationship object and the operator is not equal or unequal.
            return false;
        }
        let x = self.expansions.as_ref();
        match comparison {
            Comparison::Equal(eq) => values.iter().any(|(v, k)| equals(v, eq, x, *k)),
            Comparison::Unequal(eq) => !values.iter().any(|(v, k)| equals(v, eq, x, *k)),
            Comparison::Greater(c) => values.iter().any(|(v, k)| order(v, c, x, *k) == Some(Ordering::Greater)),
            Comparison::GreaterOrEqual(c) => {
                values.iter().any(|(v, k)| matches!(order(v, c, x, *k), Some(Ordering::Greater | Ordering::Equal)))
            }
            Comparison::Less(c) => values.iter().any(|(v, k)| order(v, c, x, *k) == Some(Ordering::Less)),
            Comparison::LessOrEqual(c) => {
                values.iter().any(|(v, k)| matches!(order(v, c, x, *k), Some(Ordering::Less | Ordering::Equal)))
            }
            Comparison::Matches(_) => values.iter().any(|(v, _)| self.pattern_hit(v)),
            Comparison::NotMatches(_) => !values.iter().any(|(v, _)| self.pattern_hit(v)),
        }
    }

    /// A target element that exists and holds no value: an empty valueList or objectList (or
    /// another empty array value). Clause 4.9 compares a Query Term value with an array by
    /// inclusion: equal matches when the value "is included in the target value", unequal when it
    /// "is not included", and for a value list when the array "does not include any of the list
    /// values". An empty array includes nothing, so unequal matches and equal does not, whatever
    /// the value or its data type. The ordering and pattern operators compare the target value
    /// itself, and an empty array offers none, so they do not match; for a ListRelationship they
    /// never match anyway. This is decided here, apart from the comparisons, so that a missing
    /// attribute (no target element) and a data type mismatch (a value that is there and
    /// differs) keep their own rules.
    fn empty_array(comparison: &Comparison) -> bool {
        matches!(comparison, Comparison::Unequal(_))
    }

    fn pattern_hit(&self, value: &Value) -> bool {
        match (&self.patterns, value.as_str()) {
            (Some(re), Some(text)) => re.is_match(text),
            _ => false,
        }
    }
}

fn parse_instant(text: &str) -> Option<chrono::DateTime<chrono::FixedOffset>> {
    chrono::DateTime::parse_from_rfc3339(text).ok()
}

/// Compares a target with a query value; a string query value is first coerced as the target's
/// member was, when the term's attribute is listed in `expandValues`.
fn order(target: &Value, value: &ComparableValue, x: Option<&Expansions>, k: Coercion) -> Option<Ordering> {
    match value {
        ComparableValue::Number(n) => target.as_f64()?.partial_cmp(&n.as_f64()),
        ComparableValue::Text(text) => Some(target.as_str()?.cmp(effective(x, k, text))),
        ComparableValue::DateTime(dt) => {
            let lhs = parse_instant(target.as_str()?)?;
            let rhs = parse_instant(&dt.to_string())?;
            Some(lhs.cmp(&rhs))
        }
        ComparableValue::Date(d) => Some(target.as_str()?.get(..10)?.cmp(d.to_string().as_str())),
        ComparableValue::Time(t) => Some(target.as_str()?.cmp(t.to_string().as_str())),
    }
}

fn equals_value(target: &Value, value: &QValue, x: Option<&Expansions>, k: Coercion) -> bool {
    match value {
        QValue::Boolean(b) => target.as_bool() == Some(*b),
        QValue::Comparable(c) => order(target, c, x, k) == Some(Ordering::Equal),
    }
}

fn equals(target: &Value, eq: &EqualityValue, x: Option<&Expansions>, k: Coercion) -> bool {
    match eq {
        EqualityValue::Single(v) => equals_value(target, v, x, k),
        EqualityValue::List(list) => list.as_slice().iter().any(|v| equals_value(target, v, x, k)),
        EqualityValue::Range(range) => {
            matches!(order(target, range.min(), x, k), Some(Ordering::Greater | Ordering::Equal))
                && matches!(order(target, range.max(), x, k), Some(Ordering::Less | Ordering::Equal))
        }
        EqualityValue::Uri(uri) => {
            let uri = uri.to_string();
            target.as_str() == Some(effective(x, k, &uri))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entity() -> Expanded {
        json!({
            "@id": "urn:ngsi-ld:T:1",
            "https://ex.org/speed": [{"@type": [PROPERTY], HAS_VALUE: [{"@value": 80}],
                OBSERVED_AT: [{"@type": DATETIME, "@value": "2026-01-01T10:00:00Z"}]}],
            "https://ex.org/brand": [{"@type": [PROPERTY], HAS_VALUE: [{"@value": "Acme"}]}],
            "https://ex.org/owner": [{"@type": [RELATIONSHIP], HAS_OBJECT: [{"@id": "urn:ngsi-ld:P:1"}]}]
        })
        .as_object()
        .cloned()
        .unwrap()
    }

    fn check(q: &str) -> bool {
        let query = parse(q).unwrap();
        let iris: HashMap<String, String> = names(&query)
            .unwrap()
            .into_iter()
            .map(|n| {
                let iri = if n == "observedAt" { OBSERVED_AT.to_string() } else { format!("https://ex.org/{n}") };
                (n, iri)
            })
            .collect();
        compile(&query, &iris).unwrap().matches(&entity())
    }

    #[test]
    fn evaluates_comparisons() {
        assert!(check("speed>50"));
        assert!(!check("speed>100"));
        assert!(check("speed==70..90"));
        assert!(check(r#"brand=="Acme""#));
        assert!(check(r#"brand!="Other""#));
        assert!(check("speed>50;brand~=^Ac"));
        assert!(check("brand~=\"^Ac\""));
        assert!(check("speed>100|brand==\"Acme\""));
        assert!(check("owner==\"urn:ngsi-ld:P:1\""));
        assert!(check("speed.observedAt>2025-12-31T00:00:00Z"));
        assert!(!check("missing"));
        assert!(check("brand"));
    }

    /// A synthetic shelf: an empty ListRelationship with a sub-property, a ListRelationship with
    /// one empty and one non-empty dataset instance, an empty and a non-empty ListProperty, a
    /// number and a compound value.
    fn shelf() -> Expanded {
        let list = |items: Vec<Value>| json!([{"@list": items}]);
        let book = |n: u32| json!({HAS_OBJECT: [{"@id": format!("urn:ngsi-ld:Book:{n}")}]});
        json!({
            "@id": "urn:ngsi-ld:Shelf:1",
            "https://ex.org/holds": [{"@type": [LISTRELATIONSHIP], HAS_OBJECT_LIST: list(vec![]),
                "https://ex.org/checkedOn": [{"@type": [PROPERTY], HAS_VALUE: [{"@value": 2}]}]}],
            "https://ex.org/lent": [
                {"@type": [LISTRELATIONSHIP], HAS_OBJECT_LIST: list(vec![]), DATASET_ID: [{"@id": "urn:ngsi-ld:Dataset:a"}]},
                {"@type": [LISTRELATIONSHIP], HAS_OBJECT_LIST: list(vec![book(1), book(2)]),
                    DATASET_ID: [{"@id": "urn:ngsi-ld:Dataset:b"}]}],
            "https://ex.org/tags": [{"@type": [LISTPROPERTY], HAS_VALUE_LIST: list(vec![])}],
            "https://ex.org/codes": [{"@type": [LISTPROPERTY], HAS_VALUE_LIST: list(vec![json!({"@value": "x"}), json!({"@value": "y"})])}],
            "https://ex.org/level": [{"@type": [PROPERTY], HAS_VALUE: [{"@value": 3}]}],
            "https://ex.org/address": [{"@type": [PROPERTY], HAS_VALUE: [{"https://ex.org/city": [{"@value": "Ox"}]}]}]
        })
        .as_object()
        .cloned()
        .unwrap()
    }

    fn on_shelf(q: &str) -> bool {
        let query = parse(q).unwrap();
        let iris: HashMap<String, String> =
            names(&query).unwrap().into_iter().map(|n| (n.clone(), format!("https://ex.org/{n}"))).collect();
        compile(&query, &iris).unwrap().matches(&shelf())
    }

    #[test]
    fn an_empty_list_exists_and_includes_nothing() {
        let cases = [
            // Existence needs the target element, not a value (clause 4.9).
            ("holds", true),
            ("tags", true),
            ("holds.checkedOn>1", true),
            ("holds.checkedOn", true),
            ("holds.removedOn", false),
            // An empty array includes nothing: unequal matches, equal does not.
            (r#"holds=="urn:ngsi-ld:Book:1""#, false),
            (r#"holds!="urn:ngsi-ld:Book:1""#, true),
            ("holds!=urn:ngsi-ld:Book:1", true),
            (r#"holds!="urn:ngsi-ld:Book:1","urn:ngsi-ld:Book:2""#, true),
            (r#"holds=="urn:ngsi-ld:Book:1","urn:ngsi-ld:Book:2""#, false),
            ("holds!=5", true),
            ("holds==1..9", false),
            ("holds!=1..9", true),
            // No value to order or to test against a pattern.
            (r#"holds>"urn:a""#, false),
            ("holds~=Book", false),
            ("holds!~=Book", false),
            (r#"tags=="x""#, false),
            (r#"tags!="x""#, true),
            (r#"tags<"z""#, false),
            ("tags!~=z", false),
            // Combined with other terms.
            (r#"holds!="urn:ngsi-ld:Book:1";codes=="y""#, true),
            (r#"holds=="urn:ngsi-ld:Book:1"|tags!="x""#, true),
        ];
        for (q, expected) in cases {
            assert_eq!(on_shelf(q), expected, "{q}");
        }
    }

    #[test]
    fn missing_elements_and_data_types_keep_their_rules() {
        let cases = [
            // A missing attribute, sub-attribute or member is no target element.
            ("absent", false),
            (r#"absent!="x""#, false),
            ("absent!=urn:ngsi-ld:Book:1", false),
            (r#"address[zip]!="1""#, false),
            ("address[zip]", false),
            (r#"address[city]!="Ox""#, false),
            (r#"address[city]!="Ex""#, true),
            ("address[city]", true),
            // A value of another data type is unequal and does not equal or order.
            (r#"level!="3""#, true),
            (r#"level=="3""#, false),
            (r#"level>"2""#, false),
            ("level!=3", false),
            // A non-empty ListProperty is unchanged.
            (r#"codes=="y""#, true),
            (r#"codes!="y""#, false),
            (r#"codes!="z""#, true),
            (r#"codes>"x""#, true),
        ];
        for (q, expected) in cases {
            assert_eq!(on_shelf(q), expected, "{q}");
        }
    }

    #[test]
    fn dataset_instances_are_compared_over_the_values_they_hold() {
        // One instance is empty, the other holds two books: the term compares the values that
        // exist across instances, as before; the empty instance adds none.
        assert!(on_shelf("lent"));
        assert!(on_shelf(r#"lent=="urn:ngsi-ld:Book:2""#));
        assert!(!on_shelf(r#"lent!="urn:ngsi-ld:Book:2""#));
        assert!(on_shelf(r#"lent!="urn:ngsi-ld:Book:9""#));
        assert!(!on_shelf(r#"lent>"urn:a""#));
    }
}
