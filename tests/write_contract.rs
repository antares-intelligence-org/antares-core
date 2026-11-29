//! Normal-operation write contract (docs/WRITE_SESSION_DESIGN.md).
//!
//! What every step of the write-session plan must keep, observed through the API only, for the
//! memory store with a log and for the SQLite store in flush and fsync mode:
//! - an ordinary successful write answers its success status and is served to the next request;
//! - an ordinary validation rejection answers its 4xx and leaves the whole observable state
//!   (entities with system members, temporal evolutions, subscriptions, hosted @contexts)
//!   identical;
//! - a mixed batch answers 207, applies its success part, and leaves its failed targets unchanged;
//! - a newly built broker on the same file serves the same observable state.
//!
//! Offline and in process: `antares_core::build`, requests through the router with `oneshot`, no
//! socket, no fetch, nothing outside one temp directory per configuration (removed on success).
//! Only success paths, ordinary rejections, and 207 are exercised; no failure is injected.

use antares_core::config::Config;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::time::Duration;
use tower::ServiceExt;

const API: &str = "/ngsi-ld/v1";
const ERR: &str = "https://uri.etsi.org/ngsi-ld/errors/";
const LIDAR: &str = "urn:ngsi-ld:Dataset:lidar";
const SODAR: &str = "urn:ngsi-ld:Dataset:sodar";
const TYPE: &str = "WeatherStation";

