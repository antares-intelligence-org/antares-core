//! SQLite backend: entities, their indexes and subscriptions in one database file, read through
//! a bounded page cache, so the data set is limited by disk rather than RAM.
//!
//! Layout. `entities` holds each entity once, as LZ4-compressed expanded JSON keyed by a
//! creation sequence (queries return creation order, as the memory store does). Selection runs
//! on disk indexes: `entity_types` (tenant, type, seq), `entity_members` (tenant, attribute,
//! seq), and the R*Tree `entity_locations` with the bounding box of each entity's `location`.
//! The `census_*` tables keep the counts that type and attribute discovery report, maintained on
//! every write, so discovery never scans entities. IRIs and tenant names are stored once in
//! `names` and referenced by integer id.
//!
//! Transactions. All writes go through one writer connection. The first write after a commit
//! opens a transaction that stays open until a request settles it (`EntityStore::settle`, once
//! per mutating request), so a batch of N entities is one transaction. Each write is a unit, a
//! savepoint in that transaction, that leaves nothing when it fails (`txn`). Readers use separate
//! connections in WAL mode and see committed data only; read-modify-write paths use
//! [`EntityStore::get_for_write`], which reads through the writer and sees its pending changes.
//!
//! Durability. `synchronous=FULL` in fsync mode (a commit is on stable storage before the
//! request is answered) and `NORMAL` otherwise (a commit survives a crash of the broker
//! process; the last commits can be lost on power failure until the next checkpoint).

use super::{AttrCensus, Census, EntityStore, Facets, Page, TypeCensus, WriteSession, page_from_candidates, session};
use crate::error::{ErrorKind, NgsiError, NgsiResult};
use crate::model::entity::Expanded;
use crate::query::EntityFilter;
#[cfg(test)]
pub(crate) mod faults;
#[cfg(test)]
mod publication_tests;
mod select;
#[cfg(test)]
mod settle_tests;
mod temporal;
mod txn;
#[cfg(test)]
mod unit_tests;
mod values;

use super::partial::unreadable;
use rusqlite::{
    Connection, OptionalExtension, functions::FunctionFlags, params, params_from_iter, types::Value as Sql,
};
use select::Selection;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use values::ValueIndex;

/// 2 added the temporal tables; a version 1 file is upgraded in place (the tables are new).
const SCHEMA_VERSION: &str = "3";

/// Oldest SQLite accepted: 3.51.3 (2026-03-13) fixes the WAL-reset corruption bug, which affects
/// 3.7.0 through 3.51.2 in WAL mode with several connections on one file, as this store uses
/// (https://sqlite.org/wal.html#walresetbug). The fix was also backported to 3.44.6 and 3.50.7;
/// those are not accepted here because they were not checked.
const MIN_SQLITE_VERSION: i32 = 3_051_003;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS names(id INTEGER PRIMARY KEY, iri TEXT NOT NULL UNIQUE);
CREATE TABLE IF NOT EXISTS entities(
    seq INTEGER PRIMARY KEY,
    tenant INTEGER NOT NULL,
    id TEXT NOT NULL,
    body BLOB NOT NULL);
