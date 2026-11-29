//! JSON-LD processing for NGSI-LD: expansion of incoming payloads, compaction of outgoing ones,
//! and term <-> IRI mapping for names that arrive in query parameters.
//!
//! Like Scorpio, the broker stores entities in *expanded* form and compacts them with whatever
//! `@context` the caller supplies. All algorithms run through the `jsonld` crate (a JSON-LD 1.1
//! processor); the NGSI-LD core context is always applied last.

#[cfg(test)]
mod context_check;
#[cfg(test)]
pub(crate) mod core_version_check;
pub mod loader;

use crate::error::{ErrorKind, NgsiError, NgsiResult};
use iri_rs::IriBuf;
use jsonld::compaction::CompactFragment;
use jsonld::context_processing::{Process, ProcessedOwned};
use jsonld::{BlankIdBuf, Expand, RemoteDocument, RemoteDocumentReference};
use loader::{ContextLoader, Kind};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    future::Future,
    sync::{Arc, RwLock},
};

pub const CORE_CONTEXT_URL: &str = "https://uri.etsi.org/ngsi-ld/v1/ngsi-ld-core-context-v1.9.jsonld";
const CORE_CONTEXT_PREFIX: &str = "https://uri.etsi.org/ngsi-ld/v1/ngsi-ld-core-context";

/// Whether `iri` names the ETSI NGSI-LD core context, of any version (`...-v1.8.jsonld`) or
/// unversioned. The core context is implicit, protected and always last (clause 4.4), and a
/// broker has one: a client that lists another version gets the core context Antares Core uses.
/// Processing two versions together fails on JSON-LD protected term redefinition.
pub fn is_core_context(iri: &str) -> bool {
    core_reference(iri).is_some()
}

/// Which NGSI-LD core context an IRI names, read from the exact ETSI core-context location
/// (`https://uri.etsi.org/ngsi-ld/v1/ngsi-ld-core-context[-v<edition>].jsonld`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoreReference<'a> {
    /// The core context this broker uses, [`CORE_CONTEXT_URL`].
    Current,
    /// The core context of another edition, by its version (`"1.8"`).
    OtherEdition(&'a str),
    /// The unversioned name, which names no edition.
    Unversioned,
}

pub fn core_reference(iri: &str) -> Option<CoreReference<'_>> {
    let rest = iri.strip_prefix(CORE_CONTEXT_PREFIX)?;
    if rest == ".jsonld" {
        return Some(CoreReference::Unversioned);
    }
    let version = rest.strip_prefix("-v")?.strip_suffix(".jsonld")?;
    if version.is_empty() || !version.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return None;
    }
    Some(match iri == CORE_CONTEXT_URL {
        true => CoreReference::Current,
        false => CoreReference::OtherEdition(version),
    })
}
const CORE_CONTEXT_DOC: &str = include_str!("../../contexts/ngsi-ld-core-context-v1.9.jsonld");
/// Scoped context referenced by the v1.9 core context (term `ngsildproof`); vendored so the
/// core context can be processed without network access. W3C Software and Document License.
const DATA_INTEGRITY_CONTEXT_URL: &str = "https://w3id.org/security/data-integrity/v2";
const DATA_INTEGRITY_CONTEXT_DOC: &str = include_str!("../../contexts/w3c-data-integrity-v2.jsonld");
const SYNTHETIC_PREFIX: &str = "urn:antares:ctx:";
/// Placeholder subject used when compacting a single term or type.
const PROBE_ID: &str = "urn:antares:probe";
/// Processed contexts kept in memory; distinct user contexts beyond this evict the cache.
const MAX_PROCESSED_CONTEXTS: usize = 1024;
/// Query values kept expanded for `expandValues`; the cache is emptied when it reaches this.
const MAX_COERCED_VALUES: usize = 4096;

/// A context processed once into an active context and reused by every expansion and
/// compaction that names it (context processing dominates the cost for the large core context).
type Active = Arc<ProcessedOwned<IriBuf, BlankIdBuf>>;

