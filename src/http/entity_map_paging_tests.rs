//! Query Entities over an EntityMap (ETSI GS CIM 009 V1.9.1 clauses 5.5.9.3, 5.7.2.4, 6.3.10,
//! Table 6.4.3.2-2): the map fixes the candidates and their order, filters are re-checked page by
//! page, candidates that no longer fit are removed, Entities that newly match never join, and
//! offsets stay unambiguous when an earlier candidate stops fitting. Synthetic beehives in two
//! tenants, created out of id order. Each test runs on the memory store and on in-process
//! SQLite; no socket is opened and no context is fetched.

use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::memory::MemoryStore;
use crate::store::{EntityStore, SqliteStore, sqlite::SqliteOptions};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Map, Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

pub(super) const CTX: &str = "https://contexts.example.invalid/apiary.jsonld";
/// The same terms as CTX under another URL.
pub(super) const CTX_COPY: &str = "https://contexts.example.invalid/apiary-copy.jsonld";
pub(super) const MEADOW: &str = "north-meadow";
pub(super) const ORCHARD: &str = "orchard";
/// Created in this order, so the map order is not the id order.
pub(super) const HIVES: [(&str, i64); 6] =
    [("h40", 20), ("h10", 30), ("h60", 40), ("h20", 50), ("h50", 60), ("h30", 70)];

struct Db(Option<PathBuf>);

impl Drop for Db {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            for suffix in ["", "-wal", "-shm"] {
                let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
            }
        }
    }
}

pub(super) struct Fixture {
    pub(super) state: AppState,
    pub(super) app: crate::http::App,
    _db: Db,
}

pub(super) fn fixture(sqlite: bool) -> Fixture {
    let (store, db): (Arc<dyn EntityStore>, Db) = if sqlite {
        let path = std::env::temp_dir().join(format!("antares-entitymap-paging-{}.db", uuid::Uuid::new_v4()));
        let options = SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: Duration::from_secs(30) };
        (Arc::new(SqliteStore::open(&path, options).unwrap()), Db(Some(path)))
    } else {
        (Arc::new(MemoryStore::in_memory()), Db(None))
    };
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    let context: Map<String, Value> = ["Hive", "weight", "apiary"]
        .iter()
        .map(|t| (t.to_string(), json!(format!("https://vocab.example.invalid/apiary#{t}"))))
        .collect();
    ld.loader().insert(CTX, json!({"@context": context}));
    ld.loader().insert(CTX_COPY, json!({"@context": context}));
    let state = AppState::new(ld, store, "http://broker.example.invalid".into(), Limits::default(), false);
    Fixture { app: crate::http::app(state.clone()), state, _db: db }
}

pub(super) struct Reply {
    pub(super) status: StatusCode,
    pub(super) map: Option<String>,
    pub(super) links: Vec<String>,
    pub(super) body: Value,
    /// NGSILD-Results-Count, when present.
    pub(super) count: Option<usize>,
}

pub(super) async fn send(
    f: &Fixture,
    tenant: &str,
    method: &str,
    uri: &str,
    map: Option<&str>,
    body: Option<Value>,
) -> Reply {
    send_as(f, tenant, method, uri, (map, Some(CTX), "application/json"), body).await
}

