//! What a write changed, in the terms subscriptions use (clauses 5.2.12 and 5.8.6): which
//! attributes were created, updated and deleted, and which notification triggers that fires.
//!
//! "An Attribute is considered to change when any of the members (including children) in its
//! corresponding JSON-LD node is updated with a value different than the existing one" (5.8.6), so
//! instances are compared without the members the broker maintains itself.

use crate::error::{NgsiError, NgsiResult};
use crate::model::entity::{self, Expanded, dataset_id};
use crate::model::vocab::*;
use serde_json::{Map, Value};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Created,
    Modified,
    Deleted,
}

/// One change to one entity, as seen by the notifier.
#[derive(Debug, Clone)]
pub struct ChangeEvent {
    pub tenant: String,
    pub kind: ChangeKind,
    /// The entity before the write (None for a creation).
    pub before: Option<Arc<Expanded>>,
    /// The entity after the write; for a deletion, the entity as it was.
    pub after: Arc<Expanded>,
    /// When the write happened (the deletion time for a deletion).
    pub at: String,
}

/// Attribute instances that a write removed, by attribute.
#[derive(Debug, Clone, PartialEq)]
pub struct Deleted {
    pub attribute: String,
    pub instances: Vec<Value>,
    /// The whole attribute is gone, not only some of its instances.
    pub whole: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Diff {
    pub created: Vec<String>,
    pub updated: Vec<String>,
    pub deleted: Vec<Deleted>,
}

impl Diff {
    pub fn deleted_names(&self) -> impl Iterator<Item = &String> {
        self.deleted.iter().map(|d| &d.attribute)
    }
}

fn without_system(instance: &Value) -> Value {
    match instance.as_object() {
        Some(members) => Value::Object(
            members
                .iter()
                .filter(|(k, _)| !is_system_member(k) && k.as_str() != INSTANCE_ID)
                .map(|(k, v)| (k.clone(), without_system(v)))
                .collect::<Map<String, Value>>(),
        ),
        None => match instance {
            Value::Array(items) => Value::Array(items.iter().map(without_system).collect()),
            other => other.clone(),
        },
    }
}

fn same_instances(a: &[Value], b: &[Value]) -> bool {
    a.len() == b.len()
        && a.iter().all(|x| {
            let x = without_system(x);
            b.iter().any(|y| without_system(y) == x)
        })
}

/// Whether a write changed the instance of `attribute` with `dataset` (None for the default
/// instance): it existed before and after, and a member other than the system ones differs
/// (clause 5.8.6: "updated with a value different than the existing one").
pub fn instance_changed(before: Option<&Expanded>, after: &Expanded, attribute: &str, dataset: Option<&str>) -> bool {
    let find = |entity: &Expanded| {
        entity::instances(entity, attribute).iter().find(|i| dataset_id(i) == dataset).map(without_system)
    };
    match (before.and_then(&find), find(after)) {
        (Some(old), Some(new)) => old != new,
        _ => false,
    }
}

pub fn diff(before: Option<&Expanded>, after: &Expanded) -> Diff {
    let mut out = Diff::default();
    for name in entity::attribute_names(after) {
        let now = entity::instances(after, name);
        match before.map(|b| entity::instances(b, name)).filter(|i| !i.is_empty()) {
            None => out.created.push(name.clone()),
            Some(old) if !same_instances(old, now) => out.updated.push(name.clone()),
            Some(_) => {}
        }
    }
    if let Some(before) = before {
        for name in entity::attribute_names(before) {
            let now = entity::instances(after, name);
            let gone: Vec<Value> = entity::instances(before, name)
                .iter()
                .filter(|old| !now.iter().any(|n| dataset_id(n) == dataset_id(old)))
                .cloned()
                .collect();
            if !gone.is_empty() {
                out.deleted.push(Deleted { attribute: name.clone(), instances: gone, whole: now.is_empty() });
            }
        }
    }
    out
}

pub const TRIGGERS: [&str; 6] =
    ["entityCreated", "entityUpdated", "entityDeleted", "attributeCreated", "attributeUpdated", "attributeDeleted"];

/// The notification triggers of a subscription (5.2.12): by default attributeCreated and
/// attributeUpdated; entityUpdated stands for the three attribute triggers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Triggers {
    pub entity_created: bool,
    pub entity_deleted: bool,
    pub attribute_created: bool,
    pub attribute_updated: bool,
    pub attribute_deleted: bool,
}

