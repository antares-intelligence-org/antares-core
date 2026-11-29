//! Reopen witness for the sqlite-fsync durability contract (docs/STORAGE_WITNESS.md).
//!
//! Offline and in process: the broker is built by the product's own `Config::from_lookup` and
//! `antares_core::build`, and requests go through the router with `oneshot`, so no socket is opened
//! and nothing is fetched. All inputs are generated here (synthetic weather stations); all outputs
//! go to one directory: `ANTARES_WITNESS_DIR` when set (it must not already hold `witness.db`, and
//! it is kept), otherwise a fresh directory under the system temp dir, removed when every check
//! passes and kept, with its path printed, when one fails.
//!
//! What it checks, in order:
//! 1. the configuration selects sqlite-fsync and SQLite reports WAL, `synchronous=FULL`, and
//!    `fullfsync`/`checkpoint_fullfsync` on (the pragma value; it only acts on macOS);
//! 2. batch create of 40 new entities answers 201 with their ids in request order, and PATCH of an
//!    existing attribute answers 204;
//! 3. after the app, its background tasks, and their runtime are dropped (SQLite then removes the
//!    -wal and -shm files), every acknowledged id and value reads back through raw SQLite on an
//!    immutable connection, a fresh `open_store` handle, and a newly built broker;
//! 4. requests rejected before any write (a partial attribute update naming a missing instance,
//!    an update carrying an attribute of unknown type) leave nothing, in state or in history, and
//!    a mixed batch create answers 207 and keeps only its valid element. Neither is a transaction
//!    rollback: see docs/WRITE_ATOMICITY.md.
//!
//! Every check is recorded with what was expected and what was observed in `report.json`; the
//! test fails at the end if any failed. A wrong expectation is corrected in the open, never by
//! turning a failure into a pass: the one this witness started with is kept in the report under
//! `supersededExpectations`.

use antares_core::config::{Backend, Config};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tower::ServiceExt;

const API: &str = "/ngsi-ld/v1";
const ERR: &str = "https://uri.etsi.org/ngsi-ld/errors/";
const DC: &str = "https://uri.etsi.org/ngsi-ld/default-context/";
const HAS_VALUE: &str = "https://uri.etsi.org/ngsi-ld/hasValue";
const DATASET_ID: &str = "https://uri.etsi.org/ngsi-ld/datasetId";
const LIDAR: &str = "urn:ngsi-ld:Dataset:lidar";
const SODAR: &str = "urn:ngsi-ld:Dataset:sodar";
const STATIONS: usize = 40;

/// Per station: temperature, and windSpeed by dataset label.
type Model = BTreeMap<String, (f64, BTreeMap<String, f64>)>;

#[derive(Default)]
struct Report {
    checks: Vec<Value>,
    facts: Map<String, Value>,
}

impl Report {
    fn check(&mut self, id: &str, requirement: &str, expected: Value, observed: Value) -> bool {
        let pass = expected == observed;
        println!("{} {id}: {requirement}", if pass { "PASS" } else { "FAIL" });
        if !pass {
            println!("     expected {expected}\n     observed {observed}");
        }
        let verdict = if pass { "pass" } else { "fail" };
        self.checks.push(json!({"id": id, "requirement": requirement, "expected": expected,
                                "observed": observed, "verdict": verdict}));
        pass
    }
    fn fact(&mut self, key: &str, value: Value) {
        self.facts.insert(key.into(), value);
    }
}

fn id_of(i: usize) -> String {
    format!("urn:ngsi-ld:WeatherStation:w{i:03}")
}
fn temperature(i: usize) -> f64 {
    10.0 + i as f64 * 0.25
}
fn wind(i: usize) -> BTreeMap<String, f64> {
    BTreeMap::from([("default".into(), (i % 7) as f64 + 0.5), ("lidar".into(), (i % 5) as f64 + 1.25)])
}
fn patched(i: usize) -> f64 {
    -1.0 - i as f64 / 8.0
}
fn station(i: usize) -> Value {
    let w = wind(i);
    json!({"id": id_of(i), "type": "WeatherStation",
           "temperature": {"type": "Property", "value": temperature(i)},
           "windSpeed": [{"type": "Property", "value": w["default"]},
                         {"type": "Property", "value": w["lidar"], "datasetId": LIDAR}]})
}

