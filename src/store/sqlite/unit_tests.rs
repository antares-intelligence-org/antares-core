//! Write units in the SQLite store (step 2 of `docs/WRITE_SESSION_DESIGN.md`): a unit keeps all
//! of its writes or none, a failure the caller handles undoes only the failed call, a rejected
//! request leaves no transaction open, and no commit splits a unit.

use super::{SqliteOptions, SqliteStore};
use crate::error::NgsiError;
use crate::model::entity::Expanded;
use crate::store::{EntityStore, unit};
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;

fn temp_db(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("antares-unit-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("antares.db")
}

fn store(name: &str) -> SqliteStore {
    let options =
        SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: std::time::Duration::from_secs(30) };
    SqliteStore::open(&temp_db(name), options).unwrap()
}

fn entity(id: &str, ty: &str) -> Expanded {
    json!({"@id": id, "@type": [ty]}).as_object().cloned().unwrap()
}

fn census_types(store: &SqliteStore) -> i64 {
    store
        .with_writer_connection(|c| c.query_row("SELECT COALESCE(SUM(n), 0) FROM census_types", [], |r| r.get(0)))
        .unwrap()
}

#[test]
fn a_failed_unit_leaves_nothing_and_no_open_transaction() {
    let store = store("failed");
    let err = unit(&store, || {
        store.insert_new("", entity("urn:a", "https://example.org/Fresh"))?;
        Err::<(), _>(NgsiError::bad_data("rejected after a write"))
    })
    .unwrap_err();
    assert_eq!(err.detail, "rejected after a write");
    assert!(!store.writer().unwrap().in_txn, "the empty transaction was ended");
    assert!(store.get("", "urn:a").unwrap().is_none());
    // The census change and the sequence number of the rolled-back write were undone.
    store.insert_new("", entity("urn:b", "https://example.org/Other")).unwrap();
    store.commit().unwrap();
    assert_eq!(census_types(&store), 1);
    let seq: i64 = store.with_writer_connection(|c| c.query_row("SELECT seq FROM entities", [], |r| r.get(0))).unwrap();
    assert_eq!(seq, 1, "the sequence number is reused");
}

#[test]
fn a_handled_failure_inside_a_unit_undoes_only_the_failed_call() {
    let store = store("nested");
    unit(&store, || {
        store.insert_new("", entity("urn:a", "https://example.org/A"))?;
        // AlreadyExists is raised after the call interned names and began writing.
        let again = store.insert_new("", entity("urn:a", "https://example.org/Interned"));
        assert!(again.is_err());
        store.insert_new("", entity("urn:c", "https://example.org/C"))
    })
    .unwrap();
    store.commit().unwrap();
    assert!(store.get("", "urn:a").unwrap().is_some());
    assert!(store.get("", "urn:c").unwrap().is_some());
    assert_eq!(census_types(&store), 2);
    let interned: i64 = store
        .with_writer_connection(|c| {
            c.query_row("SELECT COUNT(*) FROM names WHERE iri = 'https://example.org/Interned'", [], |r| r.get(0))
        })
        .unwrap();
    assert_eq!(interned, 0, "the failed call's name was rolled back with it");
}

#[test]
fn commits_never_split_a_unit() {
    // Writer threads run units of two subscription writes each while another thread commits in a
    // loop. A reader connection then sees whole units only: an even number of rows per writer.
    let store = Arc::new(store("split"));
    let writers: Vec<_> = (0..4)
        .map(|w| {
            let store = store.clone();
            std::thread::spawn(move || {
                for i in 0..200 {
                    unit(store.as_ref(), || {
                        store.sub_put(&format!("w{w}"), &format!("{i}a"), json!({}))?;
                        std::thread::yield_now();
                        store.sub_put(&format!("w{w}"), &format!("{i}b"), json!({}))
                    })
                    .unwrap();
                }
            })
        })
        .collect();
    let committer = {
        let store = store.clone();
        std::thread::spawn(move || {
            let mut odd = 0;
            for _ in 0..2000 {
                store.commit().unwrap();
                let conn = store.reader().unwrap();
                let mut stmt = conn.prepare_cached("SELECT COUNT(*) FROM subscriptions GROUP BY tenant").unwrap();
                let counts: Vec<i64> = stmt.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
                odd += counts.iter().filter(|n| *n % 2 == 1).count();
            }
            odd
        })
    };
    for w in writers {
        w.join().unwrap();
    }
    assert_eq!(committer.join().unwrap(), 0, "a commit landed between the two writes of a unit");
    store.commit().unwrap();
    let total: i64 =
        store.with_writer_connection(|c| c.query_row("SELECT COUNT(*) FROM subscriptions", [], |r| r.get(0))).unwrap();
    assert_eq!(total, 4 * 200 * 2);
}
