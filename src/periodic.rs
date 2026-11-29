//! Periodic notifications of entity subscriptions with a timeInterval (clause 5.11): when the
//! interval has elapsed since the last notification (or since the subscription was created),
//! every subscribed entity that matches is notified, regardless of changes; when none matches,
//! nothing is sent and the subscription is looked at again one interval later.

use crate::error::{NgsiError, NgsiResult};
use crate::model::entity::now_timestamp;
use crate::subs::{self, Notifier};
use crate::temporal::parse_datetime;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

const TICK: std::time::Duration = std::time::Duration::from_secs(1);

/// (tenant, subscription id)
type Slot = (String, String);

#[derive(Default)]
struct State {
    /// Deliveries in flight (a slow endpoint), which are not started again.
    busy: HashSet<Slot>,
    /// When a subscription was last looked at without matching entities, in microseconds.
    checked: HashMap<Slot, i64>,
}

/// When the next periodic notification of `sub` is due, in microseconds; `checked` is the last
/// time it was looked at without sending one.
fn due_at(sub: &Map<String, Value>, checked: Option<i64>) -> Option<i64> {
    let interval = sub.get("timeInterval").and_then(Value::as_f64)?;
    let last = sub
        .get("notification")
        .and_then(|n| n.get("lastNotification"))
        .or_else(|| sub.get("createdAt"))
        .and_then(Value::as_str)
        .and_then(|t| parse_datetime(t).ok())?;
    let last = checked.map_or(last, |c| c.max(last));
    Some(last.saturating_add((interval * 1_000_000.0) as i64))
}

/// Starts the task that sends periodic notifications, with at most `max` entities each.
pub fn start(notifier: Notifier, max: usize) {
    let state: Arc<Mutex<State>> = Arc::default();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(TICK);
        loop {
            tick.tick().await;
            if let Err(e) = send_due(&notifier, &state, max) {
                tracing::warn!(error = %e, "periodic notifications failed");
            }
        }
    });
}

fn send_due(notifier: &Notifier, state: &Arc<Mutex<State>>, max: usize) -> NgsiResult<()> {
    let now = parse_datetime(&now_timestamp())?;
    // Entity subscriptions are listed under the tenant name; internal lists start with \u{1}.
    for tenant in notifier.store().sub_tenants()?.into_iter().filter(|t| !t.starts_with('\u{1}')) {
        for stored in notifier.store().sub_list(&tenant)? {
            let Some(sub) = stored.as_object() else { continue };
            let id = sub.get("id").and_then(Value::as_str).unwrap_or_default().to_string();
            let slot = (tenant.clone(), id);
            {
                let mut guard = state.lock().map_err(|_| NgsiError::internal("periodic state poisoned"))?;
                let checked = guard.checked.get(&slot).copied();
                if subs::status(sub) != "active" || due_at(sub, checked).is_none_or(|at| at > now) {
                    continue;
                }
                if !guard.busy.insert(slot.clone()) {
                    continue;
                }
            }
            let (notifier, state, sub) = (notifier.clone(), state.clone(), sub.clone());
            tokio::spawn(async move {
                let sent = notifier.notify_current(&slot.0, &sub, max).await;
                if let Err(e) = &sent {
                    tracing::warn!(error = %e, "periodic notification failed");
                }
                if let Ok(mut guard) = state.lock() {
                    guard.busy.remove(&slot);
                    match sent {
                        Ok(true) => guard.checked.remove(&slot),
                        _ => guard.checked.insert(slot, now),
                    };
                }
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn due_after_one_interval_from_the_last_look() {
        let sub = json!({"timeInterval": 2, "createdAt": "2026-03-01T00:00:00Z"});
        let sub = sub.as_object().unwrap();
        let created = parse_datetime("2026-03-01T00:00:00Z").unwrap();
        assert_eq!(due_at(sub, None), Some(created + 2_000_000));
        assert_eq!(due_at(sub, Some(created + 5_000_000)), Some(created + 7_000_000));
        let notified = json!({"timeInterval": 2, "createdAt": "2026-03-01T00:00:00Z",
            "notification": {"lastNotification": "2026-03-01T00:00:10Z"}});
        assert_eq!(due_at(notified.as_object().unwrap(), None), Some(created + 12_000_000));
        assert_eq!(due_at(json!({"createdAt": "2026-03-01T00:00:00Z"}).as_object().unwrap(), None), None);
    }
}