fn label(d: Option<&str>) -> String {
    d.map(|s| s.rsplit(':').next().unwrap_or(s).to_string()).unwrap_or_else(|| "default".into())
}

fn items(v: &Value) -> Vec<Value> {
    match v {
        Value::Array(a) => a.clone(),
        Value::Null => vec![],
        one => vec![one.clone()],
    }
}

/// A station as the API renders it (normalized, core context).
fn from_api(e: &Value) -> (f64, BTreeMap<String, f64>) {
    let w = items(&e["windSpeed"])
        .iter()
        .map(|i| (label(i["datasetId"].as_str()), i["value"].as_f64().unwrap_or(f64::NAN)))
        .collect();
    (e["temperature"]["value"].as_f64().unwrap_or(f64::NAN), w)
}

/// A station as stored (expanded JSON-LD).
fn from_expanded(e: &Map<String, Value>) -> (f64, BTreeMap<String, f64>) {
    let value = |i: &Value| i[HAS_VALUE][0]["@value"].as_f64().unwrap_or(f64::NAN);
    let t = e.get(&format!("{DC}temperature")).and_then(|v| v.get(0)).map(value).unwrap_or(f64::NAN);
    let w = e
        .get(&format!("{DC}windSpeed"))
        .map(|a| items(a).iter().map(|i| (label(i[DATASET_ID][0]["@id"].as_str()), value(i))).collect())
        .unwrap_or_default();
    (t, w)
}

fn as_json(m: &Model) -> Value {
    json!(m.iter().map(|(k, (t, w))| (k.clone(), json!({"temperature": t, "windSpeed": w}))).collect::<Map<_, _>>())
}

async fn call(app: &antares_core::http::App, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri).header("Accept", "application/json");
    if body.is_some() {
        b = b.header("Content-Type", "application/json");
    }
    let request = b.body(Body::from(body.map(|v| v.to_string()).unwrap_or_default())).unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 16 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn read_all(app: &antares_core::http::App, ids: impl Iterator<Item = &String>) -> Model {
    let mut seen = Model::new();
    for id in ids {
        let (status, e) = call(app, "GET", &format!("{API}/entities/{id}"), None).await;
        if status == StatusCode::OK {
            seen.insert(id.clone(), from_api(&e));
        }
    }
    seen
}

async fn history_len(app: &antares_core::http::App, id: &str) -> usize {
    let (_, t) = call(app, "GET", &format!("{API}/temporal/entities/{id}"), None).await;
    items(&t["temperature"]).len() + items(&t["windSpeed"]).len()
}

/// The -wal and -shm files exist only while a connection is open.
fn sidecars(db: &Path) -> Value {
    let exists = |s: &str| PathBuf::from(format!("{}{s}", db.display())).exists();
    json!({"wal": exists("-wal"), "shm": exists("-shm")})
}

fn raw(db: &Path) -> rusqlite::Connection {
    // Immutable is safe only because no connection is open (checked by `sidecars` first).
    let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_URI;
    rusqlite::Connection::open_with_flags(format!("file:{}?immutable=1", db.display()), flags).unwrap()
}

/// Runs `body` on a runtime of its own and drops the runtime, which aborts `build`'s background
/// tasks and so releases every store reference they hold.
fn phase<T>(body: impl std::future::Future<Output = T>) -> T {
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let out = rt.block_on(body);
    rt.shutdown_timeout(Duration::from_secs(10));
    out
}

fn witness_dir() -> (PathBuf, bool) {
    match std::env::var("ANTARES_WITNESS_DIR") {
        Ok(d) if !d.trim().is_empty() => (PathBuf::from(d), true),
        _ => (std::env::temp_dir().join(format!("antares-reopen-witness-{}", uuid::Uuid::new_v4())), false),
    }
}

