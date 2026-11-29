//! How `q` terms combine over the instances of one multi-instance attribute: a characterization of
//! current behaviour, prompted by ScorpioBroker/ScorpioBroker#674 (a lead, not a requirement).
//! Clause 4.9 of ETSI GS CIM 009 V1.9.1 defines a Query Term as "a matching condition for
//! Entities", the AND operator as selecting "entities which meet at the same time the conditions
//! posed by all the Query Terms", and, with no datasetId addressed, the target object of a
//! multi-instance Relationship as "any object of such instances" (the same for a Property's
//! value). Antares Core evaluates each term on its own over all instances and combines the results
//! per entity; these tests pin that, so a change to it is a decision, not an accident.
//! Synthetic crates stored in bays; no fixture of the report is used.

use super::q::{compile, names, parse};
use crate::model::entity::Expanded;
use crate::model::vocab::{DATASET_ID, HAS_OBJECT, HAS_VALUE, PROPERTY, RELATIONSHIP};
use serde_json::{Value, json};
use std::collections::HashMap;

fn iri(name: &str) -> String {
    format!("https://ex.org/{name}")
}

/// One instance of the `storedIn` Relationship: its bay, dataset and `level` sub-Property.
fn stored_in(bay: &str, dataset: Option<&str>, level: &str) -> Value {
    let mut instance = json!({"@type": [RELATIONSHIP], HAS_OBJECT: [{"@id": format!("urn:ngsi-ld:Bay:{bay}")}],
        iri("level"): [{"@type": [PROPERTY], HAS_VALUE: [{"@value": level}]}]});
    if let Some(d) = dataset {
        instance[DATASET_ID] = json!([{"@id": format!("urn:ngsi-ld:Dataset:{d}")}]);
    }
    instance
}

fn property(value: Value, dataset: Option<&str>) -> Value {
    let mut instance = json!({"@type": [PROPERTY], HAS_VALUE: [value]});
    if let Some(d) = dataset {
        instance[DATASET_ID] = json!([{"@id": format!("urn:ngsi-ld:Dataset:{d}")}]);
    }
    instance
}

/// A crate held in bay A on the low level (default instance) and in bay B on the high level
/// (dataset `b`), picked by one worker, with two readings (5 and 50) and two compound labels.
fn split_crate() -> Expanded {
    json!({
        "@id": "urn:ngsi-ld:Crate:split",
        iri("storedIn"): [stored_in("A", None, "low"), stored_in("B", Some("b"), "high")],
        iri("pickedBy"): [{"@type": [RELATIONSHIP], HAS_OBJECT: [{"@id": "urn:ngsi-ld:Worker:1"}]}],
        iri("reading"): [property(json!({"@value": 5}), None), property(json!({"@value": 50}), Some("b"))],
        iri("label"): [
            property(json!({iri("code"): [{"@value": "x"}], iri("lang"): [{"@value": "fr"}]}), None),
            property(json!({iri("code"): [{"@value": "y"}], iri("lang"): [{"@value": "en"}]}), Some("b"))]
    })
    .as_object()
    .cloned()
    .unwrap()
}

/// The same crate with one instance of each attribute: bay A, low level, reading 5, label x/fr.
fn single_crate() -> Expanded {
    json!({
        "@id": "urn:ngsi-ld:Crate:single",
        iri("storedIn"): [stored_in("A", None, "low")],
        iri("pickedBy"): [{"@type": [RELATIONSHIP], HAS_OBJECT: [{"@id": "urn:ngsi-ld:Worker:1"}]}],
        iri("reading"): [property(json!({"@value": 5}), None)],
        iri("label"): [property(json!({iri("code"): [{"@value": "x"}], iri("lang"): [{"@value": "fr"}]}), None)]
    })
    .as_object()
    .cloned()
    .unwrap()
}

fn matches(q: &str, entity: &Expanded) -> bool {
    let query = parse(q).unwrap();
    let iris: HashMap<String, String> = names(&query).unwrap().into_iter().map(|n| (n.clone(), iri(&n))).collect();
    compile(&query, &iris).unwrap().matches(entity)
}

const A: &str = r#"storedIn=="urn:ngsi-ld:Bay:A""#;
const C: &str = r#"storedIn=="urn:ngsi-ld:Bay:C""#;
const LOW: &str = r#"storedIn.level=="low""#;
const HIGH: &str = r#"storedIn.level=="high""#;

#[test]
fn and_terms_on_one_relationship_are_evaluated_per_term_over_all_instances() {
    let (split, single) = (split_crate(), single_crate());
    let cases = [
        // The #674 shape: bay A holds the low level, bay B the high one. Each term is met by some
        // instance, so the entity matches; nothing ties the two terms to one instance.
        (format!("{A};{HIGH}"), true, false),
        (format!("{A};{LOW}"), true, true),
        (format!("{C};{LOW}"), false, false),
        // Distinct base attributes combine the same way.
        (format!(r#"{A};pickedBy=="urn:ngsi-ld:Worker:1""#), true, true),
        (format!(r#"{A};pickedBy=="urn:ngsi-ld:Worker:2""#), false, false),
        // OR, and AND before OR without parentheses: ({C} AND {LOW}) OR {HIGH}.
        (format!("{C}|{HIGH}"), true, false),
        (format!("{C};{LOW}|{HIGH}"), true, false),
        (format!("{C};({LOW}|{HIGH})"), false, false),
        (format!("({A};{HIGH})|{C}"), true, false),
        // Unequal is "no target object equals": bay A is one of the objects, so it fails.
        (r#"storedIn!="urn:ngsi-ld:Bay:A""#.to_string(), false, false),
        (r#"storedIn!="urn:ngsi-ld:Bay:C""#.to_string(), true, true),
        // Existence of the attribute and of the sub-Property.
        ("storedIn;storedIn.level".to_string(), true, true),
    ];
    for (q, on_split, on_single) in cases {
        assert_eq!(matches(&q, &split), on_split, "split crate: {q}");
        assert_eq!(matches(&q, &single), on_single, "single crate: {q}");
    }
}

#[test]
fn a_trailing_path_on_a_relationship_object_does_not_resolve() {
    // The report writes the object as storedIn[id]. A trailing path enters a Property's compound
    // value (clause 4.9, examples 9 and 10); a Relationship's object is a URI with no members,
    // so the term addresses nothing and the target element counts as non-existent.
    let split = split_crate();
    assert!(!matches(r#"storedIn[id]=="urn:ngsi-ld:Bay:A""#, &split));
    assert!(!matches(&format!(r#"storedIn[id]=="urn:ngsi-ld:Bay:A";{HIGH}"#), &split));
    assert!(!matches(&format!(r#"storedIn[id]=="urn:ngsi-ld:Bay:A";{LOW}"#), &split));
}

#[test]
fn property_instances_and_compound_members_are_not_correlated_either() {
    let (split, single) = (split_crate(), single_crate());
    let cases = [
        // Readings 5 and 50: each comparison is met by some instance.
        ("reading>40;reading<10", true, false),
        ("reading==40..60", true, false),
        ("reading>40", true, false),
        // Members of compound values: x/fr in one instance, y/en in the other.
        (r#"label[code]=="x";label[lang]=="fr""#, true, true),
        (r#"label[code]=="x";label[lang]=="en""#, true, false),
        (r#"label[code]=="z""#, false, false),
    ];
    for (q, on_split, on_single) in cases {
        assert_eq!(matches(q, &split), on_split, "split crate: {q}");
        assert_eq!(matches(q, &single), on_single, "single crate: {q}");
    }
}
