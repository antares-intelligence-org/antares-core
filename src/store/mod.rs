//! Entity and subscription storage behind one small interface, so the NGSI-LD layer does not
//! depend on a particular database.
//!
//! Two backends exist: [`memory::MemoryStore`] keeps everything in RAM with an optional
//! append-only log, and [`sqlite::SqliteStore`] keeps entities, indexes and subscriptions in one
//! SQLite file with a bounded page cache, for data sets larger than memory. The interface is
//! expressed in NGSI-LD terms (expanded entities, the compiled query filter), not in SQL, so a
//! PostgreSQL backend can implement it the same way.

/// Tenant name under which hosted @contexts are stored (see `EntityStore::context_put`).
pub const CONTEXT_TENANT: &str = "\u{1}jsonldContexts";

pub mod memory;
mod memory_values;
mod partial;
pub mod session;
pub mod sqlite;
#[cfg(test)]
mod temporal_tests;
#[cfg(test)]
mod tests;

use crate::error::NgsiResult;
use crate::model::entity::{self, Expanded};
use crate::model::vocab::LOCATION;
use crate::query::EntityFilter;
use crate::query::index::{self, Key};
use crate::temporal::{InstanceSelection, TemporalEntity, TemporalPage};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

pub use memory::MemoryStore;
pub use session::WriteSession;
pub use sqlite::SqliteStore;

pub const DEFAULT_TENANT: &str = "";

/// One page of a query, in creation order.
pub struct Page {
    /// Exact match count when it was requested; otherwise a lower bound that still exceeds
    /// `offset + limit` whenever a further page exists.
    pub total: usize,
    pub entities: Vec<Arc<Expanded>>,
}

/// What discovery (`/types`, `/attributes`) needs, maintained or computed by the backend.
#[derive(Debug, Default, PartialEq)]
pub struct Census {
    pub types: BTreeMap<String, TypeCensus>,
    pub attrs: BTreeMap<String, AttrCensus>,
}

#[derive(Debug, Default, PartialEq)]
pub struct TypeCensus {
    pub entities: usize,
    /// attribute IRI -> attribute types (Property, Relationship, ...)
    pub attrs: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Debug, Default, PartialEq)]
pub struct AttrCensus {
    /// Number of entities that have the attribute.
    pub entities: usize,
    pub kinds: BTreeSet<String>,
    pub types: BTreeSet<String>,
}

impl Census {
    pub fn add(&mut self, facets: &Facets) {
        for t in &facets.types {
            let slot = self.types.entry(t.clone()).or_default();
            slot.entities += 1;
            for (attr, kinds) in &facets.attrs {
                slot.attrs.entry(attr.clone()).or_default().extend(kinds.iter().cloned());
            }
        }
        for (attr, kinds) in &facets.attrs {
            let slot = self.attrs.entry(attr.clone()).or_default();
            slot.entities += 1;
            slot.kinds.extend(kinds.iter().cloned());
            slot.types.extend(facets.types.iter().cloned());
        }
    }
}

/// The parts of an entity that indexes and discovery are built from.
#[derive(Debug, Clone, PartialEq)]
pub struct Facets {
    pub id: String,
    pub types: Vec<String>,
    /// Every top-level member except `@id` and `@type` (what the `attrs` filter tests).
    pub members: Vec<String>,
    /// Attributes (system members excluded) with the types of their instances.
    pub attrs: Vec<(String, BTreeSet<String>)>,
    /// Bounding box (min_x, min_y, max_x, max_y) of the default GeoProperty `location`.
    pub location: Option<[f64; 4]>,
    /// The index keys of each attribute's values.
    pub values: Vec<(String, Vec<Key>)>,
}

impl Facets {
    pub fn of(e: &Expanded) -> Self {
        let attrs = entity::attribute_names(e)
            .map(|name| {
                let kinds = entity::instances(e, name)
                    .iter()
                    .filter_map(|i| entity::instance_type(i).map(str::to_string))
                    .collect();
                (name.clone(), kinds)
            })
            .collect();
        Self {
            id: entity::id(e).unwrap_or_default().to_string(),
            types: entity::types(e),
            members: e.keys().filter(|k| *k != "@id" && *k != "@type").cloned().collect(),
            attrs,
            location: location_box(e),
            values: index::keys(e),
        }
    }
}