#[test]
fn acknowledged_writes_survive_a_clean_close_and_rejected_writes_leave_nothing() {
    let (dir, keep) = witness_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("witness.db");
    assert!(!db.exists(), "{} already holds a witness.db; use a fresh directory", dir.display());
    let mut r = Report::default();

    // Only the store, its file, fsync, and (to rule out any fetch) remote contexts are set.
    let env: HashMap<&str, String> = HashMap::from([
        ("ANTARES_STORE", "sqlite".to_string()),
        ("ANTARES_DATA_FILE", db.display().to_string()),
        ("ANTARES_FSYNC", "true".to_string()),
        ("ANTARES_REMOTE_CONTEXTS", "false".to_string()),
    ]);
    let config = Config::from_lookup(|k| env.get(k).cloned()).unwrap();
    r.check(
        "C1",
        "ANTARES_FSYNC=true with a data file selects fsync durability",
        json!("fsync"),
        json!(config.durability.label()),
    );
    let backend = match &config.backend {
        Backend::Sqlite { cache_mib, readers } => json!({"store": "sqlite", "cacheMib": cache_mib, "readers": readers}),
        Backend::Memory => json!({"store": "memory"}),
    };
    r.check("C2", "ANTARES_STORE=sqlite selects the SQLite backend", json!("sqlite"), backend["store"].clone());
    r.fact("backend", backend);

    let mut model = Model::new();

    // Phase A: acknowledged writes.
    phase(async {
        let app = antares_core::build(&config).unwrap();
        let (_, health) = call(&app, "GET", "/health", None).await;
        let eff = &health["store"]["effective"];
        r.check(
            "C3",
            "SQLite reports the sqlite-fsync settings (docs/CONFIGURATION.md)",
            json!(["sqlite-fsync", "wal", "FULL", true, true]),
            json!([
                health["durability"],
                eff["journalMode"],
                eff["synchronous"],
                eff["fullfsync"],
                eff["checkpointFullfsync"]
            ]),
        );
        r.fact("health", health.clone());

        let ids: Vec<String> = (0..STATIONS).map(id_of).collect();
        let batch: Vec<Value> = (0..STATIONS).map(station).collect();
        let (status, body) = call(&app, "POST", &format!("{API}/entityOperations/create"), Some(json!(batch))).await;
        r.check(
            "B1",
            "batch create of 40 new entities answers 201 with their ids in request order",
            json!([201, ids]),
            json!([status.as_u16(), body]),
        );
        if status == StatusCode::CREATED {
            model.extend((0..STATIONS).map(|i| (id_of(i), (temperature(i), wind(i)))));
        }

        let mut statuses = BTreeMap::new();
        for i in (0..STATIONS).step_by(3) {
            let body = json!({"temperature": {"type": "Property", "value": patched(i)}});
            let (status, _) = call(&app, "PATCH", &format!("{API}/entities/{}/attrs", id_of(i)), Some(body)).await;
            statuses.insert(id_of(i), status.as_u16());
            if status == StatusCode::NO_CONTENT {
                model.get_mut(&id_of(i)).unwrap().0 = patched(i);
            }
        }
        let want: BTreeMap<String, u16> = statuses.keys().map(|k| (k.clone(), 204)).collect();
        r.check("P1", "PATCH of an existing attribute answers 204 (14 requests)", json!(want), json!(statuses));
        let (status, body) = call(
            &app,
            "PATCH",
            &format!("{API}/entities/urn:ngsi-ld:WeatherStation:absent/attrs"),
            Some(json!({"temperature": {"type": "Property", "value": 1.0}})),
        )
        .await;
        r.check(
            "P2",
            "PATCH of a missing entity answers 404 ResourceNotFound",
            json!([404, format!("{ERR}ResourceNotFound")]),
            json!([status.as_u16(), body["type"]]),
        );

        let seen = read_all(&app, model.keys()).await;
        r.check(
            "A1",
            "before closing, the running broker serves every acknowledged id and value",
            as_json(&model),
            as_json(&seen),
        );
    });
    r.check("Z1", "closed: SQLite removed -wal and -shm", json!({"wal": false, "shm": false}), sidecars(&db));

    // Three independent read-backs of the closed file.
    {
        let conn = raw(&db);
        let integrity: String = conn.query_row("PRAGMA integrity_check", [], |x| x.get(0)).unwrap();
        r.check("O1a", "raw SQLite: integrity_check of the closed file", json!("ok"), json!(integrity));
        let mut stmt = conn.prepare("SELECT id, body FROM entities ORDER BY seq").unwrap();
        let rows: Vec<(String, Vec<u8>)> =
            stmt.query_map([], |x| Ok((x.get(0)?, x.get(1)?))).unwrap().map(Result::unwrap).collect();
        let seen: Model = rows
            .into_iter()
            .map(|(id, body)| {
                let e: Map<String, Value> =
                    serde_json::from_slice(&lz4_flex::decompress_size_prepended(&body).unwrap()).unwrap();
                (id, from_expanded(&e))
            })
            .collect();
        r.check(
            "O1",
            "raw SQLite (immutable, no product code) holds exactly the acknowledged ids and values",
            as_json(&model),
            as_json(&seen),
        );
        let version: String = conn.query_row("SELECT sqlite_version()", [], |x| x.get(0)).unwrap();
        let schema: String = conn.query_row("SELECT value FROM meta WHERE key='schema'", [], |x| x.get(0)).unwrap();
        r.fact("raw", json!({"integrityCheck": integrity, "linkedSqlite": version, "metaSchema": schema}));
    }
    phase(async {
        let store = antares_core::open_store(&config).unwrap();
        let mut seen = Model::new();
        for id in model.keys() {
            if let Some(e) = store.get("", id).unwrap() {
                seen.insert(id.clone(), from_expanded(&e));
            }
        }
        r.check(
            "O2",
            "a fresh open_store handle returns every acknowledged id and value",
            as_json(&model),
            as_json(&seen),
        );
        r.fact("reopenedStoreDetails", store.details());
    });

    // Phase B on a newly built broker: requests rejected before any write, and a mixed batch.
    let mut history_before = BTreeMap::new();
    phase(async {
        let app = antares_core::build(&config).unwrap();
        let seen = read_all(&app, model.keys()).await;
        r.check(
            "O3",
            "a newly built broker on the reopened file serves every acknowledged id and value",
            as_json(&model),
            as_json(&seen),
        );
        for i in [1, 2] {
            history_before.insert(id_of(i), history_len(&app, &id_of(i)).await);
        }

        let body = json!([{"type": "Property", "value": 99.0, "datasetId": LIDAR},
                          {"type": "Property", "value": 98.0, "datasetId": SODAR}]);
        let (status, err) =
            call(&app, "PATCH", &format!("{API}/entities/{}/attrs/windSpeed", id_of(1)), Some(body)).await;
        r.check(
            "M1",
            "partial attribute update naming an existing (lidar) and a missing (sodar) instance is rejected whole",
            json!([404, format!("{ERR}ResourceNotFound")]),
            json!([status.as_u16(), err["type"]]),
        );
        r.fact("M1error", err);

        let body = json!({"temperature": {"type": "Property", "value": 55.5},
                          "pressure": {"type": "NotAnAttributeType", "value": 1}});
        let (status, err) = call(&app, "PATCH", &format!("{API}/entities/{}/attrs", id_of(2)), Some(body)).await;
        r.check(
            "M2",
            "update with one valid and one invalid attribute is rejected whole",
            json!([400, format!("{ERR}BadRequestData")]),
            json!([status.as_u16(), err["type"]]),
        );
        r.fact("M2error", err);

        // NGSI-LD batch operations are not atomic: the valid element is created (207).
        let body = json!([station(100), station(0), {"id": "not a uri", "type": "WeatherStation"}]);
        let (status, out) = call(&app, "POST", &format!("{API}/entityOperations/create"), Some(body)).await;
        let in_order: Vec<Value> =
            items(&out["errors"]).iter().map(|e| json!([e["entityId"], e["error"]["type"]])).collect();
        let mut as_set: Vec<String> = in_order.iter().map(Value::to_string).collect();
        as_set.sort();
        let mut want = vec![
            json!([id_of(0), format!("{ERR}AlreadyExists")]).to_string(),
            json!(["not a uri", format!("{ERR}BadRequestData")]).to_string(),
        ];
        want.sort();
        r.check(
            "M3",
            "mixed batch create answers 207: success is the new id; errors (as a set) name the other two",
            json!([207, [id_of(100)], want]),
            json!([status.as_u16(), out["success"], as_set]),
        );
        r.check(
            "M3b",
            "batch.rs lists elements rejected by validation before those rejected by the store",
            json!([["not a uri", format!("{ERR}BadRequestData")], [id_of(0), format!("{ERR}AlreadyExists")]]),
            json!(in_order),
        );
        if status == StatusCode::MULTI_STATUS && out["success"] == json!([id_of(100)]) {
            model.insert(id_of(100), (temperature(100), wind(100)));
        }
    });
    r.check("Z2", "closed again after phase B", json!({"wal": false, "shm": false}), sidecars(&db));

    phase(async {
        let app = antares_core::build(&config).unwrap();
        let seen = read_all(&app, model.keys()).await;
        r.check(
            "R1",
            "after reopening: nothing of M1 or M2, w000 not overwritten, the 207 success part present",
            as_json(&model),
            as_json(&seen),
        );
        let mut after = BTreeMap::new();
        for i in [1, 2] {
            after.insert(id_of(i), history_len(&app, &id_of(i)).await);
        }
        r.check(
            "R2",
            "the temporal evolution gained no record from the rejected requests",
            json!(history_before),
            json!(after),
        );
        let (_, all) = call(&app, "GET", &format!("{API}/entities?type=WeatherStation&limit=1000"), None).await;
        r.check("R3", "exactly the acknowledged entities exist", json!(model.len()), json!(items(&all).len()));
    });
    r.check("Z3", "closed at the end", json!({"wal": false, "shm": false}), sidecars(&db));
    let rows: i64 = raw(&db).query_row("SELECT count(*) FROM entities", [], |x| x.get(0)).unwrap();
    r.check("R4", "raw SQLite row count equals the acknowledged entities", json!(model.len()), json!(rows));

    let failed = r.checks.iter().filter(|c| c["verdict"] == "fail").count();
    let report = json!({
        "witness": "tests/sqlite_reopen_witness.rs",
        "checks": r.checks,
        "facts": r.facts,
        "model": as_json(&model),
        "supersededExpectations": [{
            "id": "M3 (first scratch run, 2026-11-21)",
            "expected": [207, [id_of(100)], [[id_of(0), format!("{ERR}AlreadyExists")], [null, format!("{ERR}BadRequestData")]]],
            "observed": [207, [id_of(100)], [["not a uri", format!("{ERR}BadRequestData")], [id_of(0), format!("{ERR}AlreadyExists")]]],
            "why": "The expectation was the witness author's, not a documented requirement: it assumed errors in request order and a null entityId for an element whose id is not a URI. batch.rs echoes the submitted id (element_id) and re-sorts only success and created. Now M3 compares errors as a set and M3b pins the order."
        }],
        "failed": failed,
    });
    std::fs::write(dir.join("report.json"), serde_json::to_string_pretty(&report).unwrap()).unwrap();
    if failed > 0 {
        panic!("{failed} check(s) failed; outputs kept in {}", dir.display());
    }
    if keep {
        println!("outputs kept in {}", dir.display());
    } else {
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
