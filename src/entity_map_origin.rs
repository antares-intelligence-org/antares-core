//! What a Query Entities request over an EntityMap must share with the request that created the
//! map (ETSI GS CIM 009 V1.9.1 clauses 5.5.14 and 5.5.9.1), local scope only.
//!
//! Clause 5.5.14: "Subsequent requests referencing an EntityMap shall use the same parameters as
//! in the original request that created the EntityMap, except for the specification of Entity
//! identifiers or parameters related to pagination". Clause 5.5.9.1: "During pagination, the same
//! @context shall be used. An attempt to use a different @context should result in an
//! BadRequestData error." A map therefore records, when it is created, an [`Origin`]: the
//! @context it was created with and the effective filters that decide which Entities it holds.
//! A request over the map whose [`Origin`] differs is BadRequestData, refused before any
//! candidate is checked, so the map is left as it was.
//!
//! What is compared, and how:
//!
//! - The @context identity: the entries as sent (Link header target, or a JSON-LD body's
//!   `@context`), as a list, without the reference to the core context this broker uses, which
//!   applies whether or not it is named. Another edition's core context and the unversioned core
//!   name are kept, so they differ from none. Remote contexts are compared by URL and inline ones
//!   by value; nothing is fetched to compare them, so a URL whose content changed meanwhile keeps
//!   its identity, and an inline context differs from a URL with the same content.
//! - Entity Types and idPattern, per selector, with the Entity identifiers removed (they may
//!   differ). Types are compared as expanded IRIs, so a short name and its full IRI are the same
//!   type; a type expression keeps its order. Selectors are compared as a set, and a selector
//!   that selects anything once its identifiers are removed makes the set empty (no restriction).
//! - The attributes an Entity needs one of: `attrs`, or a pick naming only attributes, its
//!   synonym for selection; expanded, as a set.
//! - `q`, in the canonical form of its parse (spacing aside, as written: names are not expanded,
//!   so a short name and its full IRI differ); `geoQ` after parsing, with its GeoProperty
//!   expanded (`location` when not given); `scopeQ` parsed; `expandValues` and `jsonKeys` as sets
//!   of names as written.
//!
//! Not compared, since they do not decide which Entities the map holds: `limit`, `offset`,
//! `count` (refused with a map anyway), the Entity identifiers, `entityMap`,
//! `entityMapLifetime`, the representation (`options`, `format`, `pick` and `omit` beyond the
//! selection above, `lang`, `datasetId`, `join`, `joinLevel`, `geometryProperty`, Accept) and
//! `local`, whose scope the map supersedes (clause 5.5.14: the map "shall be used for the
//! purposes of Entity registration matching"; Antares Core only creates maps of local Entities).

use crate::error::{NgsiError, NgsiResult};
use crate::ld::{CoreReference, Ld, LdContext, core_reference};
use crate::query::{self, QuerySpec, SelectorSpec};
use crate::render::RenderOptions;
use serde_json::Value;

/// The @context and effective filters of the request that created an EntityMap.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Origin {
    context: Vec<Value>,
    /// (type expression with expanded IRIs, idPattern), sorted and deduplicated.
    selectors: Vec<(Option<String>, Option<String>)>,
    attrs: Option<Vec<String>>,
    q: Option<String>,
    geo: Option<String>,
    scope_q: Option<String>,
    expand_values: Vec<String>,
    json_keys: Vec<String>,
}

/// The [`Origin`] of a request: `raw` is its @context as sent (None without a Link header or a
/// body `@context`), `ctx` the effective context it resolves to, already loaded by the request.
pub async fn origin(
    ld: &Ld,
    ctx: &LdContext,
    raw: Option<&Value>,
    spec: &QuerySpec,
    options: &RenderOptions,
) -> NgsiResult<Origin> {
    let context = context_identity(raw)?;
    let selectors: Vec<SelectorSpec> =
        spec.selectors.iter().map(|s| SelectorSpec { ids: Vec::new(), ..s.clone() }).collect();
    // q is compared as text: compiling it would need its Linked Entity terms resolved.
    let plain = QuerySpec { selectors, q: None, ..spec.clone() };
    let filter = query::compile(&plain, ld, ctx).await?;
    let selectors = filter
        .selectors
        .iter()
        .map(|s| (s.types().map(|t| format!("{t:?}")), s.id_pattern().map(|p| p.as_str().to_string())))
        .collect();
    let q = spec.q.as_deref().map(|text| query::q::parse(text).map(|parsed| parsed.to_string())).transpose()?;
    Ok(Origin {
        context,
        selectors: normalized_selectors(selectors),
        attrs: crate::service::selection_attrs(filter.attrs.clone(), options).map(set),
        q,
        geo: filter.geo.as_ref().map(|g| format!("{g:?}")),
        scope_q: filter.scope_q.as_ref().map(|s| format!("{s:?}")),
        expand_values: set(spec.expand_values.clone()),
        json_keys: set(spec.json_keys.clone()),
    })
}

/// The entries of a request's @context as sent, as a list, without the current core context.
pub fn context_identity(raw: Option<&Value>) -> NgsiResult<Vec<Value>> {
    let entries = match raw {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items.clone(),
        Some(other @ (Value::String(_) | Value::Object(_))) => vec![other.clone()],
        Some(_) => return Err(NgsiError::bad_data("@context must be a string, an object or an array")),
    };
    Ok(entries.into_iter().filter(|e| e.as_str().and_then(core_reference) != Some(CoreReference::Current)).collect())
}

