//! Entity operations shared by the single-entity endpoints and the batch endpoints:
//! expand the payload, take the write gate, apply the pure operation, persist, notify.

use crate::change::{ChangeEvent, ChangeKind};
use crate::error::{NgsiError, NgsiResult};
use crate::intent::Ledger;
use crate::ld::LdContext;
use crate::model::entity::{self, Expanded};
use crate::ops::{self, UpdateResult};
use crate::query::{self, QuerySpec};
use crate::render::{self, RenderOptions};
use crate::state::AppState;
use crate::store;
use serde_json::{Map, Value, json};
use std::sync::Arc;

pub async fn expand_entity(state: &AppState, body: &Map<String, Value>, ctx: &LdContext) -> NgsiResult<Expanded> {
    if body.get("id").is_none() && body.get("@id").is_none() {
        return Err(NgsiError::bad_data("An entity id is mandatory"));
    }
    let expanded = state.ld.expand_object(&crate::concise::entity(body), ctx).await?;
    entity::validate_entity(&expanded)?;
    Ok(expanded)
}

/// Expands an Entity Fragment (`{"attr": {...}, "type": ..., "scope": ...}`); `id` is ignored.
/// Both expansions accept attributes in the concise representation (see [`crate::concise`]).
pub async fn expand_fragment(state: &AppState, body: &Map<String, Value>, ctx: &LdContext) -> NgsiResult<Expanded> {
    let attrs: Map<String, Value> = crate::concise::entity(body)
        .iter()
        .filter(|(k, _)| !matches!(k.as_str(), "id" | "@id" | "@context"))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    state.ld.expand_object(&attrs, ctx).await
}

/// Queues the change's notifications for when its transaction commits (`EntityStore::publish`):
/// a write that is rolled back notifies nobody. Called inside the write's unit.
fn publish(
    state: &AppState,
    tenant: &str,
    kind: ChangeKind,
    before: Option<Arc<Expanded>>,
    after: Expanded,
    at: &str,
) -> NgsiResult<()> {
    let notifier = state.notifier.clone();
    let event = ChangeEvent { tenant: tenant.to_string(), kind, before, after: Arc::new(after), at: at.to_string() };
    let runtime = tokio::runtime::Handle::current();
    state.store.publish(Box::new(move || {
        let _runtime = runtime.enter();
        notifier.publish(event);
    }))
}

/// Records a core API write in the temporal evolution of the entity (when the store keeps one
/// and recording is on): what the operation's ledger says it wrote and deleted, at the
/// operation's one time `now` (see [`crate::intent`]), and the entity's Scopes when the write
/// changed them (clause 4.5.6). Runs under the write gate, in the same transaction.
///
/// The ledger comes from the operation itself, never from timestamps or a comparison of the
/// entity before and after: a rewrite with the current value, stamped in the same microsecond as
/// the state it replaces or after the clock stepped back, is still recorded (docs/STORAGE.md).
fn record_history(
    state: &AppState,
    tenant: &str,
    before: Option<&Expanded>,
    after: &Expanded,
    ledger: &Ledger,
    now: &str,
) -> NgsiResult<()> {
    let Some(history) = state.store.temporal().filter(|_| state.record_history) else { return Ok(()) };
    let mut record = crate::intent::record_of(before, after, ledger, now, state.sibling_policy);
    if let Some(scope) = crate::scope_history::change(before, Some(after), now) {
        record.insert(crate::model::vocab::SCOPE.into(), json!([scope]));
    }
    let id = entity::id(after).unwrap_or_default();
    history.add_instances(tenant, id, &entity::types(after), &record, now, false).map(|_| ())
}

pub async fn create(state: &AppState, tenant: &str, expanded: Expanded) -> NgsiResult<String> {
    ops::reject_nulls(&expanded)?;
    let id = entity::id(&expanded).unwrap_or_default().to_string();
    let _gate = state.write_gate.lock().await;
    let now = (state.clock)();
    let (stored, ledger) = ops::create_traced(&expanded, &now);
    store::unit(state.store.as_ref(), || {
        state.store.insert_new(tenant, stored.clone())?;
        record_history(state, tenant, None, &stored, &ledger, &now)?;
        publish(state, tenant, ChangeKind::Created, None, stored, &now)
    })?;
    Ok(id)
}

