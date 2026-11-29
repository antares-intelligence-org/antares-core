//! JSON-LD document loader for `@context` resolution.
//!
//! Serves built-in contexts from memory (the NGSI-LD core context is vendored, see
//! `contexts/README.md`), caches everything it fetches, and fetches unknown `http(s)`
//! contexts with a timeout and a size cap. Inline contexts that were processed without error
//! (synthetic `urn:antares:ctx:*` IRIs) live in the same cache, so they can be served.
//!
//! The entries a client can see through `/jsonldContexts` (clause 5.13) carry a [`Stored`]
//! record: the kind (Cached, Hosted or ImplicitlyCreated), the original URL of a cached one, and
//! when it was stored. A URL that points at this broker's own `/jsonldContexts/{id}` resolves to
//! the stored document without a network round trip.

use iri_rs::{Iri, IriBuf};
use jsonld::{LoadError, Loader, RemoteDocument};
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
    time::Duration,
};

/// Largest remote `@context` document the broker will download.
const MAX_CONTEXT_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    #[error("only http and https contexts can be fetched")]
    UnsupportedScheme,
    #[error("remote context fetching is disabled")]
    Disabled,
    #[error("http error: {0}")]
    Http(String),
    #[error("context document is larger than {MAX_CONTEXT_BYTES} bytes")]
    TooLarge,
    #[error("context document is not valid JSON: {0}")]
    InvalidJson(String),
}

/// The kinds of stored @context of clause 5.13.1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Cached,
    Hosted,
    ImplicitlyCreated,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Cached => "Cached",
            Kind::Hosted => "Hosted",
            Kind::ImplicitlyCreated => "ImplicitlyCreated",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        [Kind::Cached, Kind::Hosted, Kind::ImplicitlyCreated].into_iter().find(|k| k.name() == name)
    }
}

/// What the broker records about a stored @context (clause 5.13.3.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stored {
    pub kind: Kind,
    pub created_at: String,
}

/// Decodes `%XX` escapes (RFC 3986); None when an escape is malformed or the result is not UTF-8.
pub fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// The path under which stored contexts are served; a URL containing it names a local id.
pub const SERVED_PATH: &str = "/ngsi-ld/v1/jsonldContexts/";
/// Prefix of every id the broker generates for a context it stores.
pub const LOCAL_ID_PREFIX: &str = "urn:antares:";

/// The pause before the one retry of a remote @context whose connection failed.
const RETRY_PAUSE: std::time::Duration = std::time::Duration::from_millis(250);

#[derive(Clone)]
pub struct ContextLoader {
    cache: Arc<RwLock<HashMap<String, Value>>>,
    stored: Arc<RwLock<HashMap<String, Stored>>>,
    client: reqwest::Client,
    allow_remote: bool,
}