type App = antares_core::http::App;
/// (name, method, uri, body, status, NGSI-LD error type)
type Rejection = (&'static str, &'static str, String, Option<Value>, u16, &'static str);

fn id(n: u32) -> String {
    format!("urn:ngsi-ld:WeatherStation:c{n:03}")
}

fn prop(value: f64) -> Value {
    json!({"type": "Property", "value": value, "observedAt": "2026-06-01T01:00:00Z"})
}

fn station(n: u32) -> Value {
    let mut lidar = prop(n as f64 + 0.5);
    lidar["datasetId"] = json!(LIDAR);
    json!({"id": id(n), "type": TYPE, "temperature": prop(n as f64), "windSpeed": [prop(3.0), lidar]})
}

async fn call(app: &App, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri).header("Accept", "application/json");
    if body.is_some() {
        b = b.header("Content-Type", "application/json");
    }
    let response = app
        .clone()
        .oneshot(b.body(Body::from(body.map(|v| v.to_string()).unwrap_or_default())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 16 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// A request that must answer `want`; returns the body.
async fn expect(app: &App, method: &str, uri: &str, body: Option<Value>, want: u16) -> Value {
    let (status, out) = call(app, method, uri, body).await;
    assert_eq!(status.as_u16(), want, "{method} {uri}: {out}");
    out
}

/// Everything a client can observe that a write could change.
async fn snapshot(app: &App, history: bool) -> Value {
    let (_, entities) =
        call(app, "GET", &format!("{API}/entities?type={TYPE}&limit=1000&options=sysAttrs"), None).await;
    let mut evolutions = BTreeMap::new();
    if history {
        for e in entities.as_array().cloned().unwrap_or_default() {
            let id = e["id"].as_str().unwrap().to_string();
            let (s, t) = call(app, "GET", &format!("{API}/temporal/entities/{id}?options=sysAttrs"), None).await;
            evolutions.insert(id, json!([s.as_u16(), t]));
        }
    }
    let (_, subscriptions) = call(app, "GET", &format!("{API}/subscriptions?limit=1000"), None).await;
    let (_, contexts) = call(app, "GET", &format!("{API}/jsonldContexts?kind=Hosted&details=true"), None).await;
    json!({"entities": entities, "evolutions": evolutions, "subscriptions": subscriptions, "contexts": contexts})
}

async fn history_len(app: &App, id: &str) -> usize {
    let (_, t) = call(app, "GET", &format!("{API}/temporal/entities/{id}"), None).await;
    ["temperature", "windSpeed", "humidity"]
        .iter()
        .map(|a| match &t[*a] {
            Value::Array(x) => x.len(),
            Value::Null => 0,
            _ => 1,
        })
        .sum()
}

async fn value(app: &App, id: &str, attr: &str) -> Value {
    let (_, e) = call(app, "GET", &format!("{API}/entities/{id}"), None).await;
    e[attr].clone()
}

fn phase<T>(body: impl std::future::Future<Output = T>) -> T {
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let out = rt.block_on(body);
    rt.shutdown_timeout(Duration::from_secs(10));
    out
}

/// Ordinary successful writes: each answers its status and is served to the next request.
async fn successful_writes(app: &App, history: bool) {
    let e1 = id(1);
    let e = format!("{API}/entities/{e1}");
    expect(app, "POST", &format!("{API}/entities"), Some(station(1)), 201).await;
    let mut seen = if history { history_len(app, &e1).await } else { 0 };
    assert!(!history || seen > 0, "create: the evolution has records");
    let mut grew = |name: &str, now: usize| {
        if history {
            assert!(now > seen, "{name}: the evolution gained a record ({seen} -> {now})");
            seen = now;
        }
    };

    expect(app, "PATCH", &format!("{e}/attrs"), Some(json!({"temperature": prop(21.0)})), 204).await;
    assert_eq!(value(app, &e1, "temperature").await["value"], json!(21.0));
    grew("update", history_len(app, &e1).await);

    expect(app, "POST", &format!("{e}/attrs"), Some(json!({"humidity": prop(40.0)})), 204).await;
    assert_eq!(value(app, &e1, "humidity").await["value"], json!(40.0));
    grew("append", history_len(app, &e1).await);

    expect(app, "PATCH", &e, Some(json!({"temperature": prop(22.0)})), 204).await;
    assert_eq!(value(app, &e1, "temperature").await["value"], json!(22.0));
    grew("merge", history_len(app, &e1).await);

    let lidar = json!({"type": "Property", "value": 9.5, "datasetId": LIDAR});
    expect(app, "PATCH", &format!("{e}/attrs/windSpeed"), Some(lidar), 204).await;
    let wind = value(app, &e1, "windSpeed").await;
    assert!(wind.as_array().unwrap().iter().any(|i| i["datasetId"] == json!(LIDAR) && i["value"] == json!(9.5)));
    grew("partial attribute update", history_len(app, &e1).await);

    expect(app, "PUT", &format!("{e}/attrs/humidity"), Some(prop(41.0)), 204).await;
    assert_eq!(value(app, &e1, "humidity").await["value"], json!(41.0));
    grew("replace attribute", history_len(app, &e1).await);

    expect(app, "DELETE", &format!("{e}/attrs/windSpeed?datasetId={LIDAR}"), None, 204).await;
    let wind = value(app, &e1, "windSpeed").await;
    assert!(wind.get("datasetId").is_none() && !wind.is_array(), "only the default instance is left: {wind}");
    grew("delete attribute", history_len(app, &e1).await);

    let e2 = id(2);
    expect(app, "POST", &format!("{API}/entities"), Some(station(2)), 201).await;
    let replacement = json!({"id": e2, "type": TYPE, "temperature": prop(5.0)});
    expect(app, "PUT", &format!("{API}/entities/{e2}"), Some(replacement), 204).await;
    let (_, two) = call(app, "GET", &format!("{API}/entities/{e2}"), None).await;
    assert_eq!((two["temperature"]["value"].clone(), two.get("windSpeed").is_none()), (json!(5.0), true));

    let e3 = id(3);
    expect(app, "POST", &format!("{API}/entities"), Some(station(3)), 201).await;
    expect(app, "DELETE", &format!("{API}/entities/{e3}"), None, 204).await;
    expect(app, "GET", &format!("{API}/entities/{e3}"), None, 404).await;

    // Subscriptions and hosted @contexts: the list endpoints agree with each write. The
    // subscription watches a type nothing writes, so it never notifies.
    let sub = json!({"id": "urn:ngsi-ld:Subscription:c1", "type": "Subscription",
                     "entities": [{"type": "NeverWritten"}],
                     "notification": {"endpoint": {"uri": "http://notify.invalid/c1", "accept": "application/json"}}});
    expect(app, "POST", &format!("{API}/subscriptions"), Some(sub), 201).await;
    expect(
        app,
        "PATCH",
        &format!("{API}/subscriptions/urn:ngsi-ld:Subscription:c1"),
        Some(json!({"description": "contract"})),
        204,
    )
    .await;
    let got = expect(app, "GET", &format!("{API}/subscriptions/urn:ngsi-ld:Subscription:c1"), None, 200).await;
    assert_eq!(got["description"], json!("contract"));
    let sub2 = json!({"id": "urn:ngsi-ld:Subscription:c2", "type": "Subscription",
                      "entities": [{"type": "NeverWritten"}],
                      "notification": {"endpoint": {"uri": "http://notify.invalid/c2", "accept": "application/json"}}});
    expect(app, "POST", &format!("{API}/subscriptions"), Some(sub2), 201).await;
    expect(app, "DELETE", &format!("{API}/subscriptions/urn:ngsi-ld:Subscription:c2"), None, 204).await;
    expect(app, "GET", &format!("{API}/subscriptions/urn:ngsi-ld:Subscription:c2"), None, 404).await;
    let listed = expect(app, "GET", &format!("{API}/subscriptions"), None, 200).await;
    assert_eq!(
        listed.as_array().unwrap().iter().map(|s| s["id"].clone()).collect::<Vec<_>>(),
        vec![json!("urn:ngsi-ld:Subscription:c1")]
    );

    let hosted = |doc: &str| json!({"@context": {"stationCode": format!("https://vocab.example.invalid/{doc}")}});
    let (status, _) = call(app, "POST", &format!("{API}/jsonldContexts"), Some(hosted("keep"))).await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, _) = call(app, "POST", &format!("{API}/jsonldContexts"), Some(hosted("drop"))).await;
    assert_eq!(status, StatusCode::CREATED);
    let list = expect(app, "GET", &format!("{API}/jsonldContexts?kind=Hosted"), None, 200).await;
    assert_eq!(list.as_array().unwrap().len(), 2);
    // The body of each hosted @context tells which one to delete.
    let mut dropped = false;
    for url in list.as_array().unwrap().iter().map(|u| u.as_str().unwrap().to_string()) {
        let path = &url[url.find("/ngsi-ld/").unwrap()..];
        let doc = expect(app, "GET", path, None, 200).await;
        if doc.to_string().contains("/drop") {
            let id = path.rsplit('/').next().unwrap();
            expect(app, "DELETE", &format!("{API}/jsonldContexts/{id}"), None, 204).await;
            dropped = true;
        }
    }
    assert!(dropped, "the hosted @context to delete was found");
    let list = expect(app, "GET", &format!("{API}/jsonldContexts?kind=Hosted"), None, 200).await;
    assert_eq!(list.as_array().unwrap().len(), 1);
}

/// Ordinary validation rejections: each answers its 4xx and leaves every observable thing as it was.
async fn rejections(app: &App, history: bool) {
    let e = format!("{API}/entities/{}", id(1));
    let sodar = json!({"type": "Property", "value": 1.0, "datasetId": SODAR});
    let mut cases: Vec<Rejection> = vec![
        (
            "create with an id that is not a URI",
            "POST",
            format!("{API}/entities"),
            Some(json!({"id": "not a uri", "type": TYPE})),
            400,
            "BadRequestData",
        ),
        ("create an existing entity", "POST", format!("{API}/entities"), Some(station(1)), 409, "AlreadyExists"),
        (
            "update with an attribute of unknown type",
            "PATCH",
            format!("{e}/attrs"),
            Some(json!({"temperature": prop(99.0), "pressure": {"type": "NotAType", "value": 1}})),
            400,
            "BadRequestData",
        ),
        (
            "partial update of a missing instance",
            "PATCH",
            format!("{e}/attrs/temperature"),
            Some(json!([{"type": "Property", "value": 99.0}, sodar.clone()])),
            404,
            "ResourceNotFound",
        ),
        (
            "replace attribute of a missing instance",
            "PUT",
            format!("{e}/attrs/temperature"),
            Some(sodar),
            404,
            "ResourceNotFound",
        ),
        (
            "append to a missing entity",
            "POST",
            format!("{API}/entities/{}/attrs", id(99)),
            Some(json!({"temperature": prop(1.0)})),
            404,
            "ResourceNotFound",
        ),
        (
            "merge into a missing entity",
            "PATCH",
            format!("{API}/entities/{}", id(99)),
            Some(json!({"temperature": prop(1.0)})),
            404,
            "ResourceNotFound",
        ),
        ("delete a missing attribute", "DELETE", format!("{e}/attrs/pressure"), None, 404, "ResourceNotFound"),
        (
            "subscription without entities or watchedAttributes",
            "POST",
            format!("{API}/subscriptions"),
            Some(json!({"type": "Subscription", "notification": {"endpoint": {"uri": "http://notify.invalid/x"}}})),
            400,
            "BadRequestData",
        ),
        (
            "hosted @context without @context",
            "POST",
            format!("{API}/jsonldContexts"),
            Some(json!({"x": 1})),
            400,
            "BadRequestData",
        ),
        ("purge without any selection", "DELETE", format!("{API}/entities"), None, 400, "BadRequestData"),
    ];
    if history {
        cases.push((
            "temporal append to a missing evolution",
            "POST",
            format!("{API}/temporal/entities/{}/attrs", id(99)),
            Some(json!({"temperature": [prop(1.0)]})),
            404,
            "ResourceNotFound",
        ));
    }
    for (name, method, uri, body, status, kind) in cases {
        let before = snapshot(app, history).await;
        let (got, out) = call(app, method, &uri, body).await;
        assert_eq!((got.as_u16(), out["type"].clone()), (status, json!(format!("{ERR}{kind}"))), "{name}: {out}");
        assert_eq!(snapshot(app, history).await, before, "{name}: the observable state changed");
    }
}

/// Mixed batches: 207, the success part applied, the failed targets unchanged.
async fn partial_acceptance(app: &App, history: bool) {
    let ops = |name: &str| format!("{API}/entityOperations/{name}");
    let one_before = snapshot_of(app, &id(1)).await;
    let out = expect(
        app,
        "POST",
        &ops("create"),
        Some(json!([station(10), station(1), {"id": "not a uri", "type": TYPE}])),
        207,
    )
    .await;
    assert_eq!(out["success"], json!([id(10)]), "{out}");
    assert_eq!(out["errors"].as_array().unwrap().len(), 2, "{out}");
    assert_eq!(snapshot_of(app, &id(1)).await, one_before, "create: the existing entity is untouched");
    let mut seen = if history { history_len(app, &id(10)).await } else { 0 };
    assert!(!history || seen > 0, "the created element has a history");

    let changed = |v: f64| json!({"id": id(10), "type": TYPE, "temperature": prop(v)});
    let missing = json!({"id": id(98), "type": TYPE, "temperature": prop(0.0)});
    for (name, uri, v) in [
        ("upsert", format!("{}?options=update", ops("upsert")), 30.0),
        ("update", ops("update"), 31.0),
        ("merge", ops("merge"), 32.0),
    ] {
        let second = if name == "upsert" { json!({"id": "not a uri", "type": TYPE}) } else { missing.clone() };
        let out = expect(app, "POST", &uri, Some(json!([changed(v), second])), 207).await;
        assert_eq!(out["success"], json!([id(10)]), "{name}: {out}");
        assert_eq!(out["errors"].as_array().unwrap().len(), 1, "{name}: {out}");
        assert_eq!(value(app, &id(10), "temperature").await["value"], json!(v), "{name}: success part applied");
        expect(app, "GET", &format!("{API}/entities/{}", id(98)), None, 404).await;
        if history {
            let now = history_len(app, &id(10)).await;
            assert!(now > seen, "{name}: the success part is in the history");
            seen = now;
        }
    }

    // Batch update with noOverwrite where the element is partly written: today's reporting, pinned
    // (docs/WRITE_ATOMICITY.md). Changing it is the step-4 decision, not a storage change.
    let mut sodar = prop(7.0);
    sodar["datasetId"] = json!(SODAR);
    let element = json!({"id": id(10), "type": TYPE, "windSpeed": [prop(99.0), sodar]});
    let out = expect(app, "POST", &format!("{}?options=noOverwrite", ops("update")), Some(json!([element])), 207).await;
    assert_eq!(
        (out["success"].clone(), out["errors"][0]["error"]["type"].clone()),
        (json!([]), json!(format!("{ERR}BadRequestData"))),
        "{out}"
    );
    let wind = value(app, &id(10), "windSpeed").await;
    let by_ds: BTreeMap<String, Value> = wind
        .as_array()
        .unwrap()
        .iter()
        .map(|i| (i["datasetId"].as_str().unwrap_or("default").to_string(), i["value"].clone()))
        .collect();
    assert_eq!(by_ds.get("default"), Some(&json!(3.0)), "the existing instance is not overwritten");
    assert_eq!(by_ds.get(SODAR), Some(&json!(7.0)), "the new instance was written and kept");

    let out = expect(app, "POST", &ops("delete"), Some(json!([id(10), id(98)])), 207).await;
    assert_eq!(out["success"], json!([id(10)]), "{out}");
    expect(app, "GET", &format!("{API}/entities/{}", id(10)), None, 404).await;
}

async fn snapshot_of(app: &App, id: &str) -> Value {
    call(app, "GET", &format!("{API}/entities/{id}?options=sysAttrs"), None).await.1
}

fn run(name: &str, store: Option<&str>, fsync: bool) {
    let dir: PathBuf = std::env::temp_dir().join(format!("antares-write-contract-{name}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(if store.is_some() { "contract.db" } else { "contract.log" });
    let mut env: HashMap<&str, String> = HashMap::from([
        ("ANTARES_DATA_FILE", file.display().to_string()),
        ("ANTARES_FSYNC", fsync.to_string()),
        ("ANTARES_REMOTE_CONTEXTS", "false".to_string()),
    ]);
    if let Some(s) = store {
        env.insert("ANTARES_STORE", s.to_string());
    }
    let config = Config::from_lookup(|k| env.get(k).cloned()).unwrap();
    let history = store == Some("sqlite");
    let before = phase(async {
        let app = antares_core::build(&config).unwrap();
        let (_, health) = call(&app, "GET", "/health", None).await;
        let label = if history {
            format!("sqlite-{}", if fsync { "fsync" } else { "flush" })
        } else {
            if fsync { "fsync" } else { "flush" }.to_string()
        };
        assert_eq!(health["durability"], json!(label), "{name}: configuration");
        successful_writes(&app, history).await;
        rejections(&app, history).await;
        partial_acceptance(&app, history).await;
        snapshot(&app, history).await
    });
    let after = phase(async {
        let app = antares_core::build(&config).unwrap();
        snapshot(&app, history).await
    });
    // The snapshot is not trivially empty: two stations (c001, c002), one subscription, one hosted
    // @context, and on SQLite their evolutions (c003 and c010 were deleted).
    let ids: Vec<Value> = before["entities"].as_array().unwrap().iter().map(|e| e["id"].clone()).collect();
    assert_eq!(ids, vec![json!(id(1)), json!(id(2))], "{name}: entities");
    assert_eq!(before["subscriptions"].as_array().unwrap().len(), 1, "{name}: subscriptions");
    assert_eq!(before["contexts"].as_array().unwrap().len(), 1, "{name}: hosted contexts");
    assert_eq!(before["evolutions"].as_object().unwrap().len(), if history { 2 } else { 0 }, "{name}: evolutions");
    assert_eq!(after, before, "{name}: a newly built broker serves the same observable state");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn memory_store_with_log() {
    run("memory-flush", None, false);
}

#[test]
fn sqlite_flush() {
    run("sqlite-flush", Some("sqlite"), false);
}

#[test]
fn sqlite_fsync() {
    run("sqlite-fsync", Some("sqlite"), true);
}
