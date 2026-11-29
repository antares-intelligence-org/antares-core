//! Temporal evolution of entities in the SQLite store: one row per attribute instance, indexed by
//! entity, attribute and `observedAt`, written in the same transaction as entity changes.

use super::select::TENANT_ID;
use super::{SqliteStore, db_err, pack, unpack};
use crate::error::{NgsiError, NgsiResult};
use crate::model::entity::{self, Expanded};
use crate::model::vocab::*;
use crate::query::scope::ScopeQuery;
use crate::query::{EntityFilter, TypeExpr};
use crate::scope_history;
use crate::store::TemporalStore;
use crate::temporal::{
    InstanceSelection, TemporalEntity, TemporalPage, TimeProperty, TimeQuery, TimeRel, group_instances, instance_time,
    parse_datetime,
};
use rusqlite::{Connection, OptionalExtension, params, params_from_iter, types::Value as Sql};
use serde_json::{Value, json};

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS temporal_entities(
    tseq INTEGER PRIMARY KEY,
    tenant INTEGER NOT NULL,
    id TEXT NOT NULL,
    created TEXT NOT NULL,
    modified TEXT NOT NULL,
    deleted TEXT);
CREATE UNIQUE INDEX IF NOT EXISTS temporal_entities_by_id ON temporal_entities(tenant, id);
CREATE TABLE IF NOT EXISTS temporal_types(
    tenant INTEGER NOT NULL, type INTEGER NOT NULL, tseq INTEGER NOT NULL,
    PRIMARY KEY(tenant, type, tseq)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS temporal_types_by_entity ON temporal_types(tseq);
CREATE TABLE IF NOT EXISTS temporal_instances(
    iseq INTEGER PRIMARY KEY,
    tseq INTEGER NOT NULL,
    attr INTEGER NOT NULL,
    instance_id TEXT NOT NULL,
    dataset TEXT,
    observed INTEGER, created INTEGER, modified INTEGER, deleted INTEGER,
    body BLOB NOT NULL);
CREATE INDEX IF NOT EXISTS temporal_instances_by_time ON temporal_instances(tseq, attr, observed);
CREATE UNIQUE INDEX IF NOT EXISTS temporal_instances_by_id ON temporal_instances(tseq, attr, instance_id);
";

fn column(property: TimeProperty) -> &'static str {
    match property {
        TimeProperty::ObservedAt => "observed",
        TimeProperty::CreatedAt => "created",
        TimeProperty::ModifiedAt => "modified",
        TimeProperty::DeletedAt => "deleted",
    }
}

fn new_instance_id() -> String {
    format!("urn:ngsi-ld:instance:{}", uuid::Uuid::new_v4())
}

fn not_found(what: &str) -> NgsiError {
    NgsiError::not_found(format!("{what} was not found"))
}

/// Numbered SQL parameters (`?N`); `?1` is the tenant name.
struct Binder {
    params: Vec<Sql>,
}

impl Binder {
    fn new(tenant: &str) -> Self {
        Self { params: vec![Sql::Text(tenant.to_string())] }
    }

    fn bind(&mut self, value: impl Into<Sql>) -> String {
        self.params.push(value.into());
        format!("?{}", self.params.len())
    }

    fn name_id(&mut self, iri: &str) -> String {
        format!("(SELECT id FROM names WHERE iri = {})", self.bind(iri.to_string()))
    }

