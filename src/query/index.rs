//! Index keys of attribute values, and the part of a `q` an index on them can narrow.
//!
//! An index built from [`keys`] and searched with [`plan`] selects a superset of the entities a
//! query matches; the caller still evaluates the whole filter on every candidate, so the index
//! decides only how many bodies are read. Every rule here keeps that superset property:
//! - the keys of an attribute are the values `q` compares (`q::terminal_values` of each instance),
//!   and a value with no key (an object, null) equals nothing in `q`;
//! - a string longer than [`MAX_TEXT`] is keyed by a prefix, and the bounds of a range allow for it;
//! - an attribute with more than [`MAX_KEYS`] values is keyed by [`Key::Many`], which every search
//!   of that attribute includes.

use super::q::{QExpr, QTerm, terminal_values};
use crate::model::entity::{self, Expanded};
use ngsi_ld::query::q::{ComparableValue, Comparison, EqualityValue, Value as QValue};
use serde_json::Value;
use std::cmp::Ordering;

/// Bytes of a string that are indexed. Identifiers and codes are shorter; long text is found by
/// its prefix and decided on the body.
pub const MAX_TEXT: usize = 128;
/// Bytes of a lower bound that are used, below any prefix [`MAX_TEXT`] can leave.
const MAX_BOUND: usize = MAX_TEXT - 8;
/// Values of one attribute of one entity that are indexed one by one. A list longer than this
/// would cost a write per item, so the attribute is marked [`Key::Many`] instead.
pub const MAX_KEYS: usize = 64;
/// Ids of a resolved Relationship term that are searched one by one.
const MAX_TARGETS: usize = 256;

/// An indexed value. Keys order as numbers, then strings (by bytes), then booleans.
#[derive(Debug, Clone)]
pub enum Key {
    Number(f64),
    Text(String),
    Bool(bool),
    /// More values than are indexed one by one.
    Many,
}

impl Key {
    fn rank(&self) -> u8 {
        match self {
            Key::Number(_) => 0,
            Key::Text(_) => 1,
            Key::Bool(_) => 2,
            Key::Many => 3,
        }
    }

    fn of(value: &Value) -> Option<Self> {
        match value {
            Value::String(text) => Some(Key::Text(prefix(text, MAX_TEXT).to_string())),
            // -0.0 equals 0.0 in q, so both have one key.
            Value::Number(n) => n.as_f64().map(|f| Key::Number(if f == 0.0 { 0.0 } else { f })),
            Value::Bool(b) => Some(Key::Bool(*b)),
            _ => None,
        }
    }

    fn text(text: &str) -> Self {
        Key::Text(prefix(text, MAX_TEXT).to_string())
    }

    fn number(n: f64) -> Option<Self> {
        (!n.is_nan()).then_some(Key::Number(one_zero(n)))
    }
}

impl Ord for Key {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Key::Number(a), Key::Number(b)) => a.total_cmp(b),
            (Key::Text(a), Key::Text(b)) => a.cmp(b),
            (Key::Bool(a), Key::Bool(b)) => a.cmp(b),
            _ => self.rank().cmp(&other.rank()),
        }
    }
}

