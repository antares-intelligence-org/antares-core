use crate::config::Limits;
use crate::ld::Ld;
use crate::store::EntityStore;
use crate::subs::Notifier;
use std::sync::Arc;

/// The broker's clock: the time a core API write is stamped with, as an NGSI-LD DateTime string.
/// `AppState::new` uses `entity::now_timestamp`; tests replace it to script exact times. It is a
/// test seam, not configuration.
pub type Clock = Arc<dyn Fn() -> String + Send + Sync>;

/// Shared broker state handed to every request handler.
#[derive(Clone)]
pub struct AppState {
    pub ld: Ld,
    pub store: Arc<dyn EntityStore>,
    pub notifier: Notifier,
    /// Serializes read-modify-write cycles on entities so concurrent updates are not lost.
    /// JSON-LD expansion happens before the gate is taken. The notifier holds the same gate for
    /// its delivery bookkeeping on subscriptions.
    pub write_gate: Arc<tokio::sync::Mutex<()>>,
    /// Externally visible base URL, used for `/jsonldContexts` links.
    pub base_url: String,
    pub limits: Limits,
    /// Store and durability mode reported by /health (for example `fsync` or `sqlite-fsync`).
    pub durability: &'static str,
    /// Record core API writes in the temporal evolution of entities (stores that keep one).
    pub record_history: bool,
    /// Client for requests forwarded to Context Sources (distributed operations, clause 4.3.6).
    pub http: reqwest::Client,
    /// This broker's pseudonym in the Via header of forwarded requests (clause 6.3.18): the
    /// authority of its base URL.
    pub alias: String,
    /// EntityMaps (clause 5.14), held in memory per tenant.
    pub entity_maps: Arc<crate::entity_map::EntityMaps>,
    /// When this broker started, for the uptime in its Context Source identity (clause 5.2.40).
    pub started: std::time::Instant,
    /// Read once per core API write, after `write_gate` is taken, so that gate order, time order,
    /// and history order agree, and one time stamps the instances, the entity, and the history.
    pub clock: Clock,
    /// Whether core writes also record untouched siblings ([`crate::intent::SiblingPolicy`]); the
    /// default is touched-only. A test seam, not configuration.
    pub sibling_policy: crate::intent::SiblingPolicy,
}

impl AppState {
    pub fn new(ld: Ld, store: Arc<dyn EntityStore>, base_url: String, limits: Limits, record_history: bool) -> Self {
        let durability = store.label();
        let write_gate = Arc::new(tokio::sync::Mutex::new(()));
        let notifier = Notifier::new(ld.clone(), store.clone(), base_url.clone(), &limits, write_gate.clone());
        let http = reqwest::Client::builder()
            .user_agent(concat!("antares-core/", env!("CARGO_PKG_VERSION")))
            .timeout(limits.forward_timeout)
            // As for notifications: some receivers look headers up by exact case (Via, Link).
            .http1_title_case_headers()
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let alias = base_url.split("://").nth(1).unwrap_or(&base_url).split('/').next().unwrap_or_default().to_string();
        let entity_maps =
            Arc::new(crate::entity_map::EntityMaps::new(limits.entity_maps_max, limits.entity_maps_total_max));
        Self {
            entity_maps,
            http,
            alias,
            ld,
            store,
            notifier,
            write_gate,
            base_url,
            limits,
            durability,
            record_history,
            started: std::time::Instant::now(),
            clock: Arc::new(crate::model::entity::now_timestamp),
            sibling_policy: crate::intent::SIBLING_POLICY,
        }
    }

    /// The same state with another sibling policy (tests: a history written before the upgrade).
    pub fn with_sibling_policy(mut self, policy: crate::intent::SiblingPolicy) -> Self {
        self.sibling_policy = policy;
        self
    }

    /// The same state with another clock (tests).
    pub fn with_clock(mut self, clock: impl Fn() -> String + Send + Sync + 'static) -> Self {
        self.clock = Arc::new(clock);
        self
    }
}
