//! Context Source Registrations (clauses 5.2.9, 5.9, 5.10, 5.12): validation, storage form,
//! representation and discovery matching. Antares Core stores and serves registrations; it does not
//! yet forward operations to the registered Context Sources (distributed operations, 4.3.6).
//!
//! A registration is stored with every name it holds (Entity Types, Property and Relationship
//! names, Context Source Property names) expanded to an IRI with the context of the request that
//! wrote it, so that it can be matched against any query and compacted with the reader's context.

use crate::error::{NgsiError, NgsiResult};
use crate::ld::{Ld, LdContext};
use crate::model::entity::{Expanded, validate_name, validate_uri};
use crate::model::vocab::*;
use crate::query::EntityFilter;
use crate::temporal::{TimeQuery, TimeRel, parse_datetime};
use serde_json::{Map, Value, json};

pub const KIND: &str = "ContextSourceRegistration";
const ID_PREFIX: &str = "urn:ngsi-ld:ContextSourceRegistration:";

/// The members of Table 5.2.9-1 other than the Context Source Properties.
const MEMBERS: [&str; 21] = [
    "id",
    "type",
    "endpoint",
    "contextSourceInfo",
    "information",
    "contextSourceAlias",
    "description",
    "datasetId",
    "expiresAt",
    "location",
    "management",
    "managementInterval",
    "mode",
    "observationInterval",
    "observationSpace",
    "operations",
    "operationSpace",
    "refreshRate",
    "registrationName",
    "scope",
    "tenant",
];

/// Read-only members (Table 5.2.9-2) and system members: ignored when a client sends them.
const READ_ONLY: [&str; 7] =
    ["status", "timesSent", "timesFailed", "lastSuccess", "lastFailure", "createdAt", "modifiedAt"];

const MODES: [&str; 4] = ["inclusive", "exclusive", "redirect", "auxiliary"];

/// Operation names and groups (clause 4.20).
const OPERATIONS: [&str; 56] = [
    "federationOps",
    "associationOps",
    "updateOps",
    "retrieveOps",
    "redirectionOps",
    "createEntity",
    "updateEntity",
    "appendAttrs",
    "updateAttrs",
    "deleteAttrs",
    "deleteEntity",
    "createBatch",
    "upsertBatch",
    "updateBatch",
    "deleteBatch",
    "upsertTemporal",
    "appendAttrsTemporal",
    "deleteAttrsTemporal",
    "updateAttrInstanceTemporal",
    "deleteAttrInstanceTemporal",
    "deleteTemporal",
    "mergeEntity",
    "replaceEntity",
    "replaceAttrs",
    "mergeBatch",
    "purgeEntity",
    "retrieveEntity",
    "queryEntity",
    "queryBatch",
    "retrieveTemporal",
    "queryTemporal",
    "retrieveEntityTypes",
    "retrieveEntityTypeDetails",
    "retrieveEntityTypeInfo",
    "retrieveAttrTypes",
    "retrieveAttrTypeDetails",
    "retrieveAttrTypeInfo",
    "createSubscription",
    "updateSubscription",
    "retrieveSubscription",
    "querySubscription",
    "deleteSubscription",
    "createEntityMapQueryEntity",
    "createEntityMapQueryTemporal",
    "retrieveEntityMap",
    "updateEntityMap",
    "deleteEntityMap",
    "retrieveContextSourceIdentity",
    "snapshotOps",
    "createSnapshot",
    "retrieveSnapshot",
    "querySnapshot",
    "updateSnapshot",
    "deleteSnapshot",
    "cloneSnapshot",
    "purgeSnapshot",
];

/// What an auxiliary registration may offer (clause 5.9.2.4).
const AUXILIARY_OPERATIONS: [&str; 3] = ["retrieveOps", "retrieveEntity", "queryEntity"];

fn bad(detail: impl Into<String>) -> NgsiError {
    NgsiError::bad_data(detail)
}

fn non_empty_string(value: &Value, name: &str) -> NgsiResult<()> {
    match value.as_str() {
        Some(s) if !s.is_empty() => Ok(()),
        _ => Err(bad(format!("{name} must be a non-empty string (Table 5.2.9-1)"))),
    }
}