/// Creates the entity or, if it exists, replaces it (`replace`) or appends to it.
/// Returns whether the entity was created.
pub async fn upsert(state: &AppState, tenant: &str, expanded: Expanded, replace: bool) -> NgsiResult<bool> {
    let id = entity::id(&expanded).unwrap_or_default().to_string();
    let _gate = state.write_gate.lock().await;
    let now = (state.clock)();
    store::unit(state.store.as_ref(), || {
        let existing = state.store.get_for_write(tenant, &id)?;
        if existing.is_none() || replace {
            ops::reject_nulls(&expanded)?;
        }
        let (stored, ledger, created) = match &existing {
            None => {
                let (stored, ledger) = ops::create_traced(&expanded, &now);
                (stored, ledger, true)
            }
            Some(existing) if replace => {
                let (stored, ledger) = ops::replace_entity_traced(existing, &expanded, &now);
                (stored, ledger, false)
            }
            Some(existing) => {
                let (stored, _, ledger) = ops::append_traced(existing, &expanded, false, &now);
                (stored, ledger, false)
            }
        };
        state.store.put(tenant, stored.clone())?;
        record_history(state, tenant, existing.as_deref(), &stored, &ledger, &now)?;
        let kind = if created { ChangeKind::Created } else { ChangeKind::Modified };
        publish(state, tenant, kind, existing, stored, &now)?;
        Ok(created)
    })
}

/// A read-modify-write of one entity under the write gate. The clock is read once, after the gate
/// is taken, and that one time stamps everything the operation produces: the instances it writes,
/// its deletion records, the entity's modifiedAt, and the change event.
async fn modify<F>(state: &AppState, tenant: &str, id: &str, op: F) -> NgsiResult<UpdateResult>
where
    F: FnOnce(&Expanded, &str) -> NgsiResult<(Expanded, UpdateResult, Ledger)>,
{
    let _gate = state.write_gate.lock().await;
    let now = (state.clock)();
    store::unit(state.store.as_ref(), || {
        let existing = state.store.get_for_write(tenant, id)?.ok_or_else(|| NgsiError::entity_not_found(id))?;
        let (stored, result, ledger) = op(&existing, &now)?;
        state.store.put(tenant, stored.clone())?;
        record_history(state, tenant, Some(&existing), &stored, &ledger, &now)?;
        publish(state, tenant, ChangeKind::Modified, Some(existing), stored, &now)?;
        Ok(result)
    })
}

pub async fn append(
    state: &AppState,
    tenant: &str,
    id: &str,
    fragment: Expanded,
    no_overwrite: bool,
) -> NgsiResult<UpdateResult> {
    ops::reject_nulls(&fragment)?;
    modify(state, tenant, id, |e, now| Ok(ops::append_traced(e, &fragment, no_overwrite, now))).await
}

pub async fn update(state: &AppState, tenant: &str, id: &str, fragment: Expanded) -> NgsiResult<UpdateResult> {
    modify(state, tenant, id, |e, now| Ok(ops::update_traced(e, &fragment, now))).await
}

pub async fn merge(state: &AppState, tenant: &str, id: &str, fragment: Expanded) -> NgsiResult<()> {
    modify(state, tenant, id, |e, now| {
        let (out, ledger) = ops::merge_traced(e, &fragment, now);
        Ok((out, UpdateResult::default(), ledger))
    })
    .await?;
    Ok(())
}

pub async fn replace(state: &AppState, tenant: &str, id: &str, replacement: Expanded) -> NgsiResult<()> {
    ops::reject_nulls(&replacement)?;
    modify(state, tenant, id, |e, now| {
        let (out, ledger) = ops::replace_entity_traced(e, &replacement, now);
        Ok((out, UpdateResult::default(), ledger))
    })
    .await?;
    Ok(())
}

pub async fn partial_attribute(
    state: &AppState,
    tenant: &str,
    id: &str,
    attr: &str,
    patch: Vec<Value>,
) -> NgsiResult<()> {
    modify(state, tenant, id, |e, now| {
        let (out, ledger) = ops::partial_update_attribute_traced(e, attr, &patch, now)?;
        Ok((out, UpdateResult::default(), ledger))
    })
    .await?;
    Ok(())
}

