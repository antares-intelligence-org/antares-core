//! The writer's transaction: units, generations and settle (`docs/WRITE_SESSION_DESIGN.md`).
//!
//! **Units.** Every write runs as a unit: a SQLite SAVEPOINT inside the shared transaction. A
//! unit that fails is rolled back to its savepoint, with the census changes, sequence numbers and
//! name ids it handed out, so it leaves nothing. Units nest: a store method called inside a
//! service-level unit (`EntityStore::write_unit`) is a unit of its own inside it, and a failure the
//! caller handles undoes only that method. A thread runs at most one unit stack at a time, under
//! `SqliteStore::units`, so savepoints of different threads never interleave, and COMMIT takes the
//! same lock, so no commit splits a unit.
//!
//! **Tickets.** When the outermost unit is released, the transaction's generation is recorded in
//! the current write session, or the transaction is marked unowned. A unit that is rolled back
//! records nothing. If no unit of the transaction was released, the empty transaction is rolled
//! back, so a rejected request neither commits nor leaves a transaction open.
//!
//! **Settle.** `settle` commits a session's transaction while it is open and otherwise returns
//! the outcome recorded for its generation; see `crate::store::session`.
//!
//! **Publication at commit.** Changes to memory that mirror a write (the subscription mirror) and
//! effects published with `EntityStore::publish` (the hosted-context loader, change
//! notifications) are queued on the transaction as [`Pending`]. They run after its COMMIT
//! succeeds, in the order they were queued, and are dropped with a unit or transaction that is
//! rolled back. A read inside a write session sees the queued subscription writes
//! (`SqliteStore::sub_get`), as `get_for_write` sees pending entity writes.

use super::{CensusKey, SqliteStore, Writer, db_err, poisoned};
use crate::error::{NgsiError, NgsiResult};
use crate::store::session;
use serde_json::Value;
use std::cell::RefCell;
use std::sync::{Arc, MutexGuard};

/// How many recent transactions keep their outcome for `settle`. A request settles right after
/// its handler returns, so its transactions are among the last few; one older than this is answered
/// with an error rather than assumed committed.
pub(super) const OUTCOMES_KEPT: usize = 4096;

/// What a savepoint must restore when it is rolled back.
pub(super) struct Mark {
    census_log: usize,
    next_seq: i64,
    pending: usize,
}

/// A change to memory, or an effect, that waits for the transaction's COMMIT.
pub(super) enum Pending {
    /// The subscription mirror's entry for (tenant, id): the new value, or `None` when removed.
    Sub { tenant: String, id: String, value: Option<Arc<Value>> },
    /// An effect published with `EntityStore::publish`.
    Run(Box<dyn FnOnce() + Send>),
}

thread_local! {
    /// The stores (by address) whose unit lock this thread holds, innermost last.
    static UNITS: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

/// Held while a unit runs: the unit lock (outermost unit only) and this thread's unit stack entry.
pub(super) struct UnitGuard<'a> {
    store: &'a SqliteStore,
    _lock: Option<MutexGuard<'a, ()>>,
}

impl Drop for UnitGuard<'_> {
    fn drop(&mut self) {
        let outermost = UNITS.with(|u| {
            let mut stack = u.borrow_mut();
            stack.pop();
            !stack.contains(&self.store.key())
        });
        // A panic inside a unit leaves its savepoints open; the whole transaction is abandoned.
        if outermost
            && std::thread::panicking()
            && let Ok(mut w) = self.store.writer.lock()
        {
            w.abort(NgsiError::internal("a write panicked; its transaction was rolled back"));
        }
    }
}

impl Writer {
    /// Joins the open transaction or opens one.
    fn begin(&mut self) -> NgsiResult<()> {
        if !self.in_txn {
            self.conn.execute_batch("BEGIN IMMEDIATE").map_err(db_err)?;
            self.in_txn = true;
            self.txn_has_work = false;
            self.generation += 1;
        }
        Ok(())
    }