fn datetime(value: &Value, name: &str) -> NgsiResult<i64> {
    value.as_str().ok_or_else(|| bad(format!("{name} must be a DateTime"))).and_then(parse_datetime)
}

fn interval(value: &Value, name: &str) -> NgsiResult<()> {
    let object = value.as_object().ok_or_else(|| bad(format!("{name} must be a TimeInterval (clause 5.2.11)")))?;
    let start = datetime(object.get("startAt").unwrap_or(&Value::Null), &format!("{name}.startAt"))?;
    if let Some(end) = object.get("endAt")
        && datetime(end, &format!("{name}.endAt"))? < start
    {
        return Err(bad(format!("{name}.endAt is before its startAt")));
    }
    Ok(())
}

fn strings<'a>(value: &'a Value, name: &str) -> NgsiResult<Vec<&'a str>> {
    let items =
        value.as_array().filter(|a| !a.is_empty()).ok_or_else(|| bad(format!("{name} must be a non-empty array")))?;
    items.iter().map(|v| v.as_str().ok_or_else(|| bad(format!("{name} must hold strings")))).collect()
}

fn entity_types(info: &Value) -> NgsiResult<Vec<&str>> {
    match info.get("type") {
        Some(Value::String(t)) => Ok(vec![t.as_str()]),
        Some(list @ Value::Array(_)) => strings(list, "EntityInfo.type"),
        _ => Err(bad("an EntityInfo needs a type (clause 5.2.8)")),
    }
}

fn validate_information(value: &Value) -> NgsiResult<()> {
    let items =
        value.as_array().filter(|a| !a.is_empty()).ok_or_else(|| bad("information must be a non-empty array"))?;
    for item in items {
        let info = item.as_object().ok_or_else(|| bad("information holds RegistrationInfo objects (clause 5.2.10)"))?;
        if let Some(entities) = info.get("entities") {
            let list = entities
                .as_array()
                .filter(|a| !a.is_empty())
                .ok_or_else(|| bad("entities must be a non-empty array"))?;
            for e in list {
                for t in entity_types(e)? {
                    validate_name(t)?;
                }
                if let Some(id) = e.get("id") {
                    validate_uri(id.as_str().ok_or_else(|| bad("EntityInfo.id must be a URI"))?)?;
                }
                if let Some(p) = e.get("idPattern") {
                    crate::query::id_pattern(p.as_str().ok_or_else(|| bad("idPattern must be a string"))?)?;
                }
            }
        }
        for key in ["propertyNames", "relationshipNames"] {
            if let Some(names) = info.get(key) {
                for n in strings(names, key)? {
                    validate_name(n)?;
                }
            }
        }
    }
    Ok(())
}

/// Checks the members of a registration against Table 5.2.9-1 and clause 5.9.2.4.
fn validate(reg: &Map<String, Value>, now: i64) -> NgsiResult<()> {
    if reg.get("type").and_then(Value::as_str) != Some(KIND) {
        return Err(bad(format!("type must be {KIND}")));
    }
    let endpoint =
        reg.get("endpoint").and_then(Value::as_str).ok_or_else(|| bad("endpoint is mandatory (Table 5.2.9-1)"))?;
    validate_uri(endpoint)?;
    validate_information(reg.get("information").ok_or_else(|| bad("information is mandatory (Table 5.2.9-1)"))?)?;
    for (name, value) in reg {
        match name.as_str() {
            "contextSourceAlias" | "description" | "registrationName" => non_empty_string(value, name)?,
            "tenant" | "refreshRate" => {
                value.as_str().ok_or_else(|| bad(format!("{name} must be a string")))?;
            }
            "expiresAt" => {
                if datetime(value, name)? < now {
                    return Err(bad("expiresAt is in the past (clause 5.9.2.4)"));
                }
            }
            "location" | "observationSpace" | "operationSpace" => {
                if !crate::http::geojson::is_geometry(value) {
                    return Err(bad(format!("{name} must be a GeoJSON geometry (clause 4.7)")));
                }
            }
            "observationInterval" | "managementInterval" => interval(value, name)?,
            "mode" => {
                if !value.as_str().is_some_and(|m| MODES.contains(&m)) {
                    return Err(bad(format!("mode must be one of {}", MODES.join(", "))));
                }
            }
            "operations" => {
                for op in strings(value, name)? {
                    if !OPERATIONS.contains(&op) {
                        return Err(bad(format!("{op:?} is not an operation name of clause 4.20")));
                    }
                }
            }
            "contextSourceInfo" => {
                let pairs =
                    value.as_array().ok_or_else(|| bad("contextSourceInfo must be an array of KeyValuePair"))?;
                if pairs.iter().any(|kv| {
                    !kv.get("key").is_some_and(Value::is_string) || !kv.get("value").is_some_and(Value::is_string)
                }) {
                    return Err(bad("contextSourceInfo holds {key, value} string pairs (clause 5.2.22)"));
                }
            }
            "datasetId" => {
                for d in strings(value, name)?.into_iter().filter(|d| *d != "@none") {
                    validate_uri(d)?;
                }
            }
            "scope" => {
                let list = match value {
                    Value::String(s) => vec![s.as_str()],
                    other => strings(other, name)?,
                };
                for s in list {
                    crate::query::scope::validate_scope(s)?;
                }
            }
            "management" => {
                value.as_object().ok_or_else(|| bad("management must be an object (clause 5.2.34)"))?;
            }
            _ => {}
        }
    }
    if reg.get("mode").and_then(Value::as_str) == Some("auxiliary") {
        let ops = reg.get("operations").map(|o| strings(o, "operations")).transpose()?.unwrap_or_default();
        if ops.is_empty() || ops.iter().any(|o| !AUXILIARY_OPERATIONS.contains(o)) {
            return Err(bad("an auxiliary registration offers only retrieveOps, retrieveEntity or queryEntity"));
        }
    }
    Ok(())
}

