//! Which subscriptions a Delete Entity notifies, and with what (ETSI GS CIM 009 V1.9.1 clause
//! 5.8.6 with the notificationTrigger of Table 5.2.12-1). The triggers name entity events
//! ("entityCreated", "entityDeleted") apart from attribute events ("attributeCreated",
//! "attributeUpdated", "attributeDeleted"), and "entityUpdated" stands for the three attribute
//! events. Antares Core reads a Delete Entity as the "entityDeleted" event: it notifies a
//! subscription that lists "entityDeleted" (and watches an attribute the Entity had), and not
//! one that lists only attribute events. Clause 5.8.6 fixes the content: "If the notification was
//! triggered by the deletion of an Entity and the notification.showChanges member is not set to
//! true, only the deletedAt system property shall be provided. In case notification.sysAttrs is
//! set to true, also createdAt and modifiedAt shall be provided." A deleted attribute alone is the
//! attribute name with "urn:ngsi-ld:null". The reading and the creation-side asymmetry are in
//! docs/COMPATIBILITY.md ("Entity deletion and the attribute triggers").
//!
//! Generated crates with generated attribute names; notifications go to `*.capture.invalid` and
//! are captured in process (crate::delivery_capture): no socket is opened.

use crate::config::Limits;
use crate::delivery_capture;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::memory::MemoryStore;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Map, Value, json};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const NULL: &str = "urn:ngsi-ld:null";
const VOCAB: &str = "https://vocab.example.invalid/depot#";
const NAMES: [&str; 6] = ["mass", "label", "sealedBy", "humidity", "dock", "grade"];

fn app() -> crate::http::App {
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    crate::http::app(AppState::new(
        ld,
        Arc::new(MemoryStore::in_memory()),
        "http://localhost".into(),
        Limits::default(),
        false,
    ))
}

fn context() -> Value {
    let mut c = Map::new();
    c.insert("Crate".into(), json!(format!("{VOCAB}Crate")));
    for n in NAMES {
        c.insert(n.into(), json!(format!("{VOCAB}{n}")));
    }
    Value::Object(c)
}

async fn send(app: &crate::http::App, method: &str, uri: &str, body: Option<Value>) -> StatusCode {
    let mut request = Request::builder().method(method).uri(uri);
    if body.is_some() {
        request = request.header("Content-Type", "application/ld+json");
    }
    let body = body.map(|b| b.to_string()).unwrap_or_default();
    app.clone().oneshot(request.body(Body::from(body)).unwrap()).await.unwrap().status()
}

fn endpoint() -> String {
    format!("http://depot-{}.capture.invalid/n", uuid::Uuid::new_v4().simple())
}

