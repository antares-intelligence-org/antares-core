//! Subscriptions (clause 5.8) and HTTP notifications (clause 5.8.6 / 7.2).
//!
//! A subscription is stored as the JSON the caller sent (compact form), plus broker-maintained
//! members: `status`, notification counters, and `_context` (the caller's `@context`
//! entries, used to compact notification payloads and never returned to clients).

use crate::error::{NgsiError, NgsiResult};
use crate::ld::{Ld, LdContext};
use crate::model::entity::{self, now_timestamp};
use crate::query::{self, EntityFilter, QuerySpec};
use crate::render::{self, RenderOptions};
use crate::store::{EntityStore, WriteSession};
use serde_json::{Map, Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicU64, AtomicUsize, Ordering},
};

pub const INTERNAL_CONTEXT: &str = "_context";
/// A member the broker sets when a subscription is created and never shows: it tells a
/// subscription from a later one created with the same id, so that the outcome of a delivery made
/// for one is never recorded on the other.
pub const GENERATION: &str = "_generation";

pub use crate::change::{ChangeEvent, ChangeKind};
use crate::change::{Diff, Triggers};

/// Validates a subscription payload and returns the document to store.
pub fn prepare(body: &Map<String, Value>, ctx: &LdContext, now: &str) -> NgsiResult<Map<String, Value>> {
    crate::sub_editions::check_write(body)?;
    let mut sub = body.clone();
    sub.remove("@context");
    let id = match sub.get("id") {
        Some(Value::String(id)) => id.clone(),
        Some(_) => return Err(NgsiError::bad_data("subscription id must be a string")),
        None => format!("urn:ngsi-ld:Subscription:{}", uuid::Uuid::new_v4()),
    };
    entity::validate_uri(&id)?;
    if sub.get("type").and_then(Value::as_str).is_some_and(|t| t != "Subscription") {
        return Err(NgsiError::bad_data("type must be Subscription"));
    }
    let entities = sub.get("entities").and_then(Value::as_array);
    if entities.is_some_and(|e| e.iter().any(|item| item.get("type").and_then(Value::as_str).is_none())) {
        return Err(NgsiError::bad_data("every entities member needs a type"));
    }
    crate::query::check_selector_ids(&sub)?;
    let watched = sub.get("watchedAttributes").and_then(Value::as_array);
    if entities.is_none_or(|e| e.is_empty()) && watched.is_none_or(|w| w.is_empty()) {
        return Err(NgsiError::bad_data("entities or watchedAttributes is required"));
    }
    validate_notification(sub.get("notification"))?;
    validate_members(&sub, now, true)?;
    Triggers::validate(sub.get("notificationTrigger"))?;
    if let Some(q) = sub.get("q").and_then(Value::as_str) {
        query::q::parse(q)?;
    }
    query::coerce::from_member(sub.get("expandValues"))?;
    sub.insert("id".into(), Value::String(id));
    sub.insert("type".into(), json!("Subscription"));
    sub.insert(INTERNAL_CONTEXT.into(), Value::Array(ctx.user.clone()));
    sub.insert(GENERATION.into(), json!(uuid::Uuid::new_v4().simple().to_string()));
    sub.insert("createdAt".into(), json!(now));
    sub.insert("modifiedAt".into(), json!(now));
    if let Some(Value::Object(notification)) = sub.get_mut("notification") {
        notification.entry("format").or_insert(json!("normalized"));
        // timesSent, timesFailed and status appear with the first delivery attempt: the counters
        // are greater than 0 and status reports the last attempt (Table 5.2.14-1).
        for key in NOTIFICATION_STATE {
            notification.remove(key);
        }
    }
    Ok(sub)
}

/// Members the broker keeps in `notification` itself (5.2.14); a client cannot set them.
const NOTIFICATION_STATE: [&str; 6] =
    ["timesSent", "timesFailed", "lastNotification", "lastSuccess", "lastFailure", "status"];

fn names(value: Option<&Value>) -> Vec<&str> {
    value.and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default()
}

