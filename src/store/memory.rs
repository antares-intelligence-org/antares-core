//! In-memory, multi-tenant entity and subscription store with an optional append-only
//! JSON-lines log for durability (replayed and compacted on startup). Every entity lives in RAM,
//! so the data set must fit in memory; see [`super::sqlite`] for larger data sets.
//!
//! Entities keep their creation sequence so queries return them in creation order, matching
//! Scorpio's `ORDER BY createdAt`.

use crate::error::{NgsiError, NgsiResult};
use crate::model::entity::Expanded;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, BufWriter, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
};

pub use super::DEFAULT_TENANT;
use super::memory_values::Values;
use super::{Census, EntityStore, Facets, Page};
use crate::query::EntityFilter;
use crate::query::index;

/// One stored entity: its expanded JSON-LD as LZ4-compressed text (decompressed and parsed on
/// demand) plus the members that query selection needs without parsing (id, types, attribute
/// names). Expanded JSON-LD repeats the same IRIs in every attribute, so it compresses well;
/// a `serde_json::Value` tree of the same entity would take roughly ten times the space.
pub struct Stored {
    seq: u64,
    id: Arc<str>,
    types: Box<[Arc<str>]>,
    attrs: Box<[Arc<str>]>,
    packed: Box<[u8]>,
}

impl Stored {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn types(&self) -> &[Arc<str>] {
        &self.types
    }

    /// Top-level member names other than `@id` and `@type` (attributes and system members).
    pub fn attrs(&self) -> &[Arc<str>] {
        &self.attrs
    }

    /// The expanded entity as JSON text.
    pub fn text(&self) -> NgsiResult<String> {
        let bytes = lz4_flex::decompress_size_prepended(&self.packed)
            .map_err(|e| NgsiError::internal(format!("stored entity {} is unreadable: {e}", self.id)))?;
        String::from_utf8(bytes)
            .map_err(|e| NgsiError::internal(format!("stored entity {} is unreadable: {e}", self.id)))
    }

    pub fn parse(&self) -> NgsiResult<Expanded> {
        serde_json::from_str(&self.text()?)
            .map_err(|e| NgsiError::internal(format!("stored entity {} is unreadable: {e}", self.id)))
    }
}

#[derive(Default)]
struct Tenant {
    entities: HashMap<Arc<str>, Arc<Stored>>,
    order: BTreeMap<u64, Arc<Stored>>,
    values: Values,
    subscriptions: BTreeMap<String, Arc<Value>>,
}