    /// `AND`-conditions on `temporal_instances i` for the selected attributes, time and datasets.
    fn instance_conditions(&mut self, selection: &InstanceSelection) -> String {
        let mut out = String::new();
        if let Some(attrs) = &selection.attrs {
            let ids: Vec<String> = attrs.iter().map(|a| self.name_id(a)).collect();
            out.push_str(&format!(" AND i.attr IN ({})", ids.join(", ")));
        }
        if let Some(TimeQuery { rel, at, end, property }) = selection.time {
            let col = column(property);
            let at = self.bind(at);
            match rel {
                TimeRel::Before => out.push_str(&format!(" AND i.{col} < {at}")),
                TimeRel::After => out.push_str(&format!(" AND i.{col} >= {at}")),
                TimeRel::Between => {
                    let end = self.bind(end.unwrap_or(i64::MAX));
                    out.push_str(&format!(" AND i.{col} >= {at} AND i.{col} < {end}"));
                }
            }
        }
        if let Some(datasets) = &selection.datasets {
            let mut parts = Vec::new();
            if datasets.iter().any(|d| d == "@none") {
                parts.push("i.dataset IS NULL".to_string());
            }
            let named: Vec<String> = datasets.iter().filter(|d| *d != "@none").map(|d| self.bind(d.clone())).collect();
            if !named.is_empty() {
                parts.push(format!("i.dataset IN ({})", named.join(", ")));
            }
            out.push_str(&format!(" AND ({})", parts.join(" OR ")));
        }
        out
    }

    fn type_condition(&mut self, expr: &TypeExpr) -> String {
        match expr {
            TypeExpr::Name(n) => format!(
                "EXISTS (SELECT 1 FROM temporal_types t WHERE t.tenant = te.tenant AND t.type = {} AND t.tseq = te.tseq)",
                self.name_id(n)
            ),
            TypeExpr::And(items) => {
                let parts: Vec<String> = items.iter().map(|i| self.type_condition(i)).collect();
                format!("({})", parts.join(" AND "))
            }
            TypeExpr::Or(items) => {
                let parts: Vec<String> = items.iter().map(|i| self.type_condition(i)).collect();
                format!("({})", parts.join(" OR "))
            }
        }
    }

    /// `FROM temporal_entities te WHERE ...` for a temporal query.
    fn entity_selection(&mut self, filter: &EntityFilter, selection: &InstanceSelection) -> String {
        let mut conditions = vec![format!("te.tenant = {TENANT_ID}")];
        let mut alternatives = Vec::new();
        for selector in &filter.selectors {
            let mut part = Vec::new();
            if !selector.ids().is_empty() {
                let marks: Vec<String> = selector.ids().iter().map(|id| self.bind(id.clone())).collect();
                part.push(format!("te.id IN ({})", marks.join(", ")));
            }
            if let Some(re) = selector.id_pattern() {
                part.push(format!("regexp({}, te.id)", self.bind(re.as_str().to_string())));
            }
            if let Some(types) = selector.types() {
                part.push(self.type_condition(types));
            }
            alternatives.push(if part.is_empty() { "1".to_string() } else { format!("({})", part.join(" AND ")) });
        }
        if !alternatives.is_empty() {
            conditions.push(format!("({})", alternatives.join(" OR ")));
        }
        let instances = self.instance_conditions(selection);
        conditions.push(format!("EXISTS (SELECT 1 FROM temporal_instances i WHERE i.tseq = te.tseq{instances})"));
        format!("FROM temporal_entities te WHERE {}", conditions.join(" AND "))
    }
}

/// Stamps an incoming instance for storage: a fresh `instanceId`, and system times unless set.
fn prepared(instance: &Value, now: &str) -> NgsiResult<(String, Expanded)> {
    let mut map = instance
        .as_object()
        .cloned()
        .ok_or_else(|| NgsiError::bad_data("an attribute instance must be a JSON object"))?;
    let instance_id = new_instance_id();
    map.insert(INSTANCE_ID.into(), json!([{"@id": instance_id}]));
    for key in [CREATED_AT, MODIFIED_AT] {
        map.entry(key.to_string()).or_insert_with(|| entity::datetime_value(now));
    }
    Ok((instance_id, map))
}

/// The members of a record that are kept as instances: the attributes and the Scope (whose
/// temporal evolution is reified, clause 4.5.6).
fn recorded(key: &str) -> bool {
    key == SCOPE || !entity::is_entity_member(key)
}