fn location_box(e: &Expanded) -> Option<[f64; 4]> {
    use geo::BoundingRect;
    let mut out: Option<[f64; 4]> = None;
    for geometry in crate::query::geo::entity_geometries(e, LOCATION) {
        let Some(r) = geometry.bounding_rect() else { continue };
        let b = [r.min().x, r.min().y, r.max().x, r.max().y];
        out = Some(match out {
            None => b,
            Some(o) => [o[0].min(b[0]), o[1].min(b[1]), o[2].max(b[2]), o[3].max(b[3])],
        });
    }
    out
}

/// The storage interface. Writes from one HTTP request are made durable together by
/// [`EntityStore::commit`], which the HTTP layer calls once per mutating request.
///
/// Threading: point operations (get, put, remove, subscriptions) are short and run on the
/// calling thread, including async request handlers; with data on disk a cold read waits for one
/// storage read there. `query`, `census` and `commit` can take long (scans, fsync) and are called
/// from the blocking thread pool.
pub trait EntityStore: Send + Sync {
    /// A short label for /health and logs (for example `sqlite-fsync`).
    fn label(&self) -> &'static str;
    /// What /health and the startup log report about the store.
    fn details(&self) -> Value {
        serde_json::json!({"kind": self.label()})
    }

    /// Reads committed state.
    fn get(&self, tenant: &str, id: &str) -> NgsiResult<Option<Arc<Expanded>>>;
    /// Reads including writes not yet committed; use inside read-modify-write under the write gate.
    fn get_for_write(&self, tenant: &str, id: &str) -> NgsiResult<Option<Arc<Expanded>>>;
    /// Inserts a new entity; AlreadyExists when the id is taken.
    fn insert_new(&self, tenant: &str, entity: Expanded) -> NgsiResult<()>;
    /// Inserts or replaces an entity, keeping the creation position of an existing one.
    fn put(&self, tenant: &str, entity: Expanded) -> NgsiResult<()>;
    fn remove(&self, tenant: &str, id: &str) -> NgsiResult<Option<Arc<Expanded>>>;

    /// One page of matching entities in creation order.
    fn query(&self, tenant: &str, filter: &EntityFilter, limit: usize, offset: usize, count: bool) -> NgsiResult<Page>;
    fn census(&self, tenant: &str) -> NgsiResult<Census>;

    fn sub_put(&self, tenant: &str, id: &str, sub: Value) -> NgsiResult<()>;
    fn sub_remove(&self, tenant: &str, id: &str) -> NgsiResult<Option<Arc<Value>>>;
    fn sub_get(&self, tenant: &str, id: &str) -> NgsiResult<Option<Arc<Value>>>;
    fn sub_list(&self, tenant: &str) -> NgsiResult<Vec<Arc<Value>>>;
    /// The tenants (subscription store keys) that hold at least one subscription.
    fn sub_tenants(&self) -> NgsiResult<Vec<String>>;

    /// Hosted @contexts (clause 5.13) are kept with the same durability as subscriptions: by
    /// default in the subscription table, under a reserved tenant name that no request can carry
    /// (an NGSILD-Tenant header value cannot hold the control character it starts with).
    fn context_put(&self, id: &str, record: Value) -> NgsiResult<()> {
        self.sub_put(CONTEXT_TENANT, id, record)
    }
    fn context_remove(&self, id: &str) -> NgsiResult<()> {
        self.sub_remove(CONTEXT_TENANT, id).map(|_| ())
    }
    fn context_list(&self) -> NgsiResult<Vec<Arc<Value>>> {
        self.sub_list(CONTEXT_TENANT)
    }

    /// Makes every write so far durable according to the configured mode.
    fn commit(&self) -> NgsiResult<()>;

    /// Answers for the writes recorded in `session`: Ok only when every transaction they joined
    /// has committed. A store with one shared transaction (SQLite) commits the ones still open and
    /// returns the recorded outcome of the others (see `session`). The default is `commit`, which
    /// is right for a store whose writes are applied at once and only synced here (memory).
    fn settle(&self, session: &WriteSession) -> NgsiResult<()> {
        let _ = session;
        self.commit()
    }

    /// Runs `f`, which calls this store's write methods, as one unit: all of its writes are kept
    /// or, when it fails, none. `f` must not await or commit. The default runs `f` as is, which is
    /// the memory store's behaviour: its writes apply at once. Callers use [`unit`].
    fn write_unit(&self, f: &mut dyn FnMut() -> NgsiResult<()>) -> NgsiResult<()> {
        f()
    }

    /// Runs `effect` once the writes made so far in the current unit are committed, and never if
    /// they are rolled back: a change to memory that mirrors them, or a notification about them.
    /// Called inside a unit; outside one, or on a store whose writes apply at once (memory), the
    /// effect runs now. An effect runs under the store's writer lock: it must not write to the
    /// store; it may read subscriptions (`sub_list`), which it sees as of its point in the commit.
    fn publish(&self, effect: Box<dyn FnOnce() + Send>) -> NgsiResult<()> {
        effect();
        Ok(())
    }

