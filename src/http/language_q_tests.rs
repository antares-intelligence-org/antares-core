//! Language-qualified `q` terms on a LanguageProperty (ETSI GS CIM 009 V1.9.1 clause 4.9, with
//! the LanguageProperty of clause 4.5.18.2). "If the target element is a LanguageProperty and a
//! target language is specified, the target value is defined as the Value associated to the
//! matching key-value pair held within the languageMap ... where the key matches the target
//! language"; with no target language, "a value from any of the key-value pairs". The equal and
//! unequal operators give `color[en]=="red"`, `color[*]=="red"` and their `!=` forms, matching a
//! single string or "a single element from the array of values" of a key. Language tags are
//! compared without regard to case (IETF RFC 5646 clause 2.1.1, which clause 4.5.18.2 cites).
//!
//! Exact sets of trail ids are checked through GET and POST queries and a subscription per
//! expression, whose notifications go to `*.capture.invalid` endpoints and are captured in
//! process (`crate::delivery_capture`); no socket is opened. Controls: unqualified terms, an
//! ordinary Property whose compound value has a member named like a language tag, numeric terms,
//! and AND/OR precedence with and without parentheses. A requested language that no instance has
//! makes the term match nothing, `!=` and existence included: V1.9.1 does not say whether the
//! target element then exists (docs/COMPATIBILITY.md); this pins the behaviour that was already
//! there for that case. Synthetic park trails; in-process SQLite.

use crate::config::Limits;
use crate::delivery_capture;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::{SqliteStore, sqlite::SqliteOptions};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const PARK: &str = "https://contexts.example.invalid/park.jsonld";
const SIGNAGE: &str = "urn:ngsi-ld:Dataset:signage";

struct Db(PathBuf);

impl Drop for Db {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
        }
    }
}

fn app() -> (crate::http::App, Db) {
    let db = Db(std::env::temp_dir().join(format!("antares-langq-{}.db", uuid::Uuid::new_v4())));
    let options = SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: Duration::from_secs(30) };
    let store = Arc::new(SqliteStore::open(&db.0, options).unwrap());
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    let context: Map<String, Value> = ["Trail", "name", "length", "plaque", "en", "fr"]
        .iter()
        .map(|t| (t.to_string(), json!(format!("https://vocab.example.invalid/park#{t}"))))
        .collect();
    ld.loader().insert(PARK, json!({"@context": context}));
    (crate::http::app(AppState::new(ld, store, "http://localhost".into(), Limits::default(), false)), db)
}

