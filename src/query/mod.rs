//! Entity filtering shared by GET /entities, POST /entityOperations/query and subscriptions.

pub mod coerce;
pub mod geo;
pub mod index;
pub mod order;
pub mod q;
#[cfg(test)]
mod q_instance_tests;
pub mod scope;

use crate::error::{NgsiError, NgsiResult};
use crate::ld::{Ld, LdContext};
use crate::model::entity::{self, Expanded};
use crate::model::vocab::LOCATION;
use serde_json::Value;
use std::collections::HashMap;

/// Type selection expression (clause 4.17): `,` and `|` are OR, `;` is AND, parentheses group.
#[derive(Debug, Clone, PartialEq)]
pub enum TypeExpr {
    Name(String),
    And(Vec<TypeExpr>),
    Or(Vec<TypeExpr>),
}

impl TypeExpr {
    pub fn parse(text: &str) -> NgsiResult<Self> {
        let chars: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).collect();
        let mut pos = 0;
        let expr = parse_or(&chars, &mut pos)?;
        if pos != chars.len() {
            return Err(NgsiError::bad_data(format!("invalid type expression {text}")));
        }
        Ok(expr)
    }

    fn names(&self, out: &mut Vec<String>) {
        match self {
            TypeExpr::Name(n) => out.push(n.clone()),
            TypeExpr::And(items) | TypeExpr::Or(items) => items.iter().for_each(|i| i.names(out)),
        }
    }

    fn map(&self, iris: &HashMap<String, String>) -> Self {
        match self {
            TypeExpr::Name(n) => TypeExpr::Name(iris.get(n).cloned().unwrap_or_else(|| n.clone())),
            TypeExpr::And(items) => TypeExpr::And(items.iter().map(|i| i.map(iris)).collect()),
            TypeExpr::Or(items) => TypeExpr::Or(items.iter().map(|i| i.map(iris)).collect()),
        }
    }

    pub fn matches<S: AsRef<str>>(&self, types: &[S]) -> bool {
        match self {
            TypeExpr::Name(n) => types.iter().any(|t| t.as_ref() == n),
            TypeExpr::And(items) => items.iter().all(|i| i.matches(types)),
            TypeExpr::Or(items) => items.iter().any(|i| i.matches(types)),
        }
    }
}

fn parse_or(chars: &[char], pos: &mut usize) -> NgsiResult<TypeExpr> {
    let mut items = vec![parse_and(chars, pos)?];
    while *pos < chars.len() && (chars[*pos] == ',' || chars[*pos] == '|') {
        *pos += 1;
        items.push(parse_and(chars, pos)?);
    }
    Ok(if items.len() == 1 { items.remove(0) } else { TypeExpr::Or(items) })
}

fn parse_and(chars: &[char], pos: &mut usize) -> NgsiResult<TypeExpr> {
    let mut items = vec![parse_atom(chars, pos)?];
    while *pos < chars.len() && chars[*pos] == ';' {
        *pos += 1;
        items.push(parse_atom(chars, pos)?);
    }
    Ok(if items.len() == 1 { items.remove(0) } else { TypeExpr::And(items) })
}

fn parse_atom(chars: &[char], pos: &mut usize) -> NgsiResult<TypeExpr> {
    if chars.get(*pos) == Some(&'(') {
        *pos += 1;
        let inner = parse_or(chars, pos)?;
        if chars.get(*pos) != Some(&')') {
            return Err(NgsiError::bad_data("unbalanced parentheses in type expression"));
        }
        *pos += 1;
        return Ok(inner);
    }
    let start = *pos;
    while *pos < chars.len() && !",|;()".contains(chars[*pos]) {
        *pos += 1;
    }
    if start == *pos {
        return Err(NgsiError::bad_data("empty type name in type expression"));
    }
    Ok(TypeExpr::Name(chars[start..*pos].iter().collect()))
}

/// What a caller asked for, still in compact names.
#[derive(Debug, Clone, Default)]
pub struct QuerySpec {
    pub selectors: Vec<SelectorSpec>,
    pub attrs: Vec<String>,
    pub q: Option<String>,
    pub geo: Option<GeoSpec>,
    /// Scope query (clause 4.19).
    pub scope_q: Option<String>,
    /// `expandValues` (clause 4.9): attributes whose compared values are expanded first.
    pub expand_values: Vec<String>,
    /// `jsonKeys` (clause 4.9), read only to refuse an attribute also named in `expandValues`.
    pub json_keys: Vec<String>,
    /// `local=true` (clause 5.5.13): no Context Source Registration is considered, so the query
    /// runs on local data only; it is also the fifth narrowing of clause 5.7.2.4.
    pub local: bool,
}