fn times(instance: &Value) -> [Option<i64>; 4] {
    [TimeProperty::ObservedAt, TimeProperty::CreatedAt, TimeProperty::ModifiedAt, TimeProperty::DeletedAt]
        .map(|p| instance_time(instance, p))
}

fn validate_times(instance: &Value) -> NgsiResult<()> {
    for property in [TimeProperty::ObservedAt, TimeProperty::DeletedAt] {
        if let Some(text) = entity::first_scalar(instance, property.iri()).and_then(Value::as_str) {
            parse_datetime(text)?;
        }
    }
    Ok(())
}

/// A row of `temporal_entities`.
#[derive(Clone)]
struct EvolutionRow {
    tseq: i64,
    created: String,
    modified: String,
    deleted: Option<String>,
}

impl EvolutionRow {
    fn read(r: &rusqlite::Row<'_>, at: usize) -> rusqlite::Result<Self> {
        Ok(Self { tseq: r.get(at)?, created: r.get(at + 1)?, modified: r.get(at + 2)?, deleted: r.get(at + 3)? })
    }

    /// From `SELECT tseq, id, created, modified, deleted`.
    fn read_query(r: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self { tseq: r.get(0)?, created: r.get(2)?, modified: r.get(3)?, deleted: r.get(4)? })
    }
}

impl SqliteStore {
    fn evolution_row(conn: &Connection, tenant: &str, id: &str) -> NgsiResult<Option<EvolutionRow>> {
        conn.prepare_cached(&format!(
            "SELECT tseq, created, modified, deleted FROM temporal_entities WHERE tenant = {TENANT_ID} AND id = ?2"
        ))
        .and_then(|mut s| s.query_row(params![tenant, id], |r| EvolutionRow::read(r, 0)).optional())
        .map_err(db_err)
    }

