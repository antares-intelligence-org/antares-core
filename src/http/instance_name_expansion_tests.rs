//! Modify Attribute Instance (ETSI GS CIM 009 V1.9.1 clause 5.6.14) names the target attribute
//! twice: in the path ("Target Attribute ... identified by a name") and in the EntityTemporal
//! Fragment of the body, which comes with "An optional JSON-LD @context". Clause 5.5.7: update
//! operations "shall expand terms to URIs, in order to obtain and store Fully Qualified Names",
//! with the @context of the call. A short name and the IRI it expands to are therefore the same
//! attribute, whichever of the two forms the path and the fragment use; a fragment that names
//! another attribute, or names the target twice, is still BadRequestData, and the instance alone
//! is still accepted. Generated names and IRIs, in-process SQLite, nothing fetched.

use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::{SqliteStore, sqlite::SqliteOptions};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const AT: &str = "2026-02-14T06:15:00Z";

struct TempDb(std::path::PathBuf);

impl Drop for TempDb {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
        }
    }
}

fn app() -> (crate::http::App, TempDb) {
    let path = std::env::temp_dir().join(format!("antares-instance-names-{}.db", uuid::Uuid::new_v4()));
    let options = SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: Duration::from_secs(30) };
    let store = Arc::new(SqliteStore::open(&path, options).unwrap());
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    (crate::http::app(AppState::new(ld, store, "http://localhost".into(), Limits::default(), true)), TempDb(path))
}

async fn call(app: &crate::http::App, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let mut request = Request::builder().method(method).uri(uri);
    if body.is_some() {
        request = request.header("Content-Type", "application/ld+json");
    }
    let body = body.map(|b| b.to_string()).unwrap_or_default();
    let response = app.clone().oneshot(request.body(Body::from(body)).unwrap()).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// A generated short name, its IRI, and a second attribute's, per seed.
fn names(seed: u32) -> (String, String, String, String) {
    let stems = ["flow", "tilt", "charge", "lux", "drift", "pitch"];
    let a = stems[(seed as usize * 7) % stems.len()];
    let b = stems[(seed as usize * 7 + 3) % stems.len()];
    let vocab = format!("https://vocab.example.invalid/s{seed}#");
    (format!("{a}{seed}"), format!("{vocab}{a}{seed}"), format!("{b}{seed}"), format!("{vocab}{b}{seed}"))
}

fn reading(v: i64) -> Value {
    json!({"type": "Property", "value": v, "observedAt": AT})
}

/// The values of the target attribute's instances in the history, and the first instanceId.
async fn instances(app: &crate::http::App, id: &str, iri: &str) -> (Vec<i64>, String) {
    let (status, body) = call(app, "GET", &format!("/ngsi-ld/v1/temporal/entities/{id}"), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let items = match &body[iri] {
        Value::Array(a) => a.clone(),
        one => vec![one.clone()],
    };
    let values = items.iter().map(|i| i["value"].as_i64().unwrap()).collect();
    (values, items[0]["instanceId"].as_str().unwrap().to_string())
}

#[tokio::test(flavor = "multi_thread")]
async fn the_target_attribute_is_the_same_whether_named_by_its_term_or_its_iri() {
    for seed in [2_u32, 5, 11] {
        let (app, _db) = app();
        let (term, iri, other_term, other_iri) = names(seed);
        let context = json!({ term.clone(): iri.clone(), other_term.clone(): other_iri.clone() });
        let id = format!("urn:ngsi-ld:Sensor:s{seed}");
        let entity = json!({"id": id, "type": "Sensor", term.clone(): [reading(1)], other_term.clone(): [reading(500)],
            "@context": context.clone()});
        let (status, body) = call(&app, "POST", "/ngsi-ld/v1/temporal/entities", Some(entity)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let (_, instance) = instances(&app, &id, &iri).await;

        let mut value = 10 * seed as i64;
        for (path_name, body_name) in [(&term, &term), (&iri, &iri), (&term, &iri), (&iri, &term)] {
            value += 1;
            let uri = format!("/ngsi-ld/v1/temporal/entities/{id}/attrs/{}/{}", enc(path_name), enc(&instance));
            let fragment = json!({ body_name.clone(): [reading(value)], "@context": context.clone() });
            let (status, body) = call(&app, "PATCH", &uri, Some(fragment)).await;
            assert_eq!(status, StatusCode::NO_CONTENT, "seed={seed} path={path_name} body={body_name}: {body}");
            assert_eq!(
                instances(&app, &id, &iri).await.0,
                vec![value],
                "seed={seed} path={path_name} body={body_name}"
            );
        }
        let uri = format!("/ngsi-ld/v1/temporal/entities/{id}/attrs/{}/{}", enc(&term), enc(&instance));
        // The instance alone is still accepted.
        value += 1;
        let mut bare = reading(value);
        bare["@context"] = context.clone();
        assert_eq!(call(&app, "PATCH", &uri, Some(bare)).await.0, StatusCode::NO_CONTENT);
        assert_eq!(instances(&app, &id, &iri).await.0, vec![value]);
        // Refused, the instance unchanged: another attribute, by term or IRI; the target twice.
        let refused = [
            json!({ other_term.clone(): [reading(900)], "@context": context.clone() }),
            json!({ other_iri.clone(): [reading(901)], "@context": context.clone() }),
            json!({ term.clone(): [reading(902)], iri.clone(): [reading(903)], "@context": context.clone() }),
        ];
        for fragment in refused {
            let (status, problem) = call(&app, "PATCH", &uri, Some(fragment.clone())).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "seed={seed} {fragment}: {problem}");
            assert_eq!(problem["type"], "https://uri.etsi.org/ngsi-ld/errors/BadRequestData");
            assert_eq!(instances(&app, &id, &iri).await.0, vec![value], "seed={seed}: unchanged after {fragment}");
            assert_eq!(instances(&app, &id, &other_iri).await.0, vec![500], "seed={seed}: the other attribute too");
        }
    }
}