fn processor_options() -> jsonld::Options<IriBuf> {
    jsonld::Options::default()
}

/// Runs a JSON-LD algorithm on the blocking pool. The `jsonld` futures are not provably `Send`
/// for every lifetime (rust-lang/rust#100013), so they are driven with `Handle::block_on` on a
/// blocking thread; callers only hold the `Send` join handle.
async fn offload<T, F, Fut>(permits: &tokio::sync::Semaphore, make: F) -> NgsiResult<T>
where
    T: Send + 'static,
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = NgsiResult<T>>,
{
    let _permit = permits.acquire().await.map_err(|_| NgsiError::internal("JSON-LD worker pool closed"))?;
    let handle = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || handle.block_on(make()))
        .await
        .map_err(|e| NgsiError::internal(format!("JSON-LD worker failed: {e}")))?
}

/// Jobs up to this many nodes run on the calling thread once their context is processed.
const INLINE_MAX_NODES: usize = 8;

/// Drives a future to completion on the current thread. Used only for JSON-LD jobs whose
/// context is already processed and cached: those never wait on I/O, so this returns after one
/// poll, without the two cross-thread wake-ups a trip through the blocking pool costs. The
/// future is created and finished inside this synchronous call, so callers stay `Send`.
fn run_inline<T>(future: impl Future<Output = T>) -> T {
    struct Unpark(std::thread::Thread);
    impl std::task::Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = std::task::Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut cx = std::task::Context::from_waker(&waker);
    let mut future = std::pin::pin!(future);
    loop {
        if let std::task::Poll::Ready(value) = future.as_mut().poll(&mut cx) {
            return value;
        }
        std::thread::park();
    }
}

/// What processing a client's local @context for Add @context established.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalContextCheck {
    /// The context processed without error.
    Valid,
    /// It names a document the broker does not hold; it is checked when first used.
    Deferred(String),
}

/// The effective `@context` of one request: the caller's contexts followed by the core context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LdContext {
    /// The caller's context entries (IRIs or inline objects), core context excluded.
    pub user: Vec<Value>,
    /// IRI that identifies the full context. The loader holds a document under it only for a
    /// context built in or published; until then the context is owned by its request (`user`).
    pub key: String,
}

impl LdContext {
    pub fn is_core(&self) -> bool {
        self.user.is_empty()
    }

    /// Context entries as they appear in an `application/ld+json` response body.
    pub fn body_value(&self) -> Value {
        let mut entries = self.user.clone();
        entries.push(Value::String(CORE_CONTEXT_URL.to_string()));
        Value::Array(entries)
    }

    /// The context as a document of its own, as it is processed and served.
    fn document(&self) -> Value {
        json!({ "@context": self.body_value() })
    }

    /// The single IRI that can be advertised in a `Link` header, when there is one.
    pub fn single_iri(&self) -> Option<&str> {
        match self.user.as_slice() {
            [] => Some(CORE_CONTEXT_URL),
            [Value::String(iri)] => Some(iri),
            _ => None,
        }
    }

    /// Identifier under which this context is served from `/jsonldContexts/{id}`.
    pub fn served_id(&self) -> &str {
        &self.key
    }
}

#[derive(Clone)]
pub struct Ld {
    loader: ContextLoader,
    vocab_cache: Arc<RwLock<HashMap<(String, String), String>>>,
    compact_cache: Arc<RwLock<HashMap<(String, String), String>>>,
    /// Query values expanded for `expandValues`, by context key and value; bounded.
    coerce_cache: Arc<RwLock<HashMap<(String, String), crate::query::coerce::Coerced>>>,
    processed: Arc<RwLock<HashMap<String, Active>>>,
    /// Bounds concurrent JSON-LD jobs on the blocking pool.
    permits: Arc<tokio::sync::Semaphore>,
}