    /// Assembles the expanded temporal entity of `tseq` from its selected instances.
    fn assemble(
        conn: &Connection,
        tenant: &str,
        id: &str,
        row: EvolutionRow,
        selection: &InstanceSelection,
        scope_query: Option<&ScopeQuery>,
    ) -> NgsiResult<TemporalEntity> {
        let EvolutionRow { tseq, created, modified, deleted } = row;
        let mut out = Expanded::new();
        out.insert("@id".into(), json!(id));
        let types: Vec<String> = conn
            .prepare_cached(
                "SELECT n.iri FROM temporal_types t JOIN names n ON n.id = t.type WHERE t.tseq = ?1 ORDER BY n.iri",
            )
            .and_then(|mut s| s.query_map([tseq], |r| r.get(0))?.collect())
            .map_err(db_err)?;
        out.insert("@type".into(), json!(types));
        out.insert(CREATED_AT.into(), entity::datetime_value(&created));
        out.insert(MODIFIED_AT.into(), entity::datetime_value(&modified));
        if let Some(deleted) = deleted {
            out.insert(DELETED_AT.into(), entity::datetime_value(&deleted));
        }

        let property = selection.property();
        let col = column(property);
        let keep = selection.per_attribute();
        let latest_first = selection.last_n.is_some();
        let order = if latest_first { "DESC" } else { "ASC" };
        let mut binder = Binder::new(tenant);
        let tseq_mark = binder.bind(tseq);
        let conditions = binder.instance_conditions(selection);
        let limit_mark = binder.bind((keep + 1) as i64);
        let sql = format!(
            "SELECT n.iri, x.body, x.t FROM (
                 SELECT i.attr, i.body, i.{col} AS t,
                        ROW_NUMBER() OVER (PARTITION BY i.attr ORDER BY i.{col} {order}, i.iseq {order}) AS rn
                 FROM temporal_instances i WHERE i.tseq = {tseq_mark}{conditions}
             ) x JOIN names n ON n.id = x.attr WHERE x.rn <= {limit_mark} ORDER BY n.iri, x.rn"
        );
        let mut stmt = conn.prepare(&sql).map_err(db_err)?;
        // The tenant parameter (?1) is unused here; bind it anyway so numbering stays aligned.
        let rows = stmt
            .query_map(params_from_iter(&binder.params), |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?, r.get::<_, Option<i64>>(2)?))
            })
            .map_err(db_err)?;
        let mut decoded = Vec::new();
        let mut span: Option<(i64, i64)> = None;
        let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        let mut truncated = false;
        for row in rows {
            let (attr, body, t) = row.map_err(db_err)?;
            let seen = counts.entry(attr.clone()).or_default();
            *seen += 1;
            if *seen > keep {
                // More instances than returned: partial unless the client asked for exactly lastN.
                truncated |= selection.last_n.is_none_or(|n| n > keep);
                continue;
            }
            if let Some(t) = t {
                span = Some(span.map_or((t, t), |(lo, hi)| (lo.min(t), hi.max(t))));
            }
            decoded.push((attr, Value::Object(unpack(&body)?)));
        }
        for (attr, mut instances) in group_instances(decoded) {
            if latest_first {
                instances.reverse();
            }
            out.insert(attr, Value::Array(instances));
        }
        if let Some(query) = scope_query {
            Self::add_scope_in_force(conn, tseq, selection, query, &mut out)?;
        }
        Ok(TemporalEntity { entity: out, truncated, span })
    }

    /// For a temporal Scope query, the Scope instance already in force when the query interval
    /// starts is shown before the instances within the interval when the Scope query matches it
    /// (clause 4.18, Annex C.5.16), unless lastN is already reached or Scope is not selected.
    fn add_scope_in_force(
        conn: &Connection,
        tseq: i64,
        selection: &InstanceSelection,
        query: &ScopeQuery,
        out: &mut Expanded,
    ) -> NgsiResult<()> {
        let start = match selection.time {
            Some(TimeQuery { rel: TimeRel::After | TimeRel::Between, at, .. }) => at,
            _ => return Ok(()),
        };
        let selected = selection.attrs.as_ref().is_none_or(|a| a.iter().any(|a| a == SCOPE))
            && selection.datasets.as_ref().is_none_or(|d| d.iter().any(|d| d == "@none"));
        let shown = out.get(SCOPE).and_then(Value::as_array).map_or(0, Vec::len);
        if !selected || shown >= selection.per_attribute() {
            return Ok(());
        }
        let col = column(selection.property());
        let body: Option<Vec<u8>> = conn
            .prepare_cached(&format!(
                "SELECT body FROM temporal_instances WHERE tseq = ?1 AND attr = (SELECT id FROM names WHERE iri = ?2)
                 AND {col} < ?3 ORDER BY {col} DESC, iseq DESC LIMIT 1"
            ))
            .and_then(|mut s| s.query_row(params![tseq, SCOPE, start], |r| r.get(0)).optional())
            .map_err(db_err)?;
        let Some(body) = body else { return Ok(()) };
        let instance = Value::Object(unpack(&body)?);
        if crate::scope_history::segments(std::slice::from_ref(&instance), selection.property())
            .first()
            .is_none_or(|s| !query.matches_scopes(&s.scopes))
        {
            return Ok(());
        }
        let mut instances = out.get(SCOPE).and_then(Value::as_array).cloned().unwrap_or_default();
        match selection.last_n.is_some() {
            true => instances.push(instance),
            false => instances.insert(0, instance),
        }
        out.insert(SCOPE.into(), Value::Array(instances));
        Ok(())
    }

    /// Every recorded Scope instance of an evolution, in the order recorded.
    fn scope_instances(conn: &Connection, tseq: i64) -> NgsiResult<Vec<Value>> {
        let bodies: Vec<Vec<u8>> = conn
            .prepare_cached(
                "SELECT body FROM temporal_instances WHERE tseq = ?1 AND attr = (SELECT id FROM names WHERE iri = ?2)
                 ORDER BY iseq",
            )
            .and_then(|mut s| s.query_map(params![tseq, SCOPE], |r| r.get(0))?.collect())
            .map_err(db_err)?;
        bodies.iter().map(|b| unpack(b).map(Value::Object)).collect()
    }
}

