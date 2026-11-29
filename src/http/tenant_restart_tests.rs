//! Subscriptions of named tenants across a close and reopen of the SQLite store, prompted by
//! Scorpio issue reports (ScorpioBroker/ScorpioBroker#663, with #617 and #648 as related
//! pointers) and taken as a requirement lead, not as evidence about either broker. Two orchards,
//! each in its own tenant, subscribe with their own @context: one a hosted @context (clause 5.13),
//! one inline in the subscription. The term "Tree" and "yield" expand to different IRIs in each.
//! After the store is closed and opened again with a fresh JSON-LD processor, as at startup
//! (`crate::build`, without its background tickers), each tenant keeps its subscription and
//! context, and a matching change is notified only to the owning subscription, rendered with
//! its context. Notifications go to `*.capture.invalid` endpoints and are captured in process
//! (`crate::delivery_capture`); no socket is opened and no remote @context is fetched.

use crate::config::Limits;
use crate::delivery_capture;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::{EntityStore, SqliteStore, sqlite::SqliteOptions};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const NORTH: &str = "orchard-north";
const SOUTH: &str = "orchard-south";
const BASE: &str = "http://localhost";

fn north(term: &str) -> String {
    format!("https://vocab.example.invalid/orchard-north#{term}")
}

fn south(term: &str) -> String {
    format!("https://vocab.example.invalid/orchard-south#{term}")
}

/// Opens the store and builds the application as startup does: a fresh JSON-LD processor that
/// does not fetch remote documents, the hosted @contexts restored from the store.
fn open(path: &Path) -> (crate::http::App, Arc<SqliteStore>) {
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    let options = SqliteOptions { fsync: true, cache_mib: 4, readers: 2, query_timeout: Duration::from_secs(30) };
    let store = Arc::new(SqliteStore::open(path, options).unwrap());
    crate::http::contexts::restore(&ld, store.as_ref()).unwrap();
    let dyn_store: Arc<dyn EntityStore> = store.clone();
    let state = AppState::new(ld, dyn_store, BASE.into(), Limits::default(), false);
    (crate::http::app(state), store)
}

/// Drops the application and closes the store, once notification work in flight has let go of
/// it; it must then be the last holder of the store.
async fn close(app: crate::http::App, store: Arc<SqliteStore>) {
    drop(app);
    for _ in 0..200 {
        if Arc::strong_count(&store) == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(Arc::strong_count(&store), 1, "something still holds the store");
    drop(store);
}

struct Call<'a> {
    method: &'a str,
    uri: String,
    tenant: Option<&'a str>,
    link: Option<&'a str>,
    body: Option<Value>,
}

async fn send(app: &crate::http::App, call: Call<'_>) -> (StatusCode, Value, String) {
    let ld_body = call.body.as_ref().is_some_and(|b| b.get("@context").is_some());
    let mut request = Request::builder().method(call.method).uri(&call.uri);
    if call.body.is_some() {
        request = request.header("Content-Type", if ld_body { "application/ld+json" } else { "application/json" });
    }
    if let Some(tenant) = call.tenant {
        request = request.header("NGSILD-Tenant", tenant);
    }
    if let Some(link) = call.link {
        request = request.header(
            "Link",
            format!(r#"<{link}>; rel="http://www.w3.org/ns/json-ld#context"; type="application/ld+json""#),
        );
    }
    let request = request.body(Body::from(call.body.map(|b| b.to_string()).unwrap_or_default())).unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let location = response.headers().get("Location").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null), location)
}

fn get<'a>(uri: &str, tenant: Option<&'a str>, link: Option<&'a str>) -> Call<'a> {
    Call { method: "GET", uri: uri.into(), tenant, link, body: None }
}

fn post<'a>(uri: &str, tenant: Option<&'a str>, link: Option<&'a str>, body: Value) -> Call<'a> {
    Call { method: "POST", uri: uri.into(), tenant, link, body: Some(body) }
}

