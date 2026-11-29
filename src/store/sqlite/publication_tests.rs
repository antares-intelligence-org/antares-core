//! Publication at commit (step 3 of `docs/WRITE_SESSION_DESIGN.md`): the subscription mirror, and
//! anything published with `EntityStore::publish`, change only when the transaction commits. A
//! read inside a write session sees the transaction's pending subscription writes, so a
//! read-modify-write never starts from a stale copy.

use super::{SqliteOptions, SqliteStore, faults};
use crate::store::{EntityStore, WriteSession, session, unit};
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

fn store(name: &str) -> SqliteStore {
    let dir = std::env::temp_dir().join(format!("antares-publication-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path: PathBuf = dir.join("antares.db");
    let options =
        SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: std::time::Duration::from_secs(30) };
    SqliteStore::open(&path, options).unwrap()
}

#[tokio::test]
async fn a_pending_subscription_is_read_inside_a_write_session_only() {
    let store = store("overlay");
    let session = WriteSession::new();
    session::scope(session.clone(), async {
        store.sub_put("t", "urn:s", json!({"v": 1})).unwrap();
        assert_eq!(store.sub_get("t", "urn:s").unwrap().as_deref(), Some(&json!({"v": 1})), "read-for-write");
    })
    .await;
    assert_eq!(store.sub_get("t", "urn:s").unwrap(), None, "uncommitted: not served");
    assert!(store.sub_list("t").unwrap().is_empty());
    store.settle(&session).unwrap();
    assert_eq!(store.sub_get("t", "urn:s").unwrap().as_deref(), Some(&json!({"v": 1})), "committed: served");
}

#[tokio::test]
async fn publications_run_after_a_successful_commit_and_never_after_a_failed_one() {
    let store = store("publish");
    let ran = Arc::new(AtomicUsize::new(0));
    let publish = |n: usize| {
        let ran = ran.clone();
        unit(&store, || {
            store.sub_put("t", &format!("urn:{n}"), json!({}))?;
            store.publish(Box::new(move || {
                ran.fetch_add(1, Ordering::SeqCst);
            }))
        })
        .unwrap();
    };
    publish(1);
    assert_eq!(ran.load(Ordering::SeqCst), 0, "not before the commit");
    store.commit().unwrap();
    assert_eq!(ran.load(Ordering::SeqCst), 1);
    faults::fail_commit_after(&store, "subscriptions");
    publish(2);
    assert!(store.commit().is_err());
    faults::clear(&store);
    assert_eq!(ran.load(Ordering::SeqCst), 1, "dropped with the failed transaction");
    assert_eq!(store.sub_get("t", "urn:2").unwrap(), None);
}
