//! The Content-Length precondition (ETSI GS CIM 009 V1.9.1 clause 6.3.4): a POST, PATCH or PUT on
//! an NGSI-LD route that comes without a Content-Length header is answered "just a 411 HTTP status
//! code (without any payload body)", and nothing is written. On the wire that is a chunked body or
//! no body at all; in process they are a body streamed with no size, which is what chunked framing
//! produces, and an empty body. The same requests with a length succeed; other methods, a declared
//! empty body (`Content-Length: 0`) and paths outside the routes are unaffected. One test serves
//! the router on loopback and sends the real HTTP/1.1 framings; the others use no socket.

use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::memory::MemoryStore;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;

const API: &str = "/ngsi-ld/v1";
const BUS: &str = "urn:ngsi-ld:Coach:len-1";

fn app() -> crate::http::App {
    let ld = Ld::new(false, std::time::Duration::from_secs(1), 2).unwrap();
    let state = AppState::new(
        ld,
        Arc::new(MemoryStore::in_memory()),
        "http://broker.example.invalid".into(),
        Limits::default(),
        false,
    );
    crate::http::app(state)
}

#[derive(Clone, Copy)]
enum Framing {
    /// No Content-Length and a body of unknown size (chunked on the wire).
    Undeclared,
    /// No Content-Length and no body (neither header on the wire).
    Absent,
    /// A Content-Length header and a body of that size.
    Declared,
}

struct Reply {
    status: StatusCode,
    text: String,
    content_type: Option<String>,
    tenant: Option<String>,
}

async fn send(app: &crate::http::App, method: &str, uri: &str, body: Option<&Value>, framing: Framing) -> Reply {
    send_with(app, method, uri, body, framing, None).await
}

async fn send_with(
    app: &crate::http::App,
    method: &str,
    uri: &str,
    body: Option<&Value>,
    framing: Framing,
    tenant: Option<&str>,
) -> Reply {
    let text = body.map(Value::to_string).unwrap_or_default();
    let mut request = Request::builder().method(method).uri(uri).header("Accept", "application/json");
    if body.is_some() {
        request = request.header("Content-Type", "application/json");
    }
    if let Some(tenant) = tenant {
        request = request.header("NGSILD-Tenant", tenant);
    }
    let body = match framing {
        Framing::Undeclared => Body::from_stream(Body::from(text).into_data_stream()),
        Framing::Absent => Body::empty(),
        Framing::Declared => {
            request = request.header("Content-Length", text.len());
            Body::from(text)
        }
    };
    let response = app.clone().oneshot(request.body(body).unwrap()).await.unwrap();
    let header = |name: &str| response.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_string);
    let (content_type, tenant) = (header("Content-Type"), header("NGSILD-Tenant"));
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    Reply { status, text: String::from_utf8_lossy(&bytes).into_owned(), content_type, tenant }
}

fn p(value: Value) -> Value {
    json!({"type": "Property", "value": value})
}

/// Each write of the NGSI-LD API the broker routes, with an ordinary body and its success code.
fn writes() -> Vec<(&'static str, String, Value, StatusCode)> {
    let one = format!("{API}/entities/{BUS}");
    vec![
        (
            "POST",
            format!("{API}/entities"),
            json!({"id": "urn:ngsi-ld:Coach:len-2", "type": "Coach", "seats": p(json!(50))}),
            StatusCode::CREATED,
        ),
        ("PATCH", format!("{one}/attrs"), json!({"seats": p(json!(51))}), StatusCode::NO_CONTENT),
        (
            "PUT",
            one.clone(),
            json!({"type": "Coach", "seats": p(json!(52)), "depot": p(json!("north"))}),
            StatusCode::NO_CONTENT,
        ),
        ("POST", format!("{one}/attrs"), json!({"wheelchair": p(json!(true))}), StatusCode::NO_CONTENT),
        ("PATCH", format!("{one}/attrs/seats"), p(json!(53)), StatusCode::NO_CONTENT),
        ("PATCH", one.clone(), json!({"seats": p(json!(54))}), StatusCode::NO_CONTENT),
        (
            "POST",
            format!("{API}/entityOperations/create"),
            json!([{"id": "urn:ngsi-ld:Coach:len-3", "type": "Coach"}]),
            StatusCode::CREATED,
        ),
        (
            "POST",
            format!("{API}/entityOperations/query"),
            json!({"type": "Query", "entities": [{"type": "Coach"}]}),
            StatusCode::OK,
        ),
        (
            "POST",
            format!("{API}/jsonldContexts"),
            json!({"@context": {"seats": "https://example.org/coach#seats"}}),
            StatusCode::CREATED,
        ),
    ]
}

