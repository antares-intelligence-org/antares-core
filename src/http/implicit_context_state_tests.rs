//! The lifecycle of an inline @context in the catalog (ETSI GS CIM 009 V1.9.1 clauses 5.13.1 to
//! 5.13.4): it is listed as ImplicitlyCreated only once it has been processed without error, or is
//! restored with an accepted, stored subscription. A request refused for an invalid one lists
//! nothing, a listed entry stays as it was, GET of a context URL changes nothing, and the URLs that
//! accepted operations hand out resolve, also after a restart. In-process router, no socket.

use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::EntityStore;
use crate::store::memory::MemoryStore;
use crate::store::sqlite::{SqliteOptions, SqliteStore};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;

pub(super) const API: &str = "/ngsi-ld/v1";

pub(super) fn setup() -> (crate::http::App, Ld) {
    start(Arc::new(MemoryStore::in_memory()))
}

/// A broker started on `store`, as `antares_core::build` starts one.
fn start(store: Arc<dyn EntityStore>) -> (crate::http::App, Ld) {
    let ld = Ld::new(false, std::time::Duration::from_secs(1), 2).unwrap();
    crate::http::contexts::restore(&ld, store.as_ref()).unwrap();
    crate::http::contexts::restore_subscription_contexts(&ld, store.as_ref()).unwrap();
    let state = AppState::new(ld.clone(), store, "http://broker.example.invalid".into(), Limits::default(), true);
    (crate::http::app(state), ld)
}

/// A SQLite file of one test, removed with it.
pub(super) struct File(std::path::PathBuf);

impl File {
    pub(super) fn new(name: &str) -> Self {
        Self(std::env::temp_dir().join(format!("antares-implicit-{name}-{}.sqlite", uuid::Uuid::new_v4())))
    }

    /// Opens (or reopens) the file and starts a broker on it.
    pub(super) fn start(&self) -> (crate::http::App, Ld) {
        let options =
            SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: std::time::Duration::from_secs(30) };
        start(Arc::new(SqliteStore::open(&self.0, options).unwrap()))
    }
}

impl Drop for File {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
        }
    }
}

/// A term mapped to an IRI.
pub(super) fn valid() -> Value {
    json!({"seats": "https://example.org/coach#seats"})
}

/// A term whose `@id` is a number, which is not an IRI mapping (JSON-LD 1.1 context processing).
pub(super) fn invalid() -> Value {
    json!({"seats": {"@id": 5}})
}

pub(super) fn coach(n: u8, context: Value) -> Value {
    json!({"id": format!("urn:ngsi-ld:Coach:ic-{n}"), "type": "Coach",
        "seats": {"type": "Property", "value": 40}, "@context": context})
}

pub(super) async fn send(app: &crate::http::App, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let (status, _, body) = exchange(app, method, uri, body).await;
    (status, body)
}

