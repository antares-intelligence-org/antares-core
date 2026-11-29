//! Context Source Registration Subscriptions (clause 5.11) and Context Source Notifications
//! (clauses 5.3.2, 5.11.7).
//!
//! A subscription is validated and stored like an entity subscription (clause 5.2.12), under a
//! store key of its own per tenant. It matches registrations as Query Context Source
//! Registrations does (clause 5.12): its entities, watched attributes and notification attributes
//! against the registrations' information; its geoQ, temporalQ, csf and scopeQ against their
//! location, time intervals, Context Source Properties and scope.
//!
//! Without timeInterval, a notification goes out on subscription (and after an update) when
//! registrations match, and whenever a registration starts matching (`newlyMatching`), changes
//! while matching (`updated`) or stops matching or is deleted (`noLongerMatching`). With
//! timeInterval, every matching registration is sent on subscription and then each interval,
//! whether or not any match, as clause 5.11.7 requires notifications regardless of changes.

use crate::csr::{self, Discovery};
use crate::error::{NgsiError, NgsiResult};
use crate::ld::{Ld, LdContext};
use crate::model::entity::now_timestamp;
use crate::subs::{self, INTERNAL_CONTEXT, Notifier};
use crate::temporal::{TimeQuery, parse_datetime};
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};

const PREFIX: &str = "\u{1}csourceSubscriptions\u{1}";

/// How often the broker looks for periodic subscriptions that are due.
const TICK: std::time::Duration = std::time::Duration::from_secs(1);

/// Subscriptions live in the subscription store under a key of their own per tenant.
pub fn store_key(tenant: &str) -> String {
    format!("{PREFIX}{tenant}")
}

/// Whether a subscription store key holds subscriptions: a tenant's own (its name cannot hold the
/// control character that starts the internal keys) or its Context Source subscriptions.
pub fn holds_subscriptions(key: &str) -> bool {
    !key.starts_with('\u{1}') || key.starts_with(PREFIX)
}

fn bad(message: &str) -> NgsiError {
    NgsiError::bad_data(message.to_string())
}

fn names(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .unwrap_or_default()
}

/// The temporalQ member (TemporalQuery, clause 5.2.21).
fn time_query(value: &Value) -> NgsiResult<TimeQuery> {
    if !value.is_object() {
        return Err(bad("temporalQ must be an object"));
    }
    let member = |key: &str| value.get(key).and_then(Value::as_str);
    TimeQuery::from_params(member("timerel"), member("timeAt"), member("endTimeAt"), member("timeproperty"))?
        .ok_or_else(|| bad("temporalQ.timerel is required"))
}

/// Restrictions of clause 5.2.12 that entity subscriptions do not check.
fn validate(sub: &Map<String, Value>) -> NgsiResult<()> {
    if let Some(interval) = sub.get("timeInterval") {
        if !interval.as_f64().is_some_and(|i| i > 0.0) {
            return Err(bad("timeInterval must be a number greater than 0"));
        }
        if sub.contains_key("watchedAttributes") || sub.contains_key("throttling") {
            return Err(bad("timeInterval cannot be combined with watchedAttributes or throttling"));
        }
    }
    if let Some(t) = sub.get("temporalQ") {
        time_query(t)?;
    }
    if let Some(csf) = sub.get("csf") {
        crate::query::q::parse(csf.as_str().ok_or_else(|| bad("csf must be a string"))?)?;
    }
    // Registrations are matched by the attribute names in q (clause 5.12), never by values, so
    // there is no value to expand: refused rather than accepted with no effect.
    if sub.contains_key("expandValues") {
        return Err(NgsiError::not_supported(
            "expandValues on a Context Source Registration Subscription (registrations are matched by attribute names, clause 5.12)",
        ));
    }
    Ok(())
}

/// A new subscription in storage form (clause 5.11.2).
pub async fn prepare(ld: &Ld, body: &Map<String, Value>, ctx: &LdContext, now: &str) -> NgsiResult<Map<String, Value>> {
    let sub = subs::prepare(body, ctx, now)?;
    validate(&sub)?;
    compile(&sub, ld).await?;
    Ok(sub)
}