async fn expand_names(ld: &Ld, value: &Value, ctx: &LdContext) -> NgsiResult<Value> {
    match value {
        Value::String(name) => Ok(Value::String(ld.expand_term(name, ctx).await?)),
        Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(Box::pin(expand_names(ld, item, ctx)).await?);
            }
            Ok(Value::Array(out))
        }
        other => Ok(other.clone()),
    }
}

async fn compact_names(ld: &Ld, value: &Value, ctx: &LdContext) -> NgsiResult<Value> {
    match value {
        Value::String(iri) => Ok(Value::String(ld.compact_iri(iri, ctx).await?)),
        Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(Box::pin(compact_names(ld, item, ctx)).await?);
            }
            Ok(Value::Array(out))
        }
        other => Ok(other.clone()),
    }
}

/// Applies `rename` to every name a RegistrationInfo array holds.
async fn map_information<'a, F, Fut>(information: &'a Value, rename: F) -> NgsiResult<Value>
where
    F: Fn(&'a Value) -> Fut,
    Fut: std::future::Future<Output = NgsiResult<Value>>,
{
    let mut out = Vec::new();
    for info in information.as_array().map(Vec::as_slice).unwrap_or_default() {
        let mut copy = info.as_object().cloned().unwrap_or_default();
        if let Some(entities) = info.get("entities").and_then(Value::as_array) {
            let mut list = Vec::new();
            for e in entities {
                let mut e_copy = e.as_object().cloned().unwrap_or_default();
                if let Some(t) = e.get("type") {
                    e_copy.insert("type".into(), rename(t).await?);
                }
                list.push(Value::Object(e_copy));
            }
            copy.insert("entities".into(), Value::Array(list));
        }
        for key in ["propertyNames", "relationshipNames"] {
            if let Some(names) = info.get(key) {
                copy.insert(key.into(), rename(names).await?);
            }
        }
        out.push(Value::Object(copy));
    }
    Ok(Value::Array(out))
}

/// The storage form of the members of a registration (or of an update fragment): names expanded,
/// read-only members dropped.
async fn expanded(ld: &Ld, object: &Map<String, Value>, ctx: &LdContext) -> NgsiResult<Map<String, Value>> {
    let mut out = Map::new();
    for (name, value) in object {
        if READ_ONLY.contains(&name.as_str()) || name == "@context" {
            continue;
        }
        if name == "information" {
            out.insert(name.clone(), map_information(value, |v| expand_names(ld, v, ctx)).await?);
        } else if MEMBERS.contains(&name.as_str()) {
            out.insert(name.clone(), value.clone());
        } else {
            // A Context Source Property (clause 4.3.6.6): its name is expanded like an attribute's.
            validate_name(name)?;
            out.insert(ld.expand_term(name, ctx).await?, value.clone());
        }
    }
    Ok(out)
}

/// A new registration in storage form (Register Context Source, clause 5.9.2). The id is
/// generated when absent.
pub async fn prepare(
    ld: &Ld,
    object: &Map<String, Value>,
    ctx: &LdContext,
    now: &str,
) -> NgsiResult<Map<String, Value>> {
    let mut reg = object.clone();
    match reg.get("id") {
        None => {
            reg.insert("id".into(), json!(format!("{ID_PREFIX}{}", uuid::Uuid::new_v4())));
        }
        Some(id) => validate_uri(id.as_str().ok_or_else(|| bad("id must be a URI"))?)?,
    }
    validate(&reg, parse_datetime(now)?)?;
    let mut stored = expanded(ld, &reg, ctx).await?;
    stored.insert("createdAt".into(), json!(now));
    stored.insert("modifiedAt".into(), json!(now));
    Ok(stored)
}

/// The stored registration with a fragment applied (Update Context Source Registration, clauses
/// 5.9.3, 5.5.8): members given replace the stored ones, a member set to null is removed, and the
/// result must still be a valid registration.
pub async fn patch(
    ld: &Ld,
    stored: &Map<String, Value>,
    fragment: &Map<String, Value>,
    ctx: &LdContext,
    now: &str,
) -> NgsiResult<Map<String, Value>> {
    if fragment.get("type").is_some_and(|t| t.as_str() != Some(KIND)) {
        return Err(bad(format!("the fragment is not a {KIND}")));
    }
    if fragment.get("id").is_some_and(|id| Some(id) != stored.get("id")) {
        return Err(bad("the id of a registration cannot be changed"));
    }
    let (removed, given): (Map<String, Value>, Map<String, Value>) =
        fragment.clone().into_iter().partition(|(_, v)| v.is_null() || v.as_str() == Some(NGSI_NULL));
    let mut out = stored.clone();
    for name in removed.keys() {
        let key = if MEMBERS.contains(&name.as_str()) { name.clone() } else { ld.expand_term(name, ctx).await? };
        out.remove(&key);
    }
    out.extend(expanded(ld, &given, ctx).await?);
    // The stored names are IRIs, which validate as names too.
    let check: Map<String, Value> =
        out.iter().filter(|(k, _)| MEMBERS.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect();
    validate(&check, parse_datetime(now)?)?;
    out.insert("modifiedAt".into(), json!(now));
    Ok(out)
}

/// A stored registration as the reader sees it, names compacted with `ctx`. `mode` and
/// `operations` show their defaults when not set (Table 5.2.9-1).
pub async fn view(
    ld: &Ld,
    stored: &Map<String, Value>,
    ctx: &LdContext,
    sys_attrs: bool,
) -> NgsiResult<Map<String, Value>> {
    let mut out = Map::new();
    for key in ["id", "type"] {
        if let Some(v) = stored.get(key) {
            out.insert(key.into(), v.clone());
        }
    }
    for (name, value) in stored {
        if out.contains_key(name) || (!sys_attrs && (name == "createdAt" || name == "modifiedAt")) {
            continue;
        }
        if name == "information" {
            out.insert(name.clone(), map_information(value, |v| compact_names(ld, v, ctx)).await?);
        } else if MEMBERS.contains(&name.as_str()) || name == "createdAt" || name == "modifiedAt" {
            out.insert(name.clone(), value.clone());
        } else {
            out.insert(ld.compact_iri(name, ctx).await?, value.clone());
        }
    }
    out.entry("mode").or_insert_with(|| json!("inclusive"));
    out.entry("operations").or_insert_with(|| json!(["federationOps"]));
    Ok(out)
}

/// Whether a stored registration has expired.
pub fn expired(stored: &Map<String, Value>, now: i64) -> bool {
    stored.get("expiresAt").and_then(Value::as_str).and_then(|t| parse_datetime(t).ok()).is_some_and(|t| t < now)
}

/// A context source filter (csf, clause 4.9) compiled against IRIs with `ctx`.
pub async fn compile_csf(ld: &Ld, text: &str, ctx: &LdContext) -> NgsiResult<crate::query::q::QExpr> {
    let parsed = crate::query::q::parse(text)?;
    let mut iris = std::collections::HashMap::new();
    for name in crate::query::q::names(&parsed)? {
        let iri = ld.expand_term(&name, ctx).await?;
        iris.insert(name, iri);
    }
    crate::query::q::compile(&parsed, &iris)
}

/// Query Context Source Registrations (clause 5.10.2.4) compiled against IRIs.
pub struct Discovery {
    pub filter: EntityFilter,
    /// Attribute names from attrs, q and the geo-query, expanded (clause 5.10.2.4).
    pub attrs: Vec<String>,
    pub time: Option<TimeQuery>,
    pub csf: Option<crate::query::q::QExpr>,
}

fn as_list(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(items)) => items.iter().filter_map(|v| v.as_str().map(str::to_string)).collect(),
        _ => Vec::new(),
    }
}