impl Tenant {
    /// Removes the index rows of a stored entity.
    fn unindex(&mut self, stored: &Stored) -> NgsiResult<()> {
        for (member, keys) in index::keys(&stored.parse()?) {
            self.values.remove(&member, &keys, stored.seq);
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
enum LogRecord {
    Put { tenant: String, entity: Expanded },
    Del { tenant: String, id: String },
    SubPut { tenant: String, id: String, sub: Value },
    SubDel { tenant: String, id: String },
}

/// A `put` record built from already serialized entity text, byte-compatible with
/// `LogRecord::Put` so replay needs no special case.
fn put_line(tenant: &str, text: &str) -> String {
    format!("{{\"op\":\"put\",\"tenant\":{},\"entity\":{text}}}", Value::String(tenant.to_string()))
}

pub struct MemoryStore {
    tenants: RwLock<HashMap<String, Tenant>>,
    next_seq: Mutex<u64>,
    names: Mutex<HashSet<Arc<str>>>,
    log: Option<Mutex<LogWriter>>,
    fsync: bool,
    label: &'static str,
}

/// The open data log. `dirty` records writes not yet synced; it lives under the same lock as
/// the file so a commit that finds it clean knows an earlier sync already covered every write.
struct LogWriter {
    out: BufWriter<File>,
    dirty: bool,
}

fn poisoned() -> NgsiError {
    NgsiError::internal("store lock poisoned")
}

impl MemoryStore {
    pub fn in_memory() -> Self {
        let mut tenants = HashMap::new();
        tenants.insert(DEFAULT_TENANT.to_string(), Tenant::default());
        Self {
            tenants: RwLock::new(tenants),
            next_seq: Mutex::new(0),
            names: Mutex::new(HashSet::new()),
            log: None,
            fsync: false,
            label: "volatile",
        }
    }

    /// Opens (or creates) a store backed by the log at `path`. With `fsync`, every write is
    /// synced to stable storage before it is acknowledged.
    pub fn open(path: &Path, fsync: bool) -> anyhow::Result<Self> {
        let store = Self::in_memory();
        if path.exists() {
            let reader = BufReader::new(File::open(path)?);
            for (number, line) in reader.lines().enumerate() {
                let line = line?;
                if line.trim().is_empty() {
                    continue;
                }
                match serde_json::from_str::<LogRecord>(&line) {
                    Ok(record) => store.apply(record)?,
                    Err(e) => tracing::warn!(line = number + 1, error = %e, "skipping unreadable log record"),
                }
            }
        }
        store.compact_to(path)?;
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        let writer = LogWriter { out: BufWriter::new(file), dirty: false };
        Ok(Self { log: Some(Mutex::new(writer)), fsync, label: if fsync { "fsync" } else { "flush" }, ..store })
    }

    fn apply(&self, record: LogRecord) -> anyhow::Result<()> {
        let result = match record {
            LogRecord::Put { tenant, entity } => self.stored(&entity).and_then(|(s, _)| self.put_unlogged(&tenant, s)),
            LogRecord::Del { tenant, id } => self.remove_unlogged(&tenant, &id).map(|_| ()),
            LogRecord::SubPut { tenant, id, sub } => self.sub_put_unlogged(&tenant, &id, sub),
            LogRecord::SubDel { tenant, id } => self.sub_remove_unlogged(&tenant, &id).map(|_| ()),
        };
        result.map_err(|e| anyhow::anyhow!(e.to_string()))
    }

    /// Rewrites the log with one record per live entity and subscription.
    fn compact_to(&self, path: &Path) -> anyhow::Result<()> {
        let tmp: PathBuf = path.with_extension("compacting");
        {
            let mut out = BufWriter::new(File::create(&tmp)?);
            let tenants = self.tenants.read().map_err(|_| anyhow::anyhow!("lock poisoned"))?;
            for (name, tenant) in tenants.iter() {
                for stored in tenant.order.values() {
                    let text = stored.text().map_err(|e| anyhow::anyhow!(e.detail))?;
                    writeln!(out, "{}", put_line(name, &text))?;
                }
                for (id, sub) in &tenant.subscriptions {
                    let record = LogRecord::SubPut { tenant: name.clone(), id: id.clone(), sub: (**sub).clone() };
                    writeln!(out, "{}", serde_json::to_string(&record)?)?;
                }
            }
            out.flush()?;
            out.get_ref().sync_all()?;
        }
        fs::rename(&tmp, path)?;
        Ok(())
    }

    /// Appends one record and hands it to the operating system (survives a process crash).
    /// With fsync enabled, [`EntityStore::commit`](super::EntityStore::commit) makes it durable before the request is answered.
    fn log_line(&self, line: &str) -> NgsiResult<()> {
        let Some(log) = &self.log else { return Ok(()) };
        let mut writer = log.lock().map_err(|_| poisoned())?;
        writeln!(writer.out, "{line}")
            .and_then(|_| writer.out.flush())
            .map_err(|e| NgsiError::internal(format!("cannot write data log: {e}")))?;
        writer.dirty = true;
        Ok(())
    }

    /// Group commit: syncs every log write made so far to stable storage (fsync mode only).
    /// Called once per mutating request, after its writes and before its response, so a batch
    /// of N entities costs one sync rather than N.
    pub fn commit(&self) -> NgsiResult<()> {
        let (Some(log), true) = (&self.log, self.fsync) else { return Ok(()) };
        let mut writer = log.lock().map_err(|_| poisoned())?;
        if writer.dirty {
            writer.out.get_ref().sync_data().map_err(|e| NgsiError::internal(format!("cannot sync data log: {e}")))?;
            writer.dirty = false;
        }
        Ok(())
    }

    fn log(&self, record: &LogRecord) -> NgsiResult<()> {
        if self.log.is_none() {
            return Ok(());
        }
        let line = serde_json::to_string(record).map_err(|e| NgsiError::internal(e.to_string()))?;
        self.log_line(&line)
    }

    fn next_seq(&self) -> NgsiResult<u64> {
        let mut seq = self.next_seq.lock().map_err(|_| poisoned())?;
        *seq += 1;
        Ok(*seq)
    }

    fn intern(&self, name: &str) -> NgsiResult<Arc<str>> {
        let mut names = self.names.lock().map_err(|_| poisoned())?;
        if let Some(existing) = names.get(name) {
            return Ok(existing.clone());
        }
        let shared: Arc<str> = Arc::from(name);
        names.insert(shared.clone());
        Ok(shared)
    }

    /// Serializes an entity and extracts its selection members (sequence assigned on insert).
    /// Returns the uncompressed text too, for the data log.
    fn stored(&self, entity: &Expanded) -> NgsiResult<(Stored, String)> {
        let id = crate::model::entity::id(entity).ok_or_else(|| NgsiError::internal("entity without id"))?;
        let types =
            crate::model::entity::types(entity).iter().map(|t| self.intern(t)).collect::<NgsiResult<Vec<_>>>()?;
        let attrs = entity
            .keys()
            .filter(|k| *k != "@id" && *k != "@type")
            .map(|k| self.intern(k))
            .collect::<NgsiResult<Vec<_>>>()?;
        let text = serde_json::to_string(entity).map_err(|e| NgsiError::internal(e.to_string()))?;
        let stored = Stored {
            seq: 0,
            id: Arc::from(id),
            types: types.into_boxed_slice(),
            attrs: attrs.into_boxed_slice(),
            packed: lz4_flex::compress_prepend_size(text.as_bytes()).into_boxed_slice(),
        };
        Ok((stored, text))
    }

    /// Stores an entity. Its value keys come from its stored text, as queries and `unindex` read
    /// it, which is not always the entity that was written: a JSON number does not always parse
    /// back to the float written.
    fn put_unlogged(&self, tenant: &str, mut stored: Stored) -> NgsiResult<()> {
        let values = index::keys(&stored.parse()?);
        let fresh = self.next_seq()?;
        let values =
            values.into_iter().map(|(m, keys)| Ok((self.intern(&m)?, keys))).collect::<NgsiResult<Vec<_>>>()?;
        let mut tenants = self.tenants.write().map_err(|_| poisoned())?;
        let t = tenants.entry(tenant.to_string()).or_default();
        let replaced = t.entities.get(&*stored.id).cloned();
        stored.seq = replaced.as_ref().map_or(fresh, |existing| existing.seq);
        if let Some(old) = replaced {
            t.unindex(&old)?;
        }
        for (member, keys) in values {
            t.values.add(member, keys, stored.seq);
        }
        let stored = Arc::new(stored);
        t.order.insert(stored.seq, stored.clone());
        t.entities.insert(stored.id.clone(), stored);
        Ok(())
    }

    fn remove_unlogged(&self, tenant: &str, id: &str) -> NgsiResult<Option<Arc<Stored>>> {
        let mut tenants = self.tenants.write().map_err(|_| poisoned())?;
        let Some(t) = tenants.get_mut(tenant) else { return Ok(None) };
        let Some(stored) = t.entities.get(id).cloned() else { return Ok(None) };
        t.unindex(&stored)?;
        t.entities.remove(id);
        t.order.remove(&stored.seq);
        Ok(Some(stored))
    }

    pub fn tenant_exists(&self, tenant: &str) -> bool {
        self.tenants.read().map(|t| t.contains_key(tenant)).unwrap_or(false)
    }

    fn lookup(&self, tenant: &str, id: &str) -> NgsiResult<Option<Arc<Stored>>> {
        let tenants = self.tenants.read().map_err(|_| poisoned())?;
        Ok(tenants.get(tenant).and_then(|t| t.entities.get(id)).cloned())
    }

    pub fn get(&self, tenant: &str, id: &str) -> NgsiResult<Option<Arc<Expanded>>> {
        self.lookup(tenant, id)?.map(|s| s.parse().map(Arc::new)).transpose()
    }

    /// Inserts a new entity; fails with AlreadyExists when the id is taken.
    pub fn insert_new(&self, tenant: &str, entity: Expanded) -> NgsiResult<()> {
        let id = crate::model::entity::id(&entity).unwrap_or_default().to_string();
        if self.lookup(tenant, &id)?.is_some() {
            return Err(NgsiError::already_exists(&id));
        }
        self.put(tenant, entity)
    }

    /// Inserts or replaces an entity (keeps the creation sequence of an existing one).
    pub fn put(&self, tenant: &str, entity: Expanded) -> NgsiResult<()> {
        let (stored, text) = self.stored(&entity)?;
        self.log_line(&put_line(tenant, &text))?;
        self.put_unlogged(tenant, stored)
    }

    pub fn remove(&self, tenant: &str, id: &str) -> NgsiResult<Option<Arc<Expanded>>> {
        let Some(removed) = self.remove_unlogged(tenant, id)? else { return Ok(None) };
        self.log(&LogRecord::Del { tenant: tenant.to_string(), id: id.to_string() })?;
        removed.parse().map(|e| Some(Arc::new(e)))
    }

    /// Entities of a tenant that pass `keep`, in creation order, without parsing them.
    pub fn select(&self, tenant: &str, keep: impl Fn(&Stored) -> bool) -> NgsiResult<Vec<Arc<Stored>>> {
        let tenants = self.tenants.read().map_err(|_| poisoned())?;
        Ok(tenants.get(tenant).map(|t| t.order.values().filter(|s| keep(s)).cloned().collect()).unwrap_or_default())
    }

    /// [`Self::select`] over the entities the value index gives for `filter`, when it narrows the
    /// search enough to be worth collecting.
    fn select_by_value(&self, tenant: &str, filter: &EntityFilter) -> NgsiResult<Option<Vec<Arc<Stored>>>> {
        let clauses = filter.q.as_ref().map(index::plan).unwrap_or_default();
        if clauses.is_empty() {
            return Ok(None);
        }
        let tenants = self.tenants.read().map_err(|_| poisoned())?;
        let Some(t) = tenants.get(tenant) else { return Ok(Some(Vec::new())) };
        let Some(seqs) = t.values.narrowest(&clauses, t.order.len() / 4) else { return Ok(None) };
        let found = seqs.iter().filter_map(|seq| t.order.get(seq));
        Ok(Some(found.filter(|s| filter.matches_members(s.id(), s.types(), s.attrs())).cloned().collect()))
    }

    /// All entities of a tenant in creation order, parsed.
    pub fn scan(&self, tenant: &str) -> NgsiResult<Vec<Arc<Expanded>>> {
        self.select(tenant, |_| true)?.iter().map(|s| s.parse().map(Arc::new)).collect()
    }

    #[cfg(test)]
    pub(crate) fn indexes_no_value(&self, tenant: &str) -> bool {
        self.tenants.read().unwrap()[tenant].values.is_empty()
    }

    pub fn count(&self, tenant: &str) -> usize {
        self.tenants.read().ok().and_then(|t| t.get(tenant).map(|t| t.entities.len())).unwrap_or(0)
    }

    fn sub_put_unlogged(&self, tenant: &str, id: &str, sub: Value) -> NgsiResult<()> {
        let mut tenants = self.tenants.write().map_err(|_| poisoned())?;
        tenants.entry(tenant.to_string()).or_default().subscriptions.insert(id.to_string(), Arc::new(sub));
        Ok(())
    }

    fn sub_remove_unlogged(&self, tenant: &str, id: &str) -> NgsiResult<Option<Arc<Value>>> {
        let mut tenants = self.tenants.write().map_err(|_| poisoned())?;
        Ok(tenants.get_mut(tenant).and_then(|t| t.subscriptions.remove(id)))
    }

    pub fn sub_put(&self, tenant: &str, id: &str, sub: Value) -> NgsiResult<()> {
        self.log(&LogRecord::SubPut { tenant: tenant.to_string(), id: id.to_string(), sub: sub.clone() })?;
        self.sub_put_unlogged(tenant, id, sub)
    }

    pub fn sub_remove(&self, tenant: &str, id: &str) -> NgsiResult<Option<Arc<Value>>> {
        let removed = self.sub_remove_unlogged(tenant, id)?;
        if removed.is_some() {
            self.log(&LogRecord::SubDel { tenant: tenant.to_string(), id: id.to_string() })?;
        }
        Ok(removed)
    }

    pub fn sub_get(&self, tenant: &str, id: &str) -> NgsiResult<Option<Arc<Value>>> {
        let tenants = self.tenants.read().map_err(|_| poisoned())?;
        Ok(tenants.get(tenant).and_then(|t| t.subscriptions.get(id)).cloned())
    }

    pub fn sub_list(&self, tenant: &str) -> NgsiResult<Vec<Arc<Value>>> {
        let tenants = self.tenants.read().map_err(|_| poisoned())?;
        Ok(tenants.get(tenant).map(|t| t.subscriptions.values().cloned().collect()).unwrap_or_default())
    }
}

impl EntityStore for MemoryStore {
    fn label(&self) -> &'static str {
        self.label
    }

    fn get(&self, tenant: &str, id: &str) -> NgsiResult<Option<Arc<Expanded>>> {
        MemoryStore::get(self, tenant, id)
    }

    fn get_for_write(&self, tenant: &str, id: &str) -> NgsiResult<Option<Arc<Expanded>>> {
        MemoryStore::get(self, tenant, id)
    }

    fn insert_new(&self, tenant: &str, entity: Expanded) -> NgsiResult<()> {
        MemoryStore::insert_new(self, tenant, entity)
    }

    fn put(&self, tenant: &str, entity: Expanded) -> NgsiResult<()> {
        MemoryStore::put(self, tenant, entity)
    }

    fn remove(&self, tenant: &str, id: &str) -> NgsiResult<Option<Arc<Expanded>>> {
        MemoryStore::remove(self, tenant, id)
    }

    /// Selection by id, type, member names and attribute values uses the in-memory indexes; only
    /// q and geo parse entity bodies, and without `count` the scan stops once it knows whether a next page exists.
    fn query(&self, tenant: &str, filter: &EntityFilter, limit: usize, offset: usize, count: bool) -> NgsiResult<Page> {
        let candidates = match self.select_by_value(tenant, filter)? {
            Some(found) => found,
            None => self.select(tenant, |s| filter.matches_members(s.id(), s.types(), s.attrs()))?,
        };
        if !filter.needs_body() {
            let total = if count { candidates.len() } else { candidates.len().min(offset.saturating_add(limit) + 1) };
            let entities = candidates
                .iter()
                .skip(offset)
                .take(limit)
                .map(|s| s.parse().map(Arc::new))
                .collect::<NgsiResult<Vec<_>>>()?;
            return Ok(Page { total, entities });
        }
        super::page_from_candidates(candidates.iter().map(|s| s.text()), filter, limit, offset, count)
    }

    fn census(&self, tenant: &str) -> NgsiResult<Census> {
        let mut census = Census::default();
        for e in self.scan(tenant)? {
            census.add(&Facets::of(&e));
        }
        Ok(census)
    }

    fn sub_put(&self, tenant: &str, id: &str, sub: Value) -> NgsiResult<()> {
        MemoryStore::sub_put(self, tenant, id, sub)
    }

    fn sub_remove(&self, tenant: &str, id: &str) -> NgsiResult<Option<Arc<Value>>> {
        MemoryStore::sub_remove(self, tenant, id)
    }

    fn sub_get(&self, tenant: &str, id: &str) -> NgsiResult<Option<Arc<Value>>> {
        MemoryStore::sub_get(self, tenant, id)
    }

    fn sub_list(&self, tenant: &str) -> NgsiResult<Vec<Arc<Value>>> {
        MemoryStore::sub_list(self, tenant)
    }

    fn sub_tenants(&self) -> NgsiResult<Vec<String>> {
        let tenants = self.tenants.read().map_err(|_| poisoned())?;
        Ok(tenants.iter().filter(|(_, t)| !t.subscriptions.is_empty()).map(|(name, _)| name.clone()).collect())
    }

    fn commit(&self) -> NgsiResult<()> {
        MemoryStore::commit(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entity(id: &str) -> Expanded {
        json!({"@id": id, "@type": ["https://example.org/T"]}).as_object().cloned().unwrap()
    }

    #[test]
    fn log_replays_and_keeps_order() {
        let dir = std::env::temp_dir().join(format!("antares-store-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("data.jsonl");
        let _ = fs::remove_file(&path);
        {
            let store = MemoryStore::open(&path, false).unwrap();
            store.insert_new("", entity("urn:a:2")).unwrap();
            store.insert_new("", entity("urn:a:1")).unwrap();
            store.insert_new("t1", entity("urn:a:3")).unwrap();
            store.remove("t1", "urn:a:3").unwrap();
            assert!(store.insert_new("", entity("urn:a:1")).is_err());
        }
        let store = MemoryStore::open(&path, false).unwrap();
        let ids: Vec<String> = store.scan("").unwrap().iter().map(|e| e["@id"].as_str().unwrap().to_string()).collect();
        assert_eq!(ids, vec!["urn:a:2", "urn:a:1"]);
        assert_eq!(store.count("t1"), 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn compressed_entities_round_trip_and_keep_their_position() {
        let store = MemoryStore::in_memory();
        let big = json!({
            "@id": "urn:a:1",
            "@type": ["https://example.org/T"],
            "https://example.org/note": [{"@value": "repetitive text ".repeat(200)}]
        });
        store.insert_new("", big.as_object().cloned().unwrap()).unwrap();
        store.insert_new("", entity("urn:a:2")).unwrap();
        // Replacing an entity keeps its creation position.
        store.put("", entity("urn:a:1")).unwrap();
        let ids: Vec<String> = store.scan("").unwrap().iter().map(|e| e["@id"].as_str().unwrap().to_string()).collect();
        assert_eq!(ids, vec!["urn:a:1", "urn:a:2"]);
        assert_eq!(*store.get("", "urn:a:1").unwrap().unwrap(), entity("urn:a:1"));
        let selected = store.select("", |s| s.id() == "urn:a:2").unwrap();
        assert_eq!(selected.len(), 1);
        assert_eq!(&*selected[0].types()[0], "https://example.org/T");
        assert!(selected[0].attrs().is_empty());
    }

    #[test]
    fn group_commit_syncs_only_when_there_are_writes() {
        let dir = std::env::temp_dir().join(format!("antares-commit-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("data.jsonl");
        let _ = fs::remove_file(&path);
        let store = MemoryStore::open(&path, true).unwrap();
        store.commit().unwrap();
        store.insert_new("", entity("urn:a:1")).unwrap();
        assert!(store.log.as_ref().unwrap().lock().unwrap().dirty);
        store.commit().unwrap();
        assert!(!store.log.as_ref().unwrap().lock().unwrap().dirty);
        drop(store);
        assert_eq!(MemoryStore::open(&path, true).unwrap().count(""), 1);
        let _ = fs::remove_dir_all(&dir);
    }
}
