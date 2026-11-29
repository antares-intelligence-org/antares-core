//! Configuration from environment variables (all optional). See `docs/CONFIGURATION.md` for the
//! rationale behind each default and how it relates to Scorpio's settings.
//!
//! | Variable | Default | Meaning |
//! |---|---|---|
//! | `ANTARES_BIND` | `127.0.0.1:1026` | Listen address; loopback only by default (see [`DEFAULT_BIND`]) |
//! | `ANTARES_BASE_URL` | `http://localhost:<port>` | Public base URL used in `jsonldContexts` and pagination links |
//! | `ANTARES_STORE` | `memory` | `memory` (all data in RAM, optional log) or `sqlite` (data and indexes on disk) |
//! | `ANTARES_DATA_FILE` | unset | Memory store: append-only JSON-lines log, unset means volatile. SQLite store: the database file (required) |
//! | `ANTARES_FSYNC` | `false` | With a data file: sync to stable storage once per write request, before answering it |
//! | `ANTARES_SQLITE_CACHE_MB` | `256` | SQLite store: page cache shared by all its connections |
//! | `ANTARES_SQLITE_READERS` | CPU count | SQLite store: read connections |
//! | `ANTARES_TEMPORAL_RECORD` | `true` | SQLite store: record core API writes in the temporal evolution of entities |
//! | `ANTARES_TEMPORAL_MAX_INSTANCES` | `1000` | Attribute instances per attribute in one temporal response (206 above) |
//! | `ANTARES_ORDER_MAX_ENTITIES` | `10000` | Matches a query with `orderBy` may sort (TooManyResults above) |
//! | `ANTARES_ENTITY_MAP_LIFETIME_S` | `3600` | Lifetime of an EntityMap created without `entityMapLifetime` |
//! | `ANTARES_ENTITY_MAP_MAX_LIFETIME_S` | `86400` | Longest EntityMap lifetime granted (requests and updates are capped) |
//! | `ANTARES_ENTITY_MAPS_MAX` | `1000` | Live EntityMaps held per tenant (409 Conflict for a new one above; none is dropped early) |
//! | `ANTARES_ENTITY_MAPS_TOTAL_MAX` | `1000` | Live EntityMaps held by the process across tenants (409 Conflict for a new one above) |
//! | `ANTARES_ENTITY_MAP_MAX_ENTITIES` | `10000` | Entities one EntityMap may hold (403 TooManyResults above, never truncated) |
//! | `ANTARES_REMOTE_CONTEXTS` | `true` | Allow fetching remote `@context` documents |
//! | `ANTARES_DEFAULT_LIMIT` | `50` | Page size when a query sends no `limit` |
//! | `ANTARES_MAX_LIMIT` | `1000` | Largest `limit` accepted (403 TooManyResults above) |
//! | `ANTARES_MAX_RESPONSE_BYTES` | `16777216` | Largest query response body (403 TooManyResults above) |
//! | `ANTARES_MAX_BODY_BYTES` | `33554432` | Largest request body (413 above) |
//! | `ANTARES_QUERY_TIMEOUT_MS` | `30000` | Time budget of one query (403 TooComplexQuery above) |
//! | `ANTARES_JSONLD_CONCURRENCY` | CPU count | Concurrent JSON-LD expansion/compaction jobs |
//! | `ANTARES_NOTIFY_CONCURRENCY` | `64` | Concurrent notification deliveries |
//! | `ANTARES_NOTIFY_QUEUE` | `10000` | Notifications waiting for delivery before new ones are dropped (and counted) |
//! | `ANTARES_NOTIFY_TIMEOUT_MS` | `10000` | Timeout of one notification delivery |
//! | `ANTARES_CONTEXT_TIMEOUT_MS` | `10000` | Timeout of one remote `@context` fetch |