/// The stored subscription with a fragment applied (clause 5.11.3).
pub async fn patch(
    ld: &Ld,
    stored: &Map<String, Value>,
    fragment: &Map<String, Value>,
    now: &str,
) -> NgsiResult<Map<String, Value>> {
    let sub = subs::patch(stored, fragment, now)?;
    validate(&sub)?;
    compile(&sub, ld).await?;
    Ok(sub)
}

/// The subscription as a registration query, and the context its notifications use.
pub async fn compile(sub: &Map<String, Value>, ld: &Ld) -> NgsiResult<(Discovery, LdContext)> {
    let entries = sub.get(INTERNAL_CONTEXT).and_then(Value::as_array).cloned().unwrap_or_default();
    let ctx = ld.context_from_entries(&entries)?;
    let spec = crate::query::QuerySpec::from_body(sub)?;
    let filter = crate::query::compile(&spec, ld, &ctx).await?;
    let mut wanted = names(sub.get("watchedAttributes"));
    wanted.extend(names(sub.get("notification").and_then(|n| n.get("attributes"))));
    if let Some(q) = &spec.q {
        wanted.extend(crate::query::q::names(&crate::query::q::parse(q)?)?);
    }
    let mut attrs = Vec::new();
    for name in &wanted {
        attrs.push(ld.expand_term(name, &ctx).await?);
    }
    let time = sub.get("temporalQ").map(time_query).transpose()?;
    let csf = match sub.get("csf").and_then(Value::as_str) {
        Some(text) => Some(csr::compile_csf(ld, text, &ctx).await?),
        None => None,
    };
    // Notifications use the subscription's jsonldContext when it has one (5.8.1.4).
    let notify_ctx = match sub.get("jsonldContext").and_then(Value::as_str) {
        Some(url) => ld.context(Some(&json!(url)))?,
        None => ctx,
    };
    Ok((Discovery { filter, attrs, time, csf }, notify_ctx))
}

/// The instant at which Context Source notification work is judged: expiry of registrations and
/// subscriptions, and whether a subscription is active. Work for a write is judged at its commit
/// (`Notifier::now`, read once there), whichever of a registration and a subscription came first,
/// so both orders give one answer; periodic work is judged when it runs and is outside that
/// guarantee.
type Instant = chrono::DateTime<chrono::Utc>;

/// The registrations of a tenant that have not expired at `at`.
fn registrations(notifier: &Notifier, tenant: &str, at: Instant) -> NgsiResult<Vec<Map<String, Value>>> {
    let stored = notifier.store().sub_list(&crate::http::csources::store_key(tenant))?;
    let at = at.timestamp_micros();
    Ok(stored.iter().filter_map(|v| v.as_object().cloned()).filter(|r| !csr::expired(r, at)).collect())
}

/// Sends one Context Source Notification (clause 5.3.2).
async fn send(
    notifier: &Notifier,
    tenant: &str,
    sub: &Map<String, Value>,
    ctx: &LdContext,
    registrations: &[Map<String, Value>],
    reason: &str,
) -> NgsiResult<()> {
    let sys_attrs = sub.get("notification").and_then(|n| n.get("sysAttrs")).and_then(Value::as_bool) == Some(true);
    let mut data = Vec::new();
    for reg in registrations {
        data.push(Value::Object(csr::view(notifier.ld(), reg, ctx, sys_attrs).await?));
    }
    let body = json!({
        "id": format!("urn:ngsi-ld:Notification:{}", uuid::Uuid::new_v4()),
        "type": "ContextSourceNotification",
        "subscriptionId": sub.get("id").cloned().unwrap_or(Value::Null),
        "notifiedAt": now_timestamp(),
        "data": data,
        "triggerReason": reason,
    });
    notifier.post(tenant, &store_key(tenant), sub, body, ctx).await
}

/// Notifies every matching registration periodically (timeInterval), from the registrations
/// stored now. A subscription without timeInterval is notified only when something matches.
pub async fn notify_matching(notifier: &Notifier, tenant: &str, sub: &Map<String, Value>) -> NgsiResult<()> {
    let at = chrono::Utc::now();
    let registrations = registrations(notifier, tenant, at)?;
    notify_registrations(notifier, tenant, sub, &registrations, at).await
}