impl ContextLoader {
    pub fn new(allow_remote: bool, fetch_timeout: Duration) -> Self {
        let client = reqwest::Client::builder()
            .user_agent(concat!("antares-core/", env!("CARGO_PKG_VERSION")))
            .timeout(fetch_timeout)
            .redirect(reqwest::redirect::Policy::limited(5))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            cache: Arc::new(RwLock::new(HashMap::new())),
            stored: Arc::new(RwLock::new(HashMap::new())),
            client,
            allow_remote,
        }
    }

    /// Registers a document and records it as a stored @context of `kind`. An existing record
    /// keeps its creation time.
    pub fn store(&self, id: &str, document: Value, kind: Kind, created_at: &str) {
        self.insert(id, document);
        if let Ok(mut stored) = self.stored.write() {
            stored.entry(id.to_string()).or_insert_with(|| Stored { kind, created_at: created_at.to_string() });
        }
    }

    /// Registers a document and its record as a stored @context of `kind`. An entry that exists is
    /// kept as it is, document and record.
    pub fn publish(&self, id: &str, document: Value, kind: Kind, created_at: &str) {
        // The record lock is held across both insertions, as `remove` holds it across both
        // removals, so a record and its document come and go together.
        if let Ok(mut stored) = self.stored.write()
            && !stored.contains_key(id)
            && let Ok(mut cache) = self.cache.write()
        {
            cache.entry(id.to_string()).or_insert(document);
            stored.insert(id.to_string(), Stored { kind, created_at: created_at.to_string() });
        }
    }

    /// The record of a stored @context.
    pub fn stored(&self, id: &str) -> Option<Stored> {
        self.stored.read().ok()?.get(id).cloned()
    }

    /// Every stored @context, ordered by creation time, then id.
    pub fn stored_all(&self) -> Vec<(String, Stored)> {
        let mut all: Vec<(String, Stored)> =
            self.stored.read().map(|s| s.iter().map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default();
        all.sort_by(|a, b| a.1.created_at.cmp(&b.1.created_at).then_with(|| a.0.cmp(&b.0)));
        all
    }

    /// Removes a document and its record.
    pub fn remove(&self, id: &str) -> Option<Value> {
        let mut stored = self.stored.write().ok();
        if let Some(stored) = stored.as_mut() {
            stored.remove(id);
        }
        self.cache.write().ok()?.remove(id)
    }

    /// Downloads `url` again and replaces the cached copy only when that succeeds.
    pub async fn reload(&self, url: &str) -> Result<(), FetchError> {
        let doc = self.fetch(url).await?;
        self.insert(url, doc);
        Ok(())
    }

    /// The local id a URL of this broker's `/jsonldContexts/{id}` names, when it is stored here.
    fn served_locally(&self, url: &str) -> Option<String> {
        let (_, tail) = url.split_once(SERVED_PATH)?;
        let id = percent_decode(tail)?;
        (id.starts_with(LOCAL_ID_PREFIX) && self.stored(&id).is_some_and(|s| s.kind != Kind::Cached)).then_some(id)
    }

    /// Registers a document under an IRI so later loads never hit the network.
    pub fn insert(&self, iri: &str, document: Value) {
        if let Ok(mut cache) = self.cache.write() {
            cache.insert(iri.to_string(), document);
        }
    }

    pub fn get(&self, iri: &str) -> Option<Value> {
        self.cache.read().ok()?.get(iri).cloned()
    }

    async fn fetch(&self, url: &str) -> Result<Value, FetchError> {
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return Err(FetchError::UnsupportedScheme);
        }
        if !self.allow_remote {
            return Err(FetchError::Disabled);
        }
        let get = || self.client.get(url).header("Accept", "application/ld+json, application/json;q=0.9").send();
        // A connection that could not be made is tried once more after a short pause: a transient
        // network failure should not fail the request. A timeout or an HTTP error is not retried.
        let response = match get().await {
            Err(e) if !e.is_timeout() && (e.is_connect() || e.is_request()) => {
                tracing::info!(%url, error = %e, "fetching a remote @context failed; retrying once");
                tokio::time::sleep(RETRY_PAUSE).await;
                get().await
            }
            first => first,
        }
        .map_err(|e| FetchError::Http(e.to_string()))?;
        if !response.status().is_success() {
            return Err(FetchError::Http(format!("status {}", response.status())));
        }
        if response.content_length().is_some_and(|len| len as usize > MAX_CONTEXT_BYTES) {
            return Err(FetchError::TooLarge);
        }
        let bytes = response.bytes().await.map_err(|e| FetchError::Http(e.to_string()))?;
        if bytes.len() > MAX_CONTEXT_BYTES {
            return Err(FetchError::TooLarge);
        }
        serde_json::from_slice(&bytes).map_err(|e| FetchError::InvalidJson(e.to_string()))
    }

    /// The document for `url` when the broker already holds it (registered, or one of its own
    /// served contexts); never fetches.
    pub fn local(&self, url: &str) -> Option<Value> {
        self.get(url).or_else(|| self.served_locally(url).and_then(|id| self.get(&id)))
    }

    /// Returns the document for `url`, fetching and caching it when needed.
    pub async fn resolve(&self, url: &str) -> Result<Value, FetchError> {
        if let Some(doc) = self.local(url) {
            return Ok(doc);
        }
        let doc = self.fetch(url).await?;
        self.store(url, doc.clone(), Kind::Cached, &crate::model::entity::now_timestamp());
        tracing::info!(%url, "cached remote @context");
        Ok(doc)
    }
}

impl Loader for ContextLoader {
    type Error = FetchError;

    async fn load(&self, url: Iri<&str>) -> Result<RemoteDocument<IriBuf>, LoadError<Self::Error>> {
        let target: IriBuf = url.into();
        match self.resolve(url.as_str()).await {
            Ok(doc) => Ok(RemoteDocument::from_serde_json(Some(target), None, doc)),
            Err(e) => Err(LoadError::new(target, e)),
        }
    }
}

/// A document a [`LocalOnly`] loader does not hold.
#[derive(Debug, thiserror::Error)]
#[error("{0} is not held by the broker")]
pub struct NotHeldLocally(pub String);

/// A loader over what the broker already holds: it never fetches and never caches. Add @context
/// uses it to check a client's context without opening a network path at that point.
pub struct LocalOnly<'a>(pub &'a ContextLoader);

impl Loader for LocalOnly<'_> {
    type Error = NotHeldLocally;

    async fn load(&self, url: Iri<&str>) -> Result<RemoteDocument<IriBuf>, LoadError<Self::Error>> {
        let target: IriBuf = url.into();
        match self.0.local(url.as_str()) {
            Some(doc) => Ok(RemoteDocument::from_serde_json(Some(target), None, doc)),
            None => Err(LoadError::new(target, NotHeldLocally(url.as_str().to_string()))),
        }
    }
}
