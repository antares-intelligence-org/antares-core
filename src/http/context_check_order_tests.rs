//! Where a POST query checks its inline @context (ETSI GS CIM 009 V1.9.1 clauses 5.5.4, 5.5.6,
//! 5.5.9.1, 5.5.14, 5.14.4): an invalid one, or one that cannot be loaded, refuses an otherwise
//! valid query without results and stores no EntityMap, but only after the errors the query has
//! without it, such as a changed map identity, an unsupported selector, a full tenant, or too many
//! results; a refused request leaves the map as it was. The contexts are synthetic, remote loading
//! is off, and no socket is opened.

use super::entity_map_paging_tests::{CTX, Fixture, MEADOW, Reply, held, on_both, seed, send, send_as, urn};
use crate::config::Limits;
use crate::ld::{CORE_CONTEXT_URL, Ld};
use crate::state::AppState;
use crate::store::EntityStore;
use crate::store::memory::MemoryStore;
use crate::store::sqlite::{SqliteOptions, SqliteStore};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const QUERY: &str = "/ngsi-ld/v1/entityOperations/query?local=true";
const MAPS: &str = "/ngsi-ld/v1/entityMaps?local=true";
const TEMPORAL: &str = "/ngsi-ld/v1/temporal/entityOperations/query?local=true";
/// A document the broker does not hold.
const ABSENT: &str = "https://contexts.example.invalid/absent.jsonld";

fn valid() -> Value {
    json!({"seats": "https://example.org/coach#seats"})
}

/// A term whose `@id` is a number, which is not an IRI mapping (JSON-LD 1.1 context processing).
fn invalid() -> Value {
    json!({"seats": {"@id": 5}})
}

/// Names a document the broker does not hold, and remote loading is off.
fn unavailable() -> Value {
    json!([ABSENT, {"seats": "https://example.org/coach#seats"}])
}

/// The two contexts that cannot be used, with the error each gives.
fn unusable() -> [(Value, StatusCode, &'static str); 2] {
    [
        (invalid(), StatusCode::BAD_REQUEST, "BadRequestData"),
        (unavailable(), StatusCode::GATEWAY_TIMEOUT, "LdContextNotAvailable"),
    ]
}

/// A Query with `context` that names no term: `members` replace or add to it.
fn query(context: &Value, members: Value) -> Value {
    let mut body = json!({"type": "Query", "entities": [{"id": "urn:ngsi-ld:Coach:none"}], "@context": context});
    for (key, value) in members.as_object().unwrap() {
        body[key] = value.clone();
    }
    body
}

/// The same for a temporal query.
fn temporal(context: &Value) -> Value {
    query(context, json!({"temporalQ": {"timerel": "before", "timeAt": "2026-01-01T00:00:00Z"}}))
}

fn broker(limits: Limits) -> crate::http::App {
    on(Arc::new(MemoryStore::in_memory()), limits)
}

fn on(store: Arc<dyn EntityStore>, limits: Limits) -> crate::http::App {
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    crate::http::app(AppState::new(ld, store, "http://broker.example.invalid".into(), limits, true))
}

struct File(std::path::PathBuf);

impl File {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("antares-context-order-{}.sqlite", uuid::Uuid::new_v4())))
    }

    fn start(&self) -> crate::http::App {
        let options = SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: Duration::from_secs(30) };
        on(Arc::new(SqliteStore::open(&self.0, options).unwrap()), Limits::default())
    }
}

impl Drop for File {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
        }
    }
}

