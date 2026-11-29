//! `q` terms through a Relationship (`rel{path}`, ETSI GS CIM 009 V1.9.1 clause 4.9) on Query
//! Entities, resolved over local entities of the same tenant (clause 4.5.23.1). A term holds for
//! an entity when an object of its Relationship (or ListRelationship) `rel` is a local entity that
//! meets `path` and the term's comparison; the targeted entities are found first, with the same
//! evaluator, and the term then compares objects with their ids.
//!
//! A path through several Relationships (`a{b{c}}`, the recursive `LinkedEntityPath`) is resolved
//! from the inside out: the entities meeting the innermost term, then those whose own
//! Relationship targets one of them, and so on, each step in the same tenant.
//!
//! Clause 5.7.2.4: linked terms without Linked Entity retrieval (`join` absent or "@none"), or
//! deeper than `joinLevel`, are BadRequestData. Entity Type hints and a linked term on a query
//! that Context Source Registrations concern are refused as not supported rather than answered in
//! part.

use crate::error::{NgsiError, NgsiResult};
use crate::join::Join;
use crate::ld::LdContext;
use crate::query::{self, QuerySpec, q};
use crate::state::AppState;
use std::collections::HashSet;
use std::sync::Arc;

/// Entities read per store call while collecting the targeted ids.
const PAGE: usize = 1000;

/// The linked terms of `spec`'s `q`; empty without `q` or without such a term.
pub fn terms(spec: &QuerySpec) -> NgsiResult<Vec<q::LinkedTerm>> {
    match &spec.q {
        Some(text) => Ok(q::linked_terms(&q::parse(text)?)),
        None => Ok(Vec::new()),
    }
}

/// Checks the linked terms against the requested retrieval: BadRequestData when it is missing or
/// not deep enough (clause 5.7.2.4), then OperationNotSupported for what is not implemented.
pub fn check(terms: &[q::LinkedTerm], join: Option<&Join>) -> NgsiResult<()> {
    for term in terms {
        let Some(join) = join else {
            return Err(NgsiError::bad_data(format!(
                "q term {} uses a Linked Entity attribute, which needs Linked Entity retrieval (join=flat or \
                 join=inline) (clause 5.7.2.4)",
                term.key
            )));
        };
        if term.depth > join.level {
            return Err(NgsiError::bad_data(format!(
                "too deep query: q term {} follows {} Relationships and joinLevel is {} (clause 5.7.2.4)",
                term.key, term.depth, join.level
            )));
        }
    }
    if terms.iter().any(|t| t.typed) {
        return Err(NgsiError::not_supported("an Entity Type hint in a linked q term"));
    }
    Ok(())
}

/// The ids of the local entities of `tenant` that each linked term targets.
pub async fn resolve(
    state: &AppState,
    tenant: &str,
    spec: &QuerySpec,
    ctx: &LdContext,
    terms: &[q::LinkedTerm],
) -> NgsiResult<q::LinkedTargets> {
    let mut out = q::LinkedTargets::new();
    for term in terms {
        if out.contains_key(&term.key) {
            continue;
        }
        // Every operator needs the target element (clause 4.9), so the store can narrow the
        // targeted entities by the attribute first.
        let inner = QuerySpec {
            q: Some(term.inner.clone()),
            attrs: vec![term.target_attribute.clone()],
            expand_values: spec.expand_values.clone(),
            json_keys: spec.json_keys.clone(),
            local: true,
            ..QuerySpec::default()
        };
        let filter = query::compile(&inner, &state.ld, ctx).await?;
        let mut targets = ids(state, tenant, filter).await?;
        // Walk back towards the queried entity: at each step, the entities whose own
        // Relationship targets one of the entities found at the step below.
        for link in term.links.iter().skip(1).rev() {
            if targets.is_empty() {
                break;
            }
            let iri = state.ld.expand_term(link, ctx).await?;
            let filter = query::EntityFilter {
                attrs: Some(vec![iri.clone()]),
                q: Some(q::links_to_any(iri, Arc::new(targets))),
                ..query::EntityFilter::default()
            };
            targets = ids(state, tenant, filter).await?;
        }
        out.insert(term.key.clone(), Arc::new(targets));
    }
    Ok(out)
}

async fn ids(state: &AppState, tenant: &str, filter: query::EntityFilter) -> NgsiResult<HashSet<String>> {
    let mut found = HashSet::new();
    let mut offset = 0;
    loop {
        let (store, tenant_name, selection) = (state.store.clone(), tenant.to_string(), filter.clone());
        let page = tokio::task::spawn_blocking(move || store.query(&tenant_name, &selection, PAGE, offset, false))
            .await
            .map_err(|e| NgsiError::internal(format!("query worker failed: {e}")))??;
        let read = page.entities.len();
        found.extend(page.entities.iter().filter_map(|e| crate::model::entity::id(e).map(str::to_string)));
        if read < PAGE {
            return Ok(found);
        }
        offset += read;
    }
}