async fn call(app: &crate::http::App, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let link = format!(r#"<{PARK}>; rel="http://www.w3.org/ns/json-ld#context"; type="application/ld+json""#);
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("Content-Type", "application/json")
        .header("Link", link)
        .body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn name(map: Value, dataset: Option<&str>) -> Value {
    let mut i = json!({"type": "LanguageProperty", "languageMap": map});
    if let Some(d) = dataset {
        i["datasetId"] = json!(d);
    }
    i
}

/// Five trails. Ridge: English, French, German. Lake: two English names, German shared with
/// Ridge, Japanese. Shore: no English; French, German and Brazilian Portuguese. Mill: a default
/// instance in English and a signage instance in English and Spanish. Gate: no name, but a
/// plaque whose compound value has members `en` and `fr`.
fn trails() -> Vec<Value> {
    let trail = |id: &str, length: f64, extra: Value| {
        let mut t = json!({"id": format!("urn:ngsi-ld:Trail:{id}"), "type": "Trail",
            "length": {"type": "Property", "value": length}});
        t.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        t
    };
    vec![
        trail(
            "ridge",
            2.0,
            json!({"name": name(json!({"en": "Ridge Path", "fr": "Sentier de la crête", "de": "Gratweg"}), None)}),
        ),
        trail(
            "lake",
            6.5,
            json!({"name": name(json!({"en": ["Lake Loop", "Lakeside Loop"], "de": "Gratweg", "ja": "湖の周回"}), None)}),
        ),
        trail(
            "shore",
            8.0,
            json!({"name": name(json!({"fr": "Boucle du lac", "de": "Seerunde", "pt-BR": "Volta do lago"}), None)}),
        ),
        trail(
            "mill",
            3.0,
            json!({"name": [name(json!({"en": "Pine Walk"}), None),
            name(json!({"en": "Old Mill Way", "es": "Camino del Molino, norte"}), Some(SIGNAGE))]}),
        ),
        trail("gate", 9.0, json!({"plaque": {"type": "Property", "value": {"en": "Ridge Path", "fr": "Sentier"}}})),
    ]
}

/// Each expression with the trails it selects.
fn cases() -> Vec<(&'static str, Vec<&'static str>)> {
    vec![
        // A specified language selects that key's value, a string or an element of an array.
        (r#"name[en]=="Ridge Path""#, vec!["ridge"]),
        (r#"name[en]=="Lakeside Loop""#, vec!["lake"]),
        (r#"name[de]=="Gratweg""#, vec!["ridge", "lake"]),
        (r#"name[ja]=="湖の周回""#, vec!["lake"]),
        (r#"name[fr]=="Ridge Path""#, vec![]),
        (r#"name[en]=="Gratweg""#, vec![]),
        // Any instance, the named dataset included; a quoted value holding a comma.
        (r#"name[en]=="Old Mill Way""#, vec!["mill"]),
        (r#"name[es]=="Camino del Molino, norte""#, vec!["mill"]),
        (r#"name[en]=="Pine Walk","Old Mill Way""#, vec!["mill"]),
        // Tags compare without regard to case.
        (r#"name[pt-BR]=="Volta do lago""#, vec!["shore"]),
        (r#"name[pt-br]=="Volta do lago""#, vec!["shore"]),
        (r#"name[EN]=="Ridge Path""#, vec!["ridge"]),
        // No language: [*] and the unqualified name both mean any key.
        (r#"name[*]=="Gratweg""#, vec!["ridge", "lake"]),
        (r#"name[*]=="Seerunde""#, vec!["shore"]),
        (r#"name=="Seerunde""#, vec!["shore"]),
        (r#"name=="Lakeside Loop""#, vec!["lake"]),
        // Unequal: no value of that key (or of any key) is the given one.
        (r#"name[en]!="Ridge Path""#, vec!["lake", "mill"]),
        (r#"name[en]!="Lake Loop""#, vec!["ridge", "mill"]),
        (r#"name[*]!="Gratweg""#, vec!["shore", "mill"]),
        (r#"name!="Gratweg""#, vec!["shore", "mill"]),
        // Patterns apply to the selected strings.
        ("name[en]~=Loop$", vec!["lake"]),
        ("name[fr]~=^Sentier", vec!["ridge"]),
        ("name[en]!~=Loop$", vec!["ridge", "mill"]),
        // Open reading, pinned: an absent language makes the term match nothing.
        ("name[ko]", vec![]),
        (r#"name[ko]!="Ridge Path""#, vec![]),
        ("name[en]", vec!["ridge", "lake", "mill"]),
        // An ordinary Property's compound value keeps its member path.
        (r#"plaque[en]=="Ridge Path""#, vec!["gate"]),
        (r#"plaque[fr]=="Sentier""#, vec!["gate"]),
        (r#"plaque[de]=="Gratweg""#, vec![]),
        // Numbers, and AND before OR unless parenthesized.
        ("length>5", vec!["lake", "shore", "gate"]),
        (r#"name[en]=="Ridge Path"|length>7;name[*]=="Seerunde""#, vec!["ridge", "shore"]),
        (r#"(name[en]=="Ridge Path"|length>7);name[*]=="Seerunde""#, vec!["shore"]),
        (r#"name[de]=="Gratweg";length<5"#, vec!["ridge"]),
    ]
}

fn encode(q: &str) -> String {
    q.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn ids(items: &Value) -> BTreeSet<String> {
    items
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["id"].as_str().unwrap().rsplit(':').next().unwrap().to_string())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn language_qualified_terms_select_the_same_trails_everywhere() {
    let (app, _db) = app();
    let run = uuid::Uuid::new_v4().simple().to_string();
    let endpoint = |n: usize| format!("http://langq-{run}-{n}.capture.invalid/n");
    for (n, (q, _)) in cases().iter().enumerate() {
        let sub = json!({"type": "Subscription", "entities": [{"type": "Trail"}], "q": q,
            "notification": {"endpoint": {"uri": endpoint(n)}}});
        let (status, body) = call(&app, "POST", "/ngsi-ld/v1/subscriptions", Some(sub)).await;
        assert_eq!(status, StatusCode::CREATED, "{q}: {body}");
    }
    for trail in trails() {
        let (status, body) = call(&app, "POST", "/ngsi-ld/v1/entities", Some(trail)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    }

    let mut failures = Vec::new();
    for (n, (q, expected)) in cases().into_iter().enumerate() {
        let expected: BTreeSet<String> = expected.into_iter().map(String::from).collect();
        let (status, body) = call(&app, "GET", &format!("/ngsi-ld/v1/entities?type=Trail&q={}", encode(q)), None).await;
        assert_eq!(status, StatusCode::OK, "GET {q}: {body}");
        let got = ids(&body);
        let query = json!({"type": "Query", "entities": [{"type": "Trail"}], "q": q});
        let (status, body) = call(&app, "POST", "/ngsi-ld/v1/entityOperations/query", Some(query)).await;
        assert_eq!(status, StatusCode::OK, "POST {q}: {body}");
        assert_eq!(ids(&body), got, "GET and POST differ on {q}");
        if got != expected {
            failures.push(format!("{q}: expected {expected:?}, got {got:?}"));
        }
        let mut notified = BTreeSet::new();
        for _ in 0..80 {
            for d in delivery_capture::take(&endpoint(n)) {
                notified.extend(ids(&d.body["data"]));
            }
            if notified.len() >= got.len() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(notified, got, "subscription differs from GET on {q}");
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    for (n, (q, _)) in cases().into_iter().enumerate() {
        assert!(delivery_capture::take(&endpoint(n)).is_empty(), "late notification for {q}");
    }
    assert!(failures.is_empty(), "{} of {} expressions:\n{}", failures.len(), cases().len(), failures.join("\n"));
}