async fn first(endpoint: &str) -> Value {
    for _ in 0..200 {
        if let Some(d) = delivery_capture::take(endpoint).into_iter().next() {
            return d.body;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("no notification to {endpoint}");
}

/// A small deterministic generator: the attribute names a crate gets, and which one is watched.
fn pick(seed: u64) -> (Vec<&'static str>, &'static str, &'static str) {
    let mut x = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
    let mut next = || {
        x ^= x >> 33;
        x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
        x ^= x >> 33;
        x
    };
    let mut names: Vec<&str> = NAMES.to_vec();
    for i in (1..names.len()).rev() {
        names.swap(i, (next() % (i as u64 + 1)) as usize);
    }
    let kept = 2 + (next() % 3) as usize;
    let (present, absent) = names.split_at(kept);
    (present.to_vec(), present[(next() % kept as u64) as usize], absent[0])
}

fn crate_entity(id: &str, names: &[&str], seed: u64) -> Value {
    let mut e = json!({"id": id, "type": "Crate", "@context": context()});
    for (i, n) in names.iter().enumerate() {
        e[*n] = if *n == "sealedBy" || *n == "dock" {
            json!({"type": "Relationship", "object": format!("urn:ngsi-ld:Agent:{seed}-{i}")})
        } else {
            json!({"type": "Property", "value": seed as i64 * 10 + i as i64})
        };
    }
    e
}

/// Subscribes to crates with `triggers` (None: the default) watching `watched`; returns the endpoint.
async fn subscribe(app: &crate::http::App, triggers: Option<&[&str]>, watched: &str, sys_attrs: bool) -> String {
    let to = endpoint();
    let mut sub = json!({"type": "Subscription", "entities": [{"type": "Crate"}], "watchedAttributes": [watched],
        "notification": {"endpoint": {"uri": to, "accept": "application/json"}, "format": "normalized",
            "sysAttrs": sys_attrs},
        "@context": context()});
    if let Some(t) = triggers {
        sub["notificationTrigger"] = json!(t);
    }
    assert_eq!(send(app, "POST", "/ngsi-ld/v1/subscriptions", Some(sub)).await, StatusCode::CREATED);
    to
}

fn keys(entity: &Value) -> Vec<String> {
    let mut k: Vec<String> = entity.as_object().unwrap().keys().cloned().collect();
    k.sort();
    k
}

fn strings(names: &[&str]) -> Vec<String> {
    names.iter().map(|s| s.to_string()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_an_entity_notifies_entity_deleted_subscriptions_with_deleted_at_only() {
    for seed in [5_u64, 23, 71] {
        let app = app();
        let (present, watched, absent) = pick(seed);
        let attribute_deleted = subscribe(&app, Some(&["attributeDeleted"]), watched, false).await;
        let entity_updated = subscribe(&app, Some(&["entityUpdated"]), watched, false).await;
        let default = subscribe(&app, None, watched, false).await;
        let other_attribute = subscribe(&app, Some(&["entityDeleted"]), absent, false).await;
        let entity_deleted = subscribe(&app, Some(&["entityDeleted"]), watched, false).await;
        let with_sys_attrs = subscribe(&app, Some(&["entityDeleted"]), watched, true).await;

        let gone = format!("urn:ngsi-ld:Crate:gone-{seed}");
        let kept = format!("urn:ngsi-ld:Crate:kept-{seed}");
        for id in [&gone, &kept] {
            let e = crate_entity(id, &present, seed);
            assert_eq!(send(&app, "POST", "/ngsi-ld/v1/entities", Some(e)).await, StatusCode::CREATED);
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        for to in [&attribute_deleted, &entity_updated, &default, &other_attribute, &entity_deleted, &with_sys_attrs] {
            delivery_capture::take(to);
        }

        assert_eq!(send(&app, "DELETE", &format!("/ngsi-ld/v1/entities/{gone}"), None).await, StatusCode::NO_CONTENT);
        let n = first(&entity_deleted).await;
        assert_eq!(n["data"].as_array().unwrap().len(), 1, "seed={seed}: {n}");
        let d = &n["data"][0];
        assert_eq!((d["id"].as_str(), keys(d)), (Some(gone.as_str()), strings(&["deletedAt", "id", "type"])), "{d}");
        let s = first(&with_sys_attrs).await;
        let d = &s["data"][0];
        assert_eq!(keys(d), strings(&["createdAt", "deletedAt", "id", "modifiedAt", "type"]), "seed={seed}: {d}");
        // The others hear nothing of the entity deletion (their deliveries would be in by now).
        tokio::time::sleep(Duration::from_millis(400)).await;
        for (what, to) in [
            ("attributeDeleted", &attribute_deleted),
            ("entityUpdated", &entity_updated),
            ("default triggers", &default),
            ("entityDeleted watching an attribute the entity lacks", &other_attribute),
        ] {
            assert!(delivery_capture::take(to).is_empty(), "seed={seed}: {what} was notified of an entity deletion");
        }

        // Control: the attributeDeleted subscription is live and hears an attribute deletion, with
        // the name and "urn:ngsi-ld:null" alone (no datasetId, sysAttrs or showChanges).
        let target = format!("/ngsi-ld/v1/entities/{kept}/attrs/{}", urlencode(&format!("{VOCAB}{watched}")));
        assert_eq!(send(&app, "DELETE", &target, None).await, StatusCode::NO_CONTENT);
        let n = first(&attribute_deleted).await;
        assert_eq!(n["data"][0]["id"].as_str(), Some(kept.as_str()));
        assert_eq!(n["data"][0][watched], json!(NULL), "seed={seed}: {n}");
        let n = first(&entity_updated).await;
        assert_eq!(n["data"][0][watched], json!(NULL), "seed={seed}: entityUpdated includes attributeDeleted");
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(delivery_capture::take(&entity_deleted).is_empty(), "entityDeleted heard an attribute deletion");
        assert!(delivery_capture::take(&default).is_empty(), "the default triggers heard an attribute deletion");
    }
}

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}