/// Restrictions of 5.2.12 and 5.2.14 checked at creation and after an update (5.8.1.4, 5.8.2.4):
/// expiresAt not in the past, jsonldContext a URI, and pick, omit and attributes not combined
/// (attributes is a deprecated synonym of pick; an entity member cannot be both picked and omitted).
fn validate_members(sub: &Map<String, Value>, now: &str, expiry_given: bool) -> NgsiResult<()> {
    if sub.get("watchedAttributes").is_some_and(|w| w.as_array().is_none_or(Vec::is_empty)) {
        return Err(NgsiError::bad_data("watchedAttributes must be a non-empty array (Table 5.2.12-1)"));
    }
    // Table 5.2.12-1: both are numbers greater than 0, and a timeInterval excludes
    // watchedAttributes and throttling.
    for key in ["timeInterval", "throttling"] {
        if sub.get(key).is_some_and(|v| v.as_f64().is_none_or(|n| n <= 0.0)) {
            return Err(NgsiError::bad_data(format!("{key} must be a number greater than 0 (Table 5.2.12-1)")));
        }
    }
    if sub.contains_key("timeInterval") && (sub.contains_key("watchedAttributes") || sub.contains_key("throttling")) {
        return Err(NgsiError::bad_data(
            "timeInterval cannot be combined with watchedAttributes or throttling (Table 5.2.12-1)",
        ));
    }
    if let Some(expires) = sub.get("expiresAt").filter(|_| expiry_given) {
        let at = expires
            .as_str()
            .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
            .ok_or_else(|| NgsiError::bad_data("expiresAt must be a DateTime"))?;
        let now = chrono::DateTime::parse_from_rfc3339(now).map_err(|e| NgsiError::internal(e.to_string()))?;
        if at < now {
            return Err(NgsiError::bad_data("expiresAt is in the past (5.8.1.4)"));
        }
    }
    if let Some(d) = sub.get("datasetId") {
        let items = d.as_array().ok_or_else(|| NgsiError::bad_data("datasetId must be an array of URIs"))?;
        crate::http::entities::datasets(items.iter().map(|v| v.as_str().unwrap_or_default()))?;
    }
    if let Some(lang) = sub.get("lang") {
        crate::lang::LangFilter::parse(lang.as_str().ok_or_else(|| NgsiError::bad_data("lang must be a string"))?)?;
    }
    if let Some(context) = sub.get("jsonldContext") {
        let url = context.as_str().ok_or_else(|| NgsiError::bad_data("jsonldContext must be a URI"))?;
        entity::validate_uri(url).map_err(|_| NgsiError::bad_data(format!("jsonldContext is not a URI: {url}")))?;
    }
    let notification = sub.get("notification");
    notification_join(notification)?;
    if let Some(accept) = notification.and_then(|n| n.get("endpoint")).and_then(|e| e.get("accept"))
        && !accept.as_str().is_some_and(|a| NOTIFICATION_MEDIA.contains(&a))
    {
        return Err(NgsiError::bad_data(format!(
            "notification.endpoint.accept must be one of {} (Table 5.2.15-1)",
            NOTIFICATION_MEDIA.join(", ")
        )));
    }
    let pick = names(notification.and_then(|n| n.get("pick")));
    let omit = names(notification.and_then(|n| n.get("omit")));
    let attributes = notification.and_then(|n| n.get("attributes"));
    if attributes.is_some() && (!pick.is_empty() || !omit.is_empty()) {
        return Err(NgsiError::bad_data("notification.attributes cannot be combined with pick or omit"));
    }
    if let Some(both) = pick.iter().find(|p| omit.contains(p)) {
        return Err(NgsiError::bad_data(format!("{both} is both picked and omitted")));
    }
    Ok(())
}

fn validate_notification(notification: Option<&Value>) -> NgsiResult<()> {
    let notification =
        notification.and_then(Value::as_object).ok_or_else(|| NgsiError::bad_data("notification is required"))?;
    let uri = notification
        .get("endpoint")
        .and_then(|e| e.get("uri"))
        .and_then(Value::as_str)
        .ok_or_else(|| NgsiError::bad_data("notification.endpoint.uri is required"))?;
    entity::validate_uri(uri)?;
    if notification.get("showChanges").and_then(Value::as_bool) == Some(true)
        && matches!(notification.get("format").and_then(Value::as_str), Some("keyValues" | "simplified"))
    {
        return Err(NgsiError::bad_data("showChanges cannot be true with the keyValues format (clause 5.2.14)"));
    }
    if let Some(format) = notification.get("format").and_then(Value::as_str)
        && !matches!(format, "normalized" | "keyValues" | "concise" | "simplified")
    {
        return Err(NgsiError::bad_data(format!("unsupported notification format {format}")));
    }
    Ok(())
}

/// Applies a PATCH to a stored subscription (top-level members replace, `notification` merges).
pub fn patch(stored: &Map<String, Value>, body: &Map<String, Value>, now: &str) -> NgsiResult<Map<String, Value>> {
    crate::sub_editions::check_write(body)?;
    // Checked only when the fragment sends entities, so an update of a stored subscription is
    // never refused for a shape it already holds.
    crate::query::check_selector_ids(body)?;
    let mut out = stored.clone();
    for (key, value) in body {
        match key.as_str() {
            "type" if value.as_str() != Some("Subscription") => {
                return Err(NgsiError::bad_data("type must be Subscription (clause 5.2.12)"));
            }
            "@context" | "id" | "type" | INTERNAL_CONTEXT | GENERATION => {}
            "notification" => {
                // Partial update patch (5.5.8): the member is replaced, the broker's own state kept.
                let stored_state = out.get("notification").and_then(Value::as_object).cloned().unwrap_or_default();
                let mut replaced =
                    value.as_object().cloned().ok_or_else(|| NgsiError::bad_data("notification must be an object"))?;
                for key in NOTIFICATION_STATE {
                    replaced.remove(key);
                    if let Some(v) = stored_state.get(key) {
                        replaced.insert(key.into(), v.clone());
                    }
                }
                replaced.entry("format").or_insert(json!("normalized"));
                validate_notification(Some(&Value::Object(replaced.clone())))?;
                out.insert(key.clone(), Value::Object(replaced));
            }
            "notificationTrigger" => {
                Triggers::validate(Some(value))?;
                out.insert(key.clone(), value.clone());
            }
            "q" => {
                if let Some(q) = value.as_str() {
                    query::q::parse(q)?;
                }
                out.insert(key.clone(), value.clone());
            }
            "expandValues" => {
                query::coerce::from_member(Some(value))?;
                out.insert(key.clone(), value.clone());
            }
            _ => {
                out.insert(key.clone(), value.clone());
            }
        }
    }
    validate_members(&out, now, body.contains_key("expiresAt"))?;
    out.insert("modifiedAt".into(), json!(now));
    Ok(out)
}

pub fn status(sub: &Map<String, Value>) -> &'static str {
    status_at(sub, chrono::Utc::now())
}

/// The status of a subscription at the instant `now`.
pub fn status_at(sub: &Map<String, Value>, now: chrono::DateTime<chrono::Utc>) -> &'static str {
    let expired = sub
        .get("expiresAt")
        .and_then(Value::as_str)
        .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
        .is_some_and(|t| t < now);
    if expired {
        "expired"
    } else if sub.get("isActive").and_then(Value::as_bool) == Some(false) {
        "paused"
    } else {
        "active"
    }
}

