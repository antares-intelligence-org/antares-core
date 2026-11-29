//! Antares Core: an NGSI-LD context broker in Rust.

pub mod aggregate;
pub mod change;
pub mod concise;
pub mod config;
pub mod csr;
pub mod csub;
#[cfg(test)]
pub(crate) mod delivery_capture;
pub mod entity_map;
pub mod entity_map_origin;
pub mod entity_map_paging;
pub mod error;
pub mod forward;
pub mod http;
pub mod intent;
#[cfg(test)]
mod intent_tests;
pub mod join;
pub mod lanes;
pub mod lang;
pub mod ld;
pub mod linked_q;
pub mod merge;
pub mod model;
pub mod notification;
#[cfg(test)]
mod notify_gate_tests;
pub mod ops;
pub mod periodic;
pub mod projection;
pub mod provision;
pub mod query;
pub mod render;
pub mod scope_history;
pub mod service;
pub mod state;
pub mod store;
pub mod sub_editions;
pub mod subs;
pub mod temporal;

use std::sync::Arc;

/// Builds the broker application from a configuration.
pub fn build(config: &config::Config) -> anyhow::Result<http::App> {
    let ld = ld::Ld::new(config.remote_contexts, config.limits.context_timeout, config.limits.ld_concurrency)
        .map_err(|e| anyhow::anyhow!(e.to_string()))?;
    let store = open_store(config)?;
    let file = match &config.durability {
        config::Durability::Flush(path) | config::Durability::Fsync(path) => path.display().to_string(),
        config::Durability::Volatile => "none".to_string(),
    };
    tracing::info!(store = %store.details(), %file, "store opened");
    let hosted = http::contexts::restore(&ld, store.as_ref()).map_err(|e| anyhow::anyhow!(e.to_string()))?;
    if hosted > 0 {
        tracing::info!(hosted, "hosted @contexts restored");
    }
    http::contexts::restore_subscription_contexts(&ld, store.as_ref()).map_err(|e| anyhow::anyhow!(e.to_string()))?;
    let state = state::AppState::new(ld, store, config.base_url.clone(), config.limits, config.record_history);
    csub::start_ticker(state.notifier.clone());
    periodic::start(state.notifier.clone(), state.limits.max_limit);
    Ok(http::app(state))
}

/// Opens the configured entity store.
pub fn open_store(config: &config::Config) -> anyhow::Result<Arc<dyn store::EntityStore>> {
    use config::{Backend, Durability};
    Ok(match (&config.backend, &config.durability) {
        (Backend::Memory, Durability::Volatile) => Arc::new(store::MemoryStore::in_memory()),
        (Backend::Memory, Durability::Flush(path)) => Arc::new(store::MemoryStore::open(path, false)?),
        (Backend::Memory, Durability::Fsync(path)) => Arc::new(store::MemoryStore::open(path, true)?),
        (Backend::Sqlite { .. }, Durability::Volatile) => anyhow::bail!("the SQLite store needs a data file"),
        (Backend::Sqlite { cache_mib, readers }, Durability::Flush(path) | Durability::Fsync(path)) => {
            let fsync = matches!(config.durability, Durability::Fsync(_));
            let options = store::sqlite::SqliteOptions {
                fsync,
                cache_mib: *cache_mib,
                readers: *readers,
                query_timeout: config.limits.query_timeout,
            };
            Arc::new(store::SqliteStore::open(path, options)?)
        }
    })
}