impl Discovery {
    /// The entity part of clause 5.12: does this EntityInfo match some selector of the query?
    fn entity_info_matches(&self, info: &Value) -> bool {
        let types = as_list(info.get("type"));
        let id = info.get("id").and_then(Value::as_str);
        // Clause 5.12 lists the EntityInfo's id and idPattern, and the request's identifiers and id
        // pattern, as separate alternatives; it does not apply "id takes precedence over idPattern".
        let pattern = info.get("idPattern").and_then(Value::as_str).and_then(|p| regex::Regex::new(p).ok());
        self.filter.selectors.iter().any(|s| {
            let typed = s.types().is_none_or(|t| t.matches(&types));
            let (ids, wanted) = (s.ids(), s.stated_id_pattern());
            let identified = (id.is_none() && pattern.is_none())
                || (ids.is_empty() && wanted.is_none())
                || id.is_some_and(|id| ids.iter().any(|i| i == id))
                || pattern.as_ref().is_some_and(|p| ids.iter().any(|i| p.is_match(i)))
                || wanted.is_some_and(|w| id.is_some_and(|id| w.is_match(id)))
                || (wanted.is_some() && pattern.is_some());
            typed && identified
        })
    }

    fn info_matches(&self, info: &Value) -> bool {
        let entities = info.get("entities").and_then(Value::as_array);
        let entity_ok = self.filter.selectors.is_empty()
            || entities.is_none_or(|list| list.iter().any(|e| self.entity_info_matches(e)));
        let offered: Vec<String> =
            ["propertyNames", "relationshipNames"].iter().flat_map(|k| as_list(info.get(*k))).collect();
        let attrs_ok = self.attrs.is_empty() || offered.is_empty() || self.attrs.iter().any(|a| offered.contains(a));
        entity_ok && attrs_ok
    }

