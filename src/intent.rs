//! Write intent of a core API operation: which attribute instances it wrote and which it deleted,
//! reported by the operation itself (see `ops::*_traced`), and the temporal record built from it.
//!
//! A ledger entry is (expanded attribute, datasetId or the default instance, Wrote | Deleted). It
//! is decided from the operation's payload and its own choices, never from timestamps and never by
//! comparing the entity before and after: a same-value rewrite stamped in the same microsecond as
//! the state it replaces, or after the clock stepped back, is still a write and is still recorded.
//! The identity of a recorded write is its ledger entry and the new `instanceId` the store gives
//! it; its order among records with equal times is the store's write sequence.
//!
//! The rule and its acceptance cases are in docs/STORAGE.md ("Write intent"); the holdout
//! fixtures are contract/ledger/fixtures.json.

use crate::model::entity::{self, Expanded};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// (expanded attribute IRI, datasetId; None is the default instance).
pub type Key = (String, Option<String>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    Wrote,
    Deleted,
}

/// Whether a write also records the instances of a touched attribute that it did not touch.
///
/// ETSI GS CIM 009 V1.9.1 does not decide it: clause 4.3.1 says only that a broker "should
/// consider updating the Temporal Evolution of an Entity whenever the 'current state' is modified
/// via the Core API". Touched-only is the adopted rule (2026-11-21). `CopySiblings` reproduces
/// the earlier behaviour, which copied the siblings, and stays as a test seam for histories written
/// before the change. Touched-only records what was written, so that
/// `totalCount` (clause 4.5.19.1, "the number of times the value has been updated") counts writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SiblingPolicy {
    TouchedOnly,
    CopySiblings,
}

/// The default policy (`AppState::sibling_policy`). One line to change; both policies are tested.
pub const SIBLING_POLICY: SiblingPolicy = SiblingPolicy::TouchedOnly;

/// The net acts of one operation per key, in first-touch order: writes in payload order,
/// deletions in the order the entity held the instances.
#[derive(Debug, Default, Clone)]
pub struct Ledger {
    order: Vec<Key>,
    acts: BTreeMap<Key, Act>,
    before: BTreeSet<Key>,
    present: BTreeSet<Key>,
}

pub fn key(attr: &str, instance: &Value) -> Key {
    (attr.to_string(), entity::dataset_id(instance).map(str::to_string))
}

/// The keys of an entity in the order it holds them.
pub fn keys_in_order(e: &Expanded) -> Vec<Key> {
    entity::attribute_names(e).flat_map(|a| entity::instances(e, a).iter().map(|i| key(a, i))).collect()
}

pub fn instance_of<'a>(e: &'a Expanded, k: &Key) -> Option<&'a Value> {
    entity::instances(e, &k.0).iter().find(|i| entity::dataset_id(i) == k.1.as_deref())
}

impl Ledger {
    /// A ledger for an operation on `before` (None for a new entity).
    pub fn new(before: Option<&Expanded>) -> Self {
        let keys: BTreeSet<Key> = before.map(keys_in_order).unwrap_or_default().into_iter().collect();
        Self { present: keys.clone(), before: keys, ..Self::default() }
    }

    fn note(&mut self, key: Key, act: Act) {
        if !self.acts.contains_key(&key) {
            self.order.push(key.clone());
        }
        self.acts.insert(key, act);
    }

    pub fn wrote(&mut self, key: Key) {
        self.present.insert(key.clone());
        self.note(key, Act::Wrote);
    }

    /// A deletion counts only when the instance exists at that point of the operation.
    pub fn delete(&mut self, key: Key) {
        if self.present.remove(&key) {
            self.note(key, Act::Deleted);
        }
    }

    /// Net effect: an instance created and deleted within one operation leaves nothing.
    pub fn entries(&self) -> Vec<(Key, Act)> {
        self.order
            .iter()
            .filter_map(|k| {
                let act = self.acts[k];
                (act == Act::Wrote || self.before.contains(k)).then(|| (k.clone(), act))
            })
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.entries().is_empty()
    }
}

/// The temporal record of a core API write: for each Wrote key the instance as stored, for each
/// Deleted key a deletion record (clauses 4.5.7, 4.5.8) made from the instance as it was, all at
/// the operation's one time `now`; with [`SiblingPolicy::CopySiblings`] also the untouched
/// instances of every attribute the ledger names.
pub fn record_of(
    before: Option<&Expanded>,
    after: &Expanded,
    ledger: &Ledger,
    now: &str,
    policy: SiblingPolicy,
) -> Expanded {
    let empty = Expanded::new();
    let old = before.unwrap_or(&empty);
    let entries = ledger.entries();
    let mut record = Expanded::new();
    let mut push = |attr: &str, instance: Value| match record.get_mut(attr) {
        Some(Value::Array(items)) => items.push(instance),
        _ => {
            record.insert(attr.to_string(), Value::Array(vec![instance]));
        }
    };
    for (k, act) in &entries {
        let instance = match act {
            Act::Wrote => instance_of(after, k).cloned(),
            Act::Deleted => instance_of(old, k).map(|i| crate::temporal::deletion_instance(i, now)),
        };
        // An operation reports only what it did; a missing instance would be a bug in its ledger.
        debug_assert!(instance.is_some(), "ledger entry {k:?} {act:?} has no instance");
        if let Some(i) = instance {
            push(&k.0, i);
        }
    }
    if policy == SiblingPolicy::CopySiblings {
        let named: BTreeSet<&String> = entries.iter().map(|((a, _), _)| a).collect();
        let touched: BTreeSet<&Key> = entries.iter().map(|(k, _)| k).collect();
        for attr in named {
            for i in entity::instances(after, attr) {
                if !touched.contains(&key(attr, i)) {
                    push(attr, i.clone());
                }
            }
        }
    }
    record
}