impl TemporalStore for SqliteStore {
    fn add_instances(
        &self,
        tenant: &str,
        id: &str,
        types: &[String],
        record: &Expanded,
        now: &str,
        must_exist: bool,
    ) -> NgsiResult<bool> {
        for (attr, instances) in record.iter().filter(|(k, _)| recorded(k)) {
            for instance in instances.as_array().map(Vec::as_slice).unwrap_or_default() {
                validate_times(instance).map_err(|e| NgsiError::bad_data(format!("{attr}: {}", e.detail)))?;
            }
        }
        self.write(|w| {
            let tenant_id = w.name(tenant)?;
            let existing: Option<i64> = w
                .conn
                .prepare_cached("SELECT tseq FROM temporal_entities WHERE tenant = ?1 AND id = ?2")
                .and_then(|mut s| s.query_row(params![tenant_id, id], |r| r.get(0)).optional())
                .map_err(db_err)?;
            let (tseq, created) = match existing {
                Some(tseq) => {
                    w.conn
                        .prepare_cached("UPDATE temporal_entities SET modified = ?2 WHERE tseq = ?1")
                        .and_then(|mut s| s.execute(params![tseq, now]))
                        .map_err(db_err)?;
                    (tseq, false)
                }
                None if must_exist => return Err(not_found(&format!("temporal evolution of {id}"))),
                None => {
                    w.conn
                        .prepare_cached(
                            "INSERT INTO temporal_entities(tenant, id, created, modified) VALUES (?1, ?2, ?3, ?3)",
                        )
                        .and_then(|mut s| s.execute(params![tenant_id, id, now]))
                        .map_err(db_err)?;
                    (w.conn.last_insert_rowid(), true)
                }
            };
            for t in types {
                let type_id = w.name(t)?;
                w.conn
                    .prepare_cached("INSERT OR IGNORE INTO temporal_types(tenant, type, tseq) VALUES (?1, ?2, ?3)")
                    .and_then(|mut s| s.execute(params![tenant_id, type_id, tseq]))
                    .map_err(db_err)?;
            }
            for (attr, instances) in record.iter().filter(|(k, _)| recorded(k)) {
                let attr_id = w.name(attr)?;
                for instance in instances.as_array().map(Vec::as_slice).unwrap_or_default() {
                    let (instance_id, stored) = prepared(instance, now)?;
                    let value = Value::Object(stored);
                    let [observed, created_t, modified_t, deleted_t] = times(&value);
                    let body = pack(value.as_object().expect("object"))?;
                    w.conn
                        .prepare_cached(
                            "INSERT INTO temporal_instances(tseq, attr, instance_id, dataset, observed, created, modified, deleted, body)
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                        )
                        .and_then(|mut s| {
                            s.execute(params![
                                tseq,
                                attr_id,
                                instance_id,
                                entity::dataset_id(&value),
                                observed,
                                created_t,
                                modified_t,
                                deleted_t,
                                body
                            ])
                        })
                        .map_err(db_err)?;
                }
            }
            Ok(created)
        })
    }

    fn mark_deleted(&self, tenant: &str, id: &str, now: &str) -> NgsiResult<()> {
        self.write(|w| {
            let tenant_id = w.name(tenant)?;
            w.conn
                .prepare_cached(
                    "UPDATE temporal_entities SET deleted = ?3, modified = ?3 WHERE tenant = ?1 AND id = ?2",
                )
                .and_then(|mut s| s.execute(params![tenant_id, id, now]))
                .map_err(db_err)?;
            Ok(())
        })
    }