/// Notifies those of `registrations` that the subscription matches.
async fn notify_registrations(
    notifier: &Notifier,
    tenant: &str,
    sub: &Map<String, Value>,
    registrations: &[Map<String, Value>],
    at: Instant,
) -> NgsiResult<()> {
    if subs::status_at(sub, at) != "active" {
        return Ok(());
    }
    let (discovery, ctx) = compile(sub, notifier.ld()).await?;
    let matching: Vec<Map<String, Value>> = registrations.iter().filter_map(|r| discovery.filtered(r)).collect();
    if matching.is_empty() && !sub.contains_key("timeInterval") {
        return Ok(());
    }
    send(notifier, tenant, sub, &ctx, &matching, "newlyMatching").await
}

/// Notifies a subscription that was just created or updated of the registrations that match it
/// (clause 5.11.7). Called when the subscription's write commits (`EntityStore::publish`): the
/// registrations are read then, so the subscription is told of exactly those committed before it.
/// A registration committed after it is notified as a change (`registration_changed`), which
/// reads the subscriptions at its own commit and so finds this one: each pair is notified once.
/// The sending runs off the request, after the tenant's earlier Context Source notifications.
/// Its place in the notification queue is taken before the registrations are copied: when the
/// queue is full the work is dropped and counted, as a change event is.
pub fn spawn_notify_matching(notifier: &Notifier, tenant: &str, sub: Map<String, Value>) {
    let Some(admission) = notifier.admit("context source subscription") else { return };
    let at = notifier.now();
    let registrations = match registrations(notifier, tenant, at) {
        Ok(registrations) => registrations,
        Err(e) => {
            tracing::warn!(error = %e, "context source notification failed");
            return;
        }
    };
    let (task, tenant) = (notifier.clone(), tenant.to_string());
    notifier.submit_context_sources(&tenant.clone(), admission, async move {
        if let Err(e) = notify_registrations(&task, &tenant, &sub, &registrations, at).await {
            tracing::warn!(error = %e, "context source notification failed");
        }
    });
}

/// Notifies the subscriptions a registration change concerns (clause 5.11.7). Called when the
/// change commits: the subscriptions are read then, so those created after it are not told of it
/// again (they are sent their matching registrations on creation). The sending runs off the
/// request, after the tenant's earlier Context Source notifications. `before` is the
/// registration as it was (None when created), `after` as it is (None when deleted).
pub fn registration_changed(
    notifier: &Notifier,
    tenant: &str,
    before: Option<Map<String, Value>>,
    after: Option<Map<String, Value>>,
) {
    let Some(admission) = notifier.admit("context source registration change") else { return };
    let at = notifier.now();
    let subscriptions = match notifier.store().sub_list(&store_key(tenant)) {
        Ok(subscriptions) => subscriptions,
        Err(e) => {
            tracing::warn!(error = %e, "context source notification failed");
            return;
        }
    };
    let (task, tenant) = (notifier.clone(), tenant.to_string());
    notifier.submit_context_sources(&tenant.clone(), admission, async move {
        if let Err(e) = on_change(&task, &tenant, &subscriptions, before.as_ref(), after.as_ref(), at).await {
            tracing::warn!(error = %e, "context source notification failed");
        }
    });
}

/// The trigger reason of a change for a subscription, with the registration to notify.
fn trigger(
    discovery: &Discovery,
    before: Option<&Map<String, Value>>,
    after: Option<&Map<String, Value>>,
) -> Option<(&'static str, Map<String, Value>)> {
    let was = before.is_some_and(|r| discovery.select(r).is_some());
    match (was, after.and_then(|r| discovery.filtered(r))) {
        (false, Some(now)) => Some(("newlyMatching", now)),
        (true, Some(now)) => Some(("updated", now)),
        (true, None) => after.or(before).map(|r| ("noLongerMatching", r.clone())),
        (false, None) => None,
    }
}