fn ld_error(kind: ErrorKind, what: &str, e: impl std::fmt::Display) -> NgsiError {
    NgsiError::new(kind, format!("{what}: {e}"))
}

fn classify<E: std::fmt::Display>(what: &str, e: E) -> NgsiError {
    let text = e.to_string();
    let kind = if text.contains("load") || text.contains("Loading") || text.contains("http error") {
        ErrorKind::LdContextNotAvailable
    } else {
        ErrorKind::BadRequestData
    };
    ld_error(kind, what, text)
}

impl Ld {
    pub fn new(allow_remote: bool, fetch_timeout: std::time::Duration, concurrency: usize) -> NgsiResult<Self> {
        let loader = ContextLoader::new(allow_remote, fetch_timeout);
        let core: Value = serde_json::from_str(CORE_CONTEXT_DOC)
            .map_err(|e| NgsiError::internal(format!("vendored core context is invalid: {e}")))?;
        let started = crate::model::entity::now_timestamp();
        loader.store(CORE_CONTEXT_URL, core, Kind::Cached, &started);
        let data_integrity: Value = serde_json::from_str(DATA_INTEGRITY_CONTEXT_DOC)
            .map_err(|e| NgsiError::internal(format!("vendored data-integrity context is invalid: {e}")))?;
        loader.store(DATA_INTEGRITY_CONTEXT_URL, data_integrity, Kind::Cached, &started);
        Ok(Self {
            loader,
            vocab_cache: Arc::new(RwLock::new(HashMap::new())),
            compact_cache: Arc::new(RwLock::new(HashMap::new())),
            coerce_cache: Arc::new(RwLock::new(HashMap::new())),
            processed: Arc::new(RwLock::new(HashMap::new())),
            permits: Arc::new(tokio::sync::Semaphore::new(concurrency.max(1))),
        })
    }

    pub fn loader(&self) -> &ContextLoader {
        &self.loader
    }

    pub fn core(&self) -> LdContext {
        LdContext { user: Vec::new(), key: CORE_CONTEXT_URL.to_string() }
    }