    fn delete_evolution(&self, tenant: &str, id: &str) -> NgsiResult<bool> {
        self.write(|w| {
            let tenant_id = w.name(tenant)?;
            let Some(tseq) = w
                .conn
                .prepare_cached("SELECT tseq FROM temporal_entities WHERE tenant = ?1 AND id = ?2")
                .and_then(|mut s| s.query_row(params![tenant_id, id], |r| r.get::<_, i64>(0)).optional())
                .map_err(db_err)?
            else {
                return Ok(false);
            };
            for sql in [
                "DELETE FROM temporal_instances WHERE tseq = ?1",
                "DELETE FROM temporal_types WHERE tseq = ?1",
                "DELETE FROM temporal_entities WHERE tseq = ?1",
            ] {
                w.conn.prepare_cached(sql).and_then(|mut s| s.execute([tseq])).map_err(db_err)?;
            }
            Ok(true)
        })
    }

    fn delete_attribute(
        &self,
        tenant: &str,
        id: &str,
        attr: &str,
        dataset: Option<&str>,
        all: bool,
        now: &str,
    ) -> NgsiResult<()> {
        self.write(|w| {
            let (tseq, attr_id) = attribute_target(w, tenant, id, attr)?;
            let deleted = if all {
                w.conn
                    .prepare_cached("DELETE FROM temporal_instances WHERE tseq = ?1 AND attr = ?2")
                    .and_then(|mut s| s.execute(params![tseq, attr_id]))
            } else {
                w.conn
                    .prepare_cached("DELETE FROM temporal_instances WHERE tseq = ?1 AND attr = ?2 AND dataset IS ?3")
                    .and_then(|mut s| s.execute(params![tseq, attr_id, dataset]))
            }
            .map_err(db_err)?;
            if deleted == 0 {
                return Err(not_found(&format!("attribute {attr} with datasetId {}", dataset.unwrap_or("@none"))));
            }
            touch(w, tseq, now)
        })
    }

    fn replace_instance(
        &self,
        tenant: &str,
        id: &str,
        attr: &str,
        instance_id: &str,
        instance: Value,
        now: &str,
    ) -> NgsiResult<()> {
        validate_times(&instance)?;
        self.write(|w| {
            let (tseq, attr_id) = attribute_target(w, tenant, id, attr)?;
            let old: Vec<u8> = w
                .conn
                .prepare_cached(
                    "SELECT body FROM temporal_instances WHERE tseq = ?1 AND attr = ?2 AND instance_id = ?3",
                )
                .and_then(|mut s| s.query_row(params![tseq, attr_id, instance_id], |r| r.get(0)).optional())
                .map_err(db_err)?
                .ok_or_else(|| not_found(&format!("instance {instance_id} of {attr}")))?;
            let old = unpack(&old)?;
            let mut map =
                instance.as_object().cloned().ok_or_else(|| NgsiError::bad_data("an instance must be an object"))?;
            map.insert(INSTANCE_ID.into(), json!([{"@id": instance_id}]));
            let created = old.get(CREATED_AT).cloned().unwrap_or_else(|| entity::datetime_value(now));
            map.insert(CREATED_AT.into(), created);
            map.insert(MODIFIED_AT.into(), entity::datetime_value(now));
            let value = Value::Object(map);
            let [observed, created_t, modified_t, deleted_t] = times(&value);
            let body = pack(value.as_object().expect("object"))?;
            w.conn
            .prepare_cached(
                "UPDATE temporal_instances SET dataset = ?4, observed = ?5, created = ?6, modified = ?7, deleted = ?8,
                 body = ?9 WHERE tseq = ?1 AND attr = ?2 AND instance_id = ?3",
            )
            .and_then(|mut s| {
                s.execute(params![
                    tseq,
                    attr_id,
                    instance_id,
                    entity::dataset_id(&value),
                    observed,
                    created_t,
                    modified_t,
                    deleted_t,
                    body
                ])
            })
            .map_err(db_err)?;
            touch(w, tseq, now)
        })
    }

