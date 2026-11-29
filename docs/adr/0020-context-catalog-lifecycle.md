# 0020. The context catalog: validate before listing, never fetch to validate, reads change nothing

- Status: Accepted (custom contexts on Context Source Registration Subscriptions Open)
- Date: 2026-11-18 to 2026-11-23
- Decided by: not recorded; corrected after independent review, including by Apollo (independent reviewer) [bot]

## Context

Clause 5.13 gives the broker a catalog of `@context` documents at `/jsonldContexts`: hosted, cached and implicitly created entries. Review of the first implementation found that a request rejected for an invalid inline context could still leave an entry, that reading a context could change the catalog, and that Add @context stored contexts it had not checked.

## Decision

Hosted contexts get `urn:antares:hosted:` identifiers and the durability of subscriptions; remote documents are cached and kept until deleted or reloaded; the core context and the vendored context it references cannot be deleted. Add @context runs full JSON-LD 1.1 context processing with a loader that never fetches before storing anything; invalid input is BadRequestData, and an error that depends on a document the broker does not hold is found on first use. An inline context is listed as ImplicitlyCreated only after it processes, so a rejected request leaves no entry and never removes an earlier valid one. A GET of a context changes nothing. Every link the broker emits must resolve. At startup, stored subscription contexts are restored without processing; an entity subscription's read checks its inline context only for the URL its public view shows.

## Alternatives considered

Deleting an entry after a failure, or removing an existing record (rejected: either could remove a legitimate entry).

## Consequences

Contexts stored before validation existed are not re-checked. No periodic invalidation, and the optional members (`lastUsage`, `numberOfHits`, `expiresAt`, `extraInfo`) are not reported. Valid contexts are not bounded in number and the catalog is not per tenant. Custom contexts on Context Source Registration Subscriptions are not claimed to work (KI-4): until decided, use the core context and full IRIs.

## Evidence

`docs/COMPATIBILITY.md`, `docs/KNOWN_ISSUES.md` (KI-4), `docs/UNSUPPORTED.md`.