/// A selector set as the set of what each selector restricts; one that restricts nothing (no type,
/// no idPattern) selects every Entity, so the set restricts nothing.
fn normalized_selectors(selectors: Vec<(Option<String>, Option<String>)>) -> Vec<(Option<String>, Option<String>)> {
    if selectors.iter().any(|(types, pattern)| types.is_none() && pattern.is_none()) {
        return Vec::new();
    }
    let mut out = selectors;
    out.sort();
    out.dedup();
    out
}

fn set(names: Vec<String>) -> Vec<String> {
    let mut out = names;
    out.sort();
    out.dedup();
    out
}

/// The members in which `request` differs from `created`, by the names a client uses.
pub fn differences(created: &Origin, request: &Origin) -> Vec<&'static str> {
    [
        (created.context != request.context, "@context"),
        (created.selectors != request.selectors, "type/idPattern"),
        (created.attrs != request.attrs, "attrs/pick"),
        (created.q != request.q, "q"),
        (created.geo != request.geo, "geoQ"),
        (created.scope_q != request.scope_q, "scopeQ"),
        (created.expand_values != request.expand_values, "expandValues"),
        (created.json_keys != request.json_keys, "jsonKeys"),
    ]
    .into_iter()
    .filter_map(|(differs, name)| differs.then_some(name))
    .collect()
}

/// BadRequestData when a request with the @context `raw` (as sent) may not use the map created
/// with `created`. Needs nothing loaded, so it runs before the request's names are expanded.
pub fn check_context(map_id: &str, created: &Origin, raw: Option<&Value>) -> NgsiResult<()> {
    let request = Origin { context: context_identity(raw)?, ..created.clone() };
    check(map_id, created, &request)
}

/// BadRequestData when `request` may not use the map created with `created`.
pub fn check(map_id: &str, created: &Origin, request: &Origin) -> NgsiResult<()> {
    let differing = differences(created, request);
    if differing.is_empty() {
        return Ok(());
    }
    let context = match differing.contains(&"@context") {
        true => " and the same @context (clause 5.5.9.1)",
        false => "",
    };
    Err(NgsiError::bad_data(format!(
        "a request over EntityMap {map_id} uses the parameters of the request that created it, except Entity \
         identifiers and pagination (clause 5.5.14){context}; it differs in {}",
        differing.join(", ")
    ))
    .with_instance(map_id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ld::CORE_CONTEXT_URL;
    use serde_json::json;

    const APIARY: &str = "https://contexts.example.invalid/apiary.jsonld";
    const V18: &str = "https://uri.etsi.org/ngsi-ld/v1/ngsi-ld-core-context-v1.8.jsonld";
    const UNVERSIONED: &str = "https://uri.etsi.org/ngsi-ld/v1/ngsi-ld-core-context.jsonld";

    #[test]
    fn the_current_core_context_is_the_same_named_or_not() {
        let id = |v: Value| context_identity(Some(&v)).unwrap();
        assert_eq!(context_identity(None).unwrap(), Vec::<Value>::new());
        assert_eq!(id(json!(CORE_CONTEXT_URL)), Vec::<Value>::new());
        assert_eq!(id(json!([APIARY, CORE_CONTEXT_URL])), id(json!(APIARY)));
        assert_eq!(id(json!([APIARY])), id(json!(APIARY)));
    }

    #[test]
    fn other_core_names_urls_and_inline_contexts_keep_their_identity() {
        let id = |v: Value| context_identity(Some(&v)).unwrap();
        assert_eq!(id(json!(V18)), vec![json!(V18)]);
        assert_eq!(id(json!(UNVERSIONED)), vec![json!(UNVERSIONED)]);
        let inline = json!({"Hive": "https://vocab.example.invalid/Hive"});
        assert_ne!(id(inline.clone()), id(json!(APIARY)));
        assert_ne!(id(json!([APIARY, inline])), id(json!([inline, APIARY])), "order is part of a context");
        assert!(context_identity(Some(&json!(3))).is_err());
    }

    #[test]
    fn a_selector_without_type_or_pattern_restricts_nothing() {
        let t = |s: &str| Some(s.to_string());
        assert_eq!(normalized_selectors(vec![(t("A"), None), (None, None)]), vec![]);
        assert_eq!(
            normalized_selectors(vec![(t("B"), None), (t("A"), None), (t("B"), None)]),
            vec![(t("A"), None), (t("B"), None)]
        );
    }

    #[test]
    fn differences_are_named_and_refused_as_bad_request_data() {
        let created = Origin { q: Some("weight>25".into()), ..Origin::default() };
        let request = Origin { context: vec![json!(V18)], ..Origin::default() };
        assert_eq!(differences(&created, &request), vec!["@context", "q"]);
        let e = check("urn:ngsi-ld:EntityMap:x", &created, &request).unwrap_err();
        assert_eq!(e.kind, crate::error::ErrorKind::BadRequestData);
        assert!(e.detail.contains("@context, q") && e.detail.contains("5.5.9.1"), "{}", e.detail);
        assert!(check("urn:ngsi-ld:EntityMap:x", &created, &created).is_ok());
    }
}