/// The representation returned to clients.
/// The @context a stored subscription's names are written in.
pub fn stored_context(sub: &Map<String, Value>, ld: &Ld) -> NgsiResult<LdContext> {
    let entries = sub.get(INTERNAL_CONTEXT).and_then(Value::as_array).cloned().unwrap_or_default();
    ld.context_from_entries(&entries)
}

/// Re-expresses the names a subscription holds (entity types, watchedAttributes and
/// notification.attributes) from the @context `from` to the @context `to`: each name is expanded
/// with one and compacted with the other (clause 5.5.7), so that a name keeps its meaning when the
/// subscription is read, or patched, with another @context. A type selector keeps its operators
/// (clause 4.17).
pub async fn recontext(sub: &mut Map<String, Value>, ld: &Ld, from: &LdContext, to: &LdContext) -> NgsiResult<()> {
    if from.key == to.key {
        return Ok(());
    }
    let rename = async |name: &str| -> NgsiResult<String> {
        let iri = ld.expand_term(name, from).await?;
        ld.compact_iri(&iri, to).await
    };
    if let Some(Value::Array(selectors)) = sub.get_mut("entities") {
        for selector in selectors.iter_mut().filter_map(Value::as_object_mut) {
            let Some(types) = selector.get("type").and_then(Value::as_str).map(str::to_string) else { continue };
            let mut out = String::new();
            let mut name = String::new();
            for c in types.chars().chain(std::iter::once('\0')) {
                if matches!(c, ',' | ';' | '|' | '(' | ')' | '\0') {
                    if !name.trim().is_empty() {
                        out.push_str(&rename(name.trim()).await?);
                    }
                    name.clear();
                    if c != '\0' {
                        out.push(c);
                    }
                } else {
                    name.push(c);
                }
            }
            selector.insert("type".into(), json!(out));
        }
    }
    let lists: [(&str, Option<&str>); 2] = [("watchedAttributes", None), ("attributes", Some("notification"))];
    for (key, parent) in lists {
        let holder = match parent {
            Some(p) => sub.get_mut(p).and_then(Value::as_object_mut),
            None => Some(&mut *sub),
        };
        let Some(Value::Array(names)) = holder.and_then(|h| h.get_mut(key)) else { continue };
        for name in names.iter_mut() {
            if let Some(text) = name.as_str().map(str::to_string) {
                *name = json!(rename(&text).await?);
            }
        }
    }
    Ok(())
}

/// Whether a subscription's representation names the URL at which its own @context is served: a
/// stored jsonldContext is shown as it is instead.
pub fn shows_served_context(sub: &Map<String, Value>) -> bool {
    !sub.contains_key("jsonldContext")
}

pub fn public_view(
    sub: &Map<String, Value>,
    served_context_url: Option<String>,
    sys_attrs: bool,
) -> Map<String, Value> {
    let mut out: Map<String, Value> = sub
        .iter()
        .filter(|(k, _)| {
            !matches!(k.as_str(), INTERNAL_CONTEXT | GENERATION)
                && (sys_attrs || !matches!(k.as_str(), "createdAt" | "modifiedAt"))
        })
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    out.insert("status".into(), json!(status(sub)));
    if let Some(url) = served_context_url
        && shows_served_context(sub)
    {
        out.insert("jsonldContext".into(), json!(url));
    }
    out
}

struct Compiled {
    filter: EntityFilter,
    watched: Option<Vec<String>>,
    attrs: Option<Vec<String>>,
    pick: Option<crate::projection::Projection>,
    omit: Option<crate::projection::Projection>,
    lang: Option<crate::lang::LangFilter>,
    datasets: Option<Vec<String>>,
    join: Option<crate::join::Join>,
    ctx: LdContext,
}

async fn compile(sub: &Map<String, Value>, ld: &Ld) -> NgsiResult<Compiled> {
    let entries = sub.get(INTERNAL_CONTEXT).and_then(Value::as_array).cloned().unwrap_or_default();
    let ctx = ld.context_from_entries(&entries)?;
    let spec = QuerySpec::from_body(sub)?;
    let filter = query::compile(&spec, ld, &ctx).await?;
    let names = |key: &str, from: Option<&Value>| -> Vec<String> {
        from.and_then(|v| v.get(key))
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
            .unwrap_or_default()
    };
    let as_obj = Value::Object(sub.clone());
    let watched_names = names("watchedAttributes", Some(&as_obj));
    let attr_names = names("attributes", sub.get("notification"));
    let mut watched = Vec::new();
    for n in &watched_names {
        watched.push(ld.expand_term(n, &ctx).await?);
    }
    let mut attrs = Vec::new();
    for n in &attr_names {
        attrs.push(ld.expand_term(n, &ctx).await?);
    }
    let notification = sub.get("notification");
    let join = notification_join(notification)?;
    let mut projections = Vec::new();
    for key in ["pick", "omit"] {
        let items = names(key, notification);
        projections.push(match items.is_empty() {
            true => None,
            false => Some(crate::projection::compile(ld, &ctx, &items, join.is_some(), key == "omit").await?),
        });
    }
    let omit = projections.pop().flatten();
    let pick = projections.pop().flatten();
    // Notifications use the subscription's jsonldContext when it has one (5.8.1.4).
    let ctx = match sub.get("jsonldContext").and_then(Value::as_str) {
        Some(url) => ld.context(Some(&json!(url)))?,
        None => ctx,
    };
    Ok(Compiled {
        filter,
        watched: (!watched.is_empty()).then_some(watched),
        attrs: (!attrs.is_empty()).then_some(attrs),
        pick,
        omit,
        lang: sub.get("lang").and_then(Value::as_str).map(crate::lang::LangFilter::parse).transpose()?,
        datasets: match names("datasetId", Some(&as_obj)) {
            d if d.is_empty() => None,
            d => Some(crate::http::entities::datasets(d.iter().map(String::as_str))?),
        },
        join,
        ctx,
    })
}