/// Waits for `n` captured notifications to `prefix`, then for a quiet moment in which no more come.
async fn deliveries(prefix: &str, n: usize) -> Vec<delivery_capture::Delivery> {
    let mut got = Vec::new();
    for _ in 0..200 {
        got.extend(delivery_capture::take(prefix));
        if got.len() >= n {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
    got.extend(delivery_capture::take(prefix));
    got
}

fn header<'a>(d: &'a delivery_capture::Delivery, name: &str) -> Option<&'a str> {
    d.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
}

fn tree(id: &str, yield_now: i64) -> Value {
    json!({"id": id, "type": "Tree", "yield": {"type": "Property", "value": yield_now}})
}

#[tokio::test(flavor = "multi_thread")]
async fn named_tenants_keep_their_subscriptions_and_contexts_across_a_reopen() {
    let path = std::env::temp_dir().join(format!("antares-tenants-{}.db", uuid::Uuid::new_v4()));
    let run = uuid::Uuid::new_v4().simple().to_string();
    let north_uri = format!("http://north-{run}.capture.invalid/notify");
    let south_uri = format!("http://south-{run}.capture.invalid/notify");
    let south_context = json!({"Tree": south("Tree"), "yield": south("harvest")});

    // Before: a hosted @context for the north orchard, and one subscription in each tenant.
    let (app, store) = open(&path);
    let hosted = json!({"@context": {"Tree": north("Tree"), "yield": north("yield")}});
    let (status, body, location) = send(&app, post("/ngsi-ld/v1/jsonldContexts", None, None, hosted)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let north_context = format!("{BASE}{location}");
    let sub = json!({"type": "Subscription", "entities": [{"type": "Tree"}], "watchedAttributes": ["yield"],
        "q": "yield>5", "notification": {"endpoint": {"uri": north_uri, "accept": "application/ld+json"}}});
    let (status, body, north_sub) =
        send(&app, post("/ngsi-ld/v1/subscriptions", Some(NORTH), Some(&north_context), sub)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let sub = json!({"type": "Subscription", "entities": [{"type": "Tree"}], "watchedAttributes": ["yield"],
        "notification": {"endpoint": {"uri": south_uri, "accept": "application/ld+json"}},
        "@context": [south_context.clone()]});
    let (status, body, south_sub) = send(&app, post("/ngsi-ld/v1/subscriptions", Some(SOUTH), None, sub)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (north_id, south_id) = (north_sub.rsplit('/').next().unwrap(), south_sub.rsplit('/').next().unwrap());
    assert_eq!(store.sub_tenants().unwrap().iter().filter(|t| !t.starts_with('\u{1}')).count(), 2);
    close(app, store).await;

    // After: a fresh JSON-LD processor; the north @context comes back only from the store.
    let (app, store) = open(&path);
    let listed = |body: &Value| -> Vec<String> {
        body.as_array().unwrap().iter().map(|s| s["id"].as_str().unwrap().to_string()).collect()
    };
    let (_, body, _) = send(&app, get("/ngsi-ld/v1/subscriptions", Some(NORTH), Some(&north_context))).await;
    assert_eq!(listed(&body), vec![north_id.to_string()], "{body}");
    assert_eq!((&body[0]["entities"][0]["type"], &body[0]["q"]), (&json!("Tree"), &json!("yield>5")), "{body}");
    assert_eq!(body[0]["watchedAttributes"], json!(["yield"]), "{body}");
    // Read without a user @context, each subscription's names show the IRIs of its own context.
    let (_, body, _) = send(&app, get("/ngsi-ld/v1/subscriptions", Some(NORTH), None)).await;
    assert_eq!(body[0]["entities"][0]["type"], json!(north("Tree")), "{body}");
    let (_, body, _) = send(&app, get("/ngsi-ld/v1/subscriptions", Some(SOUTH), None)).await;
    assert_eq!(listed(&body), vec![south_id.to_string()], "{body}");
    assert_eq!(body[0]["entities"][0]["type"], json!(south("Tree")), "{body}");
    assert_eq!(body[0]["watchedAttributes"], json!([south("harvest")]), "{body}");
    // Neither subscription is visible from the default tenant or from the other tenant.
    let (_, body, _) = send(&app, get("/ngsi-ld/v1/subscriptions", None, None)).await;
    assert_eq!(body, json!([]), "{body}");
    let (status, _, _) = send(&app, get(&format!("/ngsi-ld/v1/subscriptions/{north_id}"), Some(SOUTH), None)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Changes that match no subscription: the default tenant, the south tenant with the north
    // vocabulary, and the north tenant below the q threshold.
    let entities = "/ngsi-ld/v1/entities";
    let a = send(&app, post(entities, None, Some(&north_context), tree("urn:ngsi-ld:Tree:d1", 9))).await;
    let b = send(&app, post(entities, Some(SOUTH), Some(&north_context), tree("urn:ngsi-ld:Tree:s0", 9))).await;
    let c = send(&app, post(entities, Some(NORTH), Some(&north_context), tree("urn:ngsi-ld:Tree:n1", 3))).await;
    for (status, body, _) in [a, b, c] {
        assert_eq!(status, StatusCode::CREATED, "{body}");
    }
    assert!(deliveries(&north_uri, 0).await.is_empty(), "north notified for a change it does not match");
    assert!(deliveries(&south_uri, 0).await.is_empty(), "south notified for a change it does not match");

    // A matching north change reaches the north subscription only, in the north context.
    let patch = Call {
        method: "PATCH",
        uri: format!("{entities}/urn:ngsi-ld:Tree:n1/attrs"),
        tenant: Some(NORTH),
        link: Some(&north_context),
        body: Some(json!({"yield": {"type": "Property", "value": 12}})),
    };
    let (status, body, _) = send(&app, patch).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let got = deliveries(&north_uri, 1).await;
    assert_eq!(got.len(), 1, "{got:?}");
    assert!(deliveries(&south_uri, 0).await.is_empty());
    let n = &got[0];
    assert_eq!(header(n, "NGSILD-Tenant"), Some(NORTH));
    assert_eq!(header(n, "Content-Type"), Some("application/ld+json"));
    assert_eq!(n.body["subscriptionId"], json!(north_id));
    assert_eq!(n.body["data"][0]["id"], "urn:ngsi-ld:Tree:n1");
    assert_eq!((&n.body["data"][0]["type"], &n.body["data"][0]["yield"]["value"]), (&json!("Tree"), &json!(12)));
    assert!(n.body["@context"].as_array().unwrap().contains(&json!(north_context)), "{}", n.body);

    // A matching south change reaches the south subscription only, in the south context.
    let entity = json!({"id": "urn:ngsi-ld:Tree:s1", "type": "Tree", "yield": {"type": "Property", "value": 7},
        "@context": [south_context.clone()]});
    let (status, body, _) = send(&app, post(entities, Some(SOUTH), None, entity)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let got = deliveries(&south_uri, 1).await;
    assert_eq!(got.len(), 1, "{got:?}");
    assert!(deliveries(&north_uri, 0).await.is_empty());
    let s = &got[0];
    assert_eq!(header(s, "NGSILD-Tenant"), Some(SOUTH));
    assert_eq!(s.body["subscriptionId"], json!(south_id));
    assert_eq!((&s.body["data"][0]["type"], &s.body["data"][0]["yield"]["value"]), (&json!("Tree"), &json!(7)));
    assert!(s.body["@context"].as_array().unwrap().contains(&south_context), "{}", s.body);

    // The delivery bookkeeping is on the owning subscription, in its tenant.
    let (_, body, _) = send(&app, get(&format!("/ngsi-ld/v1/subscriptions/{north_id}"), Some(NORTH), None)).await;
    assert_eq!(body["notification"]["timesSent"], 1, "{body}");
    let (_, body, _) = send(&app, get(&format!("/ngsi-ld/v1/subscriptions/{south_id}"), Some(SOUTH), None)).await;
    assert_eq!(body["notification"]["timesSent"], 1, "{body}");
    close(app, store).await;
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}
