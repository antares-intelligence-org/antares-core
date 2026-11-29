//! The index on attribute values (`entity_values`): its rows, its upkeep, and the choice of the
//! part of a query it serves. What may be searched, and why the result is a superset of the
//! matches, is in [`crate::query::index`].

use super::select::Selection;
use super::{db_err, unpack};
use crate::error::NgsiResult;
use crate::query::EntityFilter;
use crate::query::index::{self, Clause, Key, Probe};
use rusqlite::types::Value as Sql;
use rusqlite::{Connection, params, params_from_iter};

/// Numbers are REAL, strings TEXT and the rest BLOB, which SQLite orders in that order, as
/// [`Key`] does. The column has no type, so a value keeps the one it is stored with.
pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS entity_values(
    tenant INTEGER NOT NULL, member INTEGER NOT NULL, value NOT NULL, seq INTEGER NOT NULL,
    PRIMARY KEY(tenant, member, value, seq)) WITHOUT ROWID;
";

/// The key of an attribute with too many values to index one by one, as SQL.
pub(super) const MANY: &str = "x'ff'";

/// Keys of one attribute searched as separate ordered ranges; more are looked up as one list.
pub(super) const SEPARATE_KEYS: usize = 8;

/// Index rows worth reading and sorting before the type index, which needs no sort and can stop
/// at the end of the page, is expected to be the better start. It bounds the time spent choosing.
const WORTH_SORTING: i64 = 2_000;

/// Conditions tested on each candidate row besides the ranges the query starts from.
const MAX_CONDITIONS: usize = 4;

/// Index ranges of one condition, and values bound for them, past which the value index is not
/// used for that condition. SQLite refuses a statement of more than 500 SELECTs in a compound one
/// or more than 32,766 bound values, and a condition this wide is no narrow start anyway. A
/// condition left out is still evaluated on every candidate's body, so the answer is the same.
const MAX_RANGES: usize = 64;
const MAX_BINDINGS: usize = 1_024;

pub(super) fn sql(key: &Key) -> Sql {
    match key {
        Key::Number(n) => Sql::Real(*n),
        Key::Text(text) => Sql::Text(text.clone()),
        Key::Bool(b) => Sql::Blob(vec![u8::from(*b)]),
        Key::Many => Sql::Blob(vec![0xff]),
    }
}

/// What of a query the value index serves.
#[derive(Debug, Default)]
pub(super) struct ValueIndex {
    /// The condition whose index ranges the query starts from.
    pub(super) driver: Option<Clause>,
    /// Further conditions, tested on the index before a body is read.
    pub(super) conditions: Vec<Clause>,
}

impl ValueIndex {
    /// Starts from the condition with the fewest index rows. One that would need a long sort is
    /// left to the other indexes.
    pub(super) fn choose(conn: &Connection, tenant: &str, filter: &EntityFilter) -> NgsiResult<Self> {
        let mut clauses = filter.q.as_ref().map(index::plan).unwrap_or_default();
        // Measured before any SQL of a clause is run, so no statement of it can be too large.
        clauses.retain(|clause| Self::fits(tenant, clause));
        let mut best: Option<(i64, usize)> = None;
        for (i, clause) in clauses.iter().enumerate() {
            let rows = Self::rows(conn, tenant, clause)?;
            let usable = rows < WORTH_SORTING || Self::ordered(clause);
            if usable && best.is_none_or(|(least, _)| rows < least) {
                best = Some((rows, i));
            }
        }
        let driver = best.map(|(_, i)| clauses.remove(i));
        clauses.retain(|c| c.len() <= SEPARATE_KEYS && c.iter().all(|(_, p)| matches!(p, Probe::Equal(_))));
        clauses.truncate(MAX_CONDITIONS);
        Ok(Self { driver, conditions: clauses })
    }