/// Whether the endpoint's receiverInfo holds `Prefer: body=json` (clause 6.3.8).
fn receiver_prefers_body_json(endpoint: &Value) -> bool {
    let pairs = endpoint.get("receiverInfo").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    pairs.iter().any(|kv| {
        kv.get("key").and_then(Value::as_str).is_some_and(|k| k.eq_ignore_ascii_case("Prefer"))
            && kv.get("value").and_then(Value::as_str).is_some_and(|v| v.trim() == "body=json")
    })
}

/// Endpoint.accept (Table 5.2.15-1).
const NOTIFICATION_MEDIA: [&str; 3] = ["application/json", "application/ld+json", "application/geo+json"];

/// The `join` and `joinLevel` of NotificationParams (clause 5.2.14).
fn notification_join(notification: Option<&Value>) -> NgsiResult<Option<crate::join::Join>> {
    let member = |key: &str| notification.and_then(|n| n.get(key));
    let join = match member("join") {
        None => None,
        Some(Value::String(s)) => Some(s.as_str()),
        Some(_) => return Err(NgsiError::bad_data("notification.join must be a string")),
    };
    let level = match member("joinLevel") {
        None => None,
        Some(Value::Number(n)) => Some(n.to_string()),
        Some(_) => return Err(NgsiError::bad_data("notification.joinLevel must be a positive integer")),
    };
    crate::join::Join::from_params(join, level.as_deref())
}

/// Whether a change fires a subscription (5.8.6 with the triggers of 5.2.12). Watched attributes
/// narrow the attributes a modification must touch; an entity creation or deletion is matched
/// against the entity as created or as it was.
fn fires(event: &ChangeEvent, diff: &Diff, triggers: &Triggers, compiled: &Compiled) -> bool {
    let watched = |names: &mut dyn Iterator<Item = &String>| {
        let names: Vec<&String> = names.collect();
        match &compiled.watched {
            Some(w) => names.iter().any(|n| w.contains(n)),
            None => true,
        }
    };
    match event.kind {
        ChangeKind::Created => {
            let created = (triggers.entity_created || triggers.attribute_created)
                && watched(&mut entity::attribute_names(&event.after));
            created && compiled.filter.matches(&event.after)
        }
        ChangeKind::Deleted => {
            triggers.entity_deleted
                && watched(&mut entity::attribute_names(&event.after))
                && compiled.filter.matches(&event.after)
        }
        ChangeKind::Modified => {
            let relevant = triggers.relevant(diff);
            !relevant.is_empty() && watched(&mut relevant.into_iter()) && compiled.filter.matches(&event.after)
        }
    }
}

/// How a subscription's notifications render entities (clause 5.2.14).
fn render_options(notification: &Map<String, Value>, compiled: &Compiled) -> RenderOptions {
    let format = notification.get("format").and_then(Value::as_str);
    RenderOptions {
        attrs: compiled.attrs.clone(),
        sys_attrs: notification.get("sysAttrs").and_then(Value::as_bool).unwrap_or(false),
        key_values: matches!(format, Some("keyValues" | "simplified")),
        concise: format == Some("concise"),
        pick: compiled.pick.clone(),
        omit: compiled.omit.clone(),
        lang: compiled.lang.clone(),
        datasets: compiled.datasets.clone(),
        join: compiled.join,
    }
}

/// The order notifications keep: changes to one entity, and changes to one tenant's Context
/// Source registrations and subscriptions, are notified in the order they were committed.
#[derive(Clone, PartialEq, Eq, Hash)]
pub enum Lane {
    /// (tenant, entity id)
    Entity(String, String),
    /// tenant
    ContextSources(String),
}

/// A place in the notification queue, taken before any work for a change is built and given back
/// when that work ends, however it ends.
pub struct Admission {
    pending: Arc<AtomicUsize>,
}

impl Drop for Admission {
    fn drop(&mut self) {
        self.pending.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Clone)]
pub struct Notifier {
    ld: Ld,
    store: Arc<dyn EntityStore>,
    client: reqwest::Client,
    base_url: String,
    /// Bounds concurrent deliveries.
    deliveries: Arc<tokio::sync::Semaphore>,
    /// Change events accepted but not yet fully processed.
    pending: Arc<AtomicUsize>,
    queue_capacity: usize,
    /// Change events dropped because the queue was full (reported by /health and logged).
    dropped: Arc<AtomicU64>,
    /// When each throttled subscription last notified, by (tenant, subscription id).
    throttle: Arc<std::sync::Mutex<std::collections::HashMap<(String, String), std::time::Instant>>>,
    /// The broker's write gate (`AppState::write_gate`), taken around the delivery bookkeeping's
    /// read and write of a subscription, as every other subscription writer takes it.
    write_gate: Arc<tokio::sync::Mutex<()>>,
    /// Notification work, in commit order per lane (see [`crate::lanes`]).
    lanes: crate::lanes::Lanes<Lane>,
    /// Tests hold this (write) to keep queued notification work from starting.
    #[cfg(test)]
    pub(crate) hold: Arc<tokio::sync::RwLock<()>>,
    /// Tests move the notifier's clock forward by this many microseconds (see [`Notifier::now`]).
    #[cfg(test)]
    clock_offset: Arc<std::sync::atomic::AtomicI64>,
    /// What became of each delivery's outcome, in the order they were settled (tests read it).
    #[cfg(test)]
    outcomes: Arc<std::sync::Mutex<Vec<(String, Outcome)>>>,
}

/// What the delivery bookkeeping did with an outcome (kept for tests only).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// Recorded on the subscription the delivery was made for.
    Recorded,
    /// Not recorded: the subscription was deleted since.
    Gone,
    /// Not recorded: another subscription with the same id has replaced it.
    Replaced,
}