    fn time_matches(&self, reg: &Map<String, Value>) -> bool {
        let Some(time) = self.time else {
            // Without a temporal query, only registrations of latest information match.
            return !reg.contains_key("observationInterval") && !reg.contains_key("managementInterval");
        };
        let key = if time.property.iri() == OBSERVED_AT { "observationInterval" } else { "managementInterval" };
        let Some(interval) = reg.get(key) else { return false };
        let start = interval.get("startAt").and_then(Value::as_str).and_then(|t| parse_datetime(t).ok());
        let end = interval.get("endAt").and_then(Value::as_str).and_then(|t| parse_datetime(t).ok());
        let Some(start) = start else { return false };
        // The period the query asks about overlaps the interval the source can answer for.
        let (from, to) = match time.rel {
            TimeRel::Before => (i64::MIN, time.at),
            TimeRel::After => (time.at, i64::MAX),
            TimeRel::Between => (time.at, time.end.unwrap_or(i64::MAX)),
        };
        from <= end.unwrap_or(i64::MAX) && start <= to
    }

    fn geo_matches(&self, reg: &Map<String, Value>) -> bool {
        let Some(geo) = &self.filter.geo else { return true };
        let key = match geo.property.as_str() {
            p if p == LOCATION => "location",
            p if p.ends_with("/observationSpace") || p.ends_with("#observationSpace") => "observationSpace",
            p if p.ends_with("/operationSpace") || p.ends_with("#operationSpace") => "operationSpace",
            _ => return false,
        };
        let Some(area) = reg.get(key) else { return false };
        let kind = area.get("type").and_then(Value::as_str).unwrap_or_default();
        let Some(coordinates) = area.get("coordinates") else { return false };
        crate::query::geo::geometry_from(kind, coordinates).is_ok_and(|g| geo.possibly_matches(&g))
    }

