//! Notifications of deleted attributes and attribute instances (clauses 5.8.6, 5.2.14): what a
//! subscriber receives, after JSON-LD rendering, for default and datasetId instances, with and
//! without surviving siblings, for each showChanges and sysAttrs setting. Synthetic bedside
//! monitors only.

use super::csubscription_tests::{next, nothing, receiver};
use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::memory::MemoryStore;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const NULL: &str = "urn:ngsi-ld:null";
const TELEMETRY: &str = "urn:ngsi-ld:Dataset:telemetry";
const ROSTER: &str = "urn:ngsi-ld:Dataset:roster";
const HANDOVER: &str = "urn:ngsi-ld:Dataset:handover";
const MONITOR: &str = "urn:ngsi-ld:Monitor:bed-7";
const CLINIC: &str = "https%3A%2F%2Fexample.org%2Fclinic%23";

fn context() -> Value {
    json!({"Monitor": "https://example.org/clinic#Monitor", "heartRate": "https://example.org/clinic#heartRate",
        "assignedTo": "https://example.org/clinic#assignedTo", "note": "https://example.org/clinic#note",
        "spo2": "https://example.org/clinic#spo2"})
}

fn app() -> crate::http::App {
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    let state =
        AppState::new(ld, Arc::new(MemoryStore::in_memory()), "http://localhost".into(), Limits::default(), false);
    crate::http::app(state)
}

async fn call(app: &crate::http::App, method: &str, uri: &str, body: Option<Value>) -> StatusCode {
    let mut request = Request::builder().method(method).uri(uri);
    if body.is_some() {
        request = request.header("Content-Type", "application/ld+json");
    }
    let body = body.map(|b| b.to_string()).unwrap_or_default();
    app.clone().oneshot(request.body(Body::from(body)).unwrap()).await.unwrap().status()
}

/// A monitor with, per attribute type, a default and a datasetId instance, and single-instance
/// attributes: one default (spo2) and one with only a datasetId (rhythm).
fn monitor() -> Value {
    json!({"id": MONITOR, "type": "Monitor",
        "heartRate": [{"type": "Property", "value": 72}, {"type": "Property", "value": 75, "datasetId": TELEMETRY}],
        "assignedTo": [{"type": "Relationship", "object": "urn:ngsi-ld:Nurse:n4"},
                       {"type": "Relationship", "object": "urn:ngsi-ld:Nurse:n9", "datasetId": ROSTER}],
        "note": [{"type": "LanguageProperty", "languageMap": {"en": "stable", "fr": "stable"}},
                 {"type": "LanguageProperty", "languageMap": {"en": "watch"}, "datasetId": HANDOVER}],
        "spo2": {"type": "Property", "value": 97},
        "rhythm": {"type": "Property", "value": "sinus", "datasetId": TELEMETRY},
        "@context": context()})
}

fn context_with_rhythm() -> Value {
    let mut c = context();
    c["rhythm"] = json!("https://example.org/clinic#rhythm");
    c
}

struct Settings {
    show_changes: bool,
    sys_attrs: bool,
    format: &'static str,
    accept: &'static str,
}

const COMBINATIONS: [(bool, bool); 4] = [(false, false), (true, false), (false, true), (true, true)];

fn settings(show_changes: bool, sys_attrs: bool) -> Settings {
    Settings { show_changes, sys_attrs, format: "normalized", accept: "application/json" }
}

/// Subscribes with `extra` members, creates the monitor, applies the write and returns the
/// delivered notification, or None when none arrives.
async fn notified(settings: &Settings, extra: Value, write: (&str, String, Option<Value>)) -> Option<Value> {
    let app = app();
    let (port, mut rx) = receiver().await;
    let mut sub = json!({"type": "Subscription", "entities": [{"type": "Monitor"}],
        "notificationTrigger": ["attributeDeleted"],
        "notification": {"endpoint": {"uri": format!("http://127.0.0.1:{port}/n"), "accept": settings.accept},
            "format": settings.format, "showChanges": settings.show_changes, "sysAttrs": settings.sys_attrs},
        "@context": context_with_rhythm()});
    for (k, v) in extra.as_object().cloned().unwrap_or_default() {
        match (k.as_str(), v) {
            // Members of `notification` are added to the ones above.
            ("notification", Value::Object(members)) => members.into_iter().for_each(|(m, v)| sub[k.as_str()][m] = v),
            (_, v) => sub[k] = v,
        }
    }
    assert_eq!(call(&app, "POST", "/ngsi-ld/v1/subscriptions", Some(sub)).await, StatusCode::CREATED);
    let mut entity = monitor();
    entity["@context"] = context_with_rhythm();
    assert_eq!(call(&app, "POST", "/ngsi-ld/v1/entities", Some(entity)).await, StatusCode::CREATED);
    let (method, uri, body) = write;
    let status = call(&app, method, &uri, body).await;
    assert!(status.is_success(), "{method} {uri}: {status}");
    match tokio::time::timeout(Duration::from_millis(1500), rx.recv()).await {
        Ok(Some(n)) => {
            nothing(&mut rx).await;
            Some(n)
        }
        _ => None,
    }
}

