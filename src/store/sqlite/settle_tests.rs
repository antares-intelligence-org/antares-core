//! `settle` answers for the transactions a write session joined (step 1 of
//! `docs/WRITE_SESSION_DESIGN.md`). The failed COMMIT is a real one: SQLite rejects it because of
//! a deferred foreign key that a TEMP trigger violated (`faults`).

use super::{SqliteOptions, SqliteStore, faults};
use crate::store::{EntityStore, WriteSession, session};
use serde_json::json;
use std::path::PathBuf;

fn temp_db(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("antares-settle-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("antares.db")
}

fn store(name: &str) -> SqliteStore {
    let options =
        SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: std::time::Duration::from_secs(30) };
    SqliteStore::open(&temp_db(name), options).unwrap()
}

/// A subscription write made inside `session`.
async fn write_in(store: &SqliteStore, session: &std::sync::Arc<WriteSession>, id: &str) {
    session::scope(session.clone(), async { store.sub_put("t", id, json!({"id": id})).unwrap() }).await;
}

fn in_txn(store: &SqliteStore) -> bool {
    store.writer().unwrap().in_txn
}

#[tokio::test]
async fn two_sessions_in_one_transaction_are_both_acknowledged_by_one_commit() {
    let store = store("shared");
    let (a, b) = (WriteSession::new(), WriteSession::new());
    write_in(&store, &a, "urn:a").await;
    write_in(&store, &b, "urn:b").await;
    assert_eq!(a.tickets(), b.tickets(), "both joined the same transaction");
    store.settle(&b).unwrap();
    assert!(!in_txn(&store), "b's settle committed the shared transaction");
    store.settle(&a).unwrap();
    assert_eq!(store.sub_list("t").unwrap().len(), 2);
}

#[tokio::test]
async fn a_session_without_writes_does_not_commit_another_sessions_transaction() {
    let store = store("empty");
    let (a, idle) = (WriteSession::new(), WriteSession::new());
    write_in(&store, &a, "urn:a").await;
    store.settle(&idle).unwrap();
    assert!(in_txn(&store), "a's transaction is still open");
    store.settle(&a).unwrap();
    assert!(!in_txn(&store));
}

#[tokio::test]
async fn a_failed_commit_is_reported_to_every_session_that_joined_it() {
    let store = store("failed");
    faults::fail_commit_after(&store, "subscriptions");
    let (a, b) = (WriteSession::new(), WriteSession::new());
    write_in(&store, &a, "urn:a").await;
    write_in(&store, &b, "urn:b").await;
    assert_eq!(a.tickets(), b.tickets(), "both joined the same transaction");
    // b settles first: SQLite rejects the COMMIT (deferred foreign key), and the writer rolls back.
    let err = store.settle(&b).unwrap_err();
    assert!(err.detail.contains("FOREIGN KEY constraint failed"), "{}", err.detail);
    assert!(!in_txn(&store), "the failed transaction was rolled back");
    // Before step 1, a's commit() found no open transaction and answered Ok (gap 2).
    assert!(store.commit().is_ok(), "commit() alone answers Ok once no transaction is open");
    let err = store.settle(&a).unwrap_err();
    assert!(err.detail.contains("FOREIGN KEY constraint failed"), "{}", err.detail);
    faults::clear(&store);
    // Nothing of either write reached the file.
    let raw: i64 = store
        .with_writer_connection(|c| c.query_row("SELECT COUNT(*) FROM main.subscriptions", [], |r| r.get(0)).unwrap());
    assert_eq!(raw, 0);
}

#[tokio::test]
async fn a_ticket_whose_outcome_is_no_longer_kept_fails_closed() {
    let store = store("aged");
    let a = WriteSession::new();
    write_in(&store, &a, "urn:a").await;
    {
        let mut w = store.writer().unwrap();
        w.conn.execute_batch("COMMIT").unwrap();
        w.in_txn = false;
        w.outcomes.clear();
    }
    let err = store.settle(&a).unwrap_err();
    assert!(err.detail.contains("no longer known"), "{}", err.detail);
}

#[tokio::test]
async fn writes_outside_any_session_are_committed_by_the_next_settle() {
    let store = store("unowned");
    store.sub_put("t", "urn:startup", json!({"id": "urn:startup"})).unwrap();
    assert!(in_txn(&store));
    store.settle(&WriteSession::new()).unwrap();
    assert!(!in_txn(&store), "an unowned write is not left uncommitted");
}
