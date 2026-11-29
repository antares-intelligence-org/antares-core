//! Who owns an inline @context (ETSI GS CIM 009 V1.9.1 clauses 5.13.1, 5.5.4, 5.5.6): its request,
//! until it has been processed without error. Only then is it shared, document and record together;
//! a refused request leaves neither, an entry that exists stays as it was, and a context that is
//! used after its entry was deleted is shared again. Synthetic contexts, remote loading off,
//! in-process router, no socket.

use super::implicit_context_state_tests::{
    API, catalog, coach, exchange, implicit, invalid, send, setup, subscription, valid,
};
use crate::ld::Ld;
use crate::ld::loader::Kind;
use axum::http::StatusCode;
use serde_json::{Value, json};

/// A document the broker does not hold, until a test registers it.
const DEPOT: &str = "https://contexts.example.invalid/depot.jsonld";

/// Names DEPOT, and remote loading is off.
fn naming_depot() -> Value {
    json!([DEPOT, {"seats": "https://example.org/coach#seats"}])
}

/// Whether the loader holds a document, and whether it holds a record, for the context.
fn shared(ld: &Ld, context: &Value) -> (bool, bool) {
    let key = ld.context(Some(context)).unwrap().key;
    (ld.loader().get(&key).is_some(), ld.loader().stored(&key).is_some())
}

/// Every operation that carries a context, refused for it, leaves nothing of it.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_context_leaves_neither_document_nor_record() {
    let (app, ld) = setup();
    let before = catalog(&app).await;
    for (context, status) in [(invalid(), StatusCode::BAD_REQUEST), (naming_depot(), StatusCode::GATEWAY_TIMEOUT)] {
        let query = json!({"type": "Query", "entities": [{"id": "urn:ngsi-ld:Coach:none"}], "@context": context});
        for (uri, body) in [
            ("entities", coach(1, context.clone())),
            ("subscriptions", subscription("urn:ngsi-ld:Subscription:co-1", context.clone())),
            ("csourceSubscriptions", subscription("urn:ngsi-ld:Subscription:co-2", context.clone())),
            ("entityOperations/query?local=true", query.clone()),
            ("entityMaps?local=true", query),
        ] {
            let (got, problem) = send(&app, "POST", &format!("{API}/{uri}"), Some(body)).await;
            assert_eq!(got, status, "{uri} {context}: {problem}");
            assert_eq!(shared(&ld, &context), (false, false), "{uri} {context}");
        }
        let batch = json!([coach(2, context.clone())]);
        let (got, _) = send(&app, "POST", &format!("{API}/entityOperations/create"), Some(batch)).await;
        assert_ne!(got, StatusCode::CREATED);
        assert_eq!(shared(&ld, &context), (false, false), "batch {context}");
    }
    assert_eq!(catalog(&app).await, before);
}

/// Building a context shares nothing; processing it shares the document it was processed from.
#[tokio::test(flavor = "multi_thread")]
async fn a_context_is_shared_when_it_has_been_processed() {
    let (app, ld) = setup();
    let ctx = ld.context(Some(&valid())).unwrap();
    assert_eq!(shared(&ld, &valid()), (false, false));
    assert_eq!(implicit(&app).await, json!([]));
    ld.check(&ctx).await.unwrap();
    assert_eq!(shared(&ld, &valid()), (true, true));
    assert_eq!(ld.loader().get(&ctx.key), Some(json!({"@context": ctx.body_value()})));

    // The same entries, in another request, are the same entry, with its creation time.
    let listed = implicit(&app).await;
    let (status, problem) = send(&app, "POST", &format!("{API}/entities"), Some(coach(1, valid()))).await;
    assert_eq!(status, StatusCode::CREATED, "{problem}");
    assert_eq!(implicit(&app).await, listed);
    assert_eq!(listed.as_array().map(Vec::len), Some(1));
}