CREATE UNIQUE INDEX IF NOT EXISTS entities_by_id ON entities(tenant, id);
CREATE INDEX IF NOT EXISTS entities_by_tenant ON entities(tenant, seq);
CREATE TABLE IF NOT EXISTS entity_types(
    tenant INTEGER NOT NULL, type INTEGER NOT NULL, seq INTEGER NOT NULL,
    PRIMARY KEY(tenant, type, seq)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS entity_members(
    tenant INTEGER NOT NULL, member INTEGER NOT NULL, seq INTEGER NOT NULL,
    PRIMARY KEY(tenant, member, seq)) WITHOUT ROWID;
CREATE VIRTUAL TABLE IF NOT EXISTS entity_locations USING rtree(seq, min_x, max_x, min_y, max_y);
CREATE TABLE IF NOT EXISTS census_types(
    tenant INTEGER NOT NULL, type INTEGER NOT NULL, n INTEGER NOT NULL,
    PRIMARY KEY(tenant, type)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS census_attrs(
    tenant INTEGER NOT NULL, attr INTEGER NOT NULL, n INTEGER NOT NULL,
    PRIMARY KEY(tenant, attr)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS census_links(
    tenant INTEGER NOT NULL, type INTEGER NOT NULL, attr INTEGER NOT NULL, kind INTEGER NOT NULL,
    n INTEGER NOT NULL, PRIMARY KEY(tenant, type, attr, kind)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS subscriptions(
    tenant TEXT NOT NULL, id TEXT NOT NULL, body TEXT NOT NULL,
    PRIMARY KEY(tenant, id)) WITHOUT ROWID;
";

/// Name ids cached by the writer before this many entries are dropped and reloaded on demand.
const NAME_CACHE_LIMIT: usize = 100_000;

fn db_err(e: rusqlite::Error) -> NgsiError {
    if e.sqlite_error_code() == Some(rusqlite::ErrorCode::OperationInterrupted) {
        return NgsiError::new(ErrorKind::TooComplexQuery, "the query exceeded the query time budget");
    }
    NgsiError::internal(format!("database error: {e}"))
}

fn poisoned() -> NgsiError {
    NgsiError::internal("database lock poisoned")
}

fn pack(entity: &Expanded) -> NgsiResult<Vec<u8>> {
    let text = serde_json::to_vec(entity).map_err(|e| NgsiError::internal(e.to_string()))?;
    Ok(lz4_flex::compress_prepend_size(&text))
}

/// The stored text of an entity.
fn inflate(body: &[u8]) -> NgsiResult<Vec<u8>> {
    lz4_flex::decompress_size_prepended(body).map_err(unreadable)
}

fn unpack(body: &[u8]) -> NgsiResult<Expanded> {
    serde_json::from_slice(&inflate(body)?).map_err(unreadable)
}

/// Settings for [`SqliteStore::open`].
#[derive(Debug, Clone)]
pub struct SqliteOptions {
    pub fsync: bool,
    /// Total page cache across all connections, in MiB.
    pub cache_mib: usize,
    pub readers: usize,
    /// A query still running after this long is stopped (the HTTP layer has answered 403
    /// TooComplexQuery by then), so abandoned queries do not keep a connection busy.
    pub query_timeout: std::time::Duration,
}

fn configure(conn: &Connection, options: &SqliteOptions, cache_kib: usize) -> rusqlite::Result<()> {
    conn.busy_timeout(std::time::Duration::from_secs(30))?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", if options.fsync { "FULL" } else { "NORMAL" })?;
    // On macOS plain fsync does not flush the drive's cache; F_FULLFSYNC does (no-op elsewhere).
    conn.pragma_update(None, "fullfsync", options.fsync)?;
    conn.pragma_update(None, "checkpoint_fullfsync", options.fsync)?;
    conn.pragma_update(None, "cache_size", -(cache_kib as i64))?;
    conn.pragma_update(None, "mmap_size", 0)?;
    conn.pragma_update(None, "temp_store", "FILE")?;
    conn.pragma_update(None, "journal_size_limit", 64 * 1024 * 1024)?;
    // regexp(pattern, text) for idPattern; compiled patterns are cached per statement.
    conn.create_scalar_function(
        "regexp",
        2,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            let re: Arc<regex::Regex> = ctx
                .get_or_create_aux(0, |vr| -> Result<_, Box<dyn std::error::Error + Send + Sync>> {
                    Ok(regex::Regex::new(vr.as_str()?)?)
                })?;
            let text = ctx.get_raw(1).as_str().unwrap_or_default();
            Ok(re.is_match(text))
        },
    )?;
    Ok(())
}

/// The settings SQLite actually applied to a connection, read back rather than assumed.
fn effective_settings(conn: &Connection) -> rusqlite::Result<Value> {
    let text = |name: &str| conn.pragma_query_value(None, name, |r| r.get::<_, String>(0));
    let number = |name: &str| conn.pragma_query_value(None, name, |r| r.get::<_, i64>(0));
    let synchronous = match number("synchronous")? {
        0 => "OFF",
        1 => "NORMAL",
        2 => "FULL",
        3 => "EXTRA",
        _ => "unknown",
    };
    Ok(serde_json::json!({
        "journalMode": text("journal_mode")?,
        "synchronous": synchronous,
        "fullfsync": number("fullfsync")? != 0,
        "checkpointFullfsync": number("checkpoint_fullfsync")? != 0,
        "walAutocheckpointPages": number("wal_autocheckpoint")?,
        "journalSizeLimitBytes": number("journal_size_limit")?,
        "pageSizeBytes": number("page_size")?,
        "cacheSizeKib": -number("cache_size")?,
        "mmapSizeBytes": number("mmap_size")?,
    }))
}

/// A census counter: (table, tenant, key ids...). Unused key slots are 0.
type CensusKey = (CensusTable, i64, i64, i64, i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum CensusTable {
    Types,
    Attrs,
    Links,
}

struct Writer {
    conn: Connection,
    in_txn: bool,
    /// The generation of the open transaction, or of the last one when none is open.
    generation: u64,
    /// A write outside any write session joined the open transaction, so any settle commits it.
    unowned: bool,
    /// The outcome of each recent transaction, oldest first, for `settle`.
    outcomes: VecDeque<(u64, NgsiResult<()>)>,
    /// Whether a unit of the open transaction was released (its work is kept).
    txn_has_work: bool,
    /// The open units (savepoints), innermost last.
    marks: Vec<txn::Mark>,
    /// Census changes made inside open units, so a unit rolled back can undo its own.
    census_log: Vec<(CensusKey, i64)>,
    /// Memory changes and effects of the open transaction, run after its COMMIT (`txn`).
    pending: Vec<txn::Pending>,
    /// What the last successful COMMIT released, until `SqliteStore::publish_ready` runs it.
    ready: Vec<txn::Pending>,
    names: HashMap<String, i64>,
    next_seq: i64,
    /// Census changes of the open transaction, written once at commit.
    census: HashMap<CensusKey, i64>,
}

impl Writer {
    fn new(conn: Connection, next_seq: i64) -> Self {
        Self {
            conn,
            in_txn: false,
            generation: 0,
            unowned: false,
            outcomes: VecDeque::with_capacity(txn::OUTCOMES_KEPT),
            txn_has_work: false,
            marks: Vec::new(),
            census_log: Vec::new(),
            pending: Vec::new(),
            ready: Vec::new(),
            names: HashMap::new(),
            next_seq,
            census: HashMap::new(),
        }
    }

    fn name(&mut self, iri: &str) -> NgsiResult<i64> {
        if let Some(id) = self.names.get(iri) {
            return Ok(*id);
        }
        self.conn
            .prepare_cached("INSERT INTO names(iri) VALUES (?1) ON CONFLICT(iri) DO NOTHING")
            .and_then(|mut s| s.execute([iri]))
            .map_err(db_err)?;
        let id: i64 = self
            .conn
            .prepare_cached("SELECT id FROM names WHERE iri = ?1")
            .and_then(|mut s| s.query_row([iri], |r| r.get(0)))
            .map_err(db_err)?;
        if self.names.len() >= NAME_CACHE_LIMIT {
            self.names.clear();
        }
        self.names.insert(iri.to_string(), id);
        Ok(id)
    }

    fn lookup(&self, tenant: i64, id: &str) -> NgsiResult<Option<(i64, Vec<u8>)>> {
        self.conn
            .prepare_cached("SELECT seq, body FROM entities WHERE tenant = ?1 AND id = ?2")
            .and_then(|mut s| s.query_row(params![tenant, id], |r| Ok((r.get(0)?, r.get(1)?))).optional())
            .map_err(db_err)
    }

    /// Adds (`delta` = 1) or removes (`delta` = -1) an entity's index rows and census counts.
    fn index(&mut self, tenant: i64, seq: i64, facets: &Facets, delta: i64) -> NgsiResult<()> {
        let types = facets.types.iter().map(|t| self.name(t)).collect::<NgsiResult<Vec<_>>>()?;
        let mut attrs = Vec::with_capacity(facets.attrs.len());
        for (attr, kinds) in &facets.attrs {
            let kind_ids = if kinds.is_empty() {
                vec![self.name("")?]
            } else {
                kinds.iter().map(|k| self.name(k)).collect::<NgsiResult<Vec<_>>>()?
            };
            attrs.push((self.name(attr)?, kind_ids));
        }
        let (row_sql_types, row_sql_members) = if delta > 0 {
            (
                "INSERT OR IGNORE INTO entity_types(tenant, type, seq) VALUES (?1, ?2, ?3)",
                "INSERT OR IGNORE INTO entity_members(tenant, member, seq) VALUES (?1, ?2, ?3)",
            )
        } else {
            (
                "DELETE FROM entity_types WHERE tenant = ?1 AND type = ?2 AND seq = ?3",
                "DELETE FROM entity_members WHERE tenant = ?1 AND member = ?2 AND seq = ?3",
            )
        };
        for t in &types {
            self.conn
                .prepare_cached(row_sql_types)
                .and_then(|mut s| s.execute(params![tenant, t, seq]))
                .map_err(db_err)?;
        }
        for member in &facets.members {
            let m = self.name(member)?;
            self.conn
                .prepare_cached(row_sql_members)
                .and_then(|mut s| s.execute(params![tenant, m, seq]))
                .map_err(db_err)?;
        }
        for (member, keys) in &facets.values {
            let m = self.name(member)?;
            values::write(&self.conn, tenant, m, keys, seq, delta)?;
        }
        if delta > 0 {
            if let Some([x0, y0, x1, y1]) = facets.location {
                self.conn
                    .prepare_cached(
                        "INSERT OR REPLACE INTO entity_locations(seq, min_x, max_x, min_y, max_y) VALUES (?1, ?2, ?3, ?4, ?5)",
                    )
                    .and_then(|mut s| s.execute(params![seq, x0, x1, y0, y1]))
                    .map_err(db_err)?;
            }
        } else {
            self.conn
                .prepare_cached("DELETE FROM entity_locations WHERE seq = ?1")
                .and_then(|mut s| s.execute([seq]))
                .map_err(db_err)?;
        }
        for t in &types {
            self.count((CensusTable::Types, tenant, *t, 0, 0), delta);
            for (a, kinds) in &attrs {
                for k in kinds {
                    self.count((CensusTable::Links, tenant, *t, *a, *k), delta);
                }
            }
        }
        for (a, _) in &attrs {
            self.count((CensusTable::Attrs, tenant, *a, 0, 0), delta);
        }
        Ok(())
    }

    /// Applies the transaction's census changes and drops counters that reached zero.
    fn flush_census(&mut self) -> NgsiResult<()> {
        const TYPES: &str = "INSERT INTO census_types(tenant, type, n) VALUES (?1, ?2, ?5)
            ON CONFLICT(tenant, type) DO UPDATE SET n = n + excluded.n";
        const ATTRS: &str = "INSERT INTO census_attrs(tenant, attr, n) VALUES (?1, ?2, ?5)
            ON CONFLICT(tenant, attr) DO UPDATE SET n = n + excluded.n";
        const LINKS: &str = "INSERT INTO census_links(tenant, type, attr, kind, n) VALUES (?1, ?2, ?3, ?4, ?5)
            ON CONFLICT(tenant, type, attr, kind) DO UPDATE SET n = n + excluded.n";
        let mut shrank = false;
        for ((table, tenant, a, b, c), delta) in std::mem::take(&mut self.census) {
            if delta == 0 {
                continue;
            }
            shrank |= delta < 0;
            let sql = match table {
                CensusTable::Types => TYPES,
                CensusTable::Attrs => ATTRS,
                CensusTable::Links => LINKS,
            };
            let mut stmt = self.conn.prepare_cached(sql).map_err(db_err)?;
            // Statements without ?3/?4 ignore those values.
            for (i, v) in [tenant, a, b, c, delta].into_iter().enumerate() {
                if stmt.parameter_name(i + 1).is_some() {
                    stmt.raw_bind_parameter(i + 1, v).map_err(db_err)?;
                }
            }
            stmt.raw_execute().map_err(db_err)?;
        }
        if shrank {
            self.conn
                .execute_batch(
                    "DELETE FROM census_types WHERE n <= 0; DELETE FROM census_attrs WHERE n <= 0;
                     DELETE FROM census_links WHERE n <= 0;",
                )
                .map_err(db_err)?;
        }
        Ok(())
    }
}

pub struct SqliteStore {
    writer: Mutex<Writer>,
    /// Held by the thread running a unit, and by commits (`txn`).
    units: Mutex<()>,
    readers: Vec<Mutex<Connection>>,
    /// Subscriptions are few and read on every change, so they are mirrored in memory.
    subscriptions: RwLock<HashMap<String, BTreeMap<String, Arc<Value>>>>,
    label: &'static str,
    query_timeout: std::time::Duration,
    /// Linked SQLite and the settings read back from it at open, for /health and the log.
    details: Value,
}

impl SqliteStore {
    pub fn open(path: &Path, options: SqliteOptions) -> anyhow::Result<Self> {
        if rusqlite::version_number() < MIN_SQLITE_VERSION {
            anyhow::bail!(
                "SQLite {} is linked; the SQLite store needs 3.51.3 or later (WAL-reset bug fix)",
                rusqlite::version()
            );
        }
        let readers = options.readers.max(1);
        let cache_kib = (options.cache_mib.max(1) * 1024 / (readers + 1)).max(256);
        let conn = Connection::open(path)?;
        configure(&conn, &options, cache_kib)?;
        let effective = effective_settings(&conn)?;
        if effective["journalMode"] != "wal" {
            anyhow::bail!("{} could not be put in WAL mode (got {})", path.display(), effective["journalMode"]);
        }
        conn.execute_batch(SCHEMA)?;
        conn.execute_batch(temporal::SCHEMA)?;
        conn.execute_batch(values::SCHEMA)?;
        let version: Option<String> =
            conn.query_row("SELECT value FROM meta WHERE key = 'schema'", [], |r| r.get(0)).optional()?;
        match version.as_deref() {
            None => {
                conn.execute("INSERT INTO meta(key, value) VALUES ('schema', ?1)", [SCHEMA_VERSION])?;
            }
            Some(SCHEMA_VERSION) => {}
            Some("1" | "2") => {
                // One transaction: a stop on the way leaves the old version, and the next open
                // starts over.
                let txn = conn.unchecked_transaction()?;
                values::backfill(&txn)?;
                txn.execute("UPDATE meta SET value = ?1 WHERE key = 'schema'", [SCHEMA_VERSION])?;
                txn.commit()?;
            }
            Some(other) => {
                anyhow::bail!("{} has schema version {other}; this build expects {SCHEMA_VERSION}", path.display())
            }
        }
        let next_seq: i64 = conn.query_row("SELECT COALESCE(MAX(seq), 0) + 1 FROM entities", [], |r| r.get(0))?;
        let mut subscriptions: HashMap<String, BTreeMap<String, Arc<Value>>> = HashMap::new();
        {
            let mut stmt = conn.prepare("SELECT tenant, id, body FROM subscriptions")?;
            let rows =
                stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?;
            for row in rows {
                let (tenant, id, body) = row?;
                let sub: Value = serde_json::from_str(&body)?;
                subscriptions.entry(tenant).or_default().insert(id, Arc::new(sub));
            }
        }
        let mut pool = Vec::with_capacity(readers);
        for _ in 0..readers {
            let reader = Connection::open(path)?;
            configure(&reader, &options, cache_kib)?;
            // Every connection must run with the same durability settings as the writer.
            let mine = effective_settings(&reader)?;
            if mine != effective {
                anyhow::bail!("a read connection has different settings: {mine} against {effective}");
            }
            pool.push(Mutex::new(reader));
        }
        let details = serde_json::json!({
            "kind": "sqlite",
            "sqliteVersion": rusqlite::version(),
            "sqliteSourceId": conn.query_row("SELECT sqlite_source_id()", [], |r| r.get::<_, String>(0))?,
            "connections": {"writer": 1, "readers": readers},
            "effective": effective,
        });
        Ok(Self {
            writer: Mutex::new(Writer::new(conn, next_seq)),
            units: Mutex::new(()),
            readers: pool,
            subscriptions: RwLock::new(subscriptions),
            label: if options.fsync { "sqlite-fsync" } else { "sqlite-flush" },
            query_timeout: options.query_timeout,
            details,
        })
    }

    fn writer(&self) -> NgsiResult<MutexGuard<'_, Writer>> {
        self.writer.lock().map_err(|_| poisoned())
    }

    /// A free reader connection, or the least recently tried one when all are busy.
    fn reader(&self) -> NgsiResult<MutexGuard<'_, Connection>> {
        for slot in &self.readers {
            if let Ok(guard) = slot.try_lock() {
                return Ok(guard);
            }
        }
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let i = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % self.readers.len();
        self.readers[i].lock().map_err(|_| poisoned())
    }

    fn put_inner(&self, tenant: &str, entity: Expanded, must_be_new: bool) -> NgsiResult<()> {
        let mut facets = Facets::of(&entity);
        let body = pack(&entity)?;
        // The value keys come from the body as it is stored and as queries will read it, which is
        // not always `entity`: a JSON number does not always parse back to the float written.
        // Replacing and deleting take the keys of the old body the same way, and so does the
        // backfill, so the index always holds exactly the keys of the bodies.
        facets.values = crate::query::index::keys(&unpack(&body)?);
        self.write(|w| {
            let tenant_id = w.name(tenant)?;
            let seq = match w.lookup(tenant_id, &facets.id)? {
                Some(_) if must_be_new => return Err(NgsiError::already_exists(&facets.id)),
                Some((seq, old)) => {
                    let mut replaced = Facets::of(&unpack(&old)?);
                    values::difference(&mut replaced.values, &mut facets.values);
                    w.index(tenant_id, seq, &replaced, -1)?;
                    seq
                }
                None => {
                    let seq = w.next_seq;
                    w.next_seq += 1;
                    seq
                }
            };
            w.conn
                .prepare_cached(
                    "INSERT INTO entities(seq, tenant, id, body) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(seq) DO UPDATE SET body = excluded.body",
                )
                .and_then(|mut s| s.execute(params![seq, tenant_id, facets.id, body]))
                .map_err(db_err)?;
            w.index(tenant_id, seq, &facets, 1)
        })
    }

    /// The candidates of a query, as `<from> WHERE <conditions>` and the column to order by.
    fn selection(
        conn: &Connection,
        tenant: &str,
        filter: &EntityFilter,
    ) -> NgsiResult<(Selection, String, &'static str)> {
        let mut query = Selection::new(tenant);
        if let Some(rows) = query.exact(filter) {
            return Ok((query, rows, "e.seq"));
        }
        let values = ValueIndex::choose(conn, tenant, filter)?;
        let mut query = Selection::new(tenant);
        let (from, order) = query.build(filter, &values);
        Ok((query, from, order))
    }

    fn page(&self, tenant: &str, filter: &EntityFilter, limit: usize, offset: usize, count: bool) -> NgsiResult<Page> {
        let mut conn = self.reader()?;
        let deadline = std::time::Instant::now() + self.query_timeout;
        conn.progress_handler(1_000, Some(move || std::time::Instant::now() > deadline)).map_err(db_err)?;
        conn.execute_batch("BEGIN").map_err(db_err)?;
        let result = (|| {
            let (query, from, order) = Self::selection(&conn, tenant, filter)?;
            if !filter.needs_body() {
                let total = if count {
                    let sql = format!("SELECT COUNT(*) FROM {from}");
                    conn.prepare(&sql)
                        .and_then(|mut s| s.query_row(params_from_iter(&query.params), |r| r.get::<_, i64>(0)))
                        .map_err(db_err)? as usize
                } else {
                    0
                };
                let mut values = query.params.clone();
                values.push(Sql::Integer((limit + 1) as i64));
                values.push(Sql::Integer(offset as i64));
                let sql = format!(
                    "SELECT e.seq FROM {from} ORDER BY {order} LIMIT ?{} OFFSET ?{}",
                    values.len() - 1,
                    values.len()
                );
                let seqs: Vec<i64> = conn
                    .prepare(&sql)
                    .and_then(|mut s| s.query_map(params_from_iter(values), |r| r.get(0))?.collect())
                    .map_err(db_err)?;
                let more = seqs.len() > limit;
                let mut entities = Vec::with_capacity(limit.min(seqs.len()));
                let mut fetch = conn.prepare_cached("SELECT body FROM entities WHERE seq = ?1").map_err(db_err)?;
                for seq in seqs.iter().take(limit) {
                    let body: Vec<u8> = fetch.query_row([seq], |r| r.get(0)).map_err(db_err)?;
                    entities.push(Arc::new(unpack(&body)?));
                }
                let total = if count {
                    total
                } else if seqs.is_empty() && offset > 0 {
                    // Nothing at this offset: how many matches there are before it, at most `offset`.
                    let sql = format!("SELECT COUNT(*) FROM (SELECT 1 FROM {from} LIMIT ?{})", query.params.len() + 1);
                    let mut values = query.params.clone();
                    values.push(Sql::Integer(offset as i64));
                    conn.prepare(&sql)
                        .and_then(|mut s| s.query_row(params_from_iter(values), |r| r.get::<_, i64>(0)))
                        .map_err(db_err)? as usize
                } else {
                    offset + entities.len() + usize::from(more)
                };
                return Ok(Page { total, entities });
            }
            let sql = format!("SELECT e.body FROM {from} ORDER BY {order}");
            let mut stmt = conn.prepare(&sql).map_err(db_err)?;
            let rows = stmt.query_map(params_from_iter(&query.params), |r| r.get::<_, Vec<u8>>(0)).map_err(db_err)?;
            page_from_candidates(
                rows.map(|row| row.map_err(db_err).and_then(|b| inflate(&b))),
                filter,
                limit,
                offset,
                count,
            )
        })();
        let _ = conn.progress_handler(0, None::<fn() -> bool>);
        let _ = conn.execute_batch("COMMIT");
        result
    }
}

impl EntityStore for SqliteStore {
    fn label(&self) -> &'static str {
        self.label
    }

    fn details(&self) -> Value {
        self.details.clone()
    }

    fn temporal(&self) -> Option<&dyn crate::store::TemporalStore> {
        Some(self)
    }

    fn get(&self, tenant: &str, id: &str) -> NgsiResult<Option<Arc<Expanded>>> {
        {
            let conn = self.reader()?;
            let body: Option<Vec<u8>> = conn
                .prepare_cached(
                    "SELECT body FROM entities WHERE tenant = (SELECT id FROM names WHERE iri = ?1) AND id = ?2",
                )
                .and_then(|mut s| s.query_row(params![tenant, id], |r| r.get(0)).optional())
                .map_err(db_err)?;
            body.map(|b| unpack(&b).map(Arc::new)).transpose()
        }
    }

    fn get_for_write(&self, tenant: &str, id: &str) -> NgsiResult<Option<Arc<Expanded>>> {
        {
            // Not while another thread's unit is between two of its writes.
            let _unit = self.enter_unit();
            let mut w = self.writer()?;
            let tenant_id = w.name(tenant)?;
            w.lookup(tenant_id, id)?.map(|(_, b)| unpack(&b).map(Arc::new)).transpose()
        }
    }

    fn insert_new(&self, tenant: &str, entity: Expanded) -> NgsiResult<()> {
        self.put_inner(tenant, entity, true)
    }

    fn put(&self, tenant: &str, entity: Expanded) -> NgsiResult<()> {
        self.put_inner(tenant, entity, false)
    }

    fn remove(&self, tenant: &str, id: &str) -> NgsiResult<Option<Arc<Expanded>>> {
        self.write(|w| {
            let tenant_id = w.name(tenant)?;
            let Some((seq, body)) = w.lookup(tenant_id, id)? else { return Ok(None) };
            let entity = unpack(&body)?;
            w.index(tenant_id, seq, &Facets::of(&entity), -1)?;
            w.conn
                .prepare_cached("DELETE FROM entities WHERE seq = ?1")
                .and_then(|mut s| s.execute([seq]))
                .map_err(db_err)?;
            Ok(Some(Arc::new(entity)))
        })
    }

    fn query(&self, tenant: &str, filter: &EntityFilter, limit: usize, offset: usize, count: bool) -> NgsiResult<Page> {
        self.page(tenant, filter, limit, offset, count)
    }

    fn census(&self, tenant: &str) -> NgsiResult<Census> {
        {
            let conn = self.reader()?;
            conn.execute_batch("BEGIN").map_err(db_err)?;
            let result = (|| {
                let mut census = Census::default();
                let tenant_id = "(SELECT id FROM names WHERE iri = ?1)";
                let mut stmt = conn
                    .prepare_cached(&format!(
                        "SELECT n.iri, c.n FROM census_types c JOIN names n ON n.id = c.type WHERE c.tenant = {tenant_id}"
                    ))
                    .map_err(db_err)?;
                for row in
                    stmt.query_map([tenant], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))).map_err(db_err)?
                {
                    let (t, n) = row.map_err(db_err)?;
                    census.types.insert(t, TypeCensus { entities: n as usize, ..Default::default() });
                }
                let mut stmt = conn
                    .prepare_cached(&format!(
                        "SELECT n.iri, c.n FROM census_attrs c JOIN names n ON n.id = c.attr WHERE c.tenant = {tenant_id}"
                    ))
                    .map_err(db_err)?;
                for row in
                    stmt.query_map([tenant], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))).map_err(db_err)?
                {
                    let (a, n) = row.map_err(db_err)?;
                    census.attrs.insert(a, AttrCensus { entities: n as usize, ..Default::default() });
                }
                let mut stmt = conn
                    .prepare_cached(&format!(
                        "SELECT nt.iri, na.iri, nk.iri FROM census_links c
                         JOIN names nt ON nt.id = c.type JOIN names na ON na.id = c.attr JOIN names nk ON nk.id = c.kind
                         WHERE c.tenant = {tenant_id}"
                    ))
                    .map_err(db_err)?;
                let rows = stmt
                    .query_map([tenant], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
                    })
                    .map_err(db_err)?;
                for row in rows {
                    let (t, a, k) = row.map_err(db_err)?;
                    let kinds = census.types.entry(t.clone()).or_default().attrs.entry(a.clone()).or_default();
                    let attr = census.attrs.entry(a).or_default();
                    if !k.is_empty() {
                        kinds.insert(k.clone());
                        attr.kinds.insert(k);
                    }
                    attr.types.insert(t);
                }
                Ok(census)
            })();
            let _ = conn.execute_batch("COMMIT");
            result
        }
    }

    fn sub_put(&self, tenant: &str, id: &str, sub: Value) -> NgsiResult<()> {
        let body = serde_json::to_string(&sub).map_err(|e| NgsiError::internal(e.to_string()))?;
        self.write(|w| {
            w.conn
                .prepare_cached(
                    "INSERT INTO subscriptions(tenant, id, body) VALUES (?1, ?2, ?3)
                     ON CONFLICT(tenant, id) DO UPDATE SET body = excluded.body",
                )
                .and_then(|mut s| s.execute(params![tenant, id, body]))
                .map_err(db_err)?;
            // The mirror changes when the transaction commits.
            w.pending.push(txn::Pending::Sub { tenant: tenant.into(), id: id.into(), value: Some(Arc::new(sub)) });
            Ok(())
        })
    }

    fn sub_remove(&self, tenant: &str, id: &str) -> NgsiResult<Option<Arc<Value>>> {
        self.write(|w| {
            let current = match Self::pending_sub(w, tenant, id) {
                Some(pending) => pending,
                None => self.committed_sub(tenant, id)?,
            };
            w.conn
                .prepare_cached("DELETE FROM subscriptions WHERE tenant = ?1 AND id = ?2")
                .and_then(|mut s| s.execute(params![tenant, id]))
                .map_err(db_err)?;
            w.pending.push(txn::Pending::Sub { tenant: tenant.into(), id: id.into(), value: None });
            Ok(current)
        })
    }

    /// Inside a write session (a mutating request, or the notifier's bookkeeping) this reads the
    /// open transaction's pending write of the subscription first, so a read-modify-write starts
    /// from the latest value. Elsewhere it reads committed subscriptions only.
    fn sub_get(&self, tenant: &str, id: &str) -> NgsiResult<Option<Arc<Value>>> {
        if session::active()
            && let Some(pending) = Self::pending_sub(&*self.writer()?, tenant, id)
        {
            return Ok(pending);
        }
        self.committed_sub(tenant, id)
    }

    fn sub_list(&self, tenant: &str) -> NgsiResult<Vec<Arc<Value>>> {
        Ok(self
            .subscriptions
            .read()
            .map_err(|_| poisoned())?
            .get(tenant)
            .map(|t| t.values().cloned().collect())
            .unwrap_or_default())
    }

    fn sub_tenants(&self) -> NgsiResult<Vec<String>> {
        let subscriptions = self.subscriptions.read().map_err(|_| poisoned())?;
        Ok(subscriptions.iter().filter(|(_, t)| !t.is_empty()).map(|(name, _)| name.clone()).collect())
    }

    fn commit(&self) -> NgsiResult<()> {
        let (_unit, mut w) = self.writer_between_units()?;
        let result = w.commit();
        self.publish_ready(&mut w)?;
        result
    }

    fn settle(&self, session: &WriteSession) -> NgsiResult<()> {
        let tickets = session.tickets();
        let (_unit, mut w) = self.writer_between_units()?;
        let result = w.settle(&tickets);
        self.publish_ready(&mut w)?;
        result
    }

    fn publish(&self, effect: Box<dyn FnOnce() + Send>) -> NgsiResult<()> {
        if self.in_unit() {
            self.writer()?.pending.push(txn::Pending::Run(effect));
        } else {
            effect();
        }
        Ok(())
    }

    fn write_unit(&self, f: &mut dyn FnMut() -> NgsiResult<()>) -> NgsiResult<()> {
        self.unit(f)
    }
}

#[cfg(test)]
impl SqliteStore {
    /// Runs `f` on the writer connection, under the writer lock (fault installation in tests).
    pub(crate) fn with_writer_connection<T>(&self, f: impl FnOnce(&Connection) -> T) -> T {
        f(&self.writer().unwrap().conn)
    }

    /// SQLite's plan for the page query of `filter` (diagnostics for tests).
    pub(crate) fn explain(&self, tenant: &str, filter: &EntityFilter) -> Vec<String> {
        let conn = self.reader().unwrap();
        let (query, from, order) = Self::selection(&conn, tenant, filter).unwrap();
        let sql = format!("EXPLAIN QUERY PLAN SELECT e.seq FROM {from} ORDER BY {order} LIMIT 100");
        let mut stmt = conn.prepare(&sql).unwrap();
        stmt.query_map(params_from_iter(&query.params), |r| r.get::<_, String>(3))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }
}