pub async fn replace_attribute(
    state: &AppState,
    tenant: &str,
    id: &str,
    attr: &str,
    instances: Vec<Value>,
) -> NgsiResult<()> {
    ops::reject_null_instances(attr, &instances)?;
    modify(state, tenant, id, |e, now| {
        let (out, ledger) = ops::replace_attribute_traced(e, attr, &instances, now)?;
        Ok((out, UpdateResult::default(), ledger))
    })
    .await?;
    Ok(())
}

pub async fn delete_attribute(
    state: &AppState,
    tenant: &str,
    id: &str,
    attr: &str,
    dataset: Option<&str>,
    delete_all: bool,
) -> NgsiResult<()> {
    modify(state, tenant, id, |e, now| {
        let (out, ledger) = ops::delete_attribute_traced(e, attr, dataset, delete_all, now)?;
        Ok((out, UpdateResult::default(), ledger))
    })
    .await?;
    Ok(())
}

/// What Purge Entities removes from the matching entities (clause 5.6.21.4).
pub enum Purge {
    Entities,
    /// These attributes (expanded names).
    Drop(Vec<String>),
    /// Every attribute but these.
    Keep(Vec<String>),
}

/// Purge Entities: the entities a Query Entities with `spec` would find are deleted, or reduced.
/// Matches are collected first, a page at a time. Then, under the write gate, they are changed
/// one by one in a single write unit; each change records history and notifies like the
/// single-entity operation. An entity deleted meanwhile is skipped. Any other failure rolls the
/// whole purge back, so an error answer means nothing was purged locally, and a time budget that
/// runs out can only stop the purge before its unit starts. Returns the number of entities changed.
pub async fn purge(
    state: &AppState,
    tenant: &str,
    spec: &QuerySpec,
    ctx: &LdContext,
    what: Purge,
) -> NgsiResult<usize> {
    const PAGE: usize = 1000;
    let filter = query::compile(spec, &state.ld, ctx).await?;
    let mut ids = Vec::new();
    loop {
        let (store, tenant_name, selection, offset) =
            (state.store.clone(), tenant.to_string(), filter.clone(), ids.len());
        let page = tokio::task::spawn_blocking(move || store.query(&tenant_name, &selection, PAGE, offset, false))
            .await
            .map_err(|e| NgsiError::internal(format!("query worker failed: {e}")))??;
        let found = page.entities.len();
        ids.extend(page.entities.iter().filter_map(|e| entity::id(e).map(str::to_string)));
        if found < PAGE {
            break;
        }
    }
    let _gate = state.write_gate.lock().await;
    store::unit(state.store.as_ref(), || {
        let mut changed = 0;
        for id in &ids {
            let outcome = match &what {
                Purge::Entities => delete_locked(state, tenant, id),
                Purge::Drop(attrs) => reduce_locked(state, tenant, id, |name| !attrs.iter().any(|a| a == name)),
                Purge::Keep(attrs) => reduce_locked(state, tenant, id, |name| attrs.iter().any(|a| a == name)),
            };
            match outcome {
                Ok(()) => changed += 1,
                // Deleted meanwhile by another request: nothing left to purge.
                Err(e) if e.status().as_u16() == 404 => {}
                Err(e) => return Err(e),
            }
        }
        Ok(changed)
    })
}

/// Keeps only the attributes `keep` accepts, as one unit. The caller holds the write gate.
fn reduce_locked(state: &AppState, tenant: &str, id: &str, keep: impl Fn(&str) -> bool) -> NgsiResult<()> {
    let now = (state.clock)();
    store::unit(state.store.as_ref(), || {
        let existing = state.store.get_for_write(tenant, id)?.ok_or_else(|| NgsiError::entity_not_found(id))?;
        match ops::retain_attributes_traced(&existing, keep, &now) {
            None => Ok(()),
            Some((stored, ledger)) => {
                state.store.put(tenant, stored.clone())?;
                record_history(state, tenant, Some(&existing), &stored, &ledger, &now)?;
                publish(state, tenant, ChangeKind::Modified, Some(existing), stored, &now)
            }
        }
    })
}

