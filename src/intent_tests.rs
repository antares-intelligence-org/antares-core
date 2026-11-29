//! The holdout fixtures of contract/ledger/fixtures.json (written before this implementation)
//! against the real `ops::*_traced` operations: each operation's ledger must equal the fixture,
//! be sound and complete against what the operation did to the entity, and not depend on the
//! clock (same microsecond, one second ahead, one second back).

use crate::intent::{Act, Key, Ledger, SiblingPolicy, instance_of, keys_in_order, record_of};
use crate::model::entity::{self, Expanded};
use crate::model::vocab::*;
use crate::ops;
use serde_json::{Value, json};
use std::collections::BTreeSet;

const FIXTURES: &str = include_str!("../contract/ledger/fixtures.json");
const VOCAB: &str = "https://vocab.example.invalid/mast#";
const T0: &str = "2026-06-01T12:00:00.000000Z";

fn iri(short: &str) -> String {
    format!("{VOCAB}{short}")
}

fn dataset(short: &str) -> String {
    format!("urn:ngsi-ld:Dataset:{short}")
}

/// The type and value member of a fixture instance, by its `kind` (a Property without one).
fn typed_value(spec: &Value) -> (&'static str, &'static str, Value) {
    let v = &spec["v"];
    match spec.get("kind").and_then(Value::as_str) {
        None => {
            (PROPERTY, HAS_VALUE, if v.is_null() { json!([{"@value": NGSI_NULL}]) } else { json!([{"@value": v}]) })
        }
        Some("lang") => {
            let map = match v {
                Value::Null => json!([{"@value": NGSI_NULL}]),
                m => Value::Array(
                    m.as_object().unwrap().iter().map(|(l, t)| json!({"@value": t, "@language": l})).collect(),
                ),
            };
            (LANGUAGEPROPERTY, HAS_LANGUAGE_MAP, map)
        }
        Some("vocab") => {
            let term = if v.is_null() { NGSI_NULL.to_string() } else { iri(v.as_str().unwrap()) };
            (VOCABPROPERTY, HAS_VOCAB, json!([{"@id": term}]))
        }
        Some("json") => {
            let body = if v.is_null() { json!(NGSI_NULL) } else { v.clone() };
            (JSONPROPERTY, HAS_JSON, json!([{"@value": body, "@type": "@json"}]))
        }
        Some(other) => panic!("unknown kind {other}"),
    }
}

fn instance(spec: &Value, stamp: Option<&str>) -> Value {
    let (kind, member, value) = typed_value(spec);
    let hour = spec.get("at").and_then(Value::as_u64).unwrap_or(6);
    let mut i = json!({"@type": [kind], member: value,
                       OBSERVED_AT: entity::datetime_value(&format!("2026-06-01T{hour:02}:00:00Z"))});
    if let Some(ds) = spec["ds"].as_str() {
        i[DATASET_ID] = json!([{"@id": dataset(ds)}]);
    }
    if let Some(t) = stamp {
        i[CREATED_AT] = entity::datetime_value(t);
        i[MODIFIED_AT] = entity::datetime_value(t);
    }
    i
}

fn entity_of(compact: &Value, stamp: Option<&str>) -> Expanded {
    let mut e = Expanded::new();
    e.insert("@id".into(), json!("urn:ngsi-ld:Mast:m1"));
    e.insert("@type".into(), json!([iri("Mast")]));
    for (attr, items) in compact.as_object().into_iter().flatten() {
        let items: Vec<Value> = items.as_array().unwrap().iter().map(|s| instance(s, stamp)).collect();
        e.insert(iri(attr), Value::Array(items));
    }
    if let Some(t) = stamp {
        e.insert(CREATED_AT.into(), entity::datetime_value(t));
        e.insert(MODIFIED_AT.into(), entity::datetime_value(t));
    }
    e
}

fn now_for(clock: &str) -> &'static str {
    match clock {
        "same" => T0,
        "fwd" => "2026-06-01T12:00:01.000000Z",
        "back" => "2026-06-01T11:59:59.000000Z",
        other => panic!("unknown clock {other}"),
    }
}