impl Triggers {
    pub fn of(subscription: &Map<String, Value>) -> Self {
        let listed: Vec<&str> = match subscription.get("notificationTrigger").and_then(Value::as_array) {
            Some(items) => items.iter().filter_map(Value::as_str).collect(),
            None => vec!["attributeCreated", "attributeUpdated"],
        };
        let has = |t: &str| listed.contains(&t);
        let entity_updated = has("entityUpdated");
        Self {
            entity_created: has("entityCreated"),
            entity_deleted: has("entityDeleted"),
            attribute_created: entity_updated || has("attributeCreated"),
            attribute_updated: entity_updated || has("attributeUpdated"),
            attribute_deleted: entity_updated || has("attributeDeleted"),
        }
    }

    /// Validates a `notificationTrigger` member: a non-empty array of the six values.
    pub fn validate(value: Option<&Value>) -> NgsiResult<()> {
        let Some(value) = value else { return Ok(()) };
        let items = value.as_array().filter(|a| !a.is_empty()).ok_or_else(|| {
            NgsiError::bad_data("notificationTrigger must be a non-empty array of notification triggers (5.2.12)")
        })?;
        for item in items {
            if !item.as_str().is_some_and(|t| TRIGGERS.contains(&t)) {
                return Err(NgsiError::bad_data(format!("{item} is not a notification trigger (5.2.12)")));
            }
        }
        Ok(())
    }

    /// The attributes of a modification that these triggers react to.
    pub fn relevant<'a>(&self, diff: &'a Diff) -> Vec<&'a String> {
        let mut out = Vec::new();
        if self.attribute_created {
            out.extend(diff.created.iter());
        }
        if self.attribute_updated {
            out.extend(diff.updated.iter());
        }
        if self.attribute_deleted {
            out.extend(diff.deleted_names());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const A: &str = "https://example.org/a";
    const B: &str = "https://example.org/b";

    fn prop(v: Value, ds: Option<&str>, modified: &str) -> Value {
        let mut i = json!({"@type": [PROPERTY], HAS_VALUE: [{"@value": v}], MODIFIED_AT: [{"@value": modified}]});
        if let Some(ds) = ds {
            i[DATASET_ID] = json!([{"@id": ds}]);
        }
        i
    }

    fn entity(attrs: Vec<(&str, Vec<Value>)>) -> Expanded {
        let mut e = Expanded::new();
        e.insert("@id".into(), json!("urn:ngsi-ld:T:1"));
        e.insert("@type".into(), json!(["https://example.org/T"]));
        for (k, v) in attrs {
            e.insert(k.into(), Value::Array(v));
        }
        e
    }

    #[test]
    fn a_rewrite_with_the_same_value_is_not_an_update() {
        let before = entity(vec![(A, vec![prop(json!(1), None, "t0")])]);
        let same = entity(vec![(A, vec![prop(json!(1), None, "t1")])]);
        assert_eq!(diff(Some(&before), &same), Diff::default());
        let changed = entity(vec![(A, vec![prop(json!(2), None, "t1")]), (B, vec![prop(json!(0), None, "t1")])]);
        let d = diff(Some(&before), &changed);
        assert_eq!(d.updated, vec![A.to_string()]);
        assert_eq!(d.created, vec![B.to_string()]);
    }

    #[test]
    fn deleted_instances_and_attributes_are_reported() {
        let before = entity(vec![
            (A, vec![prop(json!(1), None, "t0"), prop(json!(2), Some("urn:ds:b"), "t0")]),
            (B, vec![prop(json!(3), None, "t0")]),
        ]);
        let after = entity(vec![(A, vec![prop(json!(1), None, "t0")])]);
        let d = diff(Some(&before), &after);
        assert_eq!(d.deleted.len(), 2);
        assert!(d.deleted.iter().any(|x| x.attribute == A && !x.whole && x.instances.len() == 1));
        assert!(d.deleted.iter().any(|x| x.attribute == B && x.whole));
        assert!(d.updated.contains(&A.to_string()), "losing an instance changes the attribute");
    }

    #[test]
    fn triggers_default_and_expand() {
        let t = Triggers::of(&Map::new());
        assert!(t.attribute_created && t.attribute_updated && !t.attribute_deleted && !t.entity_created);
        let sub = json!({"notificationTrigger": ["entityUpdated", "entityDeleted"]});
        let t = Triggers::of(sub.as_object().unwrap());
        assert!(t.attribute_created && t.attribute_updated && t.attribute_deleted && t.entity_deleted);
        assert!(Triggers::validate(Some(&json!(["attributeDeleted"]))).is_ok());
        assert!(Triggers::validate(Some(&json!(["sometimes"]))).is_err());
        assert!(Triggers::validate(Some(&json!([]))).is_err());
    }
}