impl PartialOrd for Key {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Key {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Key {}

/// `n`, with -0 as 0: they are equal in `q` and would be two keys here, so a key and the bound of
/// a range both use it.
fn one_zero(n: f64) -> f64 {
    if n == 0.0 { 0.0 } else { n }
}

/// The longest start of `text` of at most `max` bytes that ends between characters.
fn prefix(text: &str, max: usize) -> &str {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// What a term asks of an attribute's keys.
#[derive(Debug, Clone, PartialEq)]
pub enum Probe {
    Equal(Key),
    /// Keys of one kind between the bounds, both included; a missing bound is the end of the kind.
    Numbers(Option<f64>, Option<f64>),
    Texts(Option<String>, Option<String>),
}

/// A condition every match meets: the attribute has a key one of the probes finds.
pub type Clause = Vec<(String, Probe)>;

/// The keys of every attribute of an entity.
pub fn keys(e: &Expanded) -> Vec<(String, Vec<Key>)> {
    entity::attribute_names(e)
        .filter_map(|name| {
            let mut keys: Vec<Key> =
                entity::instances(e, name).iter().flat_map(terminal_values).filter_map(|(v, _)| Key::of(&v)).collect();
            keys.sort();
            keys.dedup();
            if keys.len() > MAX_KEYS {
                keys = vec![Key::Many];
            }
            (!keys.is_empty()).then(|| (name.clone(), keys))
        })
        .collect()
}

/// The conditions of `q` an index on values can search, all of which a match meets.
pub fn plan(q: &QExpr) -> Vec<Clause> {
    match q {
        QExpr::And(items) => items.iter().flat_map(plan).collect(),
        QExpr::Or(items) => {
            // A match meets one branch, so each branch must give a condition; any one will do.
            let mut any: Clause = Vec::new();
            for item in items {
                match plan(item).into_iter().min_by_key(Vec::len) {
                    Some(clause) => any.extend(clause),
                    None => return Vec::new(),
                }
            }
            vec![any]
        }
        QExpr::Term(term) => probes(term)
            .map(|probes| vec![probes.into_iter().map(|p| (term.path[0].clone(), p)).collect()])
            .unwrap_or_default(),
    }
}

/// The probes that find every entity the term holds for, or `None` when its keys cannot tell.
fn probes(term: &QTerm) -> Option<Vec<Probe>> {
    let [attribute] = term.path.as_slice() else { return None };
    if entity::is_entity_member(attribute) || !term.members.is_empty() || term.expansions.is_some() {
        return None;
    }
    if let Some(targets) = &term.linked {
        let found = targets.iter().map(|id| Probe::Equal(Key::text(id))).collect();
        return (targets.len() <= MAX_TARGETS).then_some(found);
    }
    match term.comparison.as_ref()? {
        Comparison::Equal(value) => equality(value),
        Comparison::Greater(v) | Comparison::GreaterOrEqual(v) => range(Some(v), None).map(|p| vec![p]),
        Comparison::Less(v) | Comparison::LessOrEqual(v) => range(None, Some(v)).map(|p| vec![p]),
        // An absent value, a pattern or a difference is not found by looking a key up.
        Comparison::Unequal(_) | Comparison::Matches(_) | Comparison::NotMatches(_) => None,
    }
}

fn equality(value: &EqualityValue) -> Option<Vec<Probe>> {
    match value {
        EqualityValue::Single(v) => single(v).map(|p| vec![p]),
        EqualityValue::List(list) => list.as_slice().iter().map(single).collect(),
        EqualityValue::Range(r) => range(Some(r.min()), Some(r.max())).map(|p| vec![p]),
        EqualityValue::Uri(uri) => Some(vec![Probe::Equal(Key::text(&uri.to_string()))]),
    }
}

fn single(value: &QValue) -> Option<Probe> {
    match value {
        QValue::Boolean(b) => Some(Probe::Equal(Key::Bool(*b))),
        QValue::Comparable(ComparableValue::Number(n)) => Key::number(n.as_f64()).map(Probe::Equal),
        QValue::Comparable(ComparableValue::Text(text)) => Some(Probe::Equal(Key::text(text))),
        // Dates and times compare as instants, which a string key does not order by.
        QValue::Comparable(_) => None,
    }
}

fn range(min: Option<&ComparableValue>, max: Option<&ComparableValue>) -> Option<Probe> {
    use ComparableValue::{Number, Text};
    let low = |text: &str| prefix(text, MAX_BOUND).to_string();
    // A bound that a key may have lost the end of is left out.
    let high = |text: &str| (text.len() <= MAX_BOUND).then(|| text.to_string());
    match (min, max) {
        (Some(Number(a)), Some(Number(b))) => {
            Some(Probe::Numbers(Some(one_zero(a.as_f64())), Some(one_zero(b.as_f64()))))
        }
        (Some(Number(a)), None) => Some(Probe::Numbers(Some(one_zero(a.as_f64())), None)),
        (None, Some(Number(b))) => Some(Probe::Numbers(None, Some(one_zero(b.as_f64())))),
        (Some(Text(a)), Some(Text(b))) => Some(Probe::Texts(Some(low(a)), high(b))),
        (Some(Text(a)), None) => Some(Probe::Texts(Some(low(a)), None)),
        (None, Some(Text(b))) => Some(Probe::Texts(None, high(b))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::vocab::*;
    use serde_json::json;
    use std::collections::HashMap;

    fn clauses(q: &str) -> Vec<Clause> {
        let query = super::super::q::parse(q).unwrap();
        let iris: HashMap<String, String> =
            super::super::q::names(&query).unwrap().into_iter().map(|n| (n.clone(), format!("ex:{n}"))).collect();
        plan(&super::super::q::compile(&query, &iris).unwrap())
    }

    #[test]
    fn what_an_index_can_search() {
        let eq = |a: &str, k: Key| (format!("ex:{a}"), Probe::Equal(k));
        assert_eq!(clauses(r#"a=="x""#), vec![vec![eq("a", Key::Text("x".into()))]]);
        assert_eq!(clauses("a==1"), vec![vec![eq("a", Key::Number(1.0))]]);
        assert_eq!(clauses("a==true"), vec![vec![eq("a", Key::Bool(true))]]);
        assert_eq!(clauses("a==urn:x:1"), vec![vec![eq("a", Key::Text("urn:x:1".into()))]]);
        assert_eq!(clauses("a==1..2"), vec![vec![("ex:a".into(), Probe::Numbers(Some(1.0), Some(2.0)))]]);
        assert_eq!(clauses("a>1"), vec![vec![("ex:a".into(), Probe::Numbers(Some(1.0), None))]]);
        assert_eq!(clauses(r#"a=="x";b=="y""#).len(), 2, "an AND gives a condition per term");
        assert_eq!(
            clauses(r#"a=="x"|b=="y""#),
            vec![vec![eq("a", Key::Text("x".into())), eq("b", Key::Text("y".into()))]]
        );
        assert_eq!(clauses(r#"a=="x"|b~=y"#), Vec::<Clause>::new(), "one branch cannot be searched");
        for q in ["a", r#"a!="x""#, "a~=x", "a!~=x", "a.b==1", "a[b]==1", "a==2026-01-01T00:00:00Z", "a>2026-01-01"] {
            assert_eq!(clauses(q), Vec::<Clause>::new(), "{q}");
        }
    }

    #[test]
    fn the_keys_of_an_entity() {
        let many: Vec<Value> = (0..100).map(|i| json!({"@value": i})).collect();
        let e = json!({"@id": "urn:a", "@type": ["T"],
            CREATED_AT: [{"@type": DATETIME, "@value": "2026-01-01T00:00:00Z"}],
            "ex:t": [{"@type": [PROPERTY], HAS_VALUE: [{"@value": "x"}]}, {"@type": [PROPERTY], HAS_VALUE: [{"@value": "x"}]}],
            "ex:r": [{"@type": [RELATIONSHIP], HAS_OBJECT: [{"@id": "urn:b"}]}],
            "ex:m": [{"@type": [LISTPROPERTY], HAS_VALUE_LIST: [{"@list": many}]}],
            "ex:o": [{"@type": [PROPERTY], HAS_VALUE: [{"ex:c": [{"@value": 1}]}]}]});
        assert_eq!(
            keys(e.as_object().unwrap()),
            vec![
                ("ex:t".to_string(), vec![Key::Text("x".into())]),
                ("ex:r".to_string(), vec![Key::Text("urn:b".into())]),
                ("ex:m".to_string(), vec![Key::Many]),
            ]
        );
    }

    #[test]
    fn a_prefix_ends_between_characters() {
        assert_eq!(prefix("aéb", 2), "a");
        assert_eq!(prefix("aéb", 3), "aé");
        assert_eq!(prefix("ab", 9), "ab");
    }
}