#[derive(Debug, Clone, Default)]
pub struct SelectorSpec {
    pub ids: Vec<String>,
    pub id_pattern: Option<String>,
    pub types: Option<String>,
    /// An EntitySelector of a request body (a Query, a Subscription), to which "id takes
    /// precedence over idPattern" applies (Table 5.2.33-1; clause 5.8.1.4 for subscriptions).
    /// False for the flat `id` and `idPattern` parameters of a GET query, which clause 5.7.2.4
    /// applies together ("id is equal to any of the id(s)" and "id matches the id pattern").
    pub id_precedence: bool,
}

#[derive(Debug, Clone)]
pub struct GeoSpec {
    pub georel: String,
    pub geometry: String,
    pub coordinates: Value,
    pub geoproperty: Option<String>,
}

impl QuerySpec {
    /// Clause 5.7.2.4: none of an entity type selector, attrs, q, a geo-query or local scope is
    /// present.
    pub fn is_too_wide(&self) -> bool {
        !self.local
            && self.selectors.iter().all(|s| s.types.is_none())
            && self.attrs.is_empty()
            && self.q.is_none()
            && self.geo.is_none()
    }

    /// Reads the members of an NGSI-LD Query / Subscription body (`entities`, `attrs`/`watchedAttributes`
    /// are handled by the caller, `q`, `geoQ`).
    pub fn from_body(body: &serde_json::Map<String, Value>) -> NgsiResult<Self> {
        let mut spec = QuerySpec::default();
        if let Some(entities) = body.get("entities") {
            let list = entities.as_array().ok_or_else(|| NgsiError::bad_data("entities must be an array"))?;
            for item in list {
                spec.selectors.push(SelectorSpec {
                    // Lenient: a stored subscription is read here again, so a shape that the
                    // request checks (check_selector_ids) would refuse never stops it loading.
                    ids: selector_ids(item).unwrap_or_default(),
                    id_pattern: item.get("idPattern").and_then(Value::as_str).map(str::to_string),
                    types: item.get("type").and_then(Value::as_str).map(str::to_string),
                    id_precedence: true,
                });
            }
        }
        spec.q = body.get("q").and_then(Value::as_str).map(str::to_string);
        spec.scope_q = body.get("scopeQ").and_then(Value::as_str).map(str::to_string);
        spec.expand_values = coerce::from_member(body.get("expandValues"))?;
        spec.json_keys = json_keys(body.get("jsonKeys").and_then(Value::as_str));
        if let Some(geo) = body.get("geoQ") {
            spec.geo = Some(GeoSpec {
                georel: string_member(geo, "georel")?,
                geometry: string_member(geo, "geometry")?,
                coordinates: match geo.get("coordinates") {
                    Some(Value::String(s)) => geo::parse_coordinates(s)?,
                    Some(other) => other.clone(),
                    None => return Err(NgsiError::bad_data("geoQ.coordinates is required")),
                },
                geoproperty: geo.get("geoproperty").and_then(Value::as_str).map(str::to_string),
            });
        }
        Ok(spec)
    }
}

/// The `id` of an EntitySelector: a URI or an array of URIs (Table 5.2.33-1). An absent id is no
/// identifier; any other value, or an empty array, is BadRequestData. Whether each one is a URI
/// is checked when the query compiles.
pub fn selector_ids(item: &Value) -> NgsiResult<Vec<String>> {
    let bad =
        || NgsiError::bad_data("an EntitySelector id must be a URI or a non-empty array of URIs (Table 5.2.33-1)");
    match item.get("id") {
        None => Ok(Vec::new()),
        Some(Value::String(id)) => Ok(vec![id.clone()]),
        Some(Value::Array(ids)) if !ids.is_empty() => {
            ids.iter().map(|v| v.as_str().map(str::to_string).ok_or_else(bad)).collect()
        }
        Some(_) => Err(bad()),
    }
}

/// Refuses a request whose `entities` hold an EntitySelector id of another shape than
/// [`selector_ids`] reads, which QuerySpec::from_body would otherwise drop.
pub fn check_selector_ids(body: &serde_json::Map<String, Value>) -> NgsiResult<()> {
    match body.get("entities") {
        Some(Value::Array(items)) => items.iter().try_for_each(|item| selector_ids(item).map(drop)),
        _ => Ok(()),
    }
}