pub async fn delete(state: &AppState, tenant: &str, id: &str) -> NgsiResult<()> {
    entity::validate_uri(id)?;
    let _gate = state.write_gate.lock().await;
    delete_locked(state, tenant, id)
}

/// Delete Entity as one unit. The caller holds the write gate.
fn delete_locked(state: &AppState, tenant: &str, id: &str) -> NgsiResult<()> {
    let now = (state.clock)();
    store::unit(state.store.as_ref(), || {
        let removed = state.store.remove(tenant, id)?.ok_or_else(|| NgsiError::entity_not_found(id))?;
        if let Some(history) = state.store.temporal().filter(|_| state.record_history) {
            // Deleting the entity ends the validity of its Scopes (clause 4.18).
            if let Some(scope) = crate::scope_history::change(Some(&removed), None, &now) {
                let record: Expanded = [(crate::model::vocab::SCOPE.to_string(), json!([scope]))].into_iter().collect();
                history.add_instances(tenant, id, &entity::types(&removed), &record, &now, false)?;
            }
            history.mark_deleted(tenant, id, &now)?;
        }
        let after = (*removed).clone();
        publish(state, tenant, ChangeKind::Deleted, Some(removed), after, &now)
    })
}

/// UpdateResult (clauses 5.2.18, 5.2.19) with every attribute named by its full IRI, as stored.
/// The clauses say only "represented by their name"; the IRI is the form that survives ordinary
/// JSON-LD expansion in both lists, since the core context types `attributeName` as `@vocab` but
/// leaves `updated` untyped, where a term would expand to a plain string.
pub fn update_result_json(result: &UpdateResult) -> Value {
    let updated: Vec<&String> = result.updated.iter().collect();
    let not_updated: Vec<Value> =
        result.not_updated.iter().map(|(name, reason)| json!({"attributeName": name, "reason": reason})).collect();
    json!({"updated": updated, "notUpdated": not_updated})
}

/// A query with orderBy (clause 4.23): every match is read and sorted before the page is cut, up
/// to `ANTARES_ORDER_MAX_ENTITIES` matches (docs/CONFIGURATION.md).
#[allow(clippy::too_many_arguments)]
async fn ordered_query(
    state: &AppState,
    tenant: &str,
    filter: &crate::query::EntityFilter,
    options: &RenderOptions,
    limit: usize,
    offset: usize,
    order: &crate::query::order::OrderBy,
    ctx: &LdContext,
) -> NgsiResult<QueryOutcome> {
    let cap = state.limits.order_max_entities;
    let (store, tenant_name, selection) = (state.store.clone(), tenant.to_string(), filter.clone());
    let crate::store::Page { entities: all, .. } =
        tokio::task::spawn_blocking(move || store.query(&tenant_name, &selection, cap + 1, 0, false))
            .await
            .map_err(|e| NgsiError::internal(format!("query worker failed: {e}")))??;
    if all.len() > cap {
        return Err(NgsiError::new(
            crate::error::ErrorKind::TooManyResults,
            format!("orderBy sorts at most {cap} matching entities (ANTARES_ORDER_MAX_ENTITIES); narrow the query"),
        ));
    }
    let all = order.sorted(all);
    let total = all.len();
    let page: Vec<_> = all.into_iter().skip(offset).take(limit).collect();
    let options = RenderOptions { attrs: filter.attrs.clone(), ..options.clone() };
    let entities = render_page(state, tenant, page, ctx, &options).await?;
    Ok(QueryOutcome { entities, total, warnings: Vec::new() })
}

/// Renders a page of entities and applies Linked Entity retrieval. An entity whose projection
/// left no member at all (omit of everything) is not returned.
pub async fn render_page(
    state: &AppState,
    tenant: &str,
    page: Vec<Arc<Expanded>>,
    ctx: &LdContext,
    options: &RenderOptions,
) -> NgsiResult<Vec<Map<String, Value>>> {
    let rendered = render::entities(&state.ld, &page, ctx, options).await?;
    let (linking, rendered): (Vec<_>, Vec<_>) =
        page.into_iter().zip(rendered).filter(|(_, e)| e.keys().any(|k| k != "@context")).unzip();
    match &options.join {
        None => Ok(rendered),
        Some(join) => {
            let source = crate::join::Source { ld: &state.ld, store: state.store.as_ref(), tenant, ctx };
            crate::join::apply(&source, join, &linking, rendered, options).await
        }
    }
}

