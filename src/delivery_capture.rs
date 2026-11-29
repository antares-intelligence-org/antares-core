//! Test-only delivery capture: a notification whose endpoint host ends in `.capture.invalid`
//! (the reserved `.invalid` top-level domain, RFC 6761, which never resolves) is recorded here
//! with its final headers and body instead of being sent, and counts as delivered, so the
//! subscription's bookkeeping runs as for a real 2xx. No socket is opened. Compiled only for
//! tests; a release build sends every notification as before.

use serde_json::Value;
use std::sync::Mutex;

/// One captured notification request.
#[derive(Debug, Clone)]
pub struct Delivery {
    pub uri: String,
    pub headers: Vec<(String, String)>,
    pub body: Value,
}

static DELIVERIES: Mutex<Vec<Delivery>> = Mutex::new(Vec::new());

/// Whether a notification to `uri` is captured rather than sent.
pub fn intercepts(uri: &str) -> bool {
    reqwest::Url::parse(uri).ok().and_then(|u| u.host_str().map(|h| h.ends_with(".capture.invalid"))) == Some(true)
}

/// Records a built request.
pub fn record(request: reqwest::Request) {
    let headers = request
        .headers()
        .iter()
        .map(|(k, v)| (k.as_str().to_string(), v.to_str().unwrap_or_default().to_string()))
        .collect();
    let body =
        request.body().and_then(|b| b.as_bytes()).and_then(|b| serde_json::from_slice(b).ok()).unwrap_or(Value::Null);
    let delivery = Delivery { uri: request.url().to_string(), headers, body };
    DELIVERIES.lock().unwrap_or_else(|e| e.into_inner()).push(delivery);
}

/// Removes and returns the captured notifications whose URI starts with `prefix` (tests running
/// in parallel use distinct hosts).
pub fn take(prefix: &str) -> Vec<Delivery> {
    let mut all = DELIVERIES.lock().unwrap_or_else(|e| e.into_inner());
    let (mine, rest): (Vec<_>, Vec<_>) = all.drain(..).partition(|d| d.uri.starts_with(prefix));
    *all = rest;
    mine
}