    /// Builds the effective context from the caller's `@context` value (string, object or array).
    /// The entries belong to the request: they are shared once they have been processed without
    /// error (`active`), so a request refused for its @context leaves nothing behind.
    pub fn context(&self, user: Option<&Value>) -> NgsiResult<LdContext> {
        let entries: Vec<Value> = match user {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(items)) => items.clone(),
            Some(other @ (Value::String(_) | Value::Object(_))) => vec![other.clone()],
            Some(_) => return Err(NgsiError::bad_data("@context must be a string, an object or an array")),
        };
        let entries: Vec<Value> = entries.into_iter().filter(|e| !e.as_str().is_some_and(is_core_context)).collect();
        if entries.is_empty() {
            return Ok(self.core());
        }
        let serialized = serde_json::to_string(&entries).unwrap_or_default();
        let digest = Sha256::digest(serialized.as_bytes());
        let key = format!("{SYNTHETIC_PREFIX}{}", hex::encode(&digest[..16]));
        Ok(LdContext { user: entries, key })
    }

    /// Shares an inline @context as ImplicitlyCreated (clause 5.13.1), and so serves it from
    /// /jsonldContexts/{key}. A single IRI is referenced as it is and never shared. An entry that
    /// exists is kept as it is (`ContextLoader::publish`).
    fn publish_implicit(&self, ctx: &LdContext) {
        if ctx.single_iri().is_none() && self.loader.stored(&ctx.key).is_none() {
            let now = crate::model::entity::now_timestamp();
            self.loader.publish(&ctx.key, ctx.document(), Kind::ImplicitlyCreated, &now);
        }
    }

    /// The `@context` of an `application/ld+json` body (clause 5.2.3): the caller's contexts and
    /// then the core context, so the core context keeps final precedence (Annex C.9). One case
    /// differs: a single wrapper context (Annex C.8) whose own `@context` array already ends with
    /// the core context Antares Core uses gives the core context final precedence itself, and is
    /// sent back alone, as the caller referenced it. Appending the core context again would be a
    /// no-op for JSON-LD processing (`ld::context_check` shows both forms expand alike from frozen
    /// bytes). The wrapper's document must already be loaded, which compacting the body did; an
    /// inline context, several contexts, or a wrapper that lacks the core context or lists it
    /// anywhere but last keep the general form.
    pub fn body_context(&self, ctx: &LdContext) -> Value {
        match ctx.user.as_slice() {
            [Value::String(iri)] if self.wraps_core(iri) => json!([iri]),
            _ => ctx.body_value(),
        }
    }

    fn wraps_core(&self, iri: &str) -> bool {
        self.loader
            .get(iri)
            .and_then(|doc| doc.get("@context")?.as_array()?.last().cloned())
            .is_some_and(|last| last.as_str() == Some(CORE_CONTEXT_URL))
    }

    /// Whether `id` names a context built into the broker (the core context, of any version, and
    /// the context it references); these are never removed.
    pub fn is_builtin(id: &str) -> bool {
        is_core_context(id) || id == DATA_INTEGRITY_CONTEXT_URL
    }

    /// Drops every processed context and term mapping, after a stored @context was removed or
    /// reloaded, so later requests process the current documents.
    pub fn forget_processed(&self) {
        for cache in [&self.vocab_cache, &self.compact_cache] {
            if let Ok(mut c) = cache.write() {
                c.clear();
            }
        }
        if let Ok(mut c) = self.coerce_cache.write() {
            c.clear();
        }
        if let Ok(mut c) = self.processed.write() {
            c.clear();
        }
    }

    /// The context of a stored subscription, from the entries kept with it. Like any other, it is
    /// shared once it has been processed (`active`, `check`).
    pub fn context_from_entries(&self, entries: &[Value]) -> NgsiResult<LdContext> {
        self.context(Some(&Value::Array(entries.to_vec())))
    }

    /// Shares the context of an accepted, stored subscription again, at startup only, so the URL by
    /// which the subscription and its notifications named it before the restart resolves. Its
    /// bytes are served as accepted: nothing is processed or loaded, so this says nothing about
    /// whether the documents it names are still held.
    pub fn restore_context(&self, ctx: &LdContext) {
        self.publish_implicit(ctx);
    }

    /// The registered context document behind a synthetic key (served by `/jsonldContexts`).
    pub fn registered(&self, key: &str) -> Option<Value> {
        self.loader.get(key)
    }

    /// Runs a client's local @context document (`{"@context": ...}`) through JSON-LD 1.1 context
    /// processing, for Add @context (clause 5.13.2.4 applies 5.5.4 to an invalid @context). The
    /// documents it names are taken only from what the broker already holds; one that would have
    /// to be fetched defers the check to the context's first use, as before, so this opens no
    /// network path. Any other processing error is BadRequestData. Nothing is registered or cached.
    pub async fn check_local_context(&self, document: &Value) -> NgsiResult<LocalContextCheck> {
        let (ld, document) = (self.clone(), document.clone());
        offload(&self.permits, move || async move { ld.check_local_inner(document).await }).await
    }

    async fn check_local_inner(&self, document: Value) -> NgsiResult<LocalContextCheck> {
        use jsonld::context_processing::Error as ProcessingError;
        let invalid = |e: &dyn std::fmt::Display| NgsiError::bad_data(format!("invalid @context: {e}"));
        let context = RemoteDocument::<IriBuf>::from_serde_json(None, None, document)
            .try_map(jsonld::ExtractContext::into_ld_context)
            .map_err(|e| invalid(&e))?
            .into_document();
        let local = loader::LocalOnly(&self.loader);
        let options = processor_options().context_processing_options();
        match context.process_full(&mut (), &jsonld::Context::new(None), &local, None, options, ()).await {
            Ok(_) => Ok(LocalContextCheck::Valid),
            Err(e @ (ProcessingError::ContextLoadingFailed(_) | ProcessingError::LoadingDocumentFailed)) => {
                Ok(LocalContextCheck::Deferred(e.to_string()))
            }
            Err(e) => Err(invalid(&e)),
        }
    }

    fn reference(key: &str) -> NgsiResult<RemoteDocumentReference<IriBuf, jsonld::syntax::Context>> {
        let iri =
            IriBuf::new(key.to_string()).map_err(|_| NgsiError::bad_data(format!("invalid context IRI {key}")))?;
        Ok(RemoteDocumentReference::iri(iri))
    }

    /// Expands one compacted JSON object. The object's own `@context` member, when present, is
    /// ignored here: the caller already folded it into `ctx`.
    pub async fn expand_object(&self, object: &Map<String, Value>, ctx: &LdContext) -> NgsiResult<Map<String, Value>> {
        if self.is_processed(&ctx.key) {
            return run_inline(self.expand_inner(object.clone(), ctx));
        }
        let (ld, object, ctx) = (self.clone(), object.clone(), ctx.clone());
        offload(&self.permits, move || async move { ld.expand_inner(object, &ctx).await }).await
    }

    /// The processed active context of `ctx`, processing it on first use. An inline one is shared
    /// once it has been processed without error, and again when it is used after its entry was
    /// deleted, so the URL by which a response names it resolves.
    async fn active(&self, ctx: &LdContext) -> NgsiResult<Active> {
        if let Some(hit) = self.processed.read().ok().and_then(|c| c.get(&ctx.key).cloned()) {
            self.publish_implicit(ctx);
            return Ok(hit);
        }
        let failed = "JSON-LD context loading failed";
        let context = match ctx.is_core() {
            // Held by the loader under its own IRI.
            true => Self::reference(&ctx.key)?
                .load_context_with(&mut (), &self.loader)
                .await
                .map_err(|e| classify(failed, e))?
                .into_document(),
            // The request's own entries, followed by the core context.
            false => RemoteDocument::<IriBuf>::from_serde_json(None, None, ctx.document())
                .try_map(jsonld::ExtractContext::into_ld_context)
                .map_err(|_| classify(failed, "context extraction failed"))?
                .into_document(),
        };
        let processed = context
            .process_full(
                &mut (),
                &jsonld::Context::new(None),
                &self.loader,
                None,
                processor_options().context_processing_options(),
                (),
            )
            .await
            .map_err(|e| classify("JSON-LD context processing failed", e))?;
        let active: Active = Arc::new(processed.into_owned());
        if let Ok(mut cache) = self.processed.write() {
            if cache.len() >= MAX_PROCESSED_CONTEXTS {
                cache.clear();
            }
            cache.insert(ctx.key.clone(), active.clone());
        }
        self.publish_implicit(ctx);
        Ok(active)
    }

    async fn expand_inner(&self, object: Map<String, Value>, ctx: &LdContext) -> NgsiResult<Map<String, Value>> {
        let mut doc = object;
        doc.remove("@context");
        let active = self.active(ctx).await?;
        let remote = RemoteDocument::from_serde_json(None, None, Value::Object(doc));
        let expanded = Expand::expand_full(
            &remote,
            &mut (),
            active.processed().clone(),
            None,
            &self.loader,
            processor_options().expansion_options(),
            (),
        )
        .await
        .map_err(|e| classify("JSON-LD expansion failed", e))?;
        let value: Value = expanded.into_serde_json();
        match value {
            Value::Array(mut nodes) if !nodes.is_empty() => match nodes.swap_remove(0) {
                Value::Object(map) => Ok(map),
                _ => Err(NgsiError::bad_data("expanded payload is not a node object")),
            },
            _ => Ok(Map::new()),
        }
    }

    /// Compacts one expanded node object with `ctx`, dropping the `@context` member.
    pub async fn compact_object(
        &self,
        expanded: &Map<String, Value>,
        ctx: &LdContext,
    ) -> NgsiResult<Map<String, Value>> {
        let mut many = self.compact_many(vec![expanded.clone()], ctx).await?;
        many.pop().ok_or_else(|| NgsiError::internal("compaction returned nothing"))
    }

    /// Compacts several expanded node objects with one run of the compaction algorithm, so the
    /// context is processed once per page rather than once per entity.
    pub async fn compact_many(
        &self,
        expanded: Vec<Map<String, Value>>,
        ctx: &LdContext,
    ) -> NgsiResult<Vec<Map<String, Value>>> {
        if expanded.is_empty() {
            return Ok(Vec::new());
        }
        if expanded.len() <= INLINE_MAX_NODES && self.is_processed(&ctx.key) {
            return run_inline(self.compact_inner(expanded, ctx));
        }
        let (ld, ctx) = (self.clone(), ctx.clone());
        offload(&self.permits, move || async move { ld.compact_inner(expanded, &ctx).await }).await
    }

    fn is_processed(&self, key: &str) -> bool {
        self.processed.read().is_ok_and(|c| c.contains_key(key))
    }

    async fn compact_inner(
        &self,
        expanded: Vec<Map<String, Value>>,
        ctx: &LdContext,
    ) -> NgsiResult<Vec<Map<String, Value>>> {
        let count = expanded.len();
        let active = self.active(ctx).await?;
        let input = Value::Array(expanded.into_iter().map(Value::Object).collect());
        let remote = RemoteDocument::from_serde_json(None, None, input);
        let options = processor_options();
        // Same steps as JsonLdProcessor::compact, minus re-processing the context each call.
        let document = Expand::expand_full(
            &remote,
            &mut (),
            jsonld::Context::new(None),
            None,
            &self.loader,
            options.clone().unordered().expansion_options(),
            (),
        )
        .await
        .map_err(|e| classify("JSON-LD compaction failed", e))?;
        // Compact::compact_full would finish by embedding the whole unprocessed context in the
        // output (then discarded here); compacting the node objects directly skips that copy.
        let compacted = document
            .objects()
            .compact_fragment_full(
                &mut (),
                active.processed(),
                active.processed(),
                None,
                &self.loader,
                options.compaction_options(),
                &mut (),
            )
            .await
            .map_err(|e| classify("JSON-LD compaction failed", e))?;
        // Several nodes compact to an array, one node to the node itself (compactArrays).
        let nodes = match compacted.into_serde_json() {
            Value::Array(nodes) => nodes,
            single @ Value::Object(_) => vec![single],
            Value::Null => Vec::new(),
            other => return Err(NgsiError::internal(format!("unexpected compaction result: {other}"))),
        };
        if nodes.len() != count {
            return Err(NgsiError::internal(format!("compaction returned {} of {count} nodes", nodes.len())));
        }
        nodes
            .into_iter()
            .map(|n| match n {
                Value::Object(map) => Ok(map),
                other => Err(NgsiError::internal(format!("unexpected compacted node: {other}"))),
            })
            .collect()
    }

    /// Expands a term used as an attribute name or entity type (vocabulary-relative IRI expansion).
    pub async fn expand_term(&self, term: &str, ctx: &LdContext) -> NgsiResult<String> {
        let cache_key = (ctx.key.clone(), term.to_string());
        if let Some(hit) = self.vocab_cache.read().ok().and_then(|c| c.get(&cache_key).cloned()) {
            return Ok(hit);
        }
        let mut probe = Map::new();
        probe.insert("@id".into(), Value::String(PROBE_ID.into()));
        probe.insert("@type".into(), Value::String(term.to_string()));
        let expanded = self.expand_object(&probe, ctx).await?;
        let iri = expanded
            .get("@type")
            .and_then(|t| t.as_array())
            .and_then(|t| t.first())
            .and_then(|t| t.as_str())
            .map(str::to_string)
            .ok_or_else(|| NgsiError::bad_data(format!("cannot expand term {term}")))?;
        if let Ok(mut cache) = self.vocab_cache.write() {
            cache.insert(cache_key, iri.clone());
        }
        Ok(iri)
    }

    /// Expands a query value with `ctx` as the core @context coerces values (`expandValues`,
    /// clause 4.9): as `vocab` (`@type: @vocab`: a term, a compact IRI, or relative to `@vocab`)
    /// and as `object` (`@type: @id`: a compact IRI or an absolute IRI). The value is placed in
    /// both members of a probe node and the probe is expanded, so the coercion is the JSON-LD
    /// processor's own. Where expansion yields no IRI the value is kept as written.
    pub async fn coerce_value(&self, value: &str, ctx: &LdContext) -> NgsiResult<crate::query::coerce::Coerced> {
        let cache_key = (ctx.key.clone(), value.to_string());
        if let Some(hit) = self.coerce_cache.read().ok().and_then(|c| c.get(&cache_key).cloned()) {
            return Ok(hit);
        }
        let mut probe = Map::new();
        probe.insert("@id".into(), Value::String(PROBE_ID.into()));
        probe.insert("vocab".into(), Value::String(value.to_string()));
        probe.insert("object".into(), Value::String(value.to_string()));
        let expanded = self.expand_object(&probe, ctx).await?;
        let iri = |member: &str| {
            expanded
                .get(member)
                .and_then(Value::as_array)
                .and_then(|items| items.first())
                .and_then(|item| item.get("@id"))
                .and_then(Value::as_str)
                .unwrap_or(value)
                .to_string()
        };
        let coerced = crate::query::coerce::Coerced {
            vocab: iri(crate::model::vocab::HAS_VOCAB),
            id: iri(crate::model::vocab::HAS_OBJECT),
        };
        if let Ok(mut cache) = self.coerce_cache.write() {
            if cache.len() >= MAX_COERCED_VALUES {
                cache.clear();
            }
            cache.insert(cache_key, coerced.clone());
        }
        Ok(coerced)
    }

    /// Processes `ctx` (loading what it references), so a context that cannot be used is reported
    /// now: LdContextNotAvailable when it cannot be fetched, BadRequestData when it is invalid, for
    /// example when it redefines a protected core term (clause 4.4).
    pub async fn check(&self, ctx: &LdContext) -> NgsiResult<()> {
        // Any plain term expands (the core context has an @vocab); it must not be a keyword alias.
        self.expand_term("contextCheck", ctx).await?;
        self.publish_implicit(ctx);
        Ok(())
    }

    /// Compacts an IRI used as a type or attribute name back into a term of `ctx`.
    pub async fn compact_iri(&self, iri: &str, ctx: &LdContext) -> NgsiResult<String> {
        let cache_key = (ctx.key.clone(), iri.to_string());
        if let Some(hit) = self.compact_cache.read().ok().and_then(|c| c.get(&cache_key).cloned()) {
            return Ok(hit);
        }
        let mut probe = Map::new();
        probe.insert("@id".into(), Value::String(PROBE_ID.into()));
        probe.insert("@type".into(), json!([iri]));
        let compacted = self.compact_object(&probe, ctx).await?;
        let term = compacted
            .get("type")
            .or_else(|| compacted.get("@type"))
            .and_then(|t| t.as_str())
            .unwrap_or(iri)
            .to_string();
        if let Ok(mut cache) = self.compact_cache.write() {
            cache.insert(cache_key, term.clone());
        }
        Ok(term)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_core_context_version_is_the_core_context() {
        let ld = Ld::new(false, std::time::Duration::from_secs(1), 1).unwrap();
        for iri in [
            CORE_CONTEXT_URL,
            "https://uri.etsi.org/ngsi-ld/v1/ngsi-ld-core-context-v1.8.jsonld",
            "https://uri.etsi.org/ngsi-ld/v1/ngsi-ld-core-context-v1.3.jsonld",
            "https://uri.etsi.org/ngsi-ld/v1/ngsi-ld-core-context.jsonld",
        ] {
            assert!(is_core_context(iri), "{iri}");
            assert!(ld.context(Some(&json!([iri]))).unwrap().is_core(), "{iri}");
        }
        for iri in [
            "https://uri.etsi.org/ngsi-ld/v1/ngsi-ld-core-context-v1.8.jsonld.evil",
            "https://uri.etsi.org/ngsi-ld/v1/ngsi-ld-core-context-vX.jsonld",
            "https://example.org/ngsi-ld-core-context-v1.8.jsonld",
            "http://uri.etsi.org/ngsi-ld/v1/ngsi-ld-core-context-v1.8.jsonld",
        ] {
            assert!(!is_core_context(iri), "{iri}");
        }
        let mixed = ld
            .context(Some(&json!([
                "https://example.org/c.jsonld",
                "https://uri.etsi.org/ngsi-ld/v1/ngsi-ld-core-context-v1.8.jsonld"
            ])))
            .unwrap();
        assert_eq!(mixed.user, vec![json!("https://example.org/c.jsonld")]);
    }

    #[test]
    fn core_references_name_the_current_edition_another_edition_or_none() {
        use CoreReference::*;
        let base = "https://uri.etsi.org/ngsi-ld/v1/ngsi-ld-core-context";
        assert_eq!(core_reference(CORE_CONTEXT_URL), Some(Current));
        for (suffix, expected) in [
            ("-v1.8.jsonld", Some(OtherEdition("1.8"))),
            ("-v1.4.jsonld", Some(OtherEdition("1.4"))),
            ("-v1.10.jsonld", Some(OtherEdition("1.10"))),
            (".jsonld", Some(Unversioned)),
            ("-v1.8-extension.jsonld", None),
            ("-v.jsonld", None),
            ("-v1.8.jsonld#x", None),
        ] {
            assert_eq!(core_reference(&format!("{base}{suffix}")), expected, "{suffix}");
        }
        for iri in [
            "https://contexts.example.invalid/ngsi-ld/v1/ngsi-ld-core-context-v1.8.jsonld",
            "http://uri.etsi.org/ngsi-ld/v1/ngsi-ld-core-context-v1.8.jsonld",
            "https://uri.etsi.org/ngsi-ld/v2/ngsi-ld-core-context-v1.8.jsonld",
        ] {
            assert_eq!(core_reference(iri), None, "{iri}");
        }
    }

    /// The core context must be processable offline: it pulls in the W3C data-integrity
    /// context, which is vendored for that reason.
    #[tokio::test(flavor = "multi_thread")]
    async fn core_context_works_without_network() {
        let ld = Ld::new(false, std::time::Duration::from_secs(1), 2).unwrap();
        let ctx = ld.core();
        let entity = json!({"id": "urn:ngsi-ld:V:1", "type": "Vehicle", "speed": {"type": "Property", "value": 3}});
        let expanded = ld.expand_object(entity.as_object().unwrap(), &ctx).await.unwrap();
        assert_eq!(expanded["@type"], json!(["https://uri.etsi.org/ngsi-ld/default-context/Vehicle"]));
        let compacted = ld.compact_object(&expanded, &ctx).await.unwrap();
        assert_eq!(compacted["speed"], json!({"type": "Property", "value": 3}));
        // A page larger than the inline threshold goes through the blocking pool and keeps order.
        let page: Vec<_> = (0..20)
            .map(|i| {
                let mut node = expanded.clone();
                node.insert("@id".into(), Value::String(format!("urn:ngsi-ld:V:{i}")));
                node
            })
            .collect();
        let ids: Vec<Value> = ld.compact_many(page, &ctx).await.unwrap().into_iter().map(|n| n["id"].clone()).collect();
        assert_eq!(ids, (0..20).map(|i| json!(format!("urn:ngsi-ld:V:{i}"))).collect::<Vec<_>>());
    }
}