    fn delete_instance(&self, tenant: &str, id: &str, attr: &str, instance_id: &str, now: &str) -> NgsiResult<()> {
        self.write(|w| {
            let (tseq, attr_id) = attribute_target(w, tenant, id, attr)?;
            let deleted = w
                .conn
                .prepare_cached("DELETE FROM temporal_instances WHERE tseq = ?1 AND attr = ?2 AND instance_id = ?3")
                .and_then(|mut s| s.execute(params![tseq, attr_id, instance_id]))
                .map_err(db_err)?;
            if deleted == 0 {
                return Err(not_found(&format!("instance {instance_id} of {attr}")));
            }
            touch(w, tseq, now)
        })
    }

    fn evolution(&self, tenant: &str, id: &str, selection: &InstanceSelection) -> NgsiResult<Option<TemporalEntity>> {
        let conn = self.reader()?;
        conn.execute_batch("BEGIN").map_err(db_err)?;
        let result = Self::evolution_row(&conn, tenant, id)
            .and_then(|row| row.map(|row| Self::assemble(&conn, tenant, id, row, selection, None)).transpose());
        let _ = conn.execute_batch("COMMIT");
        result
    }

    fn query_evolutions(
        &self,
        tenant: &str,
        filter: &EntityFilter,
        selection: &InstanceSelection,
        limit: usize,
        offset: usize,
        count: bool,
    ) -> NgsiResult<TemporalPage> {
        let conn = self.reader()?;
        conn.execute_batch("BEGIN").map_err(db_err)?;
        let result = (|| {
            let mut binder = Binder::new(tenant);
            let from = binder.entity_selection(filter, selection);
            let total = if count {
                conn.prepare(&format!("SELECT COUNT(*) {from}"))
                    .and_then(|mut s| s.query_row(params_from_iter(&binder.params), |r| r.get::<_, i64>(0)))
                    .map_err(db_err)? as usize
            } else {
                0
            };
            if filter.needs_body() {
                return Self::filtered_evolutions(
                    &conn,
                    tenant,
                    &from,
                    &binder.params,
                    filter,
                    selection,
                    limit,
                    offset,
                    count,
                );
            }
            let mut values = binder.params.clone();
            values.push(Sql::Integer((limit + 1) as i64));
            values.push(Sql::Integer(offset as i64));
            let sql = format!(
                "SELECT te.tseq, te.id, te.created, te.modified, te.deleted {from} ORDER BY {} LIMIT ?{} OFFSET ?{}",
                selection.order.sql(),
                values.len() - 1,
                values.len()
            );
            let rows: Vec<(String, EvolutionRow)> = conn
                .prepare(&sql)
                .and_then(|mut s| {
                    s.query_map(params_from_iter(values), |r| Ok((r.get(1)?, EvolutionRow::read_query(r)?)))?.collect()
                })
                .map_err(db_err)?;
            let more = rows.len() > limit;
            let mut entities = Vec::with_capacity(limit.min(rows.len()));
            for (id, row) in rows.into_iter().take(limit) {
                entities.push(Self::assemble(&conn, tenant, &id, row, selection, None)?);
            }
            let total = if count { total } else { offset + entities.len() + usize::from(more) };
            Ok(TemporalPage { total, entities })
        })();
        let _ = conn.execute_batch("COMMIT");
        result
    }
}

fn touch(w: &mut super::Writer, tseq: i64, now: &str) -> NgsiResult<()> {
    w.conn
        .prepare_cached("UPDATE temporal_entities SET modified = ?2 WHERE tseq = ?1")
        .and_then(|mut s| s.execute(params![tseq, now]))
        .map_err(db_err)?;
    Ok(())
}

