//! Write sessions: which transactions a request's writes joined (`docs/WRITE_SESSION_DESIGN.md`,
//! step 1).
//!
//! A store that shares one transaction among concurrent requests (SQLite) gives each transaction
//! a generation. When a write joins a transaction, the store records that generation, a ticket,
//! in the write session of the task making the write. `EntityStore::settle` then answers for
//! exactly those transactions: it commits them if they are still open, or returns the outcome
//! already recorded for them. It never answers Ok only because no transaction is open, so a
//! failed COMMIT by one request is reported to every request whose writes it lost.
//!
//! The session is a tokio task-local. `commit_writes` (`src/http/mod.rs`) runs each mutating
//! request inside one, and the notifier runs its delivery bookkeeping inside its own. Every store
//! write runs on the task that started it, never in `spawn_blocking`, so the task-local is visible
//! to it. A write made outside any session (start-up, tests) is reported to the store as
//! unowned, and the next settle commits it, as every commit did before.

use std::sync::{Arc, Mutex};

/// The generations of the transactions a request's writes joined.
#[derive(Debug, Default)]
pub struct WriteSession {
    tickets: Mutex<Vec<u64>>,
}

tokio::task_local! {
    static CURRENT: Arc<WriteSession>;
}

impl WriteSession {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// The generations recorded so far, each once, in the order first joined.
    pub fn tickets(&self) -> Vec<u64> {
        self.tickets.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn add(&self, generation: u64) {
        let mut tickets = self.tickets.lock().unwrap_or_else(|e| e.into_inner());
        if !tickets.contains(&generation) {
            tickets.push(generation);
        }
    }
}

/// Runs `f` with `session` as the current write session of this task.
pub async fn scope<F: std::future::Future>(session: Arc<WriteSession>, f: F) -> F::Output {
    CURRENT.scope(session, f).await
}

/// Whether this task runs inside a write session (a mutating request or the notifier's
/// bookkeeping), whose reads for write may see the open transaction's pending writes.
pub fn active() -> bool {
    CURRENT.try_with(|_| ()).is_ok()
}

/// Records `generation` in the current write session. Returns false when there is none, so the
/// store can mark the transaction unowned.
pub fn record(generation: u64) -> bool {
    CURRENT.try_with(|s| s.add(generation)).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn records_each_generation_once_in_the_current_session_only() {
        assert!(!record(1), "no session outside a scope");
        let session = WriteSession::new();
        scope(session.clone(), async {
            assert!(record(3));
            assert!(record(3));
            assert!(record(4));
        })
        .await;
        assert_eq!(session.tickets(), vec![3, 4]);
        assert!(!record(5), "the scope has ended");
        assert_eq!(session.tickets(), vec![3, 4]);
    }

    #[tokio::test]
    async fn a_spawned_task_does_not_inherit_the_session() {
        let session = WriteSession::new();
        let inner = scope(session.clone(), async { tokio::spawn(async { record(7) }).await.unwrap() }).await;
        assert!(!inner);
        assert!(session.tickets().is_empty());
    }
}