use std::{net::SocketAddr, path::PathBuf, time::Duration};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub default_limit: usize,
    pub max_limit: usize,
    pub max_response_bytes: usize,
    pub max_body_bytes: usize,
    pub query_timeout: Duration,
    pub ld_concurrency: usize,
    pub notify_concurrency: usize,
    pub notify_queue: usize,
    pub notify_timeout: Duration,
    /// Timeout of one request forwarded to a Context Source (distributed operations).
    pub forward_timeout: Duration,
    pub context_timeout: Duration,
    pub temporal_max_instances: usize,
    pub order_max_entities: usize,
    /// Lifetime of an EntityMap created without a requested one (clause 5.14.4).
    pub entity_map_lifetime: Duration,
    /// Longest lifetime an EntityMap is given or extended to.
    pub entity_map_max_lifetime: Duration,
    /// EntityMaps held per tenant.
    pub entity_maps_max: usize,
    /// EntityMaps held by the process across tenants.
    pub entity_maps_total_max: usize,
    /// Entities one EntityMap may hold.
    pub entity_map_max_entities: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            default_limit: 50,
            max_limit: 1000,
            max_response_bytes: 16 * 1024 * 1024,
            max_body_bytes: 32 * 1024 * 1024,
            query_timeout: Duration::from_secs(30),
            ld_concurrency: std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4),
            notify_concurrency: 64,
            notify_queue: 10_000,
            notify_timeout: Duration::from_secs(10),
            forward_timeout: Duration::from_secs(10),
            context_timeout: Duration::from_secs(10),
            temporal_max_instances: 1000,
            order_max_entities: 10_000,
            entity_map_lifetime: Duration::from_secs(3600),
            entity_map_max_lifetime: Duration::from_secs(86_400),
            entity_maps_max: 1000,
            entity_maps_total_max: 1000,
            entity_map_max_entities: 10_000,
        }
    }
}

/// How writes are made durable before the broker acknowledges them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Durability {
    /// No data file: everything is lost when the process stops.
    Volatile,
    /// Every write reaches the operating system before the response (survives a process crash,
    /// not a power loss or kernel crash).
    Flush(PathBuf),
    /// Every write is `fsync`ed before the response (survives power loss, slowest).
    Fsync(PathBuf),
}

impl Durability {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Volatile => "volatile",
            Self::Flush(_) => "flush",
            Self::Fsync(_) => "fsync",
        }
    }
}

/// Where entities live.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Backend {
    /// In RAM, with the optional log of [`Durability`].
    Memory,
    /// In a SQLite database at the data file path, with a bounded page cache.
    Sqlite { cache_mib: usize, readers: usize },
}

/// The listen address when `ANTARES_BIND` is not set (ADR 0029). Antares Core v0.1 has no
/// authentication of its own, so it binds to 127.0.0.1 by default as the safe default. Atrium, now
/// in design, is intended to be the way to expose it. Until then, put Core behind an authenticating
/// proxy on a restricted network. Binding beyond localhost, including when Core and the proxy run
/// on separate hosts or containers, lets anyone who can reach the port use it unauthenticated, so
/// do it only behind such a proxy on a restricted network. Core authenticating and authorizing its
/// own callers is the next milestone.
pub const DEFAULT_BIND: &str = "127.0.0.1:1026";

#[derive(Debug, Clone)]
pub struct Config {
    pub bind: SocketAddr,
    pub base_url: String,
    pub backend: Backend,
    pub durability: Durability,
    pub remote_contexts: bool,
    pub limits: Limits,
    pub record_history: bool,
}

fn number(get: &impl Fn(&str) -> Option<String>, name: &str, default: u64, min: u64) -> anyhow::Result<u64> {
    let value = match get(name) {
        Some(v) if !v.trim().is_empty() => v
            .trim()
            .parse::<u64>()
            .map_err(|_| anyhow::anyhow!("{name} must be an integer between {min} and {}, got {v:?}", u64::MAX))?,
        _ => default,
    };
    if value < min {
        anyhow::bail!("{name} must be at least {min}, got {value}");
    }
    Ok(value)
}

