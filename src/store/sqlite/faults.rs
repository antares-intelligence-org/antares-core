//! Test-only faults on the writer connection, made with SQLite's own mechanisms so the product
//! code under test runs unchanged. Every object is TEMP: it exists on the writer connection only,
//! is never written to the database file, and disappears when the store is dropped.
//!
//! - [`fail_commit_after`] makes the COMMIT of any transaction that writes `table` fail: a TEMP
//!   trigger adds a row that violates a deferred foreign key, which SQLite checks at COMMIT
//!   (`SQLITE_CONSTRAINT_FOREIGNKEY`).
//! - [`fail_statement`] makes a statement fail inside the transaction: a TEMP trigger raises
//!   ABORT before an INSERT, UPDATE or DELETE on `table`, or only on rows matching a condition
//!   ([`fail_statement_where`]).

use super::SqliteStore;

/// Every COMMIT of a transaction that inserts into, updates or deletes from `table` fails, until
/// [`clear`].
pub(crate) fn fail_commit_after(store: &SqliteStore, table: &str) {
    store.with_writer_connection(|conn| {
        // foreign_keys can only change outside a transaction.
        assert!(conn.is_autocommit(), "faults are installed between transactions");
        conn.execute_batch(&format!(
            "PRAGMA foreign_keys = ON;
             CREATE TEMP TABLE IF NOT EXISTS fault_parent(id INTEGER PRIMARY KEY);
             CREATE TEMP TABLE IF NOT EXISTS fault_child(
                 parent INTEGER REFERENCES fault_parent(id) DEFERRABLE INITIALLY DEFERRED);
             CREATE TEMP TRIGGER fault_commit_insert_{table} AFTER INSERT ON main.{table}
                 BEGIN INSERT INTO fault_child(parent) VALUES (-1); END;
             CREATE TEMP TRIGGER fault_commit_update_{table} AFTER UPDATE ON main.{table}
                 BEGIN INSERT INTO fault_child(parent) VALUES (-1); END;
             CREATE TEMP TRIGGER fault_commit_delete_{table} AFTER DELETE ON main.{table}
                 BEGIN INSERT INTO fault_child(parent) VALUES (-1); END;"
        ))
        .expect("install the deferred-constraint fault");
    });
}

/// Every `op` (INSERT, UPDATE or DELETE) on `table` fails with "injected fault", until [`clear`].
pub(crate) fn fail_statement(store: &SqliteStore, op: &str, table: &str) {
    store.with_writer_connection(|conn| {
        conn.execute_batch(&format!(
            "CREATE TEMP TRIGGER fault_statement_{op}_{table} BEFORE {op} ON main.{table}
                 BEGIN SELECT RAISE(ABORT, 'injected fault'); END;"
        ))
        .expect("install the statement fault");
    });
}

/// Every `op` on a row of `table` for which `when` holds (SQL over OLD or NEW) fails with
/// "injected fault", until [`clear`]. `name` keeps the trigger names of several faults apart.
pub(crate) fn fail_statement_where(store: &SqliteStore, name: &str, op: &str, table: &str, when: &str) {
    store.with_writer_connection(|conn| {
        conn.execute_batch(&format!(
            "CREATE TEMP TRIGGER fault_where_{name} BEFORE {op} ON main.{table} WHEN {when}
                 BEGIN SELECT RAISE(ABORT, 'injected fault'); END;"
        ))
        .expect("install the conditional statement fault");
    });
}

/// Removes every fault. Rows a failed COMMIT left in `fault_child` went with its ROLLBACK.
pub(crate) fn clear(store: &SqliteStore) {
    store.with_writer_connection(|conn| {
        let triggers: Vec<String> = conn
            .prepare("SELECT name FROM temp.sqlite_master WHERE type = 'trigger' AND name LIKE 'fault_%'")
            .and_then(|mut s| s.query_map([], |r| r.get(0))?.collect())
            .expect("list faults");
        for name in triggers {
            conn.execute_batch(&format!("DROP TRIGGER temp.{name}")).expect("drop fault");
        }
    });
}