/// Runs one fixture's operation with the real traced op; None when it fails.
fn run(case: &Value, before: Option<&Expanded>, now: &str) -> Option<(Expanded, Ledger)> {
    let fragment = case.get("fragment").map(|f| entity_of(f, None)).unwrap_or_default();
    let attr = case.get("attr").and_then(Value::as_str).map(iri);
    let patch = || entity::instances(&fragment, attr.as_deref().unwrap()).to_vec();
    let b = || before.expect("operation needs an existing entity");
    Some(match case["op"].as_str().unwrap() {
        "create" => ops::create_traced(&fragment, now),
        "append" => {
            let (e, _, l) = ops::append_traced(b(), &fragment, case["noOverwrite"].as_bool().unwrap_or(false), now);
            (e, l)
        }
        "upsert" => {
            let (e, _, l) = ops::append_traced(b(), &fragment, false, now);
            (e, l)
        }
        "update" => {
            let (e, _, l) = ops::update_traced(b(), &fragment, now);
            (e, l)
        }
        "merge" => ops::merge_traced(b(), &fragment, now),
        "replace" | "upsert_replace" => ops::replace_entity_traced(b(), &fragment, now),
        "partial" => ops::partial_update_attribute_traced(b(), attr.as_deref().unwrap(), &patch(), now).ok()?,
        "replace_attribute" => ops::replace_attribute_traced(b(), attr.as_deref().unwrap(), &patch(), now).ok()?,
        "delete_attribute" => {
            let ds = case.get("ds").and_then(Value::as_str).map(dataset);
            let all = case["all"].as_bool().unwrap_or(false);
            ops::delete_attribute_traced(b(), attr.as_deref().unwrap(), ds.as_deref(), all, now).ok()?
        }
        "purge_drop" => {
            let drop: Vec<String> =
                case["attrs"].as_array().unwrap().iter().map(|s| iri(s.as_str().unwrap())).collect();
            // No attribute removed: no write at all, so an empty ledger.
            ops::retain_attributes_traced(b(), |n| !drop.iter().any(|d| d == n), now)
                .unwrap_or_else(|| (b().clone(), Ledger::new(Some(b()))))
        }
        other => panic!("unknown op {other}"),
    })
}

fn expected(case: &Value) -> Option<Vec<(Key, Act)>> {
    let list = case["ledger"].as_array()?;
    Some(
        list.iter()
            .map(|e| {
                let k = (iri(e[0].as_str().unwrap()), e[1].as_str().map(dataset));
                (k, if e[2] == "wrote" { Act::Wrote } else { Act::Deleted })
            })
            .collect(),
    )
}

/// Sound and complete against the operation's effect on the entity.
fn check_against_effect(id: &str, before: Option<&Expanded>, after: &Expanded, ledger: &[(Key, Act)]) {
    let empty = Expanded::new();
    let b = before.unwrap_or(&empty);
    for (k, act) in ledger {
        match act {
            Act::Wrote => assert!(instance_of(after, k).is_some(), "{id}: wrote {k:?}, absent after"),
            Act::Deleted => assert!(
                instance_of(b, k).is_some() && instance_of(after, k).is_none(),
                "{id}: deleted {k:?} was not removed"
            ),
        }
    }
    let named: BTreeSet<&Key> = ledger.iter().map(|(k, _)| k).collect();
    let all: BTreeSet<Key> = keys_in_order(b).into_iter().chain(keys_in_order(after)).collect();
    for k in all.iter().filter(|k| !named.contains(k)) {
        assert_eq!(instance_of(b, k), instance_of(after, k), "{id}: {k:?} changed without a ledger entry");
    }
}