impl Notifier {
    pub fn new(
        ld: Ld,
        store: Arc<dyn EntityStore>,
        base_url: String,
        limits: &crate::config::Limits,
        write_gate: Arc<tokio::sync::Mutex<()>>,
    ) -> Self {
        let client = reqwest::Client::builder()
            .user_agent(concat!("antares-core/", env!("CARGO_PKG_VERSION")))
            .timeout(limits.notify_timeout)
            // Header names are case-insensitive (RFC 9110), but some receivers look them up by
            // exact case; title case is the HTTP/1.1 convention (Link, X-Custom-Key).
            .http1_title_case_headers()
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            ld,
            store,
            client,
            base_url,
            deliveries: Arc::new(tokio::sync::Semaphore::new(limits.notify_concurrency.max(1))),
            pending: Arc::new(AtomicUsize::new(0)),
            queue_capacity: limits.notify_queue,
            dropped: Arc::new(AtomicU64::new(0)),
            throttle: Arc::default(),
            write_gate,
            lanes: crate::lanes::Lanes::default(),
            #[cfg(test)]
            hold: Arc::default(),
            #[cfg(test)]
            clock_offset: Arc::default(),
            #[cfg(test)]
            outcomes: Arc::default(),
        }
    }

    /// The instant Context Source notification work is judged at. It is the system clock; tests
    /// move it forward (`advance_clock`) to pass an expiry without waiting for it.
    #[cfg(not(test))]
    pub fn now(&self) -> chrono::DateTime<chrono::Utc> {
        chrono::Utc::now()
    }

    #[cfg(test)]
    pub fn now(&self) -> chrono::DateTime<chrono::Utc> {
        chrono::Utc::now() + chrono::Duration::microseconds(self.clock_offset.load(Ordering::Acquire))
    }

    #[cfg(test)]
    pub(crate) fn advance_clock(&self, by: std::time::Duration) {
        let micros = i64::try_from(by.as_micros()).unwrap_or(i64::MAX);
        self.clock_offset.fetch_add(micros, Ordering::AcqRel);
    }

    /// Returns when no admitted notification work is left: every place in the queue has been
    /// given back, which happens only after that work's deliveries were answered and their
    /// outcomes settled (committed or left alone).
    #[cfg(test)]
    pub(crate) async fn drained(&self) {
        while self.pending.load(Ordering::Acquire) > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
    }

    #[cfg(test)]
    pub(crate) fn outcomes(&self) -> Vec<(String, Outcome)> {
        self.outcomes.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    #[cfg(test)]
    fn witness(&self, sub_id: &str, outcome: Outcome) {
        self.outcomes.lock().unwrap_or_else(|e| e.into_inner()).push((sub_id.to_string(), outcome));
    }

    #[cfg(not(test))]
    fn witness(&self, _sub_id: &str, _outcome: Outcome) {}

    pub fn ld(&self) -> &Ld {
        &self.ld
    }

    pub fn store(&self) -> &Arc<dyn EntityStore> {
        &self.store
    }

    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    pub fn pending(&self) -> usize {
        self.pending.load(Ordering::Relaxed)
    }

    /// Queues notifications for a change without blocking the caller. When the queue is full the
    /// event is dropped, counted and logged; it is never silently lost. Changes to one entity are
    /// processed one at a time in the order they were published, which is commit order, so their
    /// notifications reach each subscriber in that order; changes to different entities proceed
    /// concurrently, within the delivery limit.
    pub fn publish(&self, event: ChangeEvent) {
        let Some(admission) = self.admit("change event") else { return };
        let id = crate::model::entity::id(&event.after).unwrap_or_default().to_string();
        let lane = Lane::Entity(event.tenant.clone(), id);
        let notifier = self.clone();
        self.lanes.submit(lane, async move {
            let _admission = admission;
            notifier.wait_for_test_hold().await;
            if let Err(e) = notifier.process(&event).await {
                tracing::warn!(error = %e, "notification processing failed");
            }
        });
    }

    /// A place in the queue for the work of one change (`what` names it in the log), or None
    /// when the queue is full: the work is then dropped, counted (`dropped`, shown by /health) and
    /// logged, never silently lost. Taken before the work's data is gathered, so a full queue
    /// costs no copy of it.
    pub fn admit(&self, what: &str) -> Option<Admission> {
        if self.pending.fetch_add(1, Ordering::AcqRel) >= self.queue_capacity {
            self.pending.fetch_sub(1, Ordering::AcqRel);
            let total = self.dropped.fetch_add(1, Ordering::Relaxed) + 1;
            tracing::warn!(dropped_total = total, what, "notification queue full; dropped");
            return None;
        }
        Some(Admission { pending: self.pending.clone() })
    }

    /// Runs admitted Context Source notification work for `tenant` after the work queued before
    /// it; its place in the queue is given back when it ends.
    pub fn submit_context_sources(
        &self,
        tenant: &str,
        admission: Admission,
        job: impl std::future::Future<Output = ()> + Send + 'static,
    ) {
        let notifier = self.clone();
        self.lanes.submit(Lane::ContextSources(tenant.to_string()), async move {
            let _admission = admission;
            notifier.wait_for_test_hold().await;
            job.await;
        });
    }

    #[cfg(test)]
    async fn wait_for_test_hold(&self) {
        drop(self.hold.read().await);
    }

    #[cfg(not(test))]
    async fn wait_for_test_hold(&self) {}

    async fn process(&self, event: &ChangeEvent) -> NgsiResult<()> {
        let diff = crate::change::diff(event.before.as_deref(), &event.after);
        for stored in self.store.sub_list(&event.tenant)? {
            let Some(sub) = stored.as_object() else { continue };
            // A timeInterval subscription notifies periodically, not on changes (clause 5.11).
            if status(sub) != "active" || sub.contains_key("timeInterval") {
                continue;
            }
            let compiled = match compile(sub, &self.ld).await {
                Ok(c) => c,
                Err(e) => {
                    tracing::warn!(error = %e, "cannot evaluate subscription");
                    continue;
                }
            };
            if fires(event, &diff, &Triggers::of(sub), &compiled) && !self.throttled(&event.tenant, sub)? {
                self.notify(event, &diff, sub, &compiled).await?;
            }
        }
        Ok(())
    }

    async fn notify(
        &self,
        event: &ChangeEvent,
        diff: &Diff,
        sub: &Map<String, Value>,
        compiled: &Compiled,
    ) -> NgsiResult<()> {
        let notification = sub.get("notification").and_then(Value::as_object).cloned().unwrap_or_default();
        let requested = render_options(&notification, compiled);
        let show_changes = notification.get("showChanges").and_then(Value::as_bool).unwrap_or(false);
        // Previous values and deleted instances are added to the normalized representation, which
        // is made concise afterwards (clauses 4.5.2.3 to 4.5.24.3, 5.8.6).
        let concise_after = requested.concise && !requested.key_values;
        let options = RenderOptions { concise: false, ..requested.clone() };
        let data = match event.kind {
            ChangeKind::Deleted => {
                let rendered =
                    crate::notification::deleted_entity(&self.ld, event, &compiled.ctx, &options, show_changes).await?;
                vec![if concise_after { crate::concise::render(&rendered) } else { rendered }]
            }
            _ => {
                // Deleted instances join a multi-attribute before it is simplified to its dataset
                // map (clauses 4.5.4, 5.8.6), so the entity is rendered normalized first.
                let deletions = Triggers::of(sub).attribute_deleted && !diff.deleted.is_empty();
                let simplify_after = deletions && options.key_values;
                let options = RenderOptions { key_values: options.key_values && !simplify_after, ..options.clone() };
                let rendered = render::entity(&self.ld, &event.after, &compiled.ctx, &options).await?;
                let before = crate::notification::before(
                    &self.ld,
                    event.before.as_deref(),
                    &compiled.ctx,
                    &options,
                    show_changes,
                )
                .await?;
                let rendered = match &before {
                    Some(before) => {
                        crate::notification::with_previous(&self.ld, rendered, diff, event, before, &compiled.ctx)
                            .await?
                    }
                    None => rendered,
                };
                let rendered = if deletions {
                    crate::notification::with_deleted(
                        &self.ld,
                        rendered,
                        diff,
                        event,
                        &compiled.ctx,
                        &options,
                        before.as_ref(),
                    )
                    .await?
                } else {
                    rendered
                };
                let rendered = if simplify_after { render::simplify(rendered) } else { rendered };
                let rendered = if concise_after { crate::concise::render(&rendered) } else { rendered };
                let options = RenderOptions {
                    key_values: options.key_values || simplify_after,
                    concise: requested.concise,
                    ..options
                };
                match &options.join {
                    None => vec![rendered],
                    Some(join) => {
                        let source = crate::join::Source {
                            ld: &self.ld,
                            store: self.store.as_ref(),
                            tenant: &event.tenant,
                            ctx: &compiled.ctx,
                        };
                        crate::join::apply(&source, join, std::slice::from_ref(&event.after), vec![rendered], &options)
                            .await?
                    }
                }
            }
        };
        self.deliver(&event.tenant, sub, compiled, &requested, data).await
    }

    /// The periodic notification of a timeInterval subscription (clause 5.11): every subscribed
    /// entity that matches its query, geoquery and Scope query, up to `max` entities; none is
    /// sent when no entity matches. Returns whether one was sent.
    pub async fn notify_current(&self, tenant: &str, sub: &Map<String, Value>, max: usize) -> NgsiResult<bool> {
        let compiled = compile(sub, &self.ld).await?;
        let (store, tenant_name, filter) = (self.store.clone(), tenant.to_string(), compiled.filter.clone());
        let page = tokio::task::spawn_blocking(move || store.query(&tenant_name, &filter, max, 0, false))
            .await
            .map_err(|e| NgsiError::internal(format!("query worker failed: {e}")))??;
        if page.entities.is_empty() {
            return Ok(false);
        }
        let notification = sub.get("notification").and_then(Value::as_object).cloned().unwrap_or_default();
        let options = render_options(&notification, &compiled);
        let mut data = Vec::with_capacity(page.entities.len());
        for entity in &page.entities {
            data.push(render::entity(&self.ld, entity, &compiled.ctx, &options).await?);
        }
        self.deliver(tenant, sub, &compiled, &options, data).await?;
        Ok(true)
    }

    /// Sends a notification with `data` to the subscription's endpoint, as its accept asks.
    async fn deliver(
        &self,
        tenant: &str,
        sub: &Map<String, Value>,
        compiled: &Compiled,
        options: &RenderOptions,
        data: Vec<Map<String, Value>>,
    ) -> NgsiResult<()> {
        let endpoint = sub.get("notification").and_then(|n| n.get("endpoint")).cloned().unwrap_or_default();
        let uri = endpoint.get("uri").and_then(Value::as_str).unwrap_or_default();
        let accept = endpoint.get("accept").and_then(Value::as_str).unwrap_or("application/json");
        let sub_id = sub.get("id").and_then(Value::as_str).unwrap_or_default();
        let mut body = json!({
            "id": format!("urn:ngsi-ld:Notification:{}", uuid::Uuid::new_v4()),
            "type": "Notification",
            "subscriptionId": sub_id,
            "notifiedAt": now_timestamp(),
            "data": data,
        });
        let mut request = self.client.post(uri);
        if accept == "application/geo+json" {
            // Clause 5.3.1: data is a FeatureCollection, with its @context unless receiverInfo
            // asks for "Prefer: body=json"; the geometry is the location GeoProperty (4.5.16.1).
            let key = self.ld.compact_iri(crate::model::vocab::LOCATION, &compiled.ctx).await?;
            let geometry = crate::http::geojson::Geometry::new(key, compiled.datasets.clone());
            let features: Vec<Value> =
                geometry.features(data, options.key_values).into_iter().map(Value::Object).collect();
            let mut collection = json!({"type": "FeatureCollection", "features": features});
            let body_json = receiver_prefers_body_json(&endpoint);
            if !body_json {
                collection["@context"] = self.ld.body_context(&compiled.ctx);
            }
            body["data"] = collection;
            request = request.header("Content-Type", "application/geo+json");
            if body_json {
                request = request.header("Link", self.link_for(&compiled.ctx));
            }
        } else if accept == "application/ld+json" {
            // The Notification and each Entity it carries are JSON-LD objects, and each holds the
            // @context as a member (clause 5.2.3).
            let context = self.ld.body_context(&compiled.ctx);
            for entity in body["data"].as_array_mut().into_iter().flatten().filter_map(Value::as_object_mut) {
                entity.insert("@context".into(), context.clone());
            }
            body["@context"] = context;
            request = request.header("Content-Type", "application/ld+json");
        } else {
            request = request.header("Content-Type", "application/json").header("Link", self.link_for(&compiled.ctx));
        }
        self.send(request, &endpoint, tenant, tenant, sub, &body).await
    }

    /// Posts a notification other than an entity one (a Context Source Notification, clause
    /// 5.11.7) as JSON or JSON-LD per the endpoint's accept, and records the outcome on the
    /// subscription stored under `store_tenant`.
    pub async fn post(
        &self,
        tenant: &str,
        store_tenant: &str,
        sub: &Map<String, Value>,
        mut body: Value,
        ctx: &LdContext,
    ) -> NgsiResult<()> {
        let endpoint = sub.get("notification").and_then(|n| n.get("endpoint")).cloned().unwrap_or_default();
        let uri = endpoint.get("uri").and_then(Value::as_str).unwrap_or_default();
        let mut request = self.client.post(uri);
        if endpoint.get("accept").and_then(Value::as_str) == Some("application/ld+json") {
            body["@context"] = self.ld.body_context(ctx);
            request = request.header("Content-Type", "application/ld+json");
        } else {
            request = request.header("Content-Type", "application/json").header("Link", self.link_for(ctx));
        }
        self.send(request, &endpoint, tenant, store_tenant, sub, &body).await
    }

    /// Adds receiverInfo and the tenant to a notification request, sends it, and records and
    /// commits the outcome on the subscription `sub` it was made for.
    async fn send(
        &self,
        mut request: reqwest::RequestBuilder,
        endpoint: &Value,
        tenant: &str,
        store_tenant: &str,
        sub: &Map<String, Value>,
        body: &Value,
    ) -> NgsiResult<()> {
        let uri = endpoint.get("uri").and_then(Value::as_str).unwrap_or_default();
        if let Some(receiver) = endpoint.get("receiverInfo").and_then(Value::as_array) {
            for kv in receiver {
                if let (Some(k), Some(v)) =
                    (kv.get("key").and_then(Value::as_str), kv.get("value").and_then(Value::as_str))
                {
                    request = request.header(k, v);
                }
            }
        }
        if !tenant.is_empty() {
            request = request.header("NGSILD-Tenant", tenant);
        }
        #[cfg(test)]
        let captured = crate::delivery_capture::intercepts(uri)
            .then(|| request.try_clone().and_then(|r| r.json(body).build().ok()))
            .flatten()
            .map(crate::delivery_capture::record)
            .is_some();
        #[cfg(not(test))]
        let captured = false;
        let ok = if captured {
            true
        } else {
            let outcome = {
                let _permit = self.deliveries.acquire().await.map_err(|_| NgsiError::internal("notifier closed"))?;
                request.json(body).send().await
            };
            if let Err(e) = &outcome {
                tracing::warn!(%uri, error = %e, "notification delivery failed");
            }
            matches!(&outcome, Ok(r) if r.status().is_success())
        };
        // Delivery bookkeeping is not part of any request, so it runs in its own write session
        // and is settled here, off the async threads because a commit may sync to disk.
        let session = WriteSession::new();
        crate::store::session::scope(session.clone(), self.record_outcome(store_tenant, sub, ok)).await?;
        let store = self.store.clone();
        tokio::task::spawn_blocking(move || store.settle(&session))
            .await
            .map_err(|e| NgsiError::internal(format!("commit worker failed: {e}")))?
    }

    /// Whether a notification of `sub` falls within its throttling period (clause 5.2.12: the
    /// minimal time between two notifications), in which case it is not sent; otherwise the
    /// period starts again now.
    fn throttled(&self, tenant: &str, sub: &Map<String, Value>) -> NgsiResult<bool> {
        let Some(seconds) = sub.get("throttling").and_then(Value::as_f64).filter(|s| *s > 0.0) else {
            return Ok(false);
        };
        let key = (tenant.to_string(), sub.get("id").and_then(Value::as_str).unwrap_or_default().to_string());
        let now = std::time::Instant::now();
        let mut last = self.throttle.lock().map_err(|_| NgsiError::internal("throttle state poisoned"))?;
        if last.get(&key).is_some_and(|at| now.duration_since(*at).as_secs_f64() < seconds) {
            return Ok(true);
        }
        last.insert(key, now);
        Ok(false)
    }

    fn link_for(&self, ctx: &LdContext) -> String {
        let url = ctx
            .single_iri()
            .map(str::to_string)
            .unwrap_or_else(|| format!("{}/ngsi-ld/v1/jsonldContexts/{}", self.base_url, ctx.served_id()));
        format!("<{url}>; rel=\"http://www.w3.org/ns/json-ld#context\"; type=\"application/ld+json\"")
    }

    /// Records a delivery on the stored subscription it was made for. The read and the write
    /// happen under the write gate, so a gated read-modify-write of the same subscription (a
    /// PATCH, which awaits between them) cannot overwrite the counts with a copy read before. A
    /// subscription deleted since, or replaced by another with the same id (another
    /// [`GENERATION`]), is left as it is.
    async fn record_outcome(&self, tenant: &str, delivered_for: &Map<String, Value>, ok: bool) -> NgsiResult<()> {
        let sub_id = delivered_for.get("id").and_then(Value::as_str).unwrap_or_default();
        let generation = delivered_for.get(GENERATION);
        let _gate = self.write_gate.lock().await;
        let Some(mut sub) = self.store.sub_get(tenant, sub_id)?.and_then(|v| v.as_object().cloned()) else {
            self.witness(sub_id, Outcome::Gone);
            return Ok(());
        };
        if sub.get(GENERATION) != generation {
            tracing::debug!(%sub_id, "delivery outcome not recorded: the subscription was replaced");
            self.witness(sub_id, Outcome::Replaced);
            return Ok(());
        }
        self.witness(sub_id, Outcome::Recorded);
        let now = now_timestamp();
        if let Some(Value::Object(n)) = sub.get_mut("notification") {
            let bump = |n: &mut Map<String, Value>, key: &str| {
                let count = n.get(key).and_then(Value::as_u64).unwrap_or(0) + 1;
                n.insert(key.into(), json!(count));
            };
            n.insert("lastNotification".into(), json!(now));
            if ok {
                bump(n, "timesSent");
                n.insert("lastSuccess".into(), json!(now));
                n.insert("status".into(), json!("ok"));
            } else {
                bump(n, "timesSent");
                bump(n, "timesFailed");
                n.insert("lastFailure".into(), json!(now));
                n.insert("status".into(), json!("failed"));
            }
        }
        self.store.sub_put(tenant, sub_id, Value::Object(sub))
    }
}

