//! Scope validity over time (clause 4.18) and its temporal Scope query (clauses 4.19, 5.7.4.4).

use super::*;
use crate::temporal::{TimeProperty, TimeQuery, TimeRel, parse_datetime};

fn at(text: &str) -> i64 {
    parse_datetime(text).unwrap()
}

fn entity_with(scopes: &[&str]) -> Expanded {
    let mut e = Expanded::new();
    e.insert("@id".into(), json!("urn:ngsi-ld:Bed:b1"));
    if !scopes.is_empty() {
        e.insert(SCOPE.into(), Value::Array(scopes.iter().map(|s| json!({"@value": s})).collect()));
    }
    e
}

fn observed(scopes: &[&str], time: &str) -> Value {
    let values: Vec<Value> = scopes.iter().map(|s| json!({"@value": s})).collect();
    json!({"@type": [PROPERTY], HAS_VALUE: values, OBSERVED_AT: entity::datetime_value(time)})
}

fn between(from: &str, to: &str) -> TimeQuery {
    TimeQuery { rel: TimeRel::Between, at: at(from), end: Some(at(to)), property: TimeProperty::ObservedAt }
}

#[test]
fn a_change_of_scopes_is_recorded_and_an_unchanged_set_is_not() {
    let now = "2026-03-01T10:00:00Z";
    let none = change(Some(&entity_with(&["/Ward/East"])), Some(&entity_with(&["/Ward/East"])), now);
    assert!(none.is_none());
    let reordered = change(Some(&entity_with(&["/A", "/B"])), Some(&entity_with(&["/B", "/A"])), now);
    assert!(reordered.is_none(), "scopes are a set");
    let added = change(None, Some(&entity_with(&["/Ward/East", "/Unit/A"])), now).unwrap();
    assert_eq!(added[HAS_VALUE], json!([{"@value": "/Ward/East"}, {"@value": "/Unit/A"}]));
    assert_eq!(added[OBSERVED_AT][0]["@value"], now);
    assert!(added.get(DELETED_AT).is_none());
    // Removing every Scope is a deletion: NGSI-LD Null with deletedAt (clause 4.18).
    let removed = change(Some(&entity_with(&["/Ward/East"])), Some(&entity_with(&[])), now).unwrap();
    assert_eq!(removed[HAS_VALUE], json!([{"@value": NGSI_NULL}]));
    assert_eq!(removed[DELETED_AT][0]["@value"], now);
    assert!(change(Some(&entity_with(&["/Ward/East"])), None, now).is_some(), "deleting the entity");
    assert!(change(None, Some(&entity_with(&[])), now).is_none(), "never had a Scope");
}

#[test]
fn segments_run_from_one_change_to_the_next() {
    let removal = json!({"@type": [PROPERTY], HAS_VALUE: [{"@value": NGSI_NULL}],
        OBSERVED_AT: entity::datetime_value("2026-03-01T12:00:00Z"),
        DELETED_AT: entity::datetime_value("2026-03-01T12:00:00Z")});
    // Recorded out of time order on purpose; segments follow the time property.
    let instances = [
        observed(&["/Ward/West"], "2026-03-01T10:00:00Z"),
        observed(&["/Ward/East"], "2026-03-01T08:00:00Z"),
        removal,
        observed(&["/Ward/East", "/Unit/A"], "2026-03-01T14:00:00Z"),
    ];
    let held = segments(&instances, TimeProperty::ObservedAt);
    let shape: Vec<(i64, Option<i64>, Vec<String>)> = held.iter().map(|s| (s.from, s.to, s.scopes.clone())).collect();
    assert_eq!(
        shape,
        [
            (at("2026-03-01T08:00:00Z"), Some(at("2026-03-01T10:00:00Z")), vec!["/Ward/East".to_string()]),
            (at("2026-03-01T10:00:00Z"), Some(at("2026-03-01T12:00:00Z")), vec!["/Ward/West".to_string()]),
            (at("2026-03-01T12:00:00Z"), Some(at("2026-03-01T14:00:00Z")), vec![]),
            (at("2026-03-01T14:00:00Z"), None, vec!["/Ward/East".to_string(), "/Unit/A".to_string()]),
        ]
    );
    // A Scope set before the interval and still valid in it matches (Annex C.5.16).
    let east = ScopeQuery::parse("/Ward/East").unwrap();
    let spans = matching(&held, &east, Some(&between("2026-03-01T09:00:00Z", "2026-03-01T15:00:00Z")));
    assert_eq!(
        spans,
        [
            (at("2026-03-01T09:00:00Z"), at("2026-03-01T10:00:00Z")),
            (at("2026-03-01T14:00:00Z"), at("2026-03-01T15:00:00Z"))
        ]
    );
    // While removed, nothing matches; /# needs some Scope.
    let gap = between("2026-03-01T12:00:00Z", "2026-03-01T13:00:00Z");
    assert!(matching(&held, &ScopeQuery::parse("/#").unwrap(), Some(&gap)).is_empty());
    assert!(matching(&held, &east, Some(&gap)).is_empty());
    // A conjunction needs both Scopes at the same time.
    let both = ScopeQuery::parse("(/Ward/East;/Unit/A)").unwrap();
    assert_eq!(matching(&held, &both, None), [(at("2026-03-01T14:00:00Z"), i64::MAX)]);
    let before = TimeQuery { rel: TimeRel::Before, at: at("2026-03-01T14:00:00Z"), end: None, ..gap };
    assert!(matching(&held, &both, Some(&before)).is_empty());
}