/// [`send`] with the @context Link (None: no Link header) and the Content-Type given.
pub(super) async fn send_as(
    f: &Fixture,
    tenant: &str,
    method: &str,
    uri: &str,
    (map, context, media): (Option<&str>, Option<&str>, &str),
    body: Option<Value>,
) -> Reply {
    let mut request =
        Request::builder().method(method).uri(uri).header("Content-Type", media).header("NGSILD-Tenant", tenant);
    if let Some(context) = context {
        let link = format!(r#"<{context}>; rel="http://www.w3.org/ns/json-ld#context"; type="application/ld+json""#);
        request = request.header("Link", link);
    }
    if let Some(map) = map {
        request = request.header("NGSILD-EntityMap", map);
    }
    let body = Body::from(body.map(|b| b.to_string()).unwrap_or_default());
    let response = f.app.clone().oneshot(request.body(body).unwrap()).await.unwrap();
    let status = response.status();
    let header = |name: &str| response.headers().get_all(name).iter().map(|v| v.to_str().unwrap().to_string());
    let map = header("NGSILD-EntityMap").next();
    let links = header("Link").collect();
    let count = header("NGSILD-Results-Count").next().map(|c| c.parse().unwrap());
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    Reply { status, map, links, body: serde_json::from_slice(&bytes).unwrap_or(Value::Null), count }
}

pub(super) fn urn(name: &str) -> String {
    format!("urn:ngsi-ld:Hive:{name}")
}

pub(super) async fn seed(f: &Fixture, tenant: &str, hives: &[(&str, i64)]) {
    for (name, weight) in hives {
        let e = json!({"id": urn(name), "type": "Hive", "weight": {"type": "Property", "value": weight}});
        let r = send(f, tenant, "POST", "/ngsi-ld/v1/entities", None, Some(e)).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    }
}

pub(super) async fn set_weight(f: &Fixture, tenant: &str, name: &str, weight: i64) {
    let uri = format!("/ngsi-ld/v1/entities/{}/attrs", urn(name));
    let r = send(f, tenant, "PATCH", &uri, None, Some(json!({"weight": {"type": "Property", "value": weight}}))).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
}

fn names(body: &Value) -> Vec<String> {
    let all = body.as_array().unwrap_or_else(|| panic!("not an array: {body}"));
    all.iter().map(|e| e["id"].as_str().unwrap().rsplit(':').next().unwrap().to_string()).collect()
}

pub(super) fn page(r: &Reply) -> Vec<String> {
    names(&r.body)
}

/// The offset of the link with relation `rel`, if any; the link must keep the request's other
/// parameters and media type and must carry no map reference of its own.
fn link(r: &Reply, rel: &str) -> Option<usize> {
    let found: Vec<&String> = r.links.iter().filter(|l| l.contains(&format!("rel=\"{rel}\""))).collect();
    assert!(found.len() <= 1, "{:?}", r.links);
    let value = found.first()?;
    assert!(value.contains("type=\"application/json\""), "{value}");
    assert!(value.contains("q=weight%3E25") && value.contains("type=Hive") && value.contains("limit=2"), "{value}");
    assert!(!value.contains("EntityMap"), "{value}");
    let offset = value.split("offset=").nth(1).unwrap().split(['>', '&']).next().unwrap();
    Some(offset.parse().unwrap())
}

pub(super) const QUERY: &str = "/ngsi-ld/v1/entities?type=Hive&q=weight%3E25&local=true&limit=2";

async fn at(f: &Fixture, tenant: &str, map: &str, offset: usize) -> Reply {
    let r = send(f, tenant, "GET", &format!("{QUERY}&offset={offset}"), Some(map), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.map.as_deref(), Some(map));
    r
}

pub(super) async fn held(f: &Fixture, tenant: &str, map: &str) -> Vec<String> {
    let r = send(f, tenant, "GET", map, None, None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let mut held: Vec<String> =
        r.body["entityMap"].as_object().unwrap().keys().map(|k| k.rsplit(':').next().unwrap().to_string()).collect();
    held.sort();
    held
}

/// Creates the map with the first page through `entityMap=true` (h40 weighs 20 and is left out).
pub(super) async fn first_page(f: &Fixture, tenant: &str) -> (String, Reply) {
    let r = send(f, tenant, "GET", &format!("{QUERY}&entityMap=true"), None, None).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let map = r.map.clone().expect("NGSILD-EntityMap");
    assert!(map.starts_with("/ngsi-ld/v1/entityMaps/urn:ngsi-ld:EntityMap:"), "{map}");
    (map, r)
}

pub(super) fn strings(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| n.to_string()).collect()
}

pub(super) async fn on_both(test: impl AsyncFn(Fixture)) {
    test(fixture(false)).await;
    test(fixture(true)).await;
}

#[tokio::test]
async fn the_map_fixes_the_candidates_and_their_order() {
    on_both(async |f| {
        seed(&f, MEADOW, &HIVES).await;
        let (map, first) = first_page(&f, MEADOW).await;
        assert_eq!(page(&first), strings(&["h10", "h60"]));
        assert_eq!((link(&first, "next"), link(&first, "prev")), (Some(2), None));
        // A hive that matches only now never joins the map.
        seed(&f, MEADOW, &[("h05", 99)]).await;
        set_weight(&f, MEADOW, "h40", 80).await;
        let second = at(&f, MEADOW, &map, 2).await;
        assert_eq!(page(&second), strings(&["h20", "h50"]));
        assert_eq!((link(&second, "next"), link(&second, "prev")), (Some(4), Some(0)));
        let last = at(&f, MEADOW, &map, 4).await;
        assert_eq!(page(&last), strings(&["h30"]));
        assert_eq!((link(&last, "next"), link(&last, "prev")), (None, Some(2)));
        assert_eq!(held(&f, MEADOW, &map).await, strings(&["h10", "h20", "h30", "h50", "h60"]));
        // The same request without the map sees the current matches, in store order.
        let plain = send(&f, MEADOW, "GET", &format!("{QUERY}&limit=10"), None, None).await;
        assert!(plain.map.is_none());
        assert_eq!(page(&plain), strings(&["h40", "h10", "h60", "h20", "h50", "h30", "h05"]));
    })
    .await;
}

#[tokio::test]
async fn a_served_candidate_that_stops_fitting_costs_no_other_candidate() {
    on_both(async |f| {
        seed(&f, MEADOW, &HIVES).await;
        let (map, _) = first_page(&f, MEADOW).await;
        // h10 was on page one and no longer fits: page two still starts at h20, nothing is
        // skipped, and h10 stays in the map until a page reaches it.
        set_weight(&f, MEADOW, "h10", 1).await;
        let second = at(&f, MEADOW, &map, 2).await;
        assert_eq!(page(&second), strings(&["h20", "h50"]));
        assert_eq!(held(&f, MEADOW, &map).await.len(), 5);
        // Going back reaches h10: it is removed, and the page is filled forward to the maximum.
        let back = at(&f, MEADOW, &map, 0).await;
        assert_eq!(page(&back), strings(&["h60", "h20"]));
        assert_eq!((link(&back, "next"), link(&back, "prev")), (Some(2), None));
        assert_eq!(held(&f, MEADOW, &map).await, strings(&["h20", "h30", "h50", "h60"]));
        // Following that page's next link: h50 and h30, each served once after the change.
        let next = at(&f, MEADOW, &map, 2).await;
        assert_eq!(page(&next), strings(&["h50", "h30"]));
        assert_eq!(link(&next, "next"), None);
    })
    .await;
}

#[tokio::test]
async fn candidates_ahead_that_stop_fitting_or_vanish_are_removed_and_pages_still_fill() {
    on_both(async |f| {
        seed(&f, MEADOW, &HIVES).await;
        let (map, _) = first_page(&f, MEADOW).await;
        set_weight(&f, MEADOW, "h20", 3).await;
        let gone = send(&f, MEADOW, "DELETE", &format!("/ngsi-ld/v1/entities/{}", urn("h50")), None, None).await;
        assert_eq!(gone.status, StatusCode::NO_CONTENT);
        let second = at(&f, MEADOW, &map, 2).await;
        assert_eq!(page(&second), strings(&["h30"]));
        assert_eq!((link(&second, "next"), link(&second, "prev")), (None, Some(0)));
        assert_eq!(held(&f, MEADOW, &map).await, strings(&["h10", "h30", "h60"]));
        // Fitting again later does not bring a removed candidate back.
        set_weight(&f, MEADOW, "h20", 90).await;
        assert_eq!(page(&at(&f, MEADOW, &map, 0).await), strings(&["h10", "h60"]));
        assert_eq!(page(&at(&f, MEADOW, &map, 2).await), strings(&["h30"]));
        // An offset past the end is an empty page with only a prev link.
        let past = at(&f, MEADOW, &map, 9).await;
        assert_eq!((page(&past), link(&past, "next"), link(&past, "prev")), (vec![], None, Some(7)));
        // A full page whose remaining candidates no longer fit is the last page: no next link
        // leads to an empty page, and those candidates are removed.
        set_weight(&f, MEADOW, "h30", 2).await;
        let full = at(&f, MEADOW, &map, 0).await;
        assert_eq!((page(&full), link(&full, "next")), (strings(&["h10", "h60"]), None));
        assert_eq!(held(&f, MEADOW, &map).await, strings(&["h10", "h60"]));
    })
    .await;
}

#[tokio::test]
async fn the_id_parameter_narrows_to_the_map_without_pruning_what_it_does_not_target() {
    on_both(async |f| {
        seed(&f, MEADOW, &HIVES).await;
        let (map, _) = first_page(&f, MEADOW).await;
        // h60 and h20 stop fitting. Asking for h30 and h60 checks only those two: h60 goes, h20
        // (not targeted) stays until a request that targets it checks it.
        set_weight(&f, MEADOW, "h60", 1).await;
        set_weight(&f, MEADOW, "h20", 1).await;
        let uri = format!("{QUERY}&id={},{}&offset=0", urn("h30"), urn("h60"));
        let r = send(&f, MEADOW, "GET", &uri, Some(&map), None).await;
        assert_eq!((r.status, page(&r)), (StatusCode::OK, strings(&["h30"])));
        assert_eq!(held(&f, MEADOW, &map).await, strings(&["h10", "h20", "h30", "h50"]));
        // h40 (left out at creation) is never admitted, nor is a hive created later.
        seed(&f, MEADOW, &[("h05", 99)]).await;
        let uri = format!("{QUERY}&id={},{}&offset=0", urn("h40"), urn("h05"));
        let r = send(&f, MEADOW, "GET", &uri, Some(&map), None).await;
        assert_eq!((r.status, page(&r), r.map.as_deref()), (StatusCode::OK, strings(&[]), Some(map.as_str())));
        assert_eq!(held(&f, MEADOW, &map).await.len(), 4);
        // An identifier that is not a URI is BadRequestData, before anything is checked.
        let r = send(&f, MEADOW, "GET", &format!("{QUERY}&id=not%20a%20uri"), Some(&map), None).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
        assert_eq!(held(&f, MEADOW, &map).await.len(), 4);
    })
    .await;
}

#[tokio::test]
async fn a_map_belongs_to_its_tenant_and_an_unusable_reference_gets_a_new_map() {
    on_both(async |f| {
        seed(&f, MEADOW, &HIVES).await;
        seed(&f, ORCHARD, &[("h70", 90), ("h80", 10)]).await;
        let (map, _) = first_page(&f, MEADOW).await;
        // Another tenant cannot use it: for the orchard the map cannot be found, so a new map
        // of the orchard's own hives is created, and the meadow's map is untouched.
        let r = send(&f, ORCHARD, "GET", QUERY, Some(&map), None).await;
        assert_eq!((r.status, page(&r)), (StatusCode::CREATED, strings(&["h70"])));
        let orchard_map = r.map.unwrap();
        assert_ne!(orchard_map, map);
        assert_eq!(held(&f, ORCHARD, &orchard_map).await, strings(&["h70"]));
        assert_eq!(send(&f, ORCHARD, "GET", &map, None, None).await.status, StatusCode::NOT_FOUND);
        assert_eq!(held(&f, MEADOW, &map).await.len(), 5);
        // An expired map, an unknown one and another broker's location: a new map each time.
        let id = map.rsplit('/').next().unwrap();
        let now = chrono::Utc::now();
        assert!(f.state.entity_maps.set_expiry(MEADOW, id, now - chrono::Duration::seconds(1), now));
        let unknown = "/ngsi-ld/v1/entityMaps/urn:ngsi-ld:EntityMap:00000000-0000-4000-8000-000000000000";
        let elsewhere = format!("https://other.example.invalid{map}");
        for reference in [map.as_str(), unknown, elsewhere.as_str()] {
            let r = send(&f, MEADOW, "GET", QUERY, Some(reference), None).await;
            assert_eq!((r.status, page(&r)), (StatusCode::CREATED, strings(&["h10", "h60"])), "{reference}");
            assert_ne!(r.map.as_deref(), Some(reference));
        }
        // The broker's own absolute location names the same map as the path.
        let (fresh, _) = first_page(&f, MEADOW).await;
        let absolute = format!("http://broker.example.invalid{fresh}");
        let r = send(&f, MEADOW, "GET", QUERY, Some(&absolute), None).await;
        assert_eq!((r.status, r.map.as_deref()), (StatusCode::OK, Some(fresh.as_str())));
        // Without local scope a new map is not created here (clause 5.14.4.4).
        let wide = "/ngsi-ld/v1/entities?type=Hive&q=weight%3E25&limit=2";
        let r = send(&f, MEADOW, "GET", wide, Some(unknown), None).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
        // A live map is used without local=true: it holds only local Entities.
        let r = send(&f, MEADOW, "GET", wide, Some(&fresh), None).await;
        assert_eq!((r.status, page(&r)), (StatusCode::OK, strings(&["h10", "h60"])));
    })
    .await;
}

#[tokio::test]
async fn what_a_map_request_cannot_ask_is_refused_not_ignored() {
    let f = fixture(false);
    seed(&f, MEADOW, &HIVES).await;
    let (map, _) = first_page(&f, MEADOW).await;
    let error = |r: &Reply| r.body["type"].as_str().unwrap_or_default().rsplit('/').next().unwrap().to_string();
    let cases = [
        (format!("{QUERY}&orderBy=id"), Some(map.as_str()), StatusCode::UNPROCESSABLE_ENTITY, "OperationNotSupported"),
        (format!("{QUERY}&entityMapLifetime=PT1H"), Some(map.as_str()), StatusCode::BAD_REQUEST, "BadRequestData"),
        (format!("{QUERY}&entityMapLifetime=PT1H"), None, StatusCode::BAD_REQUEST, "BadRequestData"),
        (format!("{QUERY}&entityMap=yes"), None, StatusCode::BAD_REQUEST, "BadRequestData"),
        (QUERY.to_string(), Some("not a uri"), StatusCode::BAD_REQUEST, "BadRequestData"),
        (QUERY.to_string(), Some("/ngsi-ld/v1/entityMaps/"), StatusCode::BAD_REQUEST, "BadRequestData"),
    ];
    for (uri, header, status, kind) in cases {
        let r = send(&f, MEADOW, "GET", &uri, header, None).await;
        assert_eq!((r.status, error(&r).as_str()), (status, kind), "{uri} {header:?}: {}", r.body);
        assert!(r.map.is_none(), "{uri}");
    }
    assert_eq!(held(&f, MEADOW, &map).await.len(), 5, "a refused request removes nothing");
    // entityMap=false without a header is an ordinary query.
    let r = send(&f, MEADOW, "GET", &format!("{QUERY}&entityMap=false"), None, None).await;
    assert_eq!((r.status, r.map), (StatusCode::OK, None));
    // Retrieve Entity still refuses a map.
    let r = send(&f, MEADOW, "GET", &format!("/ngsi-ld/v1/entities/{}", urn("h10")), Some(&map), None).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn a_requested_lifetime_applies_to_a_map_the_query_creates() {
    let f = fixture(false);
    seed(&f, MEADOW, &HIVES).await;
    let r = send(&f, MEADOW, "GET", &format!("{QUERY}&entityMap=true&entityMapLifetime=PT2H"), None, None).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let map = send(&f, MEADOW, "GET", &r.map.unwrap(), None, None).await.body;
    let expires = chrono::DateTime::parse_from_rfc3339(map["expiresAt"].as_str().unwrap()).unwrap();
    let left = expires.with_timezone(&chrono::Utc) - chrono::Utc::now();
    assert!(left > chrono::Duration::minutes(119) && left <= chrono::Duration::hours(2), "{left}");
}