pub struct QueryOutcome {
    pub entities: Vec<Map<String, Value>>,
    /// The exact number of matches when `count` was requested; otherwise a lower bound that is
    /// still greater than `offset + limit` whenever another page exists.
    pub total: usize,
    /// NGSILD-Warning values for the Context Sources that failed (clause 6.3.17).
    pub warnings: Vec<String>,
}

/// Runs a query over local data and the Context Sources it concerns (clause 4.3.6.7) and renders
/// the requested page.
#[allow(clippy::too_many_arguments)]
pub async fn query(
    state: &AppState,
    incoming: &axum::http::HeaderMap,
    tenant: &str,
    spec: &QuerySpec,
    ctx: &LdContext,
    options: &RenderOptions,
    limit: usize,
    offset: usize,
    count: bool,
    order: Option<&crate::query::order::OrderBy>,
) -> NgsiResult<QueryOutcome> {
    // "Sort ordering is never applied to distributed operations" (clause 4.23.1): ordering by
    // distance is offered on local data only.
    if order.is_some_and(crate::query::order::OrderBy::by_distance)
        && crate::forward::concerns_sources(state, incoming, tenant, spec, ctx).await?
    {
        return Err(NgsiError::not_supported(
            "orderBy by distance on a query that Context Source Registrations concern (clause 4.23.1; add local=true)",
        ));
    }
    let linked = crate::linked_q::terms(spec)?;
    if !linked.is_empty() {
        // Terms through a Relationship are resolved on local data only (clause 4.5.23.1).
        crate::linked_q::check(&linked, options.join.as_ref())?;
        if crate::forward::concerns_sources(state, incoming, tenant, spec, ctx).await? {
            return Err(NgsiError::not_supported(
                "a linked q term on a query that Context Source Registrations concern",
            ));
        }
        let targets = crate::linked_q::resolve(state, tenant, spec, ctx, &linked).await?;
        return local_query(state, tenant, spec, ctx, options, limit, offset, count, order, &targets).await;
    }
    let want = offset.saturating_add(limit);
    let none = query::q::LinkedTargets::new();
    match crate::forward::query(state, incoming, tenant, spec, ctx, want).await? {
        None => local_query(state, tenant, spec, ctx, options, limit, offset, count, order, &none).await,
        Some(remote) => {
            let filter = selection_filter(state, spec, ctx, options, &none).await?;
            let (store, tenant_name, selection) = (state.store.clone(), tenant.to_string(), filter.clone());
            let crate::store::Page { total: local_total, entities: local } =
                tokio::task::spawn_blocking(move || store.query(&tenant_name, &selection, want, 0, count))
                    .await
                    .map_err(|e| NgsiError::internal(format!("query worker failed: {e}")))??;
            let mut merged: Vec<Expanded> = local.iter().map(|e| (**e).clone()).collect();
            let mut remote_only = 0;
            let crate::forward::Remote { parts, warnings } = remote;
            let (auxiliary, primary): (Vec<_>, Vec<_>) =
                parts.into_iter().partition(|(m, _)| *m == crate::forward::Mode::Auxiliary);
            for (mode, part) in primary.into_iter().chain(auxiliary) {
                match merged.iter_mut().find(|m| m.get("@id") == part.get("@id")) {
                    Some(held) => crate::forward::merge(held, part, mode == crate::forward::Mode::Auxiliary),
                    None => {
                        merged.push(part);
                        remote_only += 1;
                    }
                }
            }
            let all: Vec<Arc<Expanded>> = merged.into_iter().map(Arc::new).collect();
            let all = match order {
                Some(order) => order.sorted(all),
                None => all,
            };
            let total = if count { local_total + remote_only } else { all.len().max(local_total) };
            let page: Vec<_> = all.into_iter().skip(offset).take(limit).collect();
            let options = RenderOptions { attrs: filter.attrs.clone(), ..options.clone() };
            let entities = render_page(state, tenant, page, ctx, &options).await?;
            Ok(QueryOutcome { entities, total, warnings })
        }
    }
}