    /// Opens a unit: joins or opens the transaction and sets a savepoint.
    pub(super) fn savepoint(&mut self) -> NgsiResult<()> {
        self.begin()?;
        let depth = self.marks.len();
        self.conn.execute_batch(&format!("SAVEPOINT unit{depth}")).map_err(db_err)?;
        self.marks.push(Mark {
            census_log: self.census_log.len(),
            next_seq: self.next_seq,
            pending: self.pending.len(),
        });
        Ok(())
    }

    /// Records a census change, so that a unit rolled back can undo it.
    pub(super) fn count(&mut self, key: CensusKey, delta: i64) {
        *self.census.entry(key).or_default() += delta;
        if !self.marks.is_empty() {
            self.census_log.push((key, delta));
        }
    }

    /// Ends the innermost unit: RELEASE when `ok`, otherwise ROLLBACK TO and RELEASE.
    pub(super) fn release(&mut self, ok: bool) -> NgsiResult<()> {
        let Some(mark) = self.marks.pop() else { return Err(NgsiError::internal("no unit to end")) };
        let depth = self.marks.len();
        let sql =
            if ok { format!("RELEASE unit{depth}") } else { format!("ROLLBACK TO unit{depth}; RELEASE unit{depth}") };
        if let Err(e) = self.conn.execute_batch(&sql).map_err(db_err) {
            self.abort(e.clone());
            return Err(e);
        }
        if !ok {
            for (key, delta) in self.census_log.drain(mark.census_log..).collect::<Vec<_>>() {
                *self.census.entry(key).or_default() -= delta;
            }
            self.next_seq = mark.next_seq;
            self.pending.truncate(mark.pending);
            // Name ids handed out inside the unit no longer exist.
            self.names.clear();
        }
        if !self.marks.is_empty() {
            return Ok(());
        }
        self.census_log.clear();
        if ok {
            self.txn_has_work = true;
            if !session::record(self.generation) {
                self.unowned = true;
            }
        } else if !self.txn_has_work && !self.unowned {
            // Nothing of this transaction was kept: end it instead of leaving it open.
            self.in_txn = false;
            self.names.clear();
            self.census.clear();
            self.pending.clear();
            self.conn.execute_batch("ROLLBACK").map_err(db_err)?;
        }
        Ok(())
    }

    /// Abandons the open transaction and records `error` as its outcome.
    pub(super) fn abort(&mut self, error: NgsiError) {
        if self.in_txn {
            let _ = self.conn.execute_batch("ROLLBACK");
            self.remember(self.generation, Err(error));
        }
        self.in_txn = false;
        self.unowned = false;
        self.marks.clear();
        self.census_log.clear();
        self.names.clear();
        self.census.clear();
        self.pending.clear();
    }

    /// Commits the open transaction, if any, and records its outcome under its generation.
    pub(super) fn commit(&mut self) -> NgsiResult<()> {
        if !self.in_txn {
            return Ok(());
        }
        self.in_txn = false;
        self.unowned = false;
        let result = self.flush_census().and_then(|()| self.conn.execute_batch("COMMIT").map_err(db_err));
        if result.is_err() {
            // Name ids handed out inside the failed transaction may not exist any more.
            self.names.clear();
            self.census.clear();
            self.pending.clear();
            let _ = self.conn.execute_batch("ROLLBACK");
        } else {
            let pending = std::mem::take(&mut self.pending);
            self.ready.extend(pending);
        }
        self.remember(self.generation, result.clone());
        result
    }

    pub(super) fn remember(&mut self, generation: u64, outcome: NgsiResult<()>) {
        if self.outcomes.len() == OUTCOMES_KEPT {
            self.outcomes.pop_front();
        }
        self.outcomes.push_back((generation, outcome));
    }

    /// Answers for the transactions in `tickets`. The open transaction is committed when one of
    /// them is it, or when it holds unowned writes. Every ticket then needs a recorded Ok.
    pub(super) fn settle(&mut self, tickets: &[u64]) -> NgsiResult<()> {
        if self.in_txn && (self.unowned || tickets.contains(&self.generation)) {
            let open = self.generation;
            if let Err(e) = self.commit()
                && !tickets.contains(&open)
            {
                tracing::error!(error = %e.detail, generation = open, "writes made outside a request lost");
            }
        }
        for ticket in tickets {
            match self.outcomes.iter().rev().find(|(g, _)| g == ticket) {
                Some((_, outcome)) => outcome.clone()?,
                None => {
                    return Err(NgsiError::internal(format!(
                        "write not acknowledged: the outcome of transaction {ticket} is no longer known"
                    )));
                }
            }
        }
        Ok(())
    }
}