/// The status, the path of the @context URL in the Link header, if any, and the body.
async fn call(
    app: &crate::http::App,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Option<String>, Value) {
    let request = Request::builder().method(method).uri(uri).header("Content-Type", "application/ld+json");
    let body = Body::from(body.map(|b| b.to_string()).unwrap_or_default());
    let response = app.clone().oneshot(request.body(body).unwrap()).await.unwrap();
    let status = response.status();
    let links = response.headers().get_all("Link").iter().map(|v| v.to_str().unwrap().to_string()).collect();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, context_path(links), serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// The path of the @context URL among the Link header values.
fn context_path(links: Vec<String>) -> Option<String> {
    let link = links.into_iter().find(|l| l.contains("json-ld#context"))?;
    let url = link.split_once('<')?.1.split_once('>')?.0.to_string();
    Some(url.strip_prefix("http://broker.example.invalid").unwrap_or(&url).to_string())
}

fn error(body: &Value) -> String {
    body["type"].as_str().unwrap_or_default().rsplit('/').next().unwrap_or_default().to_string()
}

/// The ImplicitlyCreated entries.
async fn implicit(app: &crate::http::App) -> Value {
    let (status, _, listed) = call(app, "GET", "/ngsi-ld/v1/jsonldContexts?kind=ImplicitlyCreated", None).await;
    assert_eq!(status, StatusCode::OK);
    listed
}

async fn refused(app: &crate::http::App, uri: &str, body: Value, status: StatusCode, kind: &str) {
    let (got, _, problem) = call(app, "POST", uri, Some(body.clone())).await;
    assert_eq!((got, error(&problem).as_str()), (status, kind), "{uri} {body}: {problem}");
}

async fn coach(app: &crate::http::App, n: u8) -> Value {
    let id = format!("urn:ngsi-ld:Coach:co-{n}");
    let body = json!({"id": id, "type": "Coach", "@context": [CORE_CONTEXT_URL]});
    let (status, _, problem) = call(app, "POST", "/ngsi-ld/v1/entities", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{problem}");
    json!({"id": id})
}

/// An unusable context refuses an otherwise valid query without results, lists nothing and stores
/// no map (the tenant may hold one, and the valid request after the refusals still gets it); a
/// valid one answers, and its link resolves.
#[tokio::test(flavor = "multi_thread")]
async fn an_empty_query_is_refused_for_its_context_alone_and_stores_no_map() {
    let map = json!({"entityMap": true});
    for (uri, members, code) in
        [(QUERY, json!({}), StatusCode::OK), (QUERY, map, StatusCode::CREATED), (MAPS, json!({}), StatusCode::CREATED)]
    {
        let app = broker(Limits { entity_maps_max: 1, ..Limits::default() });
        for (context, status, kind) in unusable() {
            refused(&app, uri, query(&context, members.clone()), status, kind).await;
        }
        assert_eq!(implicit(&app).await, json!([]), "{uri} {members}");
        let (status, link, answer) = call(&app, "POST", uri, Some(query(&valid(), members.clone()))).await;
        assert_eq!(status, code, "{uri} {members}: {answer}");
        let (status, _, served) = call(&app, "GET", &link.unwrap(), None).await;
        assert_eq!((status, &served["@context"][0]), (StatusCode::OK, &valid()), "{uri} {members}");
    }

    let file = File::new();
    let app = file.start();
    for (context, status, kind) in unusable() {
        refused(&app, TEMPORAL, temporal(&context), status, kind).await;
    }
    assert_eq!(implicit(&app).await, json!([]));
    let (status, link, answer) = call(&app, "POST", TEMPORAL, Some(temporal(&valid()))).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(call(&app, "GET", &link.unwrap(), None).await.0, StatusCode::OK);
}

/// The errors a request has without its context come first: unsupported operations, an invalid
/// identifier, and a temporal query without its time.
#[tokio::test(flavor = "multi_thread")]
async fn other_refusals_come_before_the_context() {
    let file = File::new();
    let app = file.start();
    let not_local = "/ngsi-ld/v1/entityMaps?local=false";
    let ordered = json!({"entityMap": true, "ordering": {"orderBy": ["id"]}});
    let unnamed = json!({"entities": [{"id": "not a uri"}]});
    for (context, _, _) in unusable() {
        // Not limited to local scope, and not too wide: attrs would name a term, a geo-query does not.
        let geo = json!({"geoQ": {"geometry": "Point", "coordinates": [1, 2], "georel": "near;maxDistance==10"}});
        let unsupported = StatusCode::UNPROCESSABLE_ENTITY;
        refused(&app, not_local, query(&context, geo), unsupported, "OperationNotSupported").await;
        refused(&app, QUERY, query(&context, ordered.clone()), unsupported, "OperationNotSupported").await;
        for uri in [QUERY, MAPS] {
            let bad = query(&context, unnamed.clone());
            refused(&app, uri, bad, StatusCode::BAD_REQUEST, "BadRequestData").await;
        }
        let timeless = query(&context, json!({}));
        refused(&app, TEMPORAL, timeless, StatusCode::BAD_REQUEST, "BadRequestData").await;
    }
    assert_eq!(implicit(&app).await, json!([]));
}

/// Admission, then the size of the selection, come before the context.
#[tokio::test(flavor = "multi_thread")]
async fn capacity_comes_before_the_context() {
    let map = json!({"entityMap": true});
    let full = broker(Limits { entity_maps_max: 1, ..Limits::default() });
    let (status, _, problem) = call(&full, "POST", MAPS, Some(query(&valid(), json!({})))).await;
    assert_eq!(status, StatusCode::CREATED, "{problem}");
    let small = broker(Limits { entity_map_max_entities: 1, ..Limits::default() });
    let both = json!([coach(&small, 1).await, coach(&small, 2).await]);
    for (context, _, _) in unusable() {
        for (uri, members) in [(MAPS, json!({})), (QUERY, map.clone())] {
            let body = query(&context, members.clone());
            refused(&full, uri, body, StatusCode::CONFLICT, "Conflict").await;
            let mut body = query(&context, members);
            body["entities"] = both.clone();
            refused(&small, uri, body, StatusCode::FORBIDDEN, "TooManyResults").await;
        }
    }
    assert_eq!(implicit(&small).await, json!([]));
}

async fn page(f: &Fixture, map: Option<&str>, context: &Value, entities: Value) -> Reply {
    let members = json!({"entities": entities});
    let mut body = query(context, members);
    if map.is_none() {
        body["entityMap"] = json!(true);
    }
    send_as(f, MEADOW, "POST", QUERY, (map, None, "application/ld+json"), Some(body)).await
}

/// A context of two entries, one of them a document the broker holds.
fn compound() -> Value {
    json!([CTX, {"note": "https://vocab.example.invalid/apiary#note"}])
}

async fn map_of_h30(f: &Fixture) -> String {
    seed(f, MEADOW, &[("h30", 70)]).await;
    let r = page(f, None, &compound(), json!([{"id": urn("h30")}])).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    r.map.expect("NGSILD-EntityMap")
}

/// The Entity no longer exists, so a page that ran would remove it from the map.
async fn delete_h30(f: &Fixture) {
    let r = send(f, MEADOW, "DELETE", &format!("/ngsi-ld/v1/entities/{}", urn("h30")), None, None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
}

/// A map used with another context is refused for its identity, whatever that context is.
#[tokio::test(flavor = "multi_thread")]
async fn the_identity_of_a_map_comes_before_the_context() {
    on_both(async |f| {
        let map = map_of_h30(&f).await;
        delete_h30(&f).await;
        for (context, _, _) in unusable() {
            let r = page(&f, Some(&map), &context, json!([{"id": urn("h30")}])).await;
            assert_eq!((r.status, error(&r.body).as_str()), (StatusCode::BAD_REQUEST, "BadRequestData"));
            assert!(r.body.to_string().contains("clause 5.5.9.1"), "refused for the map: {}", r.body);
        }
        assert_eq!(held(&f, MEADOW, &map).await, ["h30"], "refused requests leave the map as it was");
    })
    .await;
}

/// A document of the map's own context is no longer held: the page is refused, after an
/// unsupported selector set, and the map stays as it was until the document is held again.
#[tokio::test(flavor = "multi_thread")]
async fn a_map_whose_context_is_not_available_stays_as_it_was() {
    on_both(async |f| {
        let map = map_of_h30(&f).await;
        delete_h30(&f).await;
        let document = f.state.ld.loader().remove(CTX).expect("held by the fixture");
        f.state.ld.forget_processed();

        let differing = json!([{"id": urn("h30")}, {"idPattern": "urn:ngsi-ld:Hive:.*"}]);
        let r = page(&f, Some(&map), &compound(), differing).await;
        let expected = (StatusCode::UNPROCESSABLE_ENTITY, "OperationNotSupported");
        assert_eq!((r.status, error(&r.body).as_str()), expected, "{}", r.body);
        let r = page(&f, Some(&map), &compound(), json!([{"id": urn("h30")}])).await;
        let expected = (StatusCode::GATEWAY_TIMEOUT, "LdContextNotAvailable");
        assert_eq!((r.status, error(&r.body).as_str()), expected, "{}", r.body);

        f.state.ld.loader().insert(CTX, document);
        assert_eq!(held(&f, MEADOW, &map).await, ["h30"], "a refused page leaves the map as it was");
        let r = page(&f, Some(&map), &compound(), json!([{"id": urn("h30")}])).await;
        assert_eq!((r.status, r.body), (StatusCode::OK, json!([])));
        assert!(held(&f, MEADOW, &map).await.is_empty(), "the page that ran removed the Entity");
    })
    .await;
}

/// The catalog entry of a map's context was deleted by a client: an empty page over the map names
/// the context again, and its link resolves.
#[tokio::test(flavor = "multi_thread")]
async fn an_empty_page_over_a_map_names_a_resolvable_context() {
    on_both(async |f| {
        let map = map_of_h30(&f).await;
        delete_h30(&f).await;
        let key = f.state.ld.context(Some(&compound())).unwrap().key;
        let uri = format!("/ngsi-ld/v1/jsonldContexts/{key}");
        assert_eq!(send(&f, MEADOW, "DELETE", &uri, None, None).await.status, StatusCode::NO_CONTENT);
        assert_eq!(send(&f, MEADOW, "GET", &uri, None, None).await.status, StatusCode::NOT_FOUND);
        let r = page(&f, Some(&map), &compound(), json!([{"id": urn("h30")}])).await;
        assert_eq!((r.status, &r.body), (StatusCode::OK, &json!([])));
        let served = send(&f, MEADOW, "GET", &context_path(r.links).unwrap(), None, None).await;
        assert_eq!((served.status, &served.body["@context"][0]), (StatusCode::OK, &json!(CTX)));
    })
    .await;
}