/// The ids of the local Entities a query limited to local scope selects, for an EntityMap
/// (clause 5.14.4.4, the "Otherwise" branch): ids, Entity Types, attributes (any of them, `attrs`
/// or a pick of attributes only, as for every page over the map), id pattern, q (local Linked
/// Entity terms included), geo-query and Scope query, without paging, projection or ordering, in
/// creation order. More than `cap` matches is TooManyResults.
pub async fn local_ids(
    state: &AppState,
    tenant: &str,
    spec: &QuerySpec,
    ctx: &LdContext,
    options: &RenderOptions,
    cap: usize,
) -> NgsiResult<Vec<String>> {
    let linked = crate::linked_q::terms(spec)?;
    let targets = match linked.is_empty() {
        true => query::q::LinkedTargets::new(),
        false => {
            crate::linked_q::check(&linked, options.join.as_ref())?;
            crate::linked_q::resolve(state, tenant, spec, ctx, &linked).await?
        }
    };
    let filter = selection_filter(state, spec, ctx, options, &targets).await?;
    let (store, tenant_name) = (state.store.clone(), tenant.to_string());
    let crate::store::Page { entities, .. } =
        tokio::task::spawn_blocking(move || store.query(&tenant_name, &filter, cap.saturating_add(1), 0, false))
            .await
            .map_err(|e| NgsiError::internal(format!("query worker failed: {e}")))??;
    if entities.len() > cap {
        return Err(crate::entity_map::too_many(cap));
    }
    Ok(entities.iter().filter_map(|e| e.get("@id").and_then(Value::as_str).map(str::to_string)).collect())
}

/// One page of Query Entities over an EntityMap (crate::entity_map_paging, clauses 5.5.9.3,
/// 5.5.14, 4.3.6.7). The request's Entity identifiers narrow the candidates to the map's Entities
/// with those identifiers (clause 5.7.2.4: "id is equal to any of the id(s) passed"; clause
/// 5.5.14: only the Entities listed in the map are considered). The candidates reached from
/// `offset` are re-checked against the request's other filters, which are the creating request's
/// (crate::entity_map_origin), and the ones that no longer fit or no longer exist are removed
/// from the map; an Entity the identifiers do not target is neither checked nor removed. A map
/// just created for this request (`fresh`) holds exactly its selection, so it is not narrowed
/// again. Selectors that restrict differently while some give identifiers are refused (422, see
/// [`crate::entity_map_paging::targets`]) before anything is checked. Returns the page and
/// whether another one follows.
#[allow(clippy::too_many_arguments)]
pub async fn map_page(
    state: &AppState,
    tenant: &str,
    map: &crate::entity_map::Held,
    spec: &QuerySpec,
    ctx: &LdContext,
    options: &RenderOptions,
    (limit, offset): (usize, usize),
    (fresh, count): (bool, bool),
) -> NgsiResult<(Vec<Map<String, Value>>, bool, Option<usize>)> {
    use crate::entity_map_paging::{Targets, targets, view};
    let linked = crate::linked_q::terms(spec)?;
    let resolved = match linked.is_empty() {
        true => query::q::LinkedTargets::new(),
        false => {
            crate::linked_q::check(&linked, options.join.as_ref())?;
            crate::linked_q::resolve(state, tenant, spec, ctx, &linked).await?
        }
    };
    // Compiled with the identifiers, so an invalid one is BadRequestData before anything is checked.
    let full = selection_filter(state, spec, ctx, options, &resolved).await?;
    let targeted = match fresh {
        true => Targets::All,
        false => {
            let selectors: Vec<(Vec<String>, String)> = full
                .selectors
                .iter()
                .map(|s| (s.ids().to_vec(), format!("{:?} {:?}", s.types(), s.id_pattern().map(|p| p.as_str()))))
                .collect();
            targets(&selectors).ok_or_else(|| {
                NgsiError::not_supported(
                    "Entity identifiers over an EntityMap in selectors that differ in Entity Types or idPattern",
                )
            })?
        }
    };
    // The identifiers chose the candidates; the rest of the filter decides eligibility.
    let selectors = full
        .selectors
        .iter()
        .map(|s| query::Selector::new(Vec::new(), s.id_pattern().cloned(), s.types().cloned()))
        .collect();
    let filter = query::EntityFilter { selectors, ..full };
    let (store, tenant_name, selection, candidates) =
        (state.store.clone(), tenant.to_string(), filter.clone(), view(&map.entities, &targeted));
    let (plan, total) = tokio::task::spawn_blocking(move || {
        let fits = |id: &str| Ok(store.get(&tenant_name, id)?.filter(|entity| selection.matches(entity)));
        let mut plan = crate::entity_map_paging::plan(&candidates, offset, limit, fits)?;
        let total = match count {
            false => None,
            true => {
                let (total, removed) =
                    crate::entity_map_paging::tally(&candidates, offset, |id| fits(id).map(|e| e.is_some()))?;
                let fresh: Vec<String> = removed.into_iter().filter(|id| !plan.removed.contains(id)).collect();
                plan.removed.extend(fresh);
                Some(total)
            }
        };
        NgsiResult::Ok((plan, total))
    })
    .await
    .map_err(|e| NgsiError::internal(format!("query worker failed: {e}")))??;
    // After the map's identity and the unsupported selectors, before the map changes.
    crate::http::common::check_inline_context(state, ctx).await?;
    // A map that expired or was deleted meanwhile has nothing left to remove.
    state.entity_maps.drop_entities(tenant, &map.id, &plan.removed, chrono::Utc::now());
    let options = RenderOptions { attrs: filter.attrs.clone(), ..options.clone() };
    let entities = render_page(state, tenant, plan.page, ctx, &options).await?;
    Ok((entities, plan.more, total))
}