/// What the writes above could change.
async fn state(app: &crate::http::App) -> Vec<(StatusCode, String)> {
    let mut out = Vec::new();
    for uri in [
        format!("{API}/entities/{BUS}"),
        format!("{API}/entities/urn:ngsi-ld:Coach:len-2"),
        format!("{API}/entities/urn:ngsi-ld:Coach:len-3"),
        format!("{API}/jsonldContexts?kind=Hosted"),
    ] {
        let reply = send(app, "GET", &uri, None, Framing::Declared).await;
        out.push((reply.status, reply.text));
    }
    out
}

async fn seeded() -> crate::http::App {
    let app = app();
    let bus = json!({"id": BUS, "type": "Coach", "seats": p(json!(49)), "depot": p(json!("south"))});
    assert_eq!(
        send(&app, "POST", &format!("{API}/entities"), Some(&bus), Framing::Declared).await.status,
        StatusCode::CREATED
    );
    app
}

#[tokio::test(flavor = "multi_thread")]
async fn a_write_without_a_declared_length_is_just_411_and_changes_nothing() {
    let app = seeded().await;
    let before = state(&app).await;
    for (method, uri, body, _) in writes() {
        let reply = send(&app, method, &uri, Some(&body), Framing::Undeclared).await;
        assert_eq!(reply.status, StatusCode::LENGTH_REQUIRED, "{method} {uri}: {}", reply.text);
        assert_eq!((reply.text.as_str(), reply.content_type), ("", None), "{method} {uri}: no payload body");
    }
    assert_eq!(state(&app).await, before, "nothing was written");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_same_writes_with_a_length_succeed() {
    let app = seeded().await;
    for (method, uri, body, code) in writes() {
        let reply = send(&app, method, &uri, Some(&body), Framing::Declared).await;
        assert_eq!(reply.status, code, "{method} {uri}: {}", reply.text);
    }
}

/// The literal 6.3.4 case: no Content-Length header and no body. Every NGSI-LD write needs a body
/// (cardinality 1 in clause 6), and the precondition comes first, so the answer is just 411.
#[tokio::test(flavor = "multi_thread")]
async fn a_write_with_neither_a_length_nor_a_body_is_just_411_and_changes_nothing() {
    let app = seeded().await;
    let before = state(&app).await;
    for (method, uri, _, _) in writes() {
        let reply = send(&app, method, &uri, None, Framing::Absent).await;
        assert_eq!(reply.status, StatusCode::LENGTH_REQUIRED, "{method} {uri}: {}", reply.text);
        assert_eq!((reply.text.as_str(), reply.content_type), ("", None), "{method} {uri}: no payload body");
    }
    assert_eq!(state(&app).await, before, "nothing was written");
}

#[tokio::test(flavor = "multi_thread")]
async fn other_methods_a_declared_empty_body_and_other_paths_are_unaffected() {
    let app = seeded().await;
    // GET and DELETE are outside the precondition, with a body of unknown size or none at all.
    for framing in [Framing::Undeclared, Framing::Absent] {
        let get = send(&app, "GET", &format!("{API}/entities/{BUS}"), None, framing).await;
        assert_eq!(get.status, StatusCode::OK);
    }
    let delete = send(&app, "DELETE", &format!("{API}/entities/{BUS}"), None, Framing::Undeclared).await;
    assert_eq!(delete.status, StatusCode::NO_CONTENT);
    // `Content-Length: 0` declares the length, so the operation answers (a body is needed).
    let empty = send(&app, "POST", &format!("{API}/entities"), None, Framing::Declared).await;
    assert_eq!(empty.status, StatusCode::BAD_REQUEST, "{}", empty.text);
    // Paths that are not NGSI-LD resources keep their answers.
    let probe = json!({"probe": 1});
    let health = send(&app, "POST", "/health", Some(&probe), Framing::Undeclared).await;
    assert_eq!(health.status, StatusCode::METHOD_NOT_ALLOWED);
    let unknown = send(&app, "POST", &format!("{API}/noSuchResource"), Some(&probe), Framing::Undeclared).await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
    // A method an NGSI-LD route does not serve keeps its 405, and an unsupported /info resource its
    // 422 OperationNotSupported: neither is a write operation, so the precondition does not come first.
    for framing in [Framing::Undeclared, Framing::Absent] {
        for uri in [format!("{API}/types"), format!("{API}/entities/{BUS}/attrs")] {
            let put = send(&app, "PUT", &uri, Some(&probe), framing).await;
            assert_eq!(put.status, StatusCode::METHOD_NOT_ALLOWED, "PUT {uri}: {}", put.text);
        }
        let info = send(&app, "POST", &format!("{API}/info/notOffered"), Some(&probe), framing).await;
        assert_eq!(info.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", info.text);
    }
}

/// Clause 6.3.14 still holds on the 411: the Tenant named by the request is named in the response.
#[tokio::test(flavor = "multi_thread")]
async fn the_411_names_the_tenant() {
    let app = app();
    let body = json!({"id": "urn:ngsi-ld:Coach:len-4", "type": "Coach"});
    let reply =
        send_with(&app, "POST", &format!("{API}/entities"), Some(&body), Framing::Undeclared, Some("len-tenant")).await;
    assert_eq!((reply.status, reply.tenant.as_deref()), (StatusCode::LENGTH_REQUIRED, Some("len-tenant")));
}

/// The same rule on a real HTTP/1.1 connection: the router served on loopback as the broker serves
/// it. A write with neither a length nor a body, and a chunked write, get just 411; a declared
/// empty body and a sized write reach the operation. All four framings are valid HTTP/1.1.
#[tokio::test(flavor = "multi_thread")]
async fn on_the_wire_a_write_without_content_length_is_just_411() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let app = app();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let service = axum::ServiceExt::<axum::extract::Request>::into_make_service(app.clone());
    tokio::spawn(async move { axum::serve(listener, service).await.unwrap() });
    let exchange = move |framing: String, body: String| async move {
        let head = format!(
            "POST {API}/entities HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\n\
             Connection: close\r\n{framing}\r\n"
        );
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        stream.write_all(format!("{head}{body}").as_bytes()).await.unwrap();
        let mut reply = Vec::new();
        let read = stream.read_to_end(&mut reply);
        tokio::time::timeout(std::time::Duration::from_secs(10), read).await.unwrap().unwrap();
        let reply = String::from_utf8_lossy(&reply).into_owned();
        let (head, body) = reply.split_once("\r\n\r\n").unwrap_or((reply.as_str(), ""));
        let status = head.split(' ').nth(1).unwrap_or_default().to_string();
        (status, head.to_ascii_lowercase().contains("\r\ncontent-type:"), body.to_string())
    };
    let entity = |n: u8| json!({"id": format!("urn:ngsi-ld:Coach:len-w{n}"), "type": "Coach"}).to_string();

    let bare = exchange(String::new(), String::new()).await;
    assert_eq!(bare, ("411".into(), false, String::new()), "neither Content-Length nor a body");
    let chunk = entity(1);
    let chunked =
        exchange("Transfer-Encoding: chunked\r\n".into(), format!("{:x}\r\n{chunk}\r\n0\r\n\r\n", chunk.len())).await;
    assert_eq!(chunked, ("411".into(), false, String::new()), "chunked, no Content-Length");
    let declared_empty = exchange("Content-Length: 0\r\n".into(), String::new()).await;
    assert_eq!(declared_empty.0, "400", "Content-Length: 0 reaches the operation: {}", declared_empty.2);
    let sized = entity(2);
    let created = exchange(format!("Content-Length: {}\r\n", sized.len()), sized).await;
    assert_eq!(created.0, "201", "{}", created.2);

    // The chunked write was not carried out; the sized one was.
    for (n, code) in [(1, StatusCode::NOT_FOUND), (2, StatusCode::OK)] {
        let uri = format!("{API}/entities/urn:ngsi-ld:Coach:len-w{n}");
        assert_eq!(send(&app, "GET", &uri, None, Framing::Declared).await.status, code, "len-w{n}");
    }
}