#[test]
fn holdout_fixtures_hold_for_the_real_operations_at_every_clock() {
    let fixtures: Value = serde_json::from_str(FIXTURES).unwrap();
    let cases = fixtures["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 40);
    for case in cases {
        let id = case["id"].as_str().unwrap();
        let before = case.get("before").filter(|b| !b.is_null()).map(|b| entity_of(b, Some(T0)));
        for clock in ["same", "fwd", "back"] {
            let now = now_for(clock);
            let outcome = run(case, before.as_ref(), now);
            let Some(want) = expected(case) else {
                assert!(outcome.is_none(), "{id} at {clock}: expected the operation to fail");
                continue;
            };
            let (after, ledger) = outcome.unwrap_or_else(|| panic!("{id} at {clock}: operation failed"));
            let got = ledger.entries();
            assert_eq!(got, want, "{id} at {clock}");
            check_against_effect(id, before.as_ref(), &after, &got);
            // The record holds exactly the ledger's keys (touched only), each once.
            let record = record_of(before.as_ref(), &after, &ledger, now, SiblingPolicy::TouchedOnly);
            let recorded: Vec<Key> = keys_in_order(&record);
            let wanted: Vec<Key> = got.iter().map(|(k, _)| k.clone()).collect();
            assert_eq!(recorded.iter().collect::<BTreeSet<_>>(), wanted.iter().collect::<BTreeSet<_>>(), "{id}");
            assert_eq!(recorded.len(), wanted.len(), "{id}: one record per key");
            for (k, act) in &got {
                let r = instance_of(&record, k).unwrap();
                assert_eq!(ops::is_null_instance(r), *act == Act::Deleted, "{id}: {k:?}");
                if *act == Act::Deleted {
                    assert_eq!(r[DELETED_AT], entity::datetime_value(now), "{id}: deletion at the operation's time");
                }
            }
        }
    }
}

#[test]
fn copying_siblings_adds_exactly_the_untouched_instances_of_named_attributes() {
    // U2: a write to lidar; the default sibling is copied only under CopySiblings.
    let fixtures: Value = serde_json::from_str(FIXTURES).unwrap();
    let case = fixtures["cases"].as_array().unwrap().iter().find(|c| c["id"] == "U2").unwrap();
    let before = entity_of(&case["before"], Some(T0));
    let now = now_for("fwd");
    let (after, ledger) = run(case, Some(&before), now).unwrap();
    let touched = record_of(Some(&before), &after, &ledger, now, SiblingPolicy::TouchedOnly);
    let copied = record_of(Some(&before), &after, &ledger, now, SiblingPolicy::CopySiblings);
    assert_eq!(entity::instances(&touched, &iri("wind")).len(), 1);
    let all = entity::instances(&copied, &iri("wind"));
    assert_eq!(all.len(), 2);
    assert!(all.iter().any(|i| entity::dataset_id(i).is_none() && i == &before[&iri("wind")][0]), "a byte copy");
}

/// A deletion record keeps the type of the instance it replaces (LanguageProperty, VocabProperty,
/// JsonProperty, Property) and its datasetId, and carries NGSI-LD Null in the member that
/// `temporal::deletion_instance` uses for that type: the languageMap for a LanguageProperty, and
/// `value` otherwise (docs/COMPATIBILITY.md notes that clauses 4.5.20 and 4.5.24 give VocabProperty
/// and JsonProperty no `value`; that encoding is pinned here, not endorsed).
#[test]
fn deletion_records_keep_the_type_and_dataset_of_what_they_delete() {
    let fixtures: Value = serde_json::from_str(FIXTURES).unwrap();
    let mut seen = BTreeSet::new();
    for case in fixtures["cases"].as_array().unwrap() {
        let Some(want) = expected(case) else { continue };
        let Some(before) = case.get("before").filter(|b| !b.is_null()).map(|b| entity_of(b, Some(T0))) else {
            continue;
        };
        let now = now_for(case["clock"].as_str().unwrap());
        let (after, ledger) = run(case, Some(&before), now).unwrap();
        let record = record_of(Some(&before), &after, &ledger, now, SiblingPolicy::TouchedOnly);
        for (k, _) in want.iter().filter(|(_, act)| *act == Act::Deleted) {
            let old = instance_of(&before, k).unwrap();
            let r = instance_of(&record, k).unwrap();
            let kind = entity::instance_type(old).unwrap();
            assert_eq!(entity::instance_type(r), Some(kind), "{}: {k:?}", case["id"]);
            assert_eq!(r.get(DATASET_ID), old.get(DATASET_ID), "{}: {k:?}", case["id"]);
            let member = if kind == LANGUAGEPROPERTY { HAS_LANGUAGE_MAP } else { HAS_VALUE };
            assert_eq!(r[member], json!([{"@value": NGSI_NULL}]), "{}: {k:?}", case["id"]);
            seen.insert(kind.to_string());
        }
    }
    let kinds: BTreeSet<String> = [PROPERTY, LANGUAGEPROPERTY, VOCABPROPERTY, JSONPROPERTY].map(String::from).into();
    assert_eq!(seen, kinds, "every kind has a deletion case");
}