fn delete(attr: &str, dataset: Option<&str>) -> (&'static str, String, Option<Value>) {
    let query = dataset.map(|d| format!("?datasetId={d}")).unwrap_or_default();
    ("DELETE", format!("/ngsi-ld/v1/entities/{MONITOR}/attrs/{CLINIC}{attr}{query}"), None)
}

/// What the deleted instance of an attribute type looks like (clause 5.8.6), and the member that
/// holds its previous value (clause 5.2.14.1).
fn null_shape(kind: &str) -> (&'static str, Value, &'static str) {
    match kind {
        "Relationship" => ("object", json!(NULL), "previousObject"),
        "LanguageProperty" => ("languageMap", json!({"@none": NULL}), "previousLanguageMap"),
        _ => ("value", json!(NULL), "previousValue"),
    }
}

/// Checks the delivered attribute: the deleted instance as clause 5.8.6 requires for these
/// settings, and the surviving instances unchanged and without a previous value.
fn check(attribute: &Value, kind: &str, dataset: Option<&str>, previous: Value, survivors: &[Value], s: &Settings) {
    let (member, null, previous_member) = null_shape(kind);
    if survivors.is_empty() && dataset.is_none() && !s.show_changes && !s.sys_attrs {
        assert_eq!(attribute, &json!(NULL), "a deleted attribute is only its name and NGSI-LD Null");
        return;
    }
    let instances: Vec<&Value> = match attribute {
        Value::Array(items) => items.iter().collect(),
        one => vec![one],
    };
    assert_eq!(instances.len(), survivors.len() + 1, "survivors and the deleted instance: {attribute}");
    let deleted = instances
        .iter()
        .find(|i| i.get(member) == Some(&null))
        .unwrap_or_else(|| panic!("no deleted instance in {attribute}"));
    assert_eq!(deleted["type"], json!(kind), "{attribute}");
    assert_eq!(deleted.get("datasetId").and_then(Value::as_str), dataset, "{attribute}");
    for sys in ["createdAt", "modifiedAt", "deletedAt"] {
        assert_eq!(deleted.get(sys).is_some(), s.sys_attrs, "{sys} in {attribute}");
    }
    assert_eq!(deleted.get(previous_member), s.show_changes.then_some(&previous), "{attribute}");
    for survivor in survivors {
        let found = instances
            .iter()
            .find(|i| i.get("datasetId") == survivor.get("datasetId") && i.get(member) != Some(&null))
            .unwrap_or_else(|| panic!("survivor {survivor} missing from {attribute}"));
        assert_eq!(found.get(member), survivor.get(member), "{attribute}");
        assert!(found.get(previous_member).is_none(), "an untouched instance has no previous value: {attribute}");
    }
}

struct Case {
    attr: &'static str,
    kind: &'static str,
    dataset: Option<&'static str>,
    previous: Value,
    survivors: Vec<Value>,
}