impl SqliteStore {
    /// A temporal query with a values filter, geo-query or Scope query (clause 5.7.4.4, sets S2
    /// to S4): each candidate's instances within the temporal query interval, of every
    /// attribute, are checked against q and the geo-query, where one matching instance satisfies
    /// an equality, ordering or pattern term and `!=` or `!~=` holds only when no instance has the
    /// value (an open interpretation, docs/COMPATIBILITY.md); a Scope query is checked against the Scopes the entity held during the interval
    /// (clause 4.18), and only the attribute instances observed while a matching Scope was in
    /// force are returned (Annex C.5.16). The matches are then paged and assembled as asked.
    /// Unlike the indexed path, this reads every candidate's instances in the interval.
    #[allow(clippy::too_many_arguments)]
    fn filtered_evolutions(
        conn: &Connection,
        tenant: &str,
        from: &str,
        params: &[Sql],
        filter: &EntityFilter,
        selection: &InstanceSelection,
        limit: usize,
        offset: usize,
        count: bool,
    ) -> NgsiResult<TemporalPage> {
        let sql = format!(
            "SELECT te.tseq, te.id, te.created, te.modified, te.deleted {from} ORDER BY {}",
            selection.order.sql()
        );
        let candidates: Vec<(String, EvolutionRow)> = conn
            .prepare(&sql)
            .and_then(|mut s| {
                s.query_map(params_from_iter(params), |r| Ok((r.get(1)?, EvolutionRow::read_query(r)?)))?.collect()
            })
            .map_err(db_err)?;
        // Every instance in the interval: no attribute list, no lastN, no cut (bounded for SQL).
        let all = (i64::MAX - 1) as usize;
        let probe = InstanceSelection { attrs: None, last_n: None, max_instances: all, ..selection.clone() };
        let values = EntityFilter { scope_q: None, ..filter.clone() };
        let property = selection.property();
        let mut matches = Vec::new();
        for (id, row) in candidates {
            if !count && matches.len() > offset + limit {
                break;
            }
            let spans = match &filter.scope_q {
                Some(query) => {
                    let held = scope_history::segments(&Self::scope_instances(conn, row.tseq)?, property);
                    let spans = scope_history::matching(&held, query, selection.time.as_ref());
                    if spans.is_empty() {
                        continue;
                    }
                    Some(spans)
                }
                None => None,
            };
            if values.needs_body() {
                let window = Self::assemble(conn, tenant, &id, row.clone(), &probe, None)?;
                if !values.matches_body(&window.entity) {
                    continue;
                }
            }
            matches.push((id, row, spans));
        }
        let found = matches.len();
        let more = found > offset + limit;
        let mut entities = Vec::new();
        for (id, row, spans) in matches.into_iter().skip(offset).take(limit) {
            let mut assembled = Self::assemble(conn, tenant, &id, row, selection, filter.scope_q.as_ref())?;
            if let Some(spans) = spans {
                scope_history::within(&mut assembled.entity, &spans, property);
            }
            entities.push(assembled);
        }
        let total = if count { found } else { offset + entities.len() + usize::from(more) };
        Ok(TemporalPage { total, entities })
    }
}

/// The evolution and attribute an instance operation addresses, with ResourceNotFound for either.
/// It runs in the operation's unit, so its reads and the operation's writes hold one writer lock.
fn attribute_target(w: &mut super::Writer, tenant: &str, id: &str, attr: &str) -> NgsiResult<(i64, i64)> {
    let tenant_id = w.name(tenant)?;
    let tseq: i64 = w
        .conn
        .prepare_cached("SELECT tseq FROM temporal_entities WHERE tenant = ?1 AND id = ?2")
        .and_then(|mut s| s.query_row(params![tenant_id, id], |r| r.get(0)).optional())
        .map_err(db_err)?
        .ok_or_else(|| not_found(&format!("temporal evolution of {id}")))?;
    let attr_id = w.name(attr)?;
    let present: bool = w
        .conn
        .prepare_cached("SELECT EXISTS (SELECT 1 FROM temporal_instances WHERE tseq = ?1 AND attr = ?2)")
        .and_then(|mut s| s.query_row(params![tseq, attr_id], |r| r.get(0)))
        .map_err(db_err)?;
    if !present {
        return Err(not_found(&format!("attribute {attr} of {id}")));
    }
    Ok((tseq, attr_id))
}