async fn on_change(
    notifier: &Notifier,
    tenant: &str,
    subscriptions: &[std::sync::Arc<Value>],
    before: Option<&Map<String, Value>>,
    after: Option<&Map<String, Value>>,
    at: Instant,
) -> NgsiResult<()> {
    let micros = at.timestamp_micros();
    let before = before.filter(|r| !csr::expired(r, micros));
    let after = after.filter(|r| !csr::expired(r, micros));
    for stored in subscriptions {
        let Some(sub) = stored.as_object() else { continue };
        if subs::status_at(sub, at) != "active" || sub.contains_key("timeInterval") {
            continue;
        }
        let (discovery, ctx) = match compile(sub, notifier.ld()).await {
            Ok(compiled) => compiled,
            Err(e) => {
                tracing::warn!(error = %e, "cannot evaluate context source registration subscription");
                continue;
            }
        };
        if let Some((reason, reg)) = trigger(&discovery, before, after)
            && let Err(e) = send(notifier, tenant, sub, &ctx, &[reg], reason).await
        {
            tracing::warn!(error = %e, "context source notification failed");
        }
    }
    Ok(())
}

/// When a periodic subscription is next due: its last notification (or creation) plus its
/// interval, in microseconds.
fn due_at(sub: &Map<String, Value>) -> Option<i64> {
    let interval = sub.get("timeInterval").and_then(Value::as_f64)?;
    let last = sub
        .get("notification")
        .and_then(|n| n.get("lastNotification"))
        .or_else(|| sub.get("createdAt"))
        .and_then(Value::as_str)
        .and_then(|t| parse_datetime(t).ok())?;
    Some(last.saturating_add((interval * 1_000_000.0) as i64))
}

/// Starts the task that sends the notifications of periodic subscriptions (timeInterval).
pub fn start_ticker(notifier: Notifier) {
    let busy: Arc<Mutex<HashSet<(String, String)>>> = Arc::default();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(TICK);
        loop {
            tick.tick().await;
            if let Err(e) = send_due(&notifier, &busy) {
                tracing::warn!(error = %e, "periodic context source notifications failed");
            }
        }
    });
}

fn send_due(notifier: &Notifier, busy: &Arc<Mutex<HashSet<(String, String)>>>) -> NgsiResult<()> {
    let now = parse_datetime(&now_timestamp())?;
    for key in notifier.store().sub_tenants()? {
        let Some(tenant) = key.strip_prefix(PREFIX) else { continue };
        for stored in notifier.store().sub_list(&key)? {
            let Some(sub) = stored.as_object() else { continue };
            if subs::status(sub) != "active" || due_at(sub).is_none_or(|at| at > now) {
                continue;
            }
            let id = sub.get("id").and_then(Value::as_str).unwrap_or_default().to_string();
            let slot = (tenant.to_string(), id);
            // A delivery still in flight (a slow endpoint) is not started again.
            if !busy.lock().map_err(|_| NgsiError::internal("ticker state poisoned"))?.insert(slot.clone()) {
                continue;
            }
            let (notifier, busy, sub) = (notifier.clone(), busy.clone(), sub.clone());
            tokio::spawn(async move {
                if let Err(e) = notify_matching(&notifier, &slot.0, &sub).await {
                    tracing::warn!(error = %e, "periodic context source notification failed");
                }
                if let Ok(mut set) = busy.lock() {
                    set.remove(&slot);
                }
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(v: Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap()
    }

    #[test]
    fn periodic_members_are_restricted() {
        let ok = map(json!({"timeInterval": 10, "entities": [{"type": "T"}]}));
        assert!(validate(&ok).is_ok());
        for wrong in [
            json!({"timeInterval": 0}),
            json!({"timeInterval": "10"}),
            json!({"timeInterval": 5, "watchedAttributes": ["a"]}),
            json!({"timeInterval": 5, "throttling": 1}),
            json!({"temporalQ": {"timeAt": "2020-01-01T00:00:00Z"}}),
            json!({"temporalQ": "after"}),
            json!({"csf": "(broken"}),
        ] {
            assert!(validate(&map(wrong.clone())).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_periodic_subscription_is_due_an_interval_after_its_last_notification() {
        let created = map(json!({"timeInterval": 10, "createdAt": "2026-01-01T00:00:00Z"}));
        assert_eq!(due_at(&created), parse_datetime("2026-01-01T00:00:10Z").ok());
        let sent = map(json!({"timeInterval": 2.5, "createdAt": "2026-01-01T00:00:00Z",
            "notification": {"lastNotification": "2026-01-01T00:01:00Z"}}));
        assert_eq!(due_at(&sent), parse_datetime("2026-01-01T00:01:02.5Z").ok());
        assert_eq!(due_at(&map(json!({"createdAt": "2026-01-01T00:00:00Z"}))), None);
    }
}
