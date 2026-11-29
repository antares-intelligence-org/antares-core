//! A deterministic synthetic Observation lifecycle at the HTTP interface, in process (memory of
//! the run only, in-process SQLite; nothing fetched, no listener: notifications go to a
//! `*.capture.invalid` endpoint and are captured by crate::delivery_capture). Synthetic
//! evidence of behaviour, not part of any ETSI score.
//!
//! A systolic blood pressure (unitCode "HN", millimetre of mercury) and a body temperature
//! ("CEL") taken at a visit days ago are entered now (late entry); a later reading follows; that
//! reading is corrected through the Core API (same observation time, new value); the same value
//! is written again; a transcription error in the late entry is then corrected in the history
//! through the Temporal API (Modify Attribute Instance, clause 5.6.14). What is checked, each
//! against its clause:
//!
//! - notifications: one per change of the watched attribute and none for a write that changes no
//!   value (clause 5.8.6, "updated with a value different than the existing one"), each with the
//!   value, unitCode and observedAt written, and only the attributes asked for (notification.attributes);
//! - current state: the corrected reading (clause 5.7.1);
//! - history by observation time and by entry time (clause 4.11, `timeproperty`): the late entry
//!   where it was observed, the erroneous and the corrected reading at the same observation time,
//!   every instance at entry time, unitCode on every instance (clauses 4.5.7, 5.7.3). The
//!   unchanged write is not notified but is recorded, since every Core API write is
//!   (`ANTARES_TEMPORAL_RECORD`, docs/CONFIGURATION.md): notification follows value changes,
//!   the history follows writes;
//! - the history correction: the instance keeps its instanceId, observedAt and unitCode and takes
//!   the new value, the other instances are untouched, the current state is not changed by it, and
//!   so the subscriber is not notified.

use crate::config::Limits;
use crate::delivery_capture;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::{SqliteStore, sqlite::SqliteOptions};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const VOCAB: &str = "https://vocab.example.invalid/vitals#";
const VISIT: &str = "2026-03-02T08:30:00Z";
const RECHECK: &str = "2026-03-05T07:00:00Z";
/// The default of `ANTARES_TEMPORAL_RECORD` (docs/CONFIGURATION.md): Core API writes are recorded
/// in the temporal evolution.
const RECORD_HISTORY: bool = true;

struct TempDb(std::path::PathBuf);

impl Drop for TempDb {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
        }
    }
}

fn app() -> (crate::http::App, TempDb) {
    let path = std::env::temp_dir().join(format!("antares-observation-{}.db", uuid::Uuid::new_v4()));
    let options = SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: Duration::from_secs(30) };
    let store = Arc::new(SqliteStore::open(&path, options).unwrap());
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    (
        crate::http::app(AppState::new(ld, store, "http://localhost".into(), Limits::default(), RECORD_HISTORY)),
        TempDb(path),
    )
}

fn context() -> Value {
    json!({"Observation": format!("{VOCAB}Observation"), "systolicPressure": format!("{VOCAB}systolicPressure"),
        "bodyTemperature": format!("{VOCAB}bodyTemperature")})
}

