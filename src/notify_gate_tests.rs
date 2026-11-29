//! Notification bookkeeping and the write gate. `Notifier::record_outcome` rewrites the stored
//! subscription (timesSent, lastNotification, status). A subscription PATCH reads the
//! subscription under `write_gate`, awaits JSON-LD processing (`subs::recontext`), and writes its
//! copy back. If the bookkeeping does not take the gate, it can land inside that await, and the
//! PATCH then overwrites it with the copy it read before: the notifier's counts are lost.
//!
//! The test plays the PATCH by hand, holding the gate across a yield, so the interleaving is
//! fixed rather than timed. It runs on tokio's current-thread runtime: the delivery task runs only
//! while the test task yields, and the test yields until the notification has been captured.
//! Without the gate, the bookkeeping runs in that same poll, right after the capture; with it, the
//! bookkeeping waits for the gate. The delivery is captured in process
//! (`crate::delivery_capture`): no socket is opened.

use crate::config::Limits;
use crate::delivery_capture;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::memory::MemoryStore;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

const SUB: &str = "urn:ngsi-ld:Subscription:gate";

#[tokio::test(flavor = "current_thread")]
async fn notification_bookkeeping_is_not_lost_to_a_concurrent_subscription_patch() {
    let ld = Ld::new(false, Duration::from_secs(1), 2).unwrap();
    let state =
        AppState::new(ld, Arc::new(MemoryStore::in_memory()), "http://localhost".into(), Limits::default(), false);
    let endpoint = format!("http://gate-{}.capture.invalid/n", uuid::Uuid::new_v4().simple());
    let stored = json!({
        "id": SUB,
        "type": "Subscription",
        "description": "before",
        "notification": {"endpoint": {"uri": endpoint, "accept": "application/json"}},
    });
    state.store.sub_put("", SUB, stored.clone()).unwrap();

    // A PATCH takes the gate and reads the subscription.
    let gate = state.write_gate.lock().await;
    let mut patched = state.store.sub_get("", SUB).unwrap().unwrap().as_object().cloned().unwrap();

    // A notification for the same subscription is delivered meanwhile.
    let notifier = state.notifier.clone();
    let sub = stored.as_object().cloned().unwrap();
    let delivery = tokio::spawn(async move {
        let ctx = notifier.ld().core();
        notifier.post("", "", &sub, json!({"type": "Notification", "subscriptionId": SUB, "data": []}), &ctx).await
    });

    // The PATCH awaits (JSON-LD processing); the delivery task runs until it has been captured.
    let mut captured = Vec::new();
    for _ in 0..10_000 {
        tokio::task::yield_now().await;
        captured = delivery_capture::take(&endpoint);
        if !captured.is_empty() {
            break;
        }
    }
    assert_eq!(captured.len(), 1, "the notification was delivered while the PATCH held the gate");
    tokio::task::yield_now().await;

    // The PATCH writes its copy and releases the gate.
    patched.insert("description".into(), json!("after"));
    state.store.sub_put("", SUB, Value::Object(patched)).unwrap();
    drop(gate);
    delivery.await.unwrap().unwrap();

    let after = state.store.sub_get("", SUB).unwrap().unwrap();
    assert_eq!(after["description"], "after", "the PATCH is applied");
    assert_eq!(
        after["notification"]["timesSent"], 1,
        "the delivery's bookkeeping survives the PATCH: {}",
        after["notification"]
    );
    assert_eq!(after["notification"]["status"], "ok");
}