fn cases() -> Vec<Case> {
    let p = |v: Value, ds: Option<&str>| match ds {
        Some(ds) => json!({"type": "Property", "value": v, "datasetId": ds}),
        None => json!({"type": "Property", "value": v}),
    };
    vec![
        // Default instance deleted, a datasetId sibling survives (the reported case), and back.
        Case {
            attr: "heartRate",
            kind: "Property",
            dataset: None,
            previous: json!(72),
            survivors: vec![p(json!(75), Some(TELEMETRY))],
        },
        Case {
            attr: "heartRate",
            kind: "Property",
            dataset: Some(TELEMETRY),
            previous: json!(75),
            survivors: vec![p(json!(72), None)],
        },
        Case {
            attr: "assignedTo",
            kind: "Relationship",
            dataset: None,
            previous: json!("urn:ngsi-ld:Nurse:n4"),
            survivors: vec![json!({"object": "urn:ngsi-ld:Nurse:n9", "datasetId": ROSTER})],
        },
        Case {
            attr: "assignedTo",
            kind: "Relationship",
            dataset: Some(ROSTER),
            previous: json!("urn:ngsi-ld:Nurse:n9"),
            survivors: vec![json!({"object": "urn:ngsi-ld:Nurse:n4"})],
        },
        Case {
            attr: "note",
            kind: "LanguageProperty",
            dataset: None,
            previous: json!({"en": "stable", "fr": "stable"}),
            survivors: vec![json!({"languageMap": {"en": "watch"}, "datasetId": HANDOVER})],
        },
        Case {
            attr: "note",
            kind: "LanguageProperty",
            dataset: Some(HANDOVER),
            previous: json!({"en": "watch"}),
            survivors: vec![json!({"languageMap": {"en": "stable", "fr": "stable"}})],
        },
        // Single instances: the whole attribute goes.
        Case { attr: "spo2", kind: "Property", dataset: None, previous: json!(97), survivors: vec![] },
        Case {
            attr: "rhythm",
            kind: "Property",
            dataset: Some(TELEMETRY),
            previous: json!("sinus"),
            survivors: vec![],
        },
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn deleted_instances_are_notified_for_every_setting() {
    for case in cases() {
        for (show, sys) in COMBINATIONS {
            let s = settings(show, sys);
            let n = notified(&s, json!({}), delete(case.attr, case.dataset)).await;
            let n =
                n.unwrap_or_else(|| panic!("no notification: {} {:?} show={show} sys={sys}", case.attr, case.dataset));
            let entity = &n["data"][0];
            let what = format!("{} {:?} show={show} sys={sys}", case.attr, case.dataset);
            let attribute = entity.get(case.attr).unwrap_or_else(|| panic!("{what}: {entity}"));
            check(attribute, case.kind, case.dataset, case.previous.clone(), &case.survivors, &s);
            // Other attributes are untouched: no previous value anywhere else.
            for (key, other) in entity.as_object().unwrap().iter().filter(|(k, _)| *k != case.attr) {
                assert!(!other.to_string().contains("\"previous"), "{what}: {key} {other}");
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn update_and_merge_with_null_notify_like_a_delete() {
    let null_default = json!({"heartRate": {"type": "Property", "value": NULL}, "@context": context()});
    let null_named =
        json!({"heartRate": {"type": "Property", "value": NULL, "datasetId": TELEMETRY}, "@context": context()});
    let writes = [
        ("PATCH", format!("/ngsi-ld/v1/entities/{MONITOR}/attrs"), null_default.clone(), None, 72, 75, Some(TELEMETRY)),
        ("PATCH", format!("/ngsi-ld/v1/entities/{MONITOR}"), null_default, None, 72, 75, Some(TELEMETRY)),
        ("PATCH", format!("/ngsi-ld/v1/entities/{MONITOR}"), null_named, Some(TELEMETRY), 75, 72, None),
    ];
    for (method, uri, body, dataset, previous, kept, kept_dataset) in writes {
        for (show, sys) in COMBINATIONS {
            let s = settings(show, sys);
            let n = notified(&s, json!({}), (method, uri.clone(), Some(body.clone()))).await.expect("a notification");
            let survivor = match kept_dataset {
                Some(ds) => json!({"value": kept, "datasetId": ds}),
                None => json!({"value": kept}),
            };
            check(&n["data"][0]["heartRate"], "Property", dataset, json!(previous), &[survivor], &s);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_simplified_notification_keeps_the_deleted_instance_in_its_dataset_map() {
    for sys in [false, true] {
        let s = Settings { format: "keyValues", ..settings(false, sys) };
        let n = notified(&s, json!({}), delete("heartRate", None)).await.expect("a notification");
        assert_eq!(n["data"][0]["heartRate"], json!({"dataset": {"@none": NULL, TELEMETRY: 75}}), "sys={sys}");
        let n = notified(&s, json!({}), delete("spo2", None)).await.expect("a notification");
        assert_eq!(n["data"][0]["spo2"], json!(NULL), "sys={sys}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_json_ld_notification_carries_the_same_deletion() {
    for (show, sys) in COMBINATIONS {
        let s = Settings { accept: "application/ld+json", ..settings(show, sys) };
        let n = notified(&s, json!({}), delete("heartRate", None)).await.expect("a notification");
        assert!(n["data"][0].get("@context").is_some(), "{n}");
        let survivor = json!({"value": 75, "datasetId": TELEMETRY});
        check(&n["data"][0]["heartRate"], "Property", None, json!(72), &[survivor], &s);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn what_a_subscription_selects_is_what_it_is_notified_of() {
    for (show, sys) in COMBINATIONS {
        let s = settings(show, sys);
        // Another watched attribute, another entity type.
        let other_attribute = json!({"watchedAttributes": ["spo2"]});
        assert!(notified(&s, other_attribute, delete("heartRate", None)).await.is_none());
        let other_type = json!({"entities": [{"type": "Ventilator"}]});
        assert!(notified(&s, other_type, delete("heartRate", None)).await.is_none());
        // The deleted attribute watched explicitly.
        let watched = json!({"watchedAttributes": ["heartRate"]});
        let n = notified(&s, watched, delete("heartRate", None)).await.expect("watched attribute deleted");
        let survivor = json!({"value": 75, "datasetId": TELEMETRY});
        check(&n["data"][0]["heartRate"], "Property", None, json!(72), std::slice::from_ref(&survivor), &s);
        // notification.attributes decides which attributes the payload holds (clause 5.8.6).
        let projected = json!({"notification": {"attributes": ["spo2"]}});
        let n = notified(&s, projected, delete("heartRate", None)).await.expect("an attribute changed");
        assert!(n["data"][0].get("heartRate").is_none(), "{n}");
        // The subscription's datasetId selects the instances notified (Table 5.2.12-1, clause
        // 5.8.6): a deleted instance outside it is not shown, one inside it is.
        let telemetry_only = json!({"datasetId": [TELEMETRY]});
        let n = notified(&s, telemetry_only.clone(), delete("heartRate", None)).await.expect("an attribute changed");
        let rate = &n["data"][0]["heartRate"];
        assert_eq!(rate["value"], json!(75), "only the telemetry instance: {rate}");
        let n = notified(&s, telemetry_only, delete("heartRate", Some(TELEMETRY))).await.expect("a notification");
        check(&n["data"][0]["heartRate"], "Property", Some(TELEMETRY), json!(75), &[], &s);
        let default_only = json!({"datasetId": ["@none"]});
        let n = notified(&s, default_only, delete("heartRate", None)).await.expect("a notification");
        check(&n["data"][0]["heartRate"], "Property", None, json!(72), &[], &s);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_modified_instance_has_a_previous_value_and_its_siblings_none() {
    let fragment =
        json!({"heartRate": {"type": "Property", "value": 80, "datasetId": TELEMETRY}, "@context": context()});
    let app = app();
    let (port, mut rx) = receiver().await;
    let sub = json!({"type": "Subscription", "entities": [{"type": "Monitor"}],
        "notification": {"endpoint": {"uri": format!("http://127.0.0.1:{port}/n"), "accept": "application/json"},
            "showChanges": true},
        "@context": context_with_rhythm()});
    assert_eq!(call(&app, "POST", "/ngsi-ld/v1/subscriptions", Some(sub)).await, StatusCode::CREATED);
    let mut entity = monitor();
    entity["@context"] = context_with_rhythm();
    assert_eq!(call(&app, "POST", "/ngsi-ld/v1/entities", Some(entity)).await, StatusCode::CREATED);
    next(&mut rx).await;
    let uri = format!("/ngsi-ld/v1/entities/{MONITOR}/attrs");
    assert_eq!(call(&app, "PATCH", &uri, Some(fragment)).await, StatusCode::NO_CONTENT);
    let n = next(&mut rx).await;
    let rates = n["data"][0]["heartRate"].as_array().unwrap().clone();
    let named = rates.iter().find(|i| i["datasetId"] == TELEMETRY).unwrap();
    let default = rates.iter().find(|i| i.get("datasetId").is_none()).unwrap();
    assert_eq!((named["value"].clone(), named["previousValue"].clone()), (json!(80), json!(75)));
    assert!(default.get("previousValue").is_none(), "{default}");
}