async fn call(app: &crate::http::App, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let mut request = Request::builder().method(method).uri(uri);
    if body.is_some() {
        request = request.header("Content-Type", "application/ld+json");
    }
    let body = body.map(|b| b.to_string()).unwrap_or_default();
    let response = app.clone().oneshot(request.body(Body::from(body)).unwrap()).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 22).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn reading(value: f64, unit: &str, at: &str) -> Value {
    json!({"type": "Property", "value": value, "unitCode": unit, "observedAt": at})
}

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Notifications delivered to `to` once `n` have arrived (and nothing more within a short wait).
async fn delivered(to: &str, n: usize) -> Vec<Value> {
    let mut got = Vec::new();
    for _ in 0..200 {
        got.extend(delivery_capture::take(to).into_iter().map(|d| d.body));
        if got.len() >= n {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    got.extend(delivery_capture::take(to).into_iter().map(|d| d.body));
    got
}

/// The systolic instances of the history, in a `timeproperty` window: (value, observedAt, instanceId).
async fn history(app: &crate::http::App, id: &str, property: &str, from: &str, to: &str) -> Vec<(f64, String, String)> {
    let attr = enc(&format!("{VOCAB}systolicPressure"));
    let uri = format!(
        "/ngsi-ld/v1/temporal/entities/{id}?attrs={attr}&timeproperty={property}&timerel=between&timeAt={}&endTimeAt={}",
        enc(from),
        enc(to)
    );
    let (status, body) = call(app, "GET", &uri, None).await;
    // An Entity with no instance in the window is removed from the result (clause 5.7.3.4), which
    // Antares Core answers as ResourceNotFound.
    if status == StatusCode::NOT_FOUND {
        assert_eq!(body["type"], "https://uri.etsi.org/ngsi-ld/errors/ResourceNotFound", "{uri}: {body}");
        return Vec::new();
    }
    assert_eq!(status, StatusCode::OK, "{uri}: {body}");
    let items = match &body[format!("{VOCAB}systolicPressure")] {
        Value::Array(a) => a.clone(),
        Value::Null => Vec::new(),
        one => vec![one.clone()],
    };
    let mut out: Vec<(f64, String, String)> = items
        .iter()
        .map(|i| {
            assert_eq!(i["unitCode"], "HN", "every instance keeps its unitCode: {i}");
            (
                i["value"].as_f64().unwrap(),
                i["observedAt"].as_str().unwrap().to_string(),
                i["instanceId"].as_str().unwrap_or_default().to_string(),
            )
        })
        .collect();
    out.sort_by(|a, b| a.1.cmp(&b.1).then(a.0.total_cmp(&b.0)));
    out
}

fn values(h: &[(f64, String, String)]) -> Vec<f64> {
    h.iter().map(|(v, _, _)| *v).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_observation_is_entered_late_corrected_and_its_history_and_notifications_say_so() {
    // Seeded values; times are fixed so that the observation windows are deterministic.
    for (seed, late, recheck, corrected, history_fix) in
        [(1_u8, 151.0, 139.0, 129.0, 158.0), (2, 144.0, 131.0, 127.0, 147.0)]
    {
        let (app, _db) = app();
        let id = format!("urn:ngsi-ld:Observation:synthetic-{seed}");
        let to = format!("http://vitals-{}.capture.invalid/n", uuid::Uuid::new_v4().simple());
        let sub = json!({"type": "Subscription", "entities": [{"type": "Observation"}],
            "watchedAttributes": ["systolicPressure"],
            "notification": {"attributes": ["systolicPressure"], "format": "normalized",
                "endpoint": {"uri": to, "accept": "application/json"}},
            "@context": context()});
        assert_eq!(call(&app, "POST", "/ngsi-ld/v1/subscriptions", Some(sub)).await.0, StatusCode::CREATED);
        let before_entry = crate::model::entity::now_timestamp();

        // Late entry: taken at the visit, entered now.
        let entity = json!({"id": id, "type": "Observation", "systolicPressure": reading(late, "HN", VISIT),
            "bodyTemperature": reading(37.2, "CEL", VISIT), "@context": context()});
        assert_eq!(call(&app, "POST", "/ngsi-ld/v1/entities", Some(entity)).await.0, StatusCode::CREATED);
        let attrs = format!("/ngsi-ld/v1/entities/{id}/attrs");
        let write = |v: f64| json!({"systolicPressure": reading(v, "HN", RECHECK), "@context": context()});
        // A later reading, then its correction (same observation time), then the same value again.
        assert_eq!(call(&app, "PATCH", &attrs, Some(write(recheck))).await.0, StatusCode::NO_CONTENT);
        assert_eq!(call(&app, "PATCH", &attrs, Some(write(corrected))).await.0, StatusCode::NO_CONTENT);
        assert_eq!(call(&app, "PATCH", &attrs, Some(write(corrected))).await.0, StatusCode::NO_CONTENT);

        let notes = delivered(&to, 3).await;
        let seen: Vec<(f64, String)> = notes
            .iter()
            .map(|n| {
                let e = &n["data"][0];
                assert_eq!(e["id"], json!(id));
                assert!(e.get("bodyTemperature").is_none(), "only notification.attributes: {e}");
                assert_eq!(e["systolicPressure"]["unitCode"], "HN", "{e}");
                (
                    e["systolicPressure"]["value"].as_f64().unwrap(),
                    e["systolicPressure"]["observedAt"].as_str().unwrap().into(),
                )
            })
            .collect();
        assert_eq!(
            seen,
            vec![(late, VISIT.to_string()), (recheck, RECHECK.to_string()), (corrected, RECHECK.to_string())],
            "seed={seed}: one notification per change, none for the unchanged write"
        );

        let (_, current) = call(&app, "GET", &format!("/ngsi-ld/v1/entities/{id}"), None).await;
        let sp = &current[format!("{VOCAB}systolicPressure")];
        assert_eq!(
            (sp["value"].as_f64(), sp["unitCode"].as_str(), sp["observedAt"].as_str()),
            (Some(corrected), Some("HN"), Some(RECHECK))
        );
        assert_eq!(current[format!("{VOCAB}bodyTemperature")]["unitCode"], "CEL");

        // History by observation time: the late entry where it was observed; the erroneous and
        // the corrected reading at the same observation time.
        let at_visit = history(&app, &id, "observedAt", "2026-03-01T00:00:00Z", "2026-03-03T00:00:00Z").await;
        assert_eq!(values(&at_visit), vec![late], "seed={seed}");
        let at_recheck = history(&app, &id, "observedAt", "2026-03-04T00:00:00Z", "2026-03-06T00:00:00Z").await;
        let mut both = values(&at_recheck);
        both.sort_by(f64::total_cmp);
        // The unchanged write is not notified, but it is a write, and every Core API write is
        // recorded (ANTARES_TEMPORAL_RECORD): the corrected value appears twice.
        let mut expected = vec![recheck, corrected, corrected];
        expected.sort_by(f64::total_cmp);
        assert_eq!(both, expected, "seed={seed}");
        // History by entry time: every instance was entered during this run, none at the visit.
        let after_entry = crate::model::entity::now_timestamp();
        let entered = history(&app, &id, "createdAt", &before_entry, &after_entry).await;
        assert_eq!(entered.len(), 4, "seed={seed}: {entered:?}");
        assert!(history(&app, &id, "createdAt", "2026-03-01T00:00:00Z", "2026-03-06T00:00:00Z").await.is_empty());

        // A transcription error in the late entry, corrected in the history (clause 5.6.14).
        let instance = at_visit[0].2.as_str();
        assert!(!instance.is_empty(), "the history names its instances");
        let uri = format!("/ngsi-ld/v1/temporal/entities/{id}/attrs/systolicPressure/{}", enc(instance));
        let fix = json!({"systolicPressure": [reading(history_fix, "HN", VISIT)], "@context": context()});
        let (status, body) = call(&app, "PATCH", &uri, Some(fix)).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
        let at_visit_now = history(&app, &id, "observedAt", "2026-03-01T00:00:00Z", "2026-03-03T00:00:00Z").await;
        assert_eq!(at_visit_now, vec![(history_fix, VISIT.to_string(), instance.to_string())], "seed={seed}");
        assert_eq!(history(&app, &id, "observedAt", "2026-03-04T00:00:00Z", "2026-03-06T00:00:00Z").await, at_recheck);
        let (_, current) = call(&app, "GET", &format!("/ngsi-ld/v1/entities/{id}"), None).await;
        assert_eq!(
            current[format!("{VOCAB}systolicPressure")]["value"].as_f64(),
            Some(corrected),
            "the current state is not history"
        );
        // The Entity itself did not change, so there is nothing to notify (clause 5.8.6).
        assert!(delivered(&to, 0).await.is_empty(), "seed={seed}: a history correction is not an Entity change");
    }
}