#[test]
fn instances_without_the_time_property_are_not_placed_in_time() {
    let mut untimed = observed(&["/Ward/East"], "2026-03-01T08:00:00Z");
    untimed.as_object_mut().unwrap().remove(OBSERVED_AT);
    assert!(segments(&[untimed.clone()], TimeProperty::ObservedAt).is_empty());
    let mut created = untimed;
    created[crate::model::vocab::CREATED_AT] = entity::datetime_value("2026-03-01T08:00:00Z");
    assert_eq!(segments(&[created], TimeProperty::CreatedAt).len(), 1);
}

#[test]
fn attribute_instances_are_kept_while_a_matching_scope_holds() {
    let reading = |v: u32, t: &str| json!({"@type": [PROPERTY], HAS_VALUE: [{"@value": v}], OBSERVED_AT: entity::datetime_value(t)});
    let mut e = Expanded::new();
    e.insert("@id".into(), json!("urn:ngsi-ld:Bed:b1"));
    e.insert(SCOPE.into(), json!([observed(&["/Ward/East"], "2026-03-01T08:00:00Z")]));
    e.insert(
        "https://vocab.example.invalid/occupancy".into(),
        json!([reading(1, "2026-03-01T08:30:00Z"), reading(2, "2026-03-01T10:30:00Z")]),
    );
    e.insert("https://vocab.example.invalid/load".into(), json!([reading(5, "2026-03-01T11:00:00Z")]));
    within(&mut e, &[(at("2026-03-01T08:00:00Z"), at("2026-03-01T10:00:00Z"))], TimeProperty::ObservedAt);
    assert_eq!(e["https://vocab.example.invalid/occupancy"].as_array().unwrap().len(), 1);
    assert!(e.get("https://vocab.example.invalid/load").is_none(), "no instance in a matching span");
    assert_eq!(e[SCOPE].as_array().unwrap().len(), 1, "the Scope is not cut");
}

#[test]
fn a_temporal_payload_scope_becomes_instances() {
    let now = "2026-03-01T10:00:00Z";
    // Plain Scopes: one instance observed now.
    let mut plain = entity_with(&["/Ward/East", "/Unit/A"]);
    temporal_payload(&mut plain, now).unwrap();
    assert_eq!(plain[SCOPE], json!([change(None, Some(&entity_with(&["/Ward/East", "/Unit/A"])), now).unwrap()]));
    // Reified instances are kept as given.
    let mut reified = Expanded::new();
    let given =
        json!([observed(&["/Ward/East"], "2026-03-01T08:00:00Z"), observed(&["/A", "/B"], "2026-03-01T09:00:00Z")]);
    reified.insert(SCOPE.into(), given.clone());
    temporal_payload(&mut reified, now).unwrap();
    assert_eq!(reified[SCOPE], given);
    // No Scope, nothing to do.
    let mut bare = entity_with(&[]);
    temporal_payload(&mut bare, now).unwrap();
    assert!(bare.get(SCOPE).is_none());
}

#[test]
fn a_temporal_payload_scope_is_validated() {
    let now = "2026-03-01T10:00:00Z";
    let refused = |scope: Value| {
        let mut e = Expanded::new();
        e.insert(SCOPE.into(), scope);
        temporal_payload(&mut e, now).unwrap_err().kind
    };
    let bad = crate::error::ErrorKind::BadRequestData;
    assert_eq!(refused(json!([{"@value": "/9Ward"}])), bad, "clause 4.18 grammar");
    assert_eq!(refused(json!([{"@value": NGSI_NULL}])), bad, "Null is not a Scope");
    assert_eq!(refused(json!([observed(&["Ward//East"], "2026-03-01T08:00:00Z")])), bad);
    let null_without_deleted_at = observed(&[NGSI_NULL], "2026-03-01T08:00:00Z");
    assert_eq!(refused(json!([null_without_deleted_at])), bad);
    let mut with_sub_property = observed(&["/Ward"], "2026-03-01T08:00:00Z");
    with_sub_property["https://vocab.example.invalid/note"] = json!([{"@type": [PROPERTY]}]);
    assert_eq!(refused(json!([with_sub_property])), bad, "only Temporal Properties (clause 4.5.6)");
    let relationship = json!({"@type": [crate::model::vocab::RELATIONSHIP], HAS_VALUE: [{"@value": "/Ward"}]});
    assert_eq!(refused(json!([relationship])), bad);
    let mut deletion = observed(&[NGSI_NULL], "2026-03-01T08:00:00Z");
    deletion[DELETED_AT] = entity::datetime_value("2026-03-01T08:00:00Z");
    let mut ok = Expanded::new();
    ok.insert(SCOPE.into(), json!([deletion]));
    assert!(temporal_payload(&mut ok, now).is_ok());
}