/// The names in a `jsonKeys` string, read leniently: Antares Core does not act on jsonKeys itself.
pub fn json_keys(text: Option<&str>) -> Vec<String> {
    text.map(|t| t.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()).unwrap_or_default()
}

fn string_member(object: &Value, key: &str) -> NgsiResult<String> {
    object
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| NgsiError::bad_data(format!("geoQ.{key} is required")))
}

#[derive(Debug, Clone)]
pub struct Selector {
    ids: Vec<String>,
    id_pattern: Option<regex::Regex>,
    types: Option<TypeExpr>,
    /// See [`SelectorSpec::id_precedence`].
    id_precedence: bool,
}

impl Selector {
    /// A selector whose identifiers and idPattern both apply (clause 5.7.2.4).
    pub fn new(ids: Vec<String>, id_pattern: Option<regex::Regex>, types: Option<TypeExpr>) -> Self {
        Self { ids, id_pattern, types, id_precedence: false }
    }

    /// An EntitySelector (Table 5.2.33-1): when it names identifiers, they take precedence over
    /// its idPattern, which is then not applied.
    pub fn entity_selector(ids: Vec<String>, id_pattern: Option<regex::Regex>, types: Option<TypeExpr>) -> Self {
        Self { ids, id_pattern, types, id_precedence: true }
    }

    /// Entity ids the selector is limited to (empty: any id).
    pub fn ids(&self) -> &[String] {
        &self.ids
    }

    /// The idPattern that selection applies: none when identifiers take precedence over it.
    pub fn id_pattern(&self) -> Option<&regex::Regex> {
        match self.id_precedence && !self.ids.is_empty() {
            true => None,
            false => self.id_pattern.as_ref(),
        }
    }

    /// The idPattern as the request stated it, applied or not. Matching against Context Source
    /// Registrations (clause 5.12) treats identifiers and id pattern as separate alternatives.
    pub fn stated_id_pattern(&self) -> Option<&regex::Regex> {
        self.id_pattern.as_ref()
    }

    /// The type expression, with expanded type IRIs.
    pub fn types(&self) -> Option<&TypeExpr> {
        self.types.as_ref()
    }

    fn matches<S: AsRef<str>>(&self, id: &str, types: &[S]) -> bool {
        (self.ids.is_empty() || self.ids.iter().any(|i| i == id))
            && self.id_pattern().is_none_or(|re| re.is_match(id))
            && self.types.as_ref().is_none_or(|t| t.matches(types))
    }
}

/// A compiled filter: every name is an expanded IRI.
#[derive(Debug, Clone, Default)]
pub struct EntityFilter {
    pub selectors: Vec<Selector>,
    /// Expanded attribute names; an entity must carry at least one of them.
    pub attrs: Option<Vec<String>>,
    pub q: Option<q::QExpr>,
    pub geo: Option<geo::GeoFilter>,
    pub scope_q: Option<scope::ScopeQuery>,
}

impl EntityFilter {
    pub fn matches(&self, entity: &Expanded) -> bool {
        let id = entity::id(entity).unwrap_or_default();
        let members: Vec<&str> = entity.keys().map(String::as_str).collect();
        self.matches_members(id, &entity::types(entity), &members) && self.matches_body(entity)
    }

    /// The part of the filter decided by id, types and member names alone (no parsing needed).
    pub fn matches_members<S: AsRef<str>, M: AsRef<str>>(&self, id: &str, types: &[S], members: &[M]) -> bool {
        (self.selectors.is_empty() || self.selectors.iter().any(|s| s.matches(id, types)))
            && self.attrs.as_ref().is_none_or(|attrs| attrs.iter().any(|a| members.iter().any(|m| m.as_ref() == a)))
    }

    /// Whether the rest of the filter (q, geo) needs the entity body.
    pub fn needs_body(&self) -> bool {
        self.q.is_some() || self.geo.is_some() || self.scope_q.is_some()
    }

    /// The members of an entity that [`EntityFilter::matches_body`] reads.
    pub fn body_members(&self) -> Vec<&str> {
        let mut out = Vec::new();
        if let Some(q) = &self.q {
            q.members(&mut out);
        }
        out.extend(self.geo.as_ref().map(|g| g.property.as_str()));
        out.extend(self.scope_q.as_ref().map(|_| crate::model::vocab::SCOPE));
        out
    }

    pub fn matches_body(&self, entity: &Expanded) -> bool {
        self.q.as_ref().is_none_or(|q| q.matches(entity))
            && self.geo.as_ref().is_none_or(|g| g.matches(entity))
            && self.scope_q.as_ref().is_none_or(|s| s.matches(entity))
    }
}