/// The status, the path of the @context URL in the Link header, if any, and the body.
pub(super) async fn exchange(
    app: &crate::http::App,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Option<String>, Value) {
    let mut request = Request::builder().method(method).uri(uri).header("Accept", "application/json");
    let body = match body {
        Some(body) => {
            request = request.header("Content-Type", "application/ld+json");
            Body::from(body.to_string())
        }
        None => Body::empty(),
    };
    let response = app.clone().oneshot(request.body(body).unwrap()).await.unwrap();
    let status = response.status();
    let link = response.headers().get("Link").and_then(|v| v.to_str().ok()).and_then(|link| {
        let url = link.split_once('<')?.1.split_once('>')?.0;
        Some(path(url))
    });
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, link, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// The path of a URL of this broker.
pub(super) fn path(url: &str) -> String {
    url.strip_prefix("http://broker.example.invalid").unwrap_or(url).to_string()
}

/// Every catalog entry of every kind, with its details.
pub(super) async fn catalog(app: &crate::http::App) -> Value {
    let (status, listed) = send(app, "GET", &format!("{API}/jsonldContexts?details=true"), None).await;
    assert_eq!(status, StatusCode::OK);
    listed
}

pub(super) fn subscription(id: &str, context: Value) -> Value {
    json!({"id": id, "type": "Subscription", "entities": [{"type": "Coach"}],
        "notification": {"endpoint": {"uri": "http://notify.example.invalid/coach"}}, "@context": context})
}

/// The ImplicitlyCreated entries, with their details (local id and creation time).
pub(super) async fn implicit(app: &crate::http::App) -> Value {
    let (status, listed) =
        send(app, "GET", &format!("{API}/jsonldContexts?kind=ImplicitlyCreated&details=true"), None).await;
    assert_eq!(status, StatusCode::OK);
    listed
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_invalid_inline_context_lists_nothing() {
    let (app, ld) = setup();
    let before = implicit(&app).await;
    assert_eq!(before, json!([]));

    let (status, problem) = send(&app, "POST", &format!("{API}/entities"), Some(coach(1, invalid()))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{problem}");
    assert_eq!(problem["type"], "https://uri.etsi.org/ngsi-ld/errors/BadRequestData");
    let (status, _) =
        send(&app, "POST", &format!("{API}/entityOperations/create"), Some(json!([coach(2, invalid())]))).await;
    assert_ne!(status, StatusCode::CREATED);
    let refused = subscription("urn:ngsi-ld:Subscription:ic-1", invalid());
    let (status, problem) = send(&app, "POST", &format!("{API}/subscriptions"), Some(refused)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{problem}");

    let source = subscription("urn:ngsi-ld:Subscription:ic-5", invalid());
    let (status, problem) = send(&app, "POST", &format!("{API}/csourceSubscriptions"), Some(source)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{problem}");

    for n in [1, 2] {
        let (status, _) = send(&app, "GET", &format!("{API}/entities/urn:ngsi-ld:Coach:ic-{n}"), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "ic-{n} was not created");
    }
    let key = ld.context(Some(&invalid())).unwrap().key;
    let (status, _) = send(&app, "GET", &format!("{API}/jsonldContexts/{key}"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "a refused context is not served");
    assert_eq!(implicit(&app).await, before, "a refused request lists no @context");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_valid_inline_context_is_listed_once_used_and_stays_listed() {
    let (app, _) = setup();
    let (status, problem) = send(&app, "POST", &format!("{API}/entities"), Some(coach(1, valid()))).await;
    assert_eq!(status, StatusCode::CREATED, "{problem}");
    let listed = implicit(&app).await;
    assert_eq!(listed.as_array().map(Vec::len), Some(1), "{listed}");
    let id = listed[0]["localId"].as_str().unwrap().to_string();
    let (status, served) = send(&app, "GET", &format!("{API}/jsonldContexts/{id}"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(served["@context"][0], valid());

    // Later refused requests, with the same context or an invalid one, leave the entry as it was.
    let (status, _) = send(&app, "POST", &format!("{API}/entities"), Some(coach(1, valid()))).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = send(&app, "POST", &format!("{API}/entities"), Some(coach(2, invalid()))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(implicit(&app).await, listed, "the established entry, with its creation time, stays");
}

#[tokio::test(flavor = "multi_thread")]
async fn get_of_a_context_url_changes_nothing() {
    let (app, ld) = setup();
    let good = ld.context(Some(&valid())).unwrap();
    let bad = ld.context(Some(&invalid())).unwrap();
    let before = catalog(&app).await;
    for key in [&good.key, &bad.key] {
        for details in ["", "?details=true"] {
            let (status, _) = send(&app, "GET", &format!("{API}/jsonldContexts/{key}{details}"), None).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "not used by an accepted operation: {key}{details}");
        }
    }
    assert_eq!(catalog(&app).await, before, "GET of an unlisted context lists nothing");

    // Its normal use lists the valid one; reading it then changes nothing either.
    ld.check(&good).await.unwrap();
    assert!(ld.check(&bad).await.is_err());
    let listed = catalog(&app).await;
    assert_eq!(implicit(&app).await.as_array().map(Vec::len), Some(1), "{listed}");
    let (status, served) = send(&app, "GET", &format!("{API}/jsonldContexts/{}", good.key), None).await;
    assert_eq!((status, &served["@context"][0]), (StatusCode::OK, &valid()));
    let (status, _) = send(&app, "GET", &format!("{API}/jsonldContexts/{}", bad.key), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(catalog(&app).await, listed);
}

/// A query with no name to expand and no result to compact still hands out a Link to its inline
/// @context: the context is processed first, so the link resolves, and an invalid one is refused.
#[tokio::test(flavor = "multi_thread")]
async fn the_link_of_a_query_without_names_or_results_resolves() {
    let entities = json!([{"id": "urn:ngsi-ld:Coach:none"}]);
    let query = json!({"type": "Query", "entities": entities});
    let temporal = json!({"type": "Query", "entities": entities,
        "temporalQ": {"timerel": "before", "timeAt": "2026-01-01T00:00:00Z"}});
    for (uri, body, code) in [
        (format!("{API}/entityOperations/query?local=true"), query.clone(), StatusCode::OK),
        (format!("{API}/temporal/entityOperations/query?local=true"), temporal, StatusCode::OK),
        (format!("{API}/entityMaps?local=true"), query, StatusCode::CREATED),
    ] {
        let file = File::new("query");
        let (app, _) = file.start();
        let with = |context: Value| {
            let mut body = body.clone();
            body["@context"] = context;
            Some(body)
        };
        let (status, _, problem) = exchange(&app, "POST", &uri, with(invalid())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}: {problem}");
        assert_eq!(problem["type"], "https://uri.etsi.org/ngsi-ld/errors/BadRequestData", "{uri}");
        assert_eq!(implicit(&app).await, json!([]), "{uri}");

        let (status, link, answer) = exchange(&app, "POST", &uri, with(valid())).await;
        assert_eq!(status, code, "{uri}: {answer}");
        let (status, served) = send(&app, "GET", &link.unwrap(), None).await;
        assert_eq!((status, &served["@context"][0]), (StatusCode::OK, &valid()), "{uri}");
        assert_eq!(implicit(&app).await.as_array().map(Vec::len), Some(1), "{uri}");
    }
}

/// The URL by which a subscription names its inline @context resolves after a restart, before
/// anything else uses the subscription; a Context Source subscription's context is restored too.
#[tokio::test(flavor = "multi_thread")]
async fn stored_subscription_contexts_are_restored_at_start() {
    let file = File::new("restart");
    let (app, ld) = file.start();
    let id = "urn:ngsi-ld:Subscription:ic-2";
    let of_source = json!({"depot": "https://example.org/coach#depot"});
    for (collection, body) in [
        ("subscriptions", subscription(id, valid())),
        ("csourceSubscriptions", subscription("urn:ngsi-ld:Subscription:ic-3", of_source)),
    ] {
        let (status, problem) = send(&app, "POST", &format!("{API}/{collection}"), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{collection}: {problem}");
    }
    let (_, shown) = send(&app, "GET", &format!("{API}/subscriptions/{id}"), None).await;
    let url = path(shown["jsonldContext"].as_str().unwrap());
    let (status, before) = send(&app, "GET", &url, None).await;
    assert_eq!(status, StatusCode::OK);
    let ids = |listed: Value| {
        let mut ids: Vec<String> =
            listed.as_array().unwrap().iter().map(|e| e["localId"].as_str().unwrap().to_string()).collect();
        ids.sort();
        ids
    };
    let listed = ids(implicit(&app).await);
    assert_eq!(listed.len(), 2);

    drop((app, ld));
    let (restarted, _) = file.start();
    let (status, after) = send(&restarted, "GET", &url, None).await;
    assert_eq!((status, after), (StatusCode::OK, before));
    assert_eq!(ids(implicit(&restarted).await), listed);
}

/// Deleting the entry is the client's choice; reading the subscription names the context again,
/// and that URL resolves.
#[tokio::test(flavor = "multi_thread")]
async fn a_subscription_names_a_resolvable_context_after_the_entry_was_deleted() {
    let (app, _) = setup();
    let id = "urn:ngsi-ld:Subscription:ic-4";
    let body = subscription(id, valid());
    let (status, problem) = send(&app, "POST", &format!("{API}/subscriptions"), Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{problem}");
    let key = implicit(&app).await[0]["localId"].as_str().unwrap().to_string();
    let uri = format!("{API}/jsonldContexts/{key}");
    assert_eq!(send(&app, "DELETE", &uri, None).await.0, StatusCode::NO_CONTENT);
    assert_eq!(send(&app, "GET", &uri, None).await.0, StatusCode::NOT_FOUND);
    let (_, shown) = send(&app, "GET", &format!("{API}/subscriptions/{id}"), None).await;
    let (status, served) = send(&app, "GET", &path(shown["jsonldContext"].as_str().unwrap()), None).await;
    assert_eq!((status, &served["@context"][0]), (StatusCode::OK, &valid()));
}