    /// Whether the SQL of `clause` stays within [`MAX_RANGES`] and [`MAX_BINDINGS`], measured by
    /// building it as a query would.
    fn fits(tenant: &str, clause: &Clause) -> bool {
        let mut query = Selection::new(tenant);
        let ranges = query.value_ranges(clause).len();
        ranges <= MAX_RANGES && query.params.len() <= MAX_BINDINGS
    }

    /// Whether the ranges of `clause` are each in creation order, so they merge without a sort.
    fn ordered(clause: &Clause) -> bool {
        clause.len() < SEPARATE_KEYS && clause.iter().all(|(_, p)| matches!(p, Probe::Equal(_)))
    }

    /// Index rows of `clause`, counted up to [`WORTH_SORTING`] per range.
    fn rows(conn: &Connection, tenant: &str, clause: &Clause) -> NgsiResult<i64> {
        let mut query = Selection::new(tenant);
        let mut rows = 0;
        let counts: Vec<String> = query
            .value_ranges(clause)
            .iter()
            .map(|range| format!("(SELECT COUNT(*) FROM ({range} LIMIT {WORTH_SORTING}))"))
            .collect();
        // SQLite limits the depth of an expression, so a long sum is added up in parts.
        for part in counts.chunks(100) {
            let sql = format!("SELECT {}", part.join(" + "));
            let mut stmt = conn.prepare(&sql).map_err(db_err)?;
            let used = stmt.parameter_count();
            rows += stmt.query_row(params_from_iter(&query.params[..used]), |r| r.get::<_, i64>(0)).map_err(db_err)?;
        }
        Ok(rows)
    }
}

/// Adds (`delta` = 1) or removes (`delta` = -1) the rows of one attribute of an entity.
pub(super) fn write(conn: &Connection, tenant: i64, member: i64, keys: &[Key], seq: i64, delta: i64) -> NgsiResult<()> {
    let statement = match delta > 0 {
        true => "INSERT OR IGNORE INTO entity_values(tenant, member, value, seq) VALUES (?1, ?2, ?3, ?4)",
        false => "DELETE FROM entity_values WHERE tenant = ?1 AND member = ?2 AND value = ?3 AND seq = ?4",
    };
    let mut stmt = conn.prepare_cached(statement).map_err(db_err)?;
    for key in keys {
        stmt.execute(params![tenant, member, sql(key), seq]).map_err(db_err)?;
    }
    Ok(())
}

/// Removes from `old` and `new` the keys they share, so an update writes only what changed.
pub(super) fn difference(old: &mut [(String, Vec<Key>)], new: &mut [(String, Vec<Key>)]) {
    for (name, keys) in old.iter_mut() {
        if let Some((_, others)) = new.iter_mut().find(|(n, _)| n == name) {
            let shared: Vec<Key> = keys.iter().filter(|k| others.contains(k)).cloned().collect();
            keys.retain(|k| !shared.contains(k));
            others.retain(|k| !shared.contains(k));
        }
    }
}

/// Indexes the entities of a database written before this index existed, in the transaction of
/// the caller.
pub(super) fn backfill(conn: &Connection) -> anyhow::Result<()> {
    conn.execute_batch("DELETE FROM entity_values")?;
    let mut entities = conn.prepare("SELECT seq, tenant, body FROM entities")?;
    let mut names = conn.prepare("SELECT id FROM names WHERE iri = ?1")?;
    let mut rows = entities.query([])?;
    while let Some(row) = rows.next()? {
        let (seq, tenant, body): (i64, i64, Vec<u8>) = (row.get(0)?, row.get(1)?, row.get(2)?);
        let entity = unpack(&body).map_err(|e| anyhow::anyhow!("{}", e.detail))?;
        for (member, keys) in index::keys(&entity) {
            // Every attribute name was stored with its entity (`entity_members`).
            let id: i64 = names.query_row([&member], |r| r.get(0))?;
            write(conn, tenant, id, &keys, seq, 1).map_err(|e| anyhow::anyhow!("{}", e.detail))?;
        }
    }
    Ok(())
}
