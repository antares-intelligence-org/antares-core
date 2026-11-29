use super::*;
use serde_json::json;

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap()
}

/// A synthetic observation entity in the normalized representation, with every attribute kind,
/// sub-attributes, datasets and values that must not be read back as something else.
fn normalized() -> Value {
    json!({
        "id": "urn:ngsi-ld:Observation:o1", "type": ["Observation", "VitalSign"], "scope": "/ward/3",
        "code": {"type": "Property", "value": "8867-4"},
        "pulse": [
            {"type": "Property", "value": 72, "unitCode": "/min", "observedAt": "2026-11-19T08:00:00Z"},
            {"type": "Property", "value": 75, "datasetId": "urn:ngsi-ld:Dataset:monitor"}
        ],
        "reading": {"type": "Property", "value": {"systolic": 120, "diastolic": 80}},
        "flags": {"type": "Property", "value": ["fasting", "seated"]},
        "components": {"type": "Property", "value": [{"code": "a"}, {"code": "b"}]},
        "typed": {"type": "Property", "value": {"type": "free text", "note": "kept"}},
        "notGeo": {"type": "Property", "value": {"type": "Point", "coordinates": [4.35, 50.85]}},
        "location": {"type": "GeoProperty", "value": {"type": "Point", "coordinates": [4.35, 50.85]}},
        "area": {"type": "GeoProperty", "value": {"type": "Point", "coordinates": [4.4, 50.9]},
            "observedAt": "2026-11-19T08:00:00Z"},
        "subject": {"type": "Relationship", "object": "urn:ngsi-ld:Patient:p1", "objectType": "Patient",
            "verifiedBy": {"type": "Relationship", "object": "urn:ngsi-ld:Practitioner:d1"}},
        "performers": {"type": "ListRelationship",
            "objectList": [{"object": "urn:ngsi-ld:Practitioner:d1"}, {"object": "urn:ngsi-ld:Practitioner:d2"}]},
        "series": {"type": "ListProperty", "valueList": [72, 74, 75], "unitCode": "/min"},
        "status": {"type": "VocabProperty", "vocab": "final"},
        "note": {"type": "LanguageProperty", "languageMap": {"en": "at rest", "fr": "au repos"}},
        "device": {"type": "JsonProperty", "json": {"type": "monitor", "id": "m-1"}},
        "interpretation": {"type": "Property", "value": "normal",
            "assessedAt": {"type": "Property", "value": "2026-11-19T08:05:00Z"}}
    })
}

#[test]
fn renders_each_attribute_kind_concisely() {
    let concise = render(&object(normalized()));
    let expected = json!({
        "id": "urn:ngsi-ld:Observation:o1", "type": ["Observation", "VitalSign"], "scope": "/ward/3",
        "code": "8867-4",
        "pulse": [
            {"value": 72, "unitCode": "/min", "observedAt": "2026-11-19T08:00:00Z"},
            {"value": 75, "datasetId": "urn:ngsi-ld:Dataset:monitor"}
        ],
        "reading": {"systolic": 120, "diastolic": 80},
        "flags": ["fasting", "seated"],
        "components": {"value": [{"code": "a"}, {"code": "b"}]},
        "typed": {"value": {"type": "free text", "note": "kept"}},
        "notGeo": {"type": "Property", "value": {"type": "Point", "coordinates": [4.35, 50.85]}},
        "location": {"type": "Point", "coordinates": [4.35, 50.85]},
        "area": {"value": {"type": "Point", "coordinates": [4.4, 50.9]}, "observedAt": "2026-11-19T08:00:00Z"},
        "subject": {"object": "urn:ngsi-ld:Patient:p1", "objectType": "Patient",
            "verifiedBy": {"object": "urn:ngsi-ld:Practitioner:d1"}},
        "performers": {"objectList": ["urn:ngsi-ld:Practitioner:d1", "urn:ngsi-ld:Practitioner:d2"]},
        "series": {"valueList": [72, 74, 75], "unitCode": "/min"},
        "status": {"vocab": "final"},
        "note": {"languageMap": {"en": "at rest", "fr": "au repos"}},
        "device": {"json": {"type": "monitor", "id": "m-1"}},
        "interpretation": {"value": "normal", "assessedAt": "2026-11-19T08:05:00Z"}
    });
    assert_eq!(Value::Object(concise), expected);
}

#[test]
fn concise_input_reads_back_as_the_normalized_entity() {
    let original = object(normalized());
    let concise = render(&original);
    assert_eq!(Value::Object(entity(&concise)), Value::Object(original));
}

#[test]
fn normalized_input_is_left_as_it_is() {
    let original = object(normalized());
    assert_eq!(entity(&original), original);
}