async fn expand_all(names: &[String], ld: &Ld, ctx: &LdContext) -> NgsiResult<HashMap<String, String>> {
    let mut iris = HashMap::new();
    for name in names {
        if !iris.contains_key(name) {
            iris.insert(name.clone(), ld.expand_term(name, ctx).await?);
        }
    }
    Ok(iris)
}

/// The IRIs of the `expandValues` attributes. An attribute also named in `jsonKeys`, whose values
/// are by definition not to be expanded (clause 4.9), makes the request contradictory.
async fn listed_for_expansion(spec: &QuerySpec, ld: &Ld, ctx: &LdContext) -> NgsiResult<Vec<String>> {
    if spec.expand_values.is_empty() {
        return Ok(Vec::new());
    }
    let iris = expand_all(&spec.expand_values, ld, ctx).await?;
    let json = expand_all(&spec.json_keys, ld, ctx).await?;
    if let Some(both) = spec.expand_values.iter().find(|n| json.values().any(|j| j == &iris[*n])) {
        return Err(NgsiError::bad_data(format!(
            "{both} is in both expandValues and jsonKeys: its values cannot be both expanded and kept as JSON (clause 4.9)"
        )));
    }
    Ok(spec.expand_values.iter().map(|n| iris[n].clone()).collect())
}

/// Every string a query compares with on a listed attribute, expanded with `ctx` both ways the
/// core @context coerces values (see [`coerce`]).
async fn expansions(
    parsed: &ngsi_ld::query::q::Query,
    iris: &HashMap<String, String>,
    listed: &[String],
    ld: &Ld,
    ctx: &LdContext,
) -> NgsiResult<coerce::Expansions> {
    let mut out = coerce::Expansions::new();
    if listed.is_empty() {
        return Ok(out);
    }
    let mut strings = Vec::new();
    let on_listed =
        |term: &ngsi_ld::query::q::QueryTerm| q::trailing_iri(term, iris).is_ok_and(|i| listed.contains(&i));
    coerce::literals(parsed, &on_listed, &mut strings);
    strings.sort();
    strings.dedup();
    for text in strings {
        let coerced = ld.coerce_value(&text, ctx).await?;
        out.insert(text, coerced);
    }
    Ok(out)
}

/// Resolves every name in `spec` with `ctx` and compiles the filter.
pub async fn compile(spec: &QuerySpec, ld: &Ld, ctx: &LdContext) -> NgsiResult<EntityFilter> {
    compile_linked(spec, ld, ctx, &q::LinkedTargets::new()).await
}

