//! The temporal evolution of an entity's Scope (ETSI GS CIM 009 V1.9.1 clauses 4.5.6, 4.18,
//! 4.19, 5.7.4.4 and Annex C.5.16).
//!
//! The Scope is non-reified on an entity and reified in its temporal evolution: each change is
//! recorded as an instance of a Property under the `scope` member, whose value holds the
//! scopes the entity had from then on (one string, or an array), with the Temporal Properties
//! `createdAt`, `modifiedAt` and `observedAt` (a copy of `modifiedAt` for a change through the
//! core API, clause 4.5.6). Removing the Scope, by a write that leaves the entity without one or
//! by deleting the entity, records an instance whose value is NGSI-LD Null with `deletedAt`
//! (clauses 4.5.7, 4.18).
//!
//! "A given Scope is considered valid from the time it has been set until the time it has been
//! explicitly removed" (clause 4.18): the instances, ordered by a Temporal Property, cut time into
//! [`Segment`]s during which the entity held one set of scopes. A temporal Scope query selects an
//! entity when the scopes of some segment that overlaps the query interval match it (clause
//! 5.7.4.4, set S4); following Annex C.5.16, the attribute instances returned are those observed
//! while a matching segment was in force.

use crate::error::{NgsiError, NgsiResult};
use crate::model::entity::{self, Expanded};
use crate::model::vocab::{DELETED_AT, HAS_VALUE, NGSI_NULL, OBSERVED_AT, PROPERTY, SCOPE};
use crate::query::scope::{ScopeQuery, validate_scope};
use crate::temporal::{TimeProperty, TimeQuery, TimeRel, instance_time};
use serde_json::{Map, Value, json};

/// The scopes of a stored (non-reified) entity, in their stored order.
fn held(entity: &Expanded) -> Vec<String> {
    crate::query::scope::scopes_of(entity)
}

/// A recorded Scope instance holding `scopes`, or the deletion of the Scope when it is empty.
fn instance(scopes: &[String], now: &str) -> Value {
    let mut out = Map::new();
    out.insert("@type".into(), json!([PROPERTY]));
    let values: Vec<Value> = match scopes.is_empty() {
        true => vec![json!({"@value": NGSI_NULL})],
        false => scopes.iter().map(|s| json!({"@value": s})).collect(),
    };
    out.insert(HAS_VALUE.into(), Value::Array(values));
    out.insert(OBSERVED_AT.into(), entity::datetime_value(now));
    if scopes.is_empty() {
        out.insert(DELETED_AT.into(), entity::datetime_value(now));
    }
    Value::Object(out)
}

/// The Scope instance a core API write records, if the write changed the Scope; scopes are
/// compared as sets.
pub fn change(before: Option<&Expanded>, after: Option<&Expanded>, now: &str) -> Option<Value> {
    let set = |e: Option<&Expanded>| {
        let mut s = e.map(held).unwrap_or_default();
        s.sort();
        s.dedup();
        s
    };
    let (old, new) = (set(before), set(after));
    if old == new {
        return None;
    }
    // Keep the order in which the entity holds its scopes.
    Some(instance(&after.map(held).unwrap_or_default(), now))
}

/// Rewrites the Scope of an EntityTemporal payload (Create or Update Temporal Evolution, Append
/// Attributes, clauses 5.6.11, 5.6.12) into recorded instances. A Scope given as plain strings is
/// one instance observed now; a reified one (clause 4.5.6) keeps its instances, whose values must
/// be scopes (clause 4.18), NGSI-LD Null only with `deletedAt`, and whose only sub-Properties
/// are Temporal Properties.
pub fn temporal_payload(payload: &mut Expanded, now: &str) -> NgsiResult<()> {
    let Some(given) = payload.get(SCOPE).and_then(Value::as_array).cloned() else {
        return Ok(());
    };
    let reified = given.iter().any(|item| item.get("@type").is_some() || item.get(HAS_VALUE).is_some());
    let instances = match reified {
        false => {
            let scopes: Vec<String> =
                given.iter().filter_map(|i| i.get("@value")?.as_str().map(str::to_string)).collect();
            for scope in &scopes {
                check(scope)?;
            }
            if scopes.is_empty() {
                return Err(NgsiError::bad_data("scope holds no scope (clause 4.18)"));
            }
            vec![instance(&scopes, now)]
        }
        true => given.iter().map(reified_instance).collect::<NgsiResult<_>>()?,
    };
    payload.insert(SCOPE.into(), Value::Array(instances));
    Ok(())
}

fn check(scope: &str) -> NgsiResult<()> {
    if scope == NGSI_NULL {
        return Err(NgsiError::bad_data("NGSI-LD Null is a Scope only in a deletion (clause 4.18)"));
    }
    validate_scope(scope)
}