fn flag(get: &impl Fn(&str) -> Option<String>, name: &str, default: bool) -> anyhow::Result<bool> {
    match get(name).map(|v| v.trim().to_ascii_lowercase()) {
        None => Ok(default),
        Some(v) if v.is_empty() => Ok(default),
        Some(v) if matches!(v.as_str(), "true" | "1" | "yes") => Ok(true),
        Some(v) if matches!(v.as_str(), "false" | "0" | "no") => Ok(false),
        Some(v) => anyhow::bail!("{name} must be true or false, got {v:?}"),
    }
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    /// Builds and validates a configuration from any key lookup (used by tests).
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> anyhow::Result<Self> {
        let bind: SocketAddr = get("ANTARES_BIND")
            .unwrap_or_else(|| DEFAULT_BIND.to_string())
            .parse()
            .map_err(|e| anyhow::anyhow!("ANTARES_BIND is not a socket address: {e}"))?;
        let base_url = get("ANTARES_BASE_URL")
            .unwrap_or_else(|| format!("http://localhost:{}", bind.port()))
            .trim_end_matches('/')
            .to_string();
        let data_file = get("ANTARES_DATA_FILE").filter(|v| !v.trim().is_empty()).map(PathBuf::from);
        let fsync = flag(&get, "ANTARES_FSYNC", false)?;
        let durability = match (data_file, fsync) {
            (None, true) => anyhow::bail!("ANTARES_FSYNC needs ANTARES_DATA_FILE"),
            (None, false) => Durability::Volatile,
            (Some(p), false) => Durability::Flush(p),
            (Some(p), true) => Durability::Fsync(p),
        };
        let d = Limits::default();
        let backend = match get("ANTARES_STORE").map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            None | Some("") | Some("memory") => Backend::Memory,
            Some("sqlite") => {
                if durability == Durability::Volatile {
                    anyhow::bail!("ANTARES_STORE=sqlite needs ANTARES_DATA_FILE (the database file)");
                }
                Backend::Sqlite {
                    cache_mib: number(&get, "ANTARES_SQLITE_CACHE_MB", 256, 1)? as usize,
                    readers: number(&get, "ANTARES_SQLITE_READERS", d.ld_concurrency as u64, 1)? as usize,
                }
            }
            Some(other) => anyhow::bail!("ANTARES_STORE must be memory or sqlite, got {other:?}"),
        };
        let ms = |name: &str, default: Duration| -> anyhow::Result<Duration> {
            Ok(Duration::from_millis(number(&get, name, default.as_millis() as u64, 1)?))
        };
        let limits = Limits {
            default_limit: number(&get, "ANTARES_DEFAULT_LIMIT", d.default_limit as u64, 1)? as usize,
            max_limit: number(&get, "ANTARES_MAX_LIMIT", d.max_limit as u64, 1)? as usize,
            max_response_bytes: number(&get, "ANTARES_MAX_RESPONSE_BYTES", d.max_response_bytes as u64, 1024)? as usize,
            max_body_bytes: number(&get, "ANTARES_MAX_BODY_BYTES", d.max_body_bytes as u64, 1024)? as usize,
            query_timeout: ms("ANTARES_QUERY_TIMEOUT_MS", d.query_timeout)?,
            ld_concurrency: number(&get, "ANTARES_JSONLD_CONCURRENCY", d.ld_concurrency as u64, 1)? as usize,
            notify_concurrency: number(&get, "ANTARES_NOTIFY_CONCURRENCY", d.notify_concurrency as u64, 1)? as usize,
            notify_queue: number(&get, "ANTARES_NOTIFY_QUEUE", d.notify_queue as u64, 1)? as usize,
            notify_timeout: ms("ANTARES_NOTIFY_TIMEOUT_MS", d.notify_timeout)?,
            forward_timeout: ms("ANTARES_FORWARD_TIMEOUT_MS", d.forward_timeout)?,
            context_timeout: ms("ANTARES_CONTEXT_TIMEOUT_MS", d.context_timeout)?,
            temporal_max_instances: number(&get, "ANTARES_TEMPORAL_MAX_INSTANCES", d.temporal_max_instances as u64, 1)?
                as usize,
            order_max_entities: number(&get, "ANTARES_ORDER_MAX_ENTITIES", d.order_max_entities as u64, 1)? as usize,
            entity_map_lifetime: Duration::from_secs(number(
                &get,
                "ANTARES_ENTITY_MAP_LIFETIME_S",
                d.entity_map_lifetime.as_secs(),
                1,
            )?),
            entity_map_max_lifetime: Duration::from_secs(number(
                &get,
                "ANTARES_ENTITY_MAP_MAX_LIFETIME_S",
                d.entity_map_max_lifetime.as_secs(),
                1,
            )?),
            entity_maps_max: number(&get, "ANTARES_ENTITY_MAPS_MAX", d.entity_maps_max as u64, 1)? as usize,
            entity_maps_total_max: number(&get, "ANTARES_ENTITY_MAPS_TOTAL_MAX", d.entity_maps_total_max as u64, 1)?
                as usize,
            entity_map_max_entities: number(
                &get,
                "ANTARES_ENTITY_MAP_MAX_ENTITIES",
                d.entity_map_max_entities as u64,
                1,
            )? as usize,
        };
        if limits.entity_maps_max > limits.entity_maps_total_max {
            anyhow::bail!(
                "ANTARES_ENTITY_MAPS_MAX ({}) must not exceed ANTARES_ENTITY_MAPS_TOTAL_MAX ({})",
                limits.entity_maps_max,
                limits.entity_maps_total_max
            );
        }
        if limits.entity_map_lifetime > limits.entity_map_max_lifetime {
            anyhow::bail!(
                "ANTARES_ENTITY_MAP_LIFETIME_S ({}) must not exceed ANTARES_ENTITY_MAP_MAX_LIFETIME_S ({})",
                limits.entity_map_lifetime.as_secs(),
                limits.entity_map_max_lifetime.as_secs()
            );
        }
        if limits.default_limit > limits.max_limit {
            anyhow::bail!(
                "ANTARES_DEFAULT_LIMIT ({}) must not exceed ANTARES_MAX_LIMIT ({})",
                limits.default_limit,
                limits.max_limit
            );
        }
        let remote_contexts = flag(&get, "ANTARES_REMOTE_CONTEXTS", true)?;
        let record_history = flag(&get, "ANTARES_TEMPORAL_RECORD", true)?;
        Ok(Self { bind, base_url, backend, durability, remote_contexts, limits, record_history })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn with(pairs: &[(&str, &str)]) -> anyhow::Result<Config> {
        let map: HashMap<String, String> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        Config::from_lookup(move |k| map.get(k).cloned())
    }

    #[test]
    fn defaults_are_valid() {
        let c = with(&[]).unwrap();
        assert_eq!(c.limits.default_limit, 50);
        assert_eq!(c.limits.max_limit, 1000);
        assert_eq!(c.durability, Durability::Volatile);
    }

    #[test]
    fn default_bind_is_loopback_only() {
        let c = with(&[]).unwrap();
        assert_eq!(c.bind, "127.0.0.1:1026".parse::<SocketAddr>().unwrap());
        assert!(c.bind.ip().is_loopback());
        assert_eq!(with(&[("ANTARES_BIND", "0.0.0.0:1026")]).unwrap().bind.to_string(), "0.0.0.0:1026");
    }

    #[test]
    fn default_must_not_exceed_max() {
        assert!(with(&[("ANTARES_DEFAULT_LIMIT", "100"), ("ANTARES_MAX_LIMIT", "99")]).is_err());
        assert!(with(&[("ANTARES_DEFAULT_LIMIT", "100"), ("ANTARES_MAX_LIMIT", "100")]).is_ok());
    }

    #[test]
    fn the_tenant_limit_must_not_exceed_the_process_ceiling() {
        let limits =
            |pairs: &[(&str, &str)]| with(pairs).map(|c| (c.limits.entity_maps_max, c.limits.entity_maps_total_max));
        assert_eq!(limits(&[]).unwrap(), (1000, 1000));
        assert_eq!(
            limits(&[("ANTARES_ENTITY_MAPS_MAX", "40"), ("ANTARES_ENTITY_MAPS_TOTAL_MAX", "300")]).unwrap(),
            (40, 300)
        );
        assert!(limits(&[("ANTARES_ENTITY_MAPS_MAX", "301"), ("ANTARES_ENTITY_MAPS_TOTAL_MAX", "300")]).is_err());
        assert!(limits(&[("ANTARES_ENTITY_MAPS_TOTAL_MAX", "999")]).is_err());
        assert!(limits(&[("ANTARES_ENTITY_MAPS_TOTAL_MAX", "0")]).is_err());
    }

    #[test]
    fn rejects_malformed_overflowing_and_zero_values() {
        for bad in ["abc", "-1", "1.5", "99999999999999999999999", "0"] {
            assert!(with(&[("ANTARES_MAX_LIMIT", bad)]).is_err(), "accepted ANTARES_MAX_LIMIT={bad}");
        }
        assert!(with(&[("ANTARES_FSYNC", "maybe")]).is_err());
        assert!(with(&[("ANTARES_BIND", "not-an-address")]).is_err());
        assert!(with(&[("ANTARES_MAX_RESPONSE_BYTES", "10")]).is_err());
    }

    #[test]
    fn durability_modes() {
        assert_eq!(with(&[("ANTARES_DATA_FILE", "/tmp/x.jsonl")]).unwrap().durability.label(), "flush");
        assert_eq!(
            with(&[("ANTARES_DATA_FILE", "/tmp/x.jsonl"), ("ANTARES_FSYNC", "true")]).unwrap().durability.label(),
            "fsync"
        );
        assert!(with(&[("ANTARES_FSYNC", "true")]).is_err());
    }

    #[test]
    fn store_backends() {
        assert_eq!(with(&[]).unwrap().backend, Backend::Memory);
        assert!(with(&[("ANTARES_STORE", "sqlite")]).is_err(), "sqlite needs a file");
        let c =
            with(&[("ANTARES_STORE", "sqlite"), ("ANTARES_DATA_FILE", "/tmp/x.db"), ("ANTARES_SQLITE_CACHE_MB", "64")])
                .unwrap();
        assert!(matches!(c.backend, Backend::Sqlite { cache_mib: 64, .. }));
        assert!(with(&[("ANTARES_STORE", "rocks")]).is_err());
    }
}