impl SqliteStore {
    fn key(&self) -> usize {
        self as *const Self as usize
    }

    /// Enters a unit on this thread: takes the unit lock unless an enclosing unit holds it.
    pub(super) fn enter_unit(&self) -> UnitGuard<'_> {
        let key = self.key();
        let nested = UNITS.with(|u| u.borrow().contains(&key));
        let lock = (!nested).then(|| self.units.lock().unwrap_or_else(|e| e.into_inner()));
        UNITS.with(|u| u.borrow_mut().push(key));
        UnitGuard { store: self, _lock: lock }
    }

    /// Whether this thread is inside a unit of this store.
    pub(super) fn in_unit(&self) -> bool {
        UNITS.with(|u| u.borrow().contains(&self.key()))
    }

    /// Runs `f` on the writer as one unit.
    pub(super) fn write<T>(&self, f: impl FnOnce(&mut Writer) -> NgsiResult<T>) -> NgsiResult<T> {
        let _unit = self.enter_unit();
        let mut w = self.writer()?;
        w.savepoint()?;
        let result = f(&mut w);
        w.release(result.is_ok())?;
        result
    }

    /// Runs `f`, which calls this store's write methods, as one unit.
    pub(super) fn unit(&self, f: &mut dyn FnMut() -> NgsiResult<()>) -> NgsiResult<()> {
        let _unit = self.enter_unit();
        self.writer()?.savepoint()?;
        let result = f();
        self.writer()?.release(result.is_ok())?;
        result
    }

    /// Applies what the last COMMIT made ready, in order, under the writer lock so that two
    /// transactions' publications never interleave. Runs after every commit and settle. The
    /// subscription mirror is not locked while an effect runs, so an effect reads the
    /// subscriptions (`sub_list`) exactly as the commit stands at its own point.
    pub(super) fn publish_ready(&self, w: &mut Writer) -> NgsiResult<()> {
        let ready = std::mem::take(&mut w.ready);
        let mut mirror = None;
        for item in ready {
            match item {
                Pending::Sub { tenant, id, value } => {
                    let held = match &mut mirror {
                        Some(held) => held,
                        None => mirror.insert(self.subscriptions.write().map_err(|_| poisoned())?),
                    };
                    match value {
                        Some(value) => {
                            held.entry(tenant).or_default().insert(id, value);
                        }
                        None => {
                            if let Some(t) = held.get_mut(&tenant) {
                                t.remove(&id);
                            }
                        }
                    }
                }
                Pending::Run(effect) => {
                    mirror = None;
                    effect();
                }
            }
        }
        Ok(())
    }

    /// The committed subscription (tenant, id), from the mirror.
    pub(super) fn committed_sub(&self, tenant: &str, id: &str) -> NgsiResult<Option<Arc<Value>>> {
        Ok(self.subscriptions.read().map_err(|_| poisoned())?.get(tenant).and_then(|t| t.get(id)).cloned())
    }

    /// The subscription (tenant, id) as the open transaction leaves it, when it wrote it.
    pub(super) fn pending_sub(w: &Writer, tenant: &str, id: &str) -> Option<Option<Arc<Value>>> {
        w.pending.iter().rev().find_map(|p| match p {
            Pending::Sub { tenant: t, id: i, value } if t == tenant && i == id => Some(value.clone()),
            _ => None,
        })
    }

    /// The writer, for a commit: waits for any unit in progress, so no commit splits one.
    pub(super) fn writer_between_units(&self) -> NgsiResult<(UnitGuard<'_>, MutexGuard<'_, Writer>)> {
        if self.in_unit() {
            return Err(NgsiError::internal("a commit inside a write unit"));
        }
        let unit = self.enter_unit();
        let w = self.writer.lock().map_err(|_| poisoned())?;
        Ok((unit, w))
    }
}