    /// The registration as an entity whose attributes are its Context Source Properties and whose
    /// scope is its scope, for csf (clause 4.9) and scopeQ (clause 4.19).
    fn as_entity(reg: &Map<String, Value>) -> Expanded {
        let mut e = Expanded::new();
        e.insert("@id".into(), reg.get("id").cloned().unwrap_or(Value::Null));
        for (name, value) in reg.iter().filter(|(k, _)| k.contains(':') && !MEMBERS.contains(&k.as_str())) {
            e.insert(name.clone(), json!([{"@type": [PROPERTY], HAS_VALUE: [{"@value": value}]}]));
        }
        let scopes = as_list(reg.get("scope"));
        if !scopes.is_empty() {
            let values: Vec<Value> = scopes.iter().map(|s| json!({"@value": s})).collect();
            e.insert("https://uri.etsi.org/ngsi-ld/scope".into(), Value::Array(values));
        }
        e
    }

    /// The registration when it matches. Clause 5.10.2.5 says implementations should return only
    /// the matching RegistrationInfo elements; Antares Core returns the registration whole, as the
    /// ETSI suite expects, which the "should" allows.
    pub fn select(&self, reg: &Map<String, Value>) -> Option<Map<String, Value>> {
        if !self.time_matches(reg) || !self.geo_matches(reg) {
            return None;
        }
        let as_entity = Self::as_entity(reg);
        if self.csf.as_ref().is_some_and(|q| !q.matches(&as_entity))
            || self.filter.scope_q.as_ref().is_some_and(|s| !s.matches(&as_entity))
        {
            return None;
        }
        let infos = reg.get("information").and_then(Value::as_array)?;
        infos.iter().any(|i| self.info_matches(i)).then(|| reg.clone())
    }

    /// The registration with only its matching RegistrationInfo elements, as clause 5.11.7 says
    /// Context Source Notifications should carry, or `None` when it does not match.
    pub fn filtered(&self, reg: &Map<String, Value>) -> Option<Map<String, Value>> {
        let mut out = self.select(reg)?;
        let infos = reg.get("information").and_then(Value::as_array)?;
        let kept: Vec<Value> = infos.iter().filter(|i| self.info_matches(i)).cloned().collect();
        out.insert("information".into(), Value::Array(kept));
        Some(out)
    }
}

/// A registration of `entity`'s id or type, for tests.
#[cfg(test)]
pub fn for_tests(types: &[&str], props: &[&str]) -> Map<String, Value> {
    json!({"id": "urn:ngsi-ld:ContextSourceRegistration:t", "type": KIND, "endpoint": "http://localhost:1",
        "information": [{"entities": types.iter().map(|t| json!({"type": t})).collect::<Vec<_>>(),
            "propertyNames": props}]})
    .as_object()
    .cloned()
    .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000_000_000;

    #[test]
    fn registrations_follow_table_5_2_9_1() {
        let good = for_tests(&["Ward"], &["beds"]);
        assert!(validate(&good, NOW).is_ok());
        let with = |key: &str, value: Value| {
            let mut r = good.clone();
            r.insert(key.into(), value);
            r
        };
        for (key, value) in [
            ("information", json!([])),
            ("information", Value::Null),
            ("endpoint", json!("not a uri")),
            ("type", json!("Subscription")),
            ("mode", json!("sometimes")),
            ("operations", json!(["teleport"])),
            ("expiresAt", json!("2001-01-01T00:00:00Z")),
            ("location", json!({"type": "Point"})),
            ("observationInterval", json!({"endAt": "2030-01-01T00:00:00Z"})),
            ("contextSourceInfo", json!([{"key": "k"}])),
            ("description", json!("")),
            ("scope", json!("/1bad")),
        ] {
            assert!(validate(&with(key, value.clone()), NOW).is_err(), "{key}: {value}");
        }
        let auxiliary = with("mode", json!("auxiliary"));
        assert!(validate(&auxiliary, NOW).is_err(), "auxiliary needs retrieval operations");
        let mut retrieval = auxiliary.clone();
        retrieval.insert("operations".into(), json!(["retrieveOps"]));
        assert!(validate(&retrieval, NOW).is_ok());
    }
}