const TEMPORAL_MEMBERS: [&str; 6] =
    ["@type", HAS_VALUE, OBSERVED_AT, crate::model::vocab::CREATED_AT, crate::model::vocab::MODIFIED_AT, DELETED_AT];

fn reified_instance(item: &Value) -> NgsiResult<Value> {
    let map = item.as_object().ok_or_else(|| NgsiError::bad_data("a scope instance must be an object"))?;
    if entity::instance_type(item) != Some(PROPERTY) {
        return Err(NgsiError::bad_data("a scope instance is a Property (clauses 4.5.6, 4.18)"));
    }
    if let Some(other) = map.keys().find(|k| !TEMPORAL_MEMBERS.contains(&k.as_str())) {
        return Err(NgsiError::bad_data(format!(
            "a scope instance can only have createdAt, modifiedAt, deletedAt and observedAt, not {other} (clause 4.5.6)"
        )));
    }
    let values: Vec<&str> = map
        .get(HAS_VALUE)
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(|v| v.get("@value").and_then(Value::as_str)).collect())
        .unwrap_or_default();
    if values.is_empty() {
        return Err(NgsiError::bad_data("a scope instance needs a value"));
    }
    let deletion = values == [NGSI_NULL];
    if deletion && !map.contains_key(DELETED_AT) {
        return Err(NgsiError::bad_data("a scope instance with NGSI-LD Null needs deletedAt (clause 4.18)"));
    }
    if !deletion {
        for scope in values {
            check(scope)?;
        }
    }
    Ok(item.clone())
}

/// A stretch of time during which the entity held `scopes` (none after a deletion).
#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    pub from: i64,
    /// Exclusive end; `None` while still in force.
    pub to: Option<i64>,
    pub scopes: Vec<String>,
}

/// The scopes a recorded instance holds; empty for a deletion.
fn scopes_of_instance(instance: &Value) -> Vec<String> {
    instance
        .get(HAS_VALUE)
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(|v| v.get("@value")?.as_str()).filter(|s| *s != NGSI_NULL))
        .into_iter()
        .flatten()
        .map(str::to_string)
        .collect()
}

/// The segments of the recorded Scope instances, by `property` (instances lacking it are not
/// placed in time). Instances at the same time: the later recorded one wins.
pub fn segments(instances: &[Value], property: TimeProperty) -> Vec<Segment> {
    let mut timed: Vec<(i64, usize, Vec<String>)> = instances
        .iter()
        .enumerate()
        .filter_map(|(n, i)| Some((instance_time(i, property)?, n, scopes_of_instance(i))))
        .collect();
    timed.sort_by_key(|(t, n, _)| (*t, *n));
    let mut out: Vec<Segment> = Vec::new();
    for (t, _, scopes) in timed {
        match out.last_mut() {
            Some(last) if last.from == t => last.scopes = scopes,
            Some(last) => {
                last.to = Some(t);
                out.push(Segment { from: t, to: None, scopes });
            }
            None => out.push(Segment { from: t, to: None, scopes }),
        }
    }
    out
}

/// The query interval as `[start, end)` (clause 4.11), unbounded without a temporal query.
fn interval(time: Option<&TimeQuery>) -> (i64, i64) {
    match time {
        None => (i64::MIN, i64::MAX),
        Some(q) => match q.rel {
            TimeRel::Before => (i64::MIN, q.at),
            TimeRel::After => (q.at, i64::MAX),
            TimeRel::Between => (q.at, q.end.unwrap_or(i64::MAX)),
        },
    }
}

/// The parts of the query interval during which the entity's scopes matched `query`, as
/// `[start, end)` pairs; empty when the entity does not match (clause 5.7.4.4, set S4).
pub fn matching(segments: &[Segment], query: &ScopeQuery, time: Option<&TimeQuery>) -> Vec<(i64, i64)> {
    let (lo, hi) = interval(time);
    segments
        .iter()
        .filter(|s| query.matches_scopes(&s.scopes))
        .map(|s| (s.from.max(lo), s.to.unwrap_or(i64::MAX).min(hi)))
        .filter(|(from, to)| from < to)
        .collect()
}

/// Keeps, of every attribute but the Scope, the instances observed (by `property`) within
/// `spans` (Annex C.5.16); an attribute left without instances is dropped.
pub fn within(entity: &mut Expanded, spans: &[(i64, i64)], property: TimeProperty) {
    let inside = |i: &Value| instance_time(i, property).is_some_and(|t| spans.iter().any(|(a, b)| *a <= t && t < *b));
    let attrs: Vec<String> = entity::attribute_names(entity).cloned().collect();
    for attr in attrs {
        let kept: Vec<Value> = entity::instances(entity, &attr).iter().filter(|i| inside(i)).cloned().collect();
        match kept.is_empty() {
            true => entity.remove(&attr),
            false => entity.insert(attr, Value::Array(kept)),
        };
    }
}

#[cfg(test)]
#[path = "scope_history_tests.rs"]
mod tests;