/// Requests with different contexts do not affect each other, also when they run together.
#[tokio::test(flavor = "multi_thread")]
async fn independent_requests_own_their_contexts() {
    let (app, ld) = setup();
    let other = json!({"depot": "https://example.org/coach#depot"});
    let uri = format!("{API}/entities");
    let (first, refused, second) = tokio::join!(
        send(&app, "POST", &uri, Some(coach(1, valid()))),
        send(&app, "POST", &uri, Some(coach(2, invalid()))),
        send(&app, "POST", &uri, Some(coach(3, other.clone()))),
    );
    assert_eq!(first.0, StatusCode::CREATED, "{}", first.1);
    assert_eq!(refused.0, StatusCode::BAD_REQUEST, "{}", refused.1);
    assert_eq!(second.0, StatusCode::CREATED, "{}", second.1);
    assert_eq!(shared(&ld, &valid()), (true, true));
    assert_eq!(shared(&ld, &invalid()), (false, false));
    assert_eq!(shared(&ld, &other), (true, true));
    let listed = implicit(&app).await;
    assert_eq!(listed.as_array().map(Vec::len), Some(2), "{listed}");

    // A refusal leaves the entries of the others as they were.
    let (status, _) = send(&app, "POST", &uri, Some(coach(4, invalid()))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(implicit(&app).await, listed);
}

/// A context refused because a document it names was not held works once the document is.
#[tokio::test(flavor = "multi_thread")]
async fn a_context_that_becomes_available_is_shared_then() {
    let (app, ld) = setup();
    let uri = format!("{API}/entities");
    let (status, _) = send(&app, "POST", &uri, Some(coach(1, naming_depot()))).await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(shared(&ld, &naming_depot()), (false, false));
    ld.loader().insert(DEPOT, json!({"@context": {"depot": "https://example.org/coach#depot"}}));
    let (status, problem) = send(&app, "POST", &uri, Some(coach(1, naming_depot()))).await;
    assert_eq!(status, StatusCode::CREATED, "{problem}");
    assert_eq!(shared(&ld, &naming_depot()), (true, true));
}

/// The Link of a response resolves, also when a client deleted the entry since its last use.
#[tokio::test(flavor = "multi_thread")]
async fn a_context_used_after_its_entry_was_deleted_is_shared_again() {
    let (app, ld) = setup();
    let (status, problem) = send(&app, "POST", &format!("{API}/entities"), Some(coach(1, valid()))).await;
    assert_eq!(status, StatusCode::CREATED, "{problem}");
    let key = ld.context(Some(&valid())).unwrap().key;
    let uri = format!("{API}/jsonldContexts/{key}");
    assert_eq!(send(&app, "DELETE", &uri, None).await.0, StatusCode::NO_CONTENT);
    assert_eq!(shared(&ld, &valid()), (false, false));
    assert_eq!(send(&app, "GET", &uri, None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(shared(&ld, &valid()), (false, false), "GET shares nothing");

    let query = json!({"type": "Query", "entities": [{"type": "Coach"}], "@context": valid()});
    let (status, link, found) =
        exchange(&app, "POST", &format!("{API}/entityOperations/query?local=true"), Some(query)).await;
    assert_eq!((status, found.as_array().map(Vec::len)), (StatusCode::OK, Some(1)), "{found}");
    let (status, served) = send(&app, "GET", &link.unwrap(), None).await;
    assert_eq!((status, &served["@context"][0]), (StatusCode::OK, &valid()));
}

/// A processed context whose entry alone was removed is shared again by its next use.
#[tokio::test(flavor = "multi_thread")]
async fn a_processed_context_is_shared_again_by_its_next_use() {
    let (_, ld) = setup();
    let ctx = ld.context(Some(&valid())).unwrap();
    ld.check(&ctx).await.unwrap();
    assert!(ld.loader().remove(&ctx.key).is_some());
    assert_eq!(ld.expand_term("seats", &ctx).await.unwrap(), "https://example.org/coach#seats");
    assert_eq!(shared(&ld, &valid()), (true, true));
}

/// A single IRI is named by itself: it is processed, but never shared under a key of the broker.
#[tokio::test(flavor = "multi_thread")]
async fn a_single_iri_is_never_shared() {
    let (app, ld) = setup();
    ld.loader().insert(DEPOT, json!({"@context": {"depot": "https://example.org/coach#depot"}}));
    let ctx = ld.context(Some(&json!(DEPOT))).unwrap();
    assert_eq!(ld.expand_term("depot", &ctx).await.unwrap(), "https://example.org/coach#depot");
    assert_eq!(shared(&ld, &json!(DEPOT)), (false, false));
    assert_eq!(implicit(&app).await, json!([]));
}

/// Publishing keeps an entry that exists, document and record; removal takes both.
#[test]
fn publishing_keeps_an_existing_entry() {
    let ld = Ld::new(false, std::time::Duration::from_secs(1), 1).unwrap();
    let (id, loader) = ("urn:antares:ctx:co", ld.loader());
    loader.publish(id, json!({"@context": valid()}), Kind::ImplicitlyCreated, "2026-01-01T00:00:00Z");
    loader.publish(id, json!({"@context": {}}), Kind::ImplicitlyCreated, "2026-02-01T00:00:00Z");
    assert_eq!(loader.get(id), Some(json!({"@context": valid()})));
    assert_eq!(loader.stored(id).map(|s| s.created_at), Some("2026-01-01T00:00:00Z".to_string()));
    assert!(loader.remove(id).is_some());
    assert_eq!((loader.get(id), loader.stored(id)), (None, None));
}