    /// The temporal evolution store, when this backend keeps one.
    fn temporal(&self) -> Option<&dyn TemporalStore> {
        None
    }
}

/// Runs `f` as one write unit of `store` (see [`EntityStore::write_unit`]) and returns its value.
pub fn unit<T>(store: &dyn EntityStore, f: impl FnOnce() -> NgsiResult<T>) -> NgsiResult<T> {
    let mut f = Some(f);
    let mut value = None;
    store.write_unit(&mut || {
        let f = f.take().ok_or_else(|| crate::error::NgsiError::internal("a write unit ran twice"))?;
        value = Some(f()?);
        Ok(())
    })?;
    value.ok_or_else(|| crate::error::NgsiError::internal("a write unit returned no value"))
}

/// Storage of the temporal evolution of entities, in NGSI-LD terms. Writes join the same
/// transaction as entity writes and are made durable by [`EntityStore::commit`]. Instances are
/// expanded attribute instances; the store assigns each an `instanceId` and keeps its own
/// `createdAt`/`modifiedAt` when the instance carries none.
pub trait TemporalStore: Send + Sync {
    /// Adds the instances of `record` (attribute IRI -> instances) to the temporal evolution of
    /// an entity and adds `types` to it. Creates the evolution unless `must_exist`, in which case
    /// a missing one is ResourceNotFound. Returns whether it was created.
    fn add_instances(
        &self,
        tenant: &str,
        id: &str,
        types: &[String],
        record: &Expanded,
        now: &str,
        must_exist: bool,
    ) -> NgsiResult<bool>;
    /// Records that the entity was deleted through the core API; its history is kept.
    fn mark_deleted(&self, tenant: &str, id: &str, now: &str) -> NgsiResult<()>;
    /// Removes the whole temporal evolution; false when there was none.
    fn delete_evolution(&self, tenant: &str, id: &str) -> NgsiResult<bool>;
    /// Removes the instances of an attribute: all of them, those of one dataset, or the default ones.
    fn delete_attribute(
        &self,
        tenant: &str,
        id: &str,
        attr: &str,
        dataset: Option<&str>,
        all: bool,
        now: &str,
    ) -> NgsiResult<()>;
    /// Replaces one instance, keeping its `instanceId` and `createdAt`.
    fn replace_instance(
        &self,
        tenant: &str,
        id: &str,
        attr: &str,
        instance_id: &str,
        instance: Value,
        now: &str,
    ) -> NgsiResult<()>;
    fn delete_instance(&self, tenant: &str, id: &str, attr: &str, instance_id: &str, now: &str) -> NgsiResult<()>;
    /// The temporal evolution of one entity, or None when there is none.
    fn evolution(&self, tenant: &str, id: &str, selection: &InstanceSelection) -> NgsiResult<Option<TemporalEntity>>;
    /// Entities matching `filter` (ids, idPattern, types, attrs; not q or geo) that have at least
    /// one selected instance, in creation order.
    fn query_evolutions(
        &self,
        tenant: &str,
        filter: &EntityFilter,
        selection: &InstanceSelection,
        limit: usize,
        offset: usize,
        count: bool,
    ) -> NgsiResult<TemporalPage>;
}

/// Applies the body part of a filter (q, geo) to candidates in creation order and cuts the page,
/// counting exactly only when asked. Shared by backends that select candidates by index first.
/// The page of the entities in `candidates` (their expanded JSON) whose body passes the filter. An
/// entity is built in full only when it is on the page.
pub(crate) fn page_from_candidates<I, B>(
    candidates: I,
    filter: &EntityFilter,
    limit: usize,
    offset: usize,
    count: bool,
) -> NgsiResult<Page>
where
    I: Iterator<Item = NgsiResult<B>>,
    B: AsRef<[u8]>,
{
    let wanted = filter.body_members();
    let enough = offset.saturating_add(limit).saturating_add(1);
    let (mut total, mut entities) = (0usize, Vec::new());
    for candidate in candidates {
        if !count && total >= enough {
            break;
        }
        let text = candidate?;
        if !filter.matches_body(&partial::members(text.as_ref(), &wanted)?) {
            continue;
        }
        if total >= offset && entities.len() < limit {
            entities.push(Arc::new(serde_json::from_slice(text.as_ref()).map_err(partial::unreadable)?));
        }
        total += 1;
    }
    Ok(Page { total, entities })
}