/// The compiled filter of a query: a pick that names only attributes selects the entities that
/// have one of them, as attrs does (attrs is its synonym), since any other entity would be
/// returned empty.
async fn selection_filter(
    state: &AppState,
    spec: &QuerySpec,
    ctx: &LdContext,
    options: &RenderOptions,
    linked: &query::q::LinkedTargets,
) -> NgsiResult<crate::query::EntityFilter> {
    let filter = query::compile_linked(spec, &state.ld, ctx, linked).await?;
    let attrs = selection_attrs(filter.attrs.clone(), options);
    Ok(crate::query::EntityFilter { attrs, ..filter })
}

/// The attributes an Entity needs one of to be selected: `attrs`, or else a pick that names only
/// attributes, its synonym for selection (see [`selection_filter`]).
pub fn selection_attrs(attrs: Option<Vec<String>>, options: &RenderOptions) -> Option<Vec<String>> {
    attrs.or_else(|| options.pick.as_ref().filter(|p| p.members.is_empty()).map(|p| p.attrs.clone()))
}

/// Runs a query on local data and renders the requested page.
#[allow(clippy::too_many_arguments)]
async fn local_query(
    state: &AppState,
    tenant: &str,
    spec: &QuerySpec,
    ctx: &LdContext,
    options: &RenderOptions,
    limit: usize,
    offset: usize,
    count: bool,
    order: Option<&crate::query::order::OrderBy>,
    linked: &query::q::LinkedTargets,
) -> NgsiResult<QueryOutcome> {
    let filter = selection_filter(state, spec, ctx, options, linked).await?;
    if let Some(order) = order {
        return ordered_query(state, tenant, &filter, options, limit, offset, order, ctx).await;
    }
    // Selection by id, type, attribute names and location runs on the store's indexes; only q
    // and the exact geo test read entity bodies. Without `count`, selection stops as soon as it
    // knows whether a next page exists.
    let (store, tenant_name, selection) = (state.store.clone(), tenant.to_string(), filter.clone());
    let crate::store::Page { total, entities: page } =
        tokio::task::spawn_blocking(move || store.query(&tenant_name, &selection, limit, offset, count))
            .await
            .map_err(|e| NgsiError::internal(format!("query worker failed: {e}")))??;
    let options = RenderOptions { attrs: filter.attrs.clone(), ..options.clone() };
    let entities = render_page(state, tenant, page, ctx, &options).await?;
    Ok(QueryOutcome { entities, total, warnings: Vec::new() })
}