#[cfg(test)]
mod validation_tests {
    use super::*;

    const NOW: &str = "2026-03-01T00:00:00Z";

    fn sub(extra: Value) -> Map<String, Value> {
        let mut base = json!({"type": "Subscription", "entities": [{"type": "Building"}],
            "notification": {"endpoint": {"uri": "http://localhost:1111/notify"}}});
        if let (Some(b), Some(e)) = (base.as_object_mut(), extra.as_object()) {
            for (k, v) in e {
                b.insert(k.clone(), v.clone());
            }
        }
        base.as_object().cloned().unwrap()
    }

    fn ctx() -> LdContext {
        LdContext { user: Vec::new(), key: crate::ld::CORE_CONTEXT_URL.into() }
    }

    #[test]
    fn periodic_and_throttled_members_are_checked() {
        let ctx = ctx();
        assert!(prepare(&sub(json!({"timeInterval": 5})), &ctx, NOW).is_ok());
        assert!(prepare(&sub(json!({"throttling": 0.5})), &ctx, NOW).is_ok());
        for wrong in [
            json!({"timeInterval": 0}),
            json!({"throttling": "1"}),
            json!({"timeInterval": 5, "throttling": 1}),
            json!({"timeInterval": 5, "watchedAttributes": ["beds"]}),
        ] {
            assert!(prepare(&sub(wrong.clone()), &ctx, NOW).is_err(), "{wrong}");
        }
    }