#[test]
fn infers_types_from_the_value_member() {
    let input = object(json!({
        "id": "urn:x", "type": "T",
        "a": 1, "b": "text", "c": true, "d": {"street": "Rue Haute"},
        "e": {"value": 2, "observedAt": "2026-11-19T08:00:00Z"},
        "f": {"object": "urn:y"}, "g": {"objectList": ["urn:a", {"object": "urn:b"}]},
        "h": {"valueList": [1, 2]}, "i": {"languageMap": {"en": "hi"}}, "j": {"vocab": "v"},
        "k": {"json": {"type": "raw"}},
        "l": {"type": "Point", "coordinates": [1.0, 2.0]},
        "m": {"value": {"type": "Point", "coordinates": [1.0, 2.0]}}
    }));
    let normalized = Value::Object(entity(&input));
    assert_eq!(normalized["a"], json!({"type": "Property", "value": 1}));
    assert_eq!(normalized["d"], json!({"type": "Property", "value": {"street": "Rue Haute"}}));
    assert_eq!(normalized["e"]["type"], "Property");
    assert_eq!(normalized["f"], json!({"type": "Relationship", "object": "urn:y"}));
    assert_eq!(
        normalized["g"],
        json!({"type": "ListRelationship", "objectList": [{"object": "urn:a"}, {"object": "urn:b"}]})
    );
    assert_eq!(normalized["h"]["type"], "ListProperty");
    assert_eq!(normalized["i"]["type"], "LanguageProperty");
    assert_eq!(normalized["j"]["type"], "VocabProperty");
    assert_eq!(normalized["k"], json!({"type": "JsonProperty", "json": {"type": "raw"}}));
    // A GeoJSON geometry is a GeoProperty value, given directly (clause 4.7.3) or as value.
    assert_eq!(normalized["l"], json!({"type": "GeoProperty", "value": {"type": "Point", "coordinates": [1.0, 2.0]}}));
    assert_eq!(normalized["m"]["type"], "GeoProperty");
}

#[test]
fn concise_sub_attributes_and_instances_are_normalized() {
    let input = object(json!({
        "id": "urn:x", "type": "T",
        "pulse": {"value": 4, "observedAt": "2026-11-19T08:00:00Z", "measuredBy": {"object": "urn:ngsi-ld:Device:d1"},
            "quality": "good"},
        "name": [{"value": "A", "datasetId": "urn:ngsi-ld:Dataset:en"}, {"value": "B", "datasetId": "urn:ngsi-ld:Dataset:fr"}],
        "mixed": {"type": "Property", "value": 1, "kept": 5}
    }));
    let normalized = Value::Object(entity(&input));
    assert_eq!(normalized["pulse"]["measuredBy"], json!({"type": "Relationship", "object": "urn:ngsi-ld:Device:d1"}));
    assert_eq!(normalized["pulse"]["quality"], json!({"type": "Property", "value": "good"}));
    assert_eq!(normalized["name"][1], json!({"type": "Property", "value": "B", "datasetId": "urn:ngsi-ld:Dataset:fr"}));
    // A normalized attribute is normalized as a whole: its sub-attributes are not reinterpreted.
    assert_eq!(normalized["mixed"], json!({"type": "Property", "value": 1, "kept": 5}));
}

#[test]
fn ambiguous_or_invalid_input_is_left_for_validation() {
    let input = object(json!({"id": "urn:x", "type": "T", "two": {"value": 1, "object": "urn:y"}, "none": null,
        "empty": []}));
    let normalized = entity(&input);
    assert_eq!(normalized["two"], json!({"value": 1, "object": "urn:y"}));
    assert_eq!(normalized["none"], Value::Null);
    assert_eq!(normalized["empty"], json!([]));
}

#[test]
fn deletion_and_previous_values_keep_their_members() {
    let rendered = object(json!({"id": "urn:x", "type": "T",
        "pulse": {"type": "Property", "value": 80, "previousValue": 72},
        "subject": {"type": "Relationship", "object": "urn:ngsi-ld:null", "previousObject": "urn:ngsi-ld:Patient:p1"},
        "gone": {"type": "Property", "value": "urn:ngsi-ld:null"},
        "note": {"type": "LanguageProperty", "languageMap": {"@none": "urn:ngsi-ld:null"},
            "previousLanguageMap": {"en": "x"}},
        "performers": {"type": "ListRelationship", "objectList": {"object": "urn:a"},
            "previousObjectList": [{"object": "urn:b"}]}}));
    let concise = Value::Object(render(&rendered));
    assert_eq!(concise["pulse"], json!({"value": 80, "previousValue": 72}));
    assert_eq!(concise["subject"], json!({"object": "urn:ngsi-ld:null", "previousObject": "urn:ngsi-ld:Patient:p1"}));
    assert_eq!(concise["gone"], "urn:ngsi-ld:null");
    assert_eq!(
        concise["note"],
        json!({"languageMap": {"@none": "urn:ngsi-ld:null"}, "previousLanguageMap": {"en": "x"}})
    );
    assert_eq!(concise["performers"], json!({"objectList": ["urn:a"], "previousObjectList": ["urn:b"]}));
}

#[test]
fn an_attribute_fragment_keeps_its_own_members() {
    assert_eq!(fragment(&json!({"value": 5})), json!({"value": 5}));
    assert_eq!(
        fragment(&json!({"value": 5, "measuredBy": {"object": "urn:d"}})),
        json!({"value": 5, "measuredBy": {"type": "Relationship", "object": "urn:d"}})
    );
    let normalized = json!({"type": "Property", "value": 5, "sub": 1});
    assert_eq!(fragment(&normalized), normalized);
}