/// [`compile`], with the terms of `q` that go through a Relationship resolved in `linked` (see
/// [`q::compile_linked`]); without resolutions such a term is not supported, as in [`compile`].
pub async fn compile_linked(
    spec: &QuerySpec,
    ld: &Ld,
    ctx: &LdContext,
    linked: &q::LinkedTargets,
) -> NgsiResult<EntityFilter> {
    let mut selectors = Vec::new();
    for s in &spec.selectors {
        let types = match &s.types {
            Some(text) => {
                let expr = TypeExpr::parse(text)?;
                let mut names = Vec::new();
                expr.names(&mut names);
                Some(expr.map(&expand_all(&names, ld, ctx).await?))
            }
            None => None,
        };
        let id_pattern = match &s.id_pattern {
            Some(p) => Some(id_pattern(p)?),
            None => None,
        };
        for id in &s.ids {
            entity::validate_uri(id)?;
        }
        // The idPattern is validated even where identifiers take precedence over it.
        selectors.push(match s.id_precedence {
            true => Selector::entity_selector(s.ids.clone(), id_pattern, types),
            false => Selector::new(s.ids.clone(), id_pattern, types),
        });
    }
    let attrs = if spec.attrs.is_empty() {
        None
    } else {
        let iris = expand_all(&spec.attrs, ld, ctx).await?;
        Some(spec.attrs.iter().map(|a| iris[a].clone()).collect())
    };
    let listed = listed_for_expansion(spec, ld, ctx).await?;
    let q = match &spec.q {
        Some(text) => {
            let parsed = q::parse(text)?;
            let names = if linked.is_empty() { q::names(&parsed)? } else { q::names_linked(&parsed)? };
            let iris = expand_all(&names, ld, ctx).await?;
            let expansions = expansions(&parsed, &iris, &listed, ld, ctx).await?;
            Some(q::compile_linked(&parsed, &iris, &listed, &expansions, linked)?)
        }
        None => None,
    };
    let geo = match &spec.geo {
        Some(g) => Some(geo::GeoFilter {
            rel: geo::parse_georel(&g.georel)?,
            geometry: geo::geometry_from(&g.geometry, &g.coordinates)?,
            property: match &g.geoproperty {
                Some(p) => ld.expand_term(p, ctx).await?,
                None => LOCATION.to_string(),
            },
        }),
        None => None,
    };
    let scope_q = spec.scope_q.as_deref().map(scope::ScopeQuery::parse).transpose()?;
    Ok(EntityFilter { selectors, attrs, q, geo, scope_q })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_expressions() {
        let t = |s: &str| TypeExpr::parse(s).unwrap();
        let types = vec!["A".to_string(), "B".to_string()];
        assert!(t("A").matches(&types));
        assert!(t("C,A").matches(&types));
        assert!(t("A;B").matches(&types));
        assert!(!t("A;C").matches(&types));
        assert!(t("(A;C)|B").matches(&types));
        assert!(TypeExpr::parse("(A").is_err());
    }

    #[test]
    fn ids_or_an_id_pattern_alone_are_a_too_wide_query() {
        let selector = |ids: Vec<&str>, pattern: Option<&str>, types: Option<&str>| SelectorSpec {
            ids: ids.into_iter().map(str::to_string).collect(),
            id_pattern: pattern.map(str::to_string),
            types: types.map(str::to_string),
            ..SelectorSpec::default()
        };
        let with = |s: SelectorSpec| QuerySpec { selectors: vec![s], ..QuerySpec::default() };
        assert!(QuerySpec::default().is_too_wide());
        assert!(with(selector(vec!["urn:ngsi-ld:A:1", "urn:ngsi-ld:A:2"], None, None)).is_too_wide());
        assert!(with(selector(vec![], Some(".*"), None)).is_too_wide());
        assert!(!with(selector(vec!["urn:ngsi-ld:A:1"], None, Some("A"))).is_too_wide());
        assert!(!QuerySpec { attrs: vec!["speed".into()], ..QuerySpec::default() }.is_too_wide());
        assert!(!QuerySpec { q: Some("speed>1".into()), ..QuerySpec::default() }.is_too_wide());
        assert!(!QuerySpec { local: true, ..QuerySpec::default() }.is_too_wide());
    }
}

/// An idPattern: a POSIX extended regular expression (IEEE 1003.2, clause 5.2.8). The `regex`
/// crate reads a wider syntax; a repetition applied to a repetition (`a**`, `a+*`, `a{2}?`) is
/// undefined in POSIX and refused, as are expressions the crate cannot compile.
pub fn id_pattern(pattern: &str) -> NgsiResult<regex::Regex> {
    let bad = |why: String| NgsiError::bad_data(format!("invalid idPattern {pattern:?}: {why}"));
    if let Some(at) = stacked_repetition(pattern) {
        return Err(bad(format!("a repetition follows another at offset {at}")));
    }
    regex::Regex::new(pattern).map_err(|e| bad(e.to_string()))
}

/// The offset of a repetition operator that directly follows another, outside bracket expressions
/// and escapes.
fn stacked_repetition(pattern: &str) -> Option<usize> {
    let (mut escaped, mut in_bracket, mut after_repetition, mut in_braces) = (false, false, false, false);
    for (i, c) in pattern.char_indices() {
        if escaped {
            escaped = false;
            after_repetition = false;
            continue;
        }
        if in_bracket {
            in_bracket = c != ']';
            continue;
        }
        if in_braces {
            if c == '}' {
                in_braces = false;
                after_repetition = true;
            }
            continue;
        }
        match c {
            '*' | '+' | '?' | '{' if after_repetition => return Some(i),
            '*' | '+' | '?' => after_repetition = true,
            '{' => in_braces = true,
            '\\' => escaped = true,
            '[' => {
                in_bracket = true;
                after_repetition = false;
            }
            _ => after_repetition = false,
        }
    }
    None
}

#[cfg(test)]
mod id_pattern_tests {
    use super::id_pattern;

    #[test]
    fn posix_repetitions_do_not_stack() {
        for good in ["^urn:ngsi-ld:Ward:.*$", "a+b*c?", "x{2,3}y", "[*+]+", "a\\*\\*", "(ab)*c", ".*"] {
            assert!(id_pattern(good).is_ok(), "{good}");
        }
        for bad in ["invalid_entity_id_pattern**", "a+*", "a*?", "a{2}?", "a{2}{3}", "(ab", "["] {
            assert!(id_pattern(bad).is_err(), "{bad}");
        }
    }
}