    #[test]
    fn creation_checks_expiry_context_and_projection() {
        assert!(prepare(&sub(json!({})), &ctx(), NOW).is_ok());
        assert!(prepare(&sub(json!({"expiresAt": "2020-08-01T22:07:00Z"})), &ctx(), NOW).is_err());
        assert!(prepare(&sub(json!({"jsonldContext": "unknownContext"})), &ctx(), NOW).is_err());
        let both = json!({"notification": {"endpoint": {"uri": "http://h/n"}, "pick": ["name"], "omit": ["name"]}});
        assert!(prepare(&sub(both), &ctx(), NOW).is_err());
        let with_attrs =
            json!({"notification": {"endpoint": {"uri": "http://h/n"}, "pick": ["a"], "attributes": ["b"]}});
        assert!(prepare(&sub(with_attrs), &ctx(), NOW).is_err());
        assert!(prepare(&sub(json!({"notificationTrigger": ["entityTouched"]})), &ctx(), NOW).is_err());
    }

    #[test]
    fn an_update_replaces_notification_and_keeps_the_broker_state() {
        let stored = prepare(&sub(json!({})), &ctx(), NOW).unwrap();
        let no_endpoint = json!({"notification": {"format": "keyValues"}});
        assert!(patch(&stored, no_endpoint.as_object().unwrap(), NOW).is_err(), "5.5.8 replaces the member");
        let replaced = json!({"notification": {"format": "keyValues", "endpoint": {"uri": "http://h/2"}}});
        let out = patch(&stored, replaced.as_object().unwrap(), NOW).unwrap();
        assert!(out["notification"].get("timesSent").is_none(), "no delivery yet (Table 5.2.14-1)");
        assert!(out["notification"].get("status").is_none());
        assert_eq!(out["notification"]["endpoint"]["uri"], json!("http://h/2"));
        let past = json!({"expiresAt": "2020-08-01T22:07:00Z"});
        assert!(patch(&stored, past.as_object().unwrap(), NOW).is_err());
        let mut expired = stored.clone();
        expired.insert("expiresAt".into(), json!("2026-02-01T00:00:00Z"));
        let rename = json!({"description": "kept"});
        assert!(patch(&expired, rename.as_object().unwrap(), NOW).is_ok(), "expiry is checked only when set");
    }
}
