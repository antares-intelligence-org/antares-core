//! The @context of a stored subscription in the catalog (ETSI GS CIM 009 V1.9.1 clauses 5.13.1,
//! 5.13.4, 5.13.5): only a start shares it as accepted, without processing it, so that URLs handed
//! out before a restart resolve; reading, updating and notifying share it only after processing.
//! An entry serves bytes: it does not say that the documents its @context names are still held.
//! Ordinary operations on synthetic contexts, remote loading off, notifications captured in
//! process (crate::delivery_capture), no socket.

use super::implicit_context_state_tests::{API, File, coach, implicit, path, send, setup, subscription, valid};
use crate::delivery_capture;
use crate::ld::CORE_CONTEXT_URL;
use crate::subs;
use axum::http::StatusCode;
use serde_json::{Value, json};
use std::time::Duration;

const SUB: &str = "urn:ngsi-ld:Subscription:st-1";
const SOURCE: &str = "urn:ngsi-ld:Subscription:st-2";

async fn create(app: &crate::http::App, collection: &str, body: Value) {
    let (status, problem) = send(app, "POST", &format!("{API}/{collection}"), Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{collection}: {problem}");
}

/// PATCHes `members`, written in the core context.
async fn patch(app: &crate::http::App, collection: &str, id: &str, mut members: Value) -> StatusCode {
    members["@context"] = json!([CORE_CONTEXT_URL]);
    send(app, "PATCH", &format!("{API}/{collection}/{id}"), Some(members)).await.0
}

async fn read(app: &crate::http::App) -> (StatusCode, Value) {
    send(app, "GET", &format!("{API}/subscriptions/{SUB}"), None).await
}

/// Deletes the only ImplicitlyCreated entry and returns its path.
async fn delete_entry(app: &crate::http::App) -> String {
    let listed = implicit(app).await;
    assert_eq!(listed.as_array().map(Vec::len), Some(1), "{listed}");
    let uri = format!("{API}/jsonldContexts/{}", listed[0]["localId"].as_str().unwrap());
    assert_eq!(send(app, "DELETE", &uri, None).await.0, StatusCode::NO_CONTENT);
    assert_eq!(implicit(app).await, json!([]));
    uri
}

/// A member that holds a name, written as a full IRI, so that it is translated.
fn naming() -> Value {
    json!({"watchedAttributes": ["https://example.org/coach#seats"]})
}

/// After a reopen the URL resolves before anything uses the subscription, and using the
/// subscription keeps the restored entry as it is.
#[tokio::test(flavor = "multi_thread")]
async fn a_restored_entry_is_kept_by_ordinary_use() {
    let file = File::new("stored-kept");
    let (app, ld) = file.start();
    create(&app, "subscriptions", subscription(SUB, valid())).await;
    let url = path(read(&app).await.1["jsonldContext"].as_str().unwrap());
    let (_, accepted) = send(&app, "GET", &url, None).await;

    drop((app, ld));
    let (app, _) = file.start();
    let restored = implicit(&app).await;
    assert_eq!(send(&app, "GET", &url, None).await, (StatusCode::OK, accepted));
    let (status, shown) = read(&app).await;
    assert_eq!((status, path(shown["jsonldContext"].as_str().unwrap())), (StatusCode::OK, url));
    assert_eq!(patch(&app, "subscriptions", SUB, json!({"isActive": false})).await, StatusCode::NO_CONTENT);
    assert_eq!(patch(&app, "subscriptions", SUB, naming()).await, StatusCode::NO_CONTENT);
    assert_eq!(implicit(&app).await, restored);
}

/// A client deleted the entry. An update that does not use the context shares nothing; one that
/// does, and a read, share it again, and the URL a read names resolves.
#[tokio::test(flavor = "multi_thread")]
async fn reads_and_updates_share_a_context_they_processed() {
    let (app, _) = setup();
    create(&app, "subscriptions", subscription(SUB, valid())).await;
    delete_entry(&app).await;
    assert_eq!(patch(&app, "subscriptions", SUB, json!({"isActive": false})).await, StatusCode::NO_CONTENT);
    assert_eq!(implicit(&app).await, json!([]));
    assert_eq!(patch(&app, "subscriptions", SUB, naming()).await, StatusCode::NO_CONTENT);
    delete_entry(&app).await;

    let (status, shown) = read(&app).await;
    assert_eq!((status, &shown["watchedAttributes"]), (StatusCode::OK, &naming()["watchedAttributes"]));
    let (status, served) = send(&app, "GET", &path(shown["jsonldContext"].as_str().unwrap()), None).await;
    assert_eq!((status, &served["@context"][0]), (StatusCode::OK, &valid()));
}

/// The Link of a notification resolves, also when a client deleted the entry before it.
#[tokio::test(flavor = "multi_thread")]
async fn a_notification_names_a_resolvable_context() {
    let (app, _) = setup();
    let endpoint = format!("http://stored-{}.capture.invalid/n", uuid::Uuid::new_v4().simple());
    let mut body = subscription(SUB, valid());
    body["notification"]["endpoint"]["uri"] = json!(endpoint);
    create(&app, "subscriptions", body).await;
    let uri = delete_entry(&app).await;
    create(&app, "entities", coach(1, json!([CORE_CONTEXT_URL]))).await;
    let mut delivered = Vec::new();
    for _ in 0..200 {
        delivered = delivery_capture::take(&endpoint);
        if !delivered.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(delivered.len(), 1);
    let link = delivered[0].headers.iter().find(|(name, _)| name == "link").map(|(_, value)| value.clone()).unwrap();
    assert!(link.contains(&uri), "{link}");
    let (status, served) = send(&app, "GET", &uri, None).await;
    assert_eq!((status, &served["@context"][0]), (StatusCode::OK, &valid()));
}

/// A client deleted the hosted document a subscription's context names, and then the entry. The
/// operations that need the context are refused and share nothing. After a reopen the entry serves
/// the accepted bytes again, and the subscription still cannot be read.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_use_shares_nothing_and_a_reopen_serves_the_accepted_bytes() {
    let file = File::new("stored-refused");
    let (app, ld) = file.start();
    create(&app, "jsonldContexts", json!({"@context": {"depot": "https://example.org/coach#depot"}})).await;
    let (_, hosted) = send(&app, "GET", &format!("{API}/jsonldContexts?kind=Hosted&details=true"), None).await;
    let hosted = format!("{API}/jsonldContexts/{}", hosted[0]["localId"].as_str().unwrap());
    let context = json!([format!("http://broker.example.invalid{hosted}"), valid()]);
    create(&app, "subscriptions", subscription(SUB, context.clone())).await;
    create(&app, "csourceSubscriptions", subscription(SOURCE, context.clone())).await;
    assert_eq!(read(&app).await.0, StatusCode::OK);

    assert_eq!(send(&app, "DELETE", &hosted, None).await.0, StatusCode::NO_CONTENT);
    let uri = delete_entry(&app).await;
    let (status, problem) = read(&app).await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{problem}");
    assert_eq!(patch(&app, "subscriptions", SUB, naming()).await, StatusCode::GATEWAY_TIMEOUT);
    let inactive = json!({"isActive": false});
    assert_eq!(patch(&app, "csourceSubscriptions", SOURCE, inactive.clone()).await, StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(patch(&app, "subscriptions", SUB, inactive).await, StatusCode::NO_CONTENT);
    assert_eq!(implicit(&app).await, json!([]));
    assert_eq!(send(&app, "GET", &uri, None).await.0, StatusCode::NOT_FOUND);

    drop((app, ld));
    let (app, _) = file.start();
    let (status, served) = send(&app, "GET", &uri, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(served, json!({"@context": [context[0], context[1], CORE_CONTEXT_URL]}));
    let restored = implicit(&app).await;
    assert_eq!(restored.as_array().map(Vec::len), Some(1));
    assert_eq!(read(&app).await.0, StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(implicit(&app).await, restored);
}

/// The check before a read follows what the representation shows, whatever the stored value is.
#[test]
fn the_served_context_is_shown_only_without_a_stored_one() {
    let url = "http://broker.example.invalid/ngsi-ld/v1/jsonldContexts/urn:antares:ctx:st";
    for stored in [None, Some(json!(CORE_CONTEXT_URL)), Some(Value::Null)] {
        let mut sub = subscription(SUB, valid());
        if let Some(value) = &stored {
            sub["jsonldContext"] = value.clone();
        }
        let sub = sub.as_object().unwrap();
        let shown = subs::public_view(sub, Some(url.to_string()), false).get("jsonldContext").cloned();
        assert_eq!(subs::shows_served_context(sub), shown == Some(json!(url)), "{stored:?}");
        assert_eq!(shown, stored.or(Some(json!(url))));
    }
}

/// A read of a subscription without names processes its context only to name its URL. With a
/// stored jsonldContext that one is shown, and the context is not needed. Translating a name
/// processes the context in either case.
#[tokio::test(flavor = "multi_thread")]
async fn a_read_processes_a_context_only_to_name_or_translate() {
    for (explicit, named, processed) in
        [(true, false, false), (true, true, true), (false, false, true), (false, true, true)]
    {
        let (app, _) = setup();
        let mut body = subscription(SUB, valid());
        if explicit {
            body["jsonldContext"] = json!(CORE_CONTEXT_URL);
        }
        create(&app, "subscriptions", body).await;
        if !named {
            assert_eq!(patch(&app, "subscriptions", SUB, json!({"entities": []})).await, StatusCode::NO_CONTENT);
        }
        let uri = delete_entry(&app).await;
        let case = format!("explicit {explicit}, named {named}");
        let (status, shown) = read(&app).await;
        assert_eq!(status, StatusCode::OK, "{case}: {shown}");
        let url = path(shown["jsonldContext"].as_str().unwrap());
        assert_eq!(url, if explicit { CORE_CONTEXT_URL.to_string() } else { uri.clone() }, "{case}");
        let (status, served) = send(&app, "GET", &uri, None).await;
        match processed {
            true => assert_eq!((status, &served["@context"][0]), (StatusCode::OK, &valid()), "{case}"),
            false => assert_eq!(status, StatusCode::NOT_FOUND, "{case}"),
        }
        assert_eq!(implicit(&app).await.as_array().map(Vec::len), Some(usize::from(processed)), "{case}");
    }
}
