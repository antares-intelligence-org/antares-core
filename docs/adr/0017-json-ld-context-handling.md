# 0017. JSON-LD contexts: the core context built in, remote contexts fetched with limits

- Status: Accepted (a destination allow-list for remote contexts is Open)
- Date: 2026-11-18
- Decided by: not recorded; documented in `docs/CONFIGURATION.md` and `docs/LICENSING.md`
- Related: [0019](0019-refuse-another-editions-core-context-in-subscriptions.md), [0020](0020-context-catalog-lifecycle.md)

## Context

Every NGSI-LD request is interpreted through a JSON-LD `@context`. The core context must always be available, including offline. User contexts are often remote documents, which NGSI-LD requires a broker to fetch, and fetching a URL a client names is a server-side request forgery vector.

## Decision

The NGSI-LD v1.9 core context and the W3C context it needs are vendored and compiled in; only user contexts are ever fetched. Remote fetching is on by default (`ANTARES_REMOTE_CONTEXTS`), limited to http and https, 2 MiB and a timeout, with results cached; a connection failure is retried once after 250 ms, and timeouts and HTTP errors are not retried. Operators can turn fetching off. A core context reference of any version in a request's `@context` is read as the broker's v1.9 core context for general ingestion (subscriptions are the exception, see [0019](0019-refuse-another-editions-core-context-in-subscriptions.md)).

## Alternatives considered

Fetching nothing (would break ordinary clients). A destination allow-list (open).

## Consequences

The SSRF risk is accepted with these mitigations; deployments that do not need remote contexts should turn fetching off, and the release proofs ran with it off. Whether request-context aliasing of other core editions should stay is listed as open in `docs/DECISION_046_20.md`.

## Evidence

`docs/CONFIGURATION.md` ("Security notes"), `docs/LICENSING.md`, `docs/DECISION_046_20.md`.
