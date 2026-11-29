# 0025. Follow the specification's text where Scorpio deviates or convenience suggests otherwise

- Status: Accepted
- Date: 2026-11-18 (Scorpio deviations); 2026-11-22 (literal text over convenience)
- Decided by: not recorded for the deviations; the 2026-11-22 directive was set by Radar (coordinator) [bot] after review by Apollo (independent reviewer) [bot]
- Related: [0002](0002-rust-broker-against-v1-9-1.md), [0026](0026-readings-where-the-specification-is-open.md)

## Context

The comparison harness shows Scorpio 6.0.2 departing from V1.9.1 in several places. Copying it would make those departures part of this broker. Elsewhere a general standard (for example RFC 9112 for HTTP lengths) or the convenience of in-process callers suggested a different answer than the NGSI-LD text.

## Decision

Where Scorpio departs from the specification, the broker follows the specification: for example JSON as the default Accept, one context Link header, 207 for `noOverwrite`, 404 for a partial update of a missing attribute, evaluated `q` ranges and patterns, and BadRequestData for a query that is too wide. Every known difference is labelled with its clause as one of four kinds: the specification, compatibility, a resource limit, or a defect. Where the scoped NGSI-LD text is literal, it governs over other readings: a POST, PATCH or PUT without Content-Length answers 411 (clause 6.3.4) for chunked and bodiless writes alike, while `Content-Length: 0` still passes.

## Alternatives considered

Matching Scorpio's behaviour. For 411, the RFC 9112 reading that keeps 400 for a bodiless write (rejected).

## Consequences

Clients written against Scorpio may see different answers in the labelled places; `docs/COMPATIBILITY.md` lists them. Chunked streaming writers get 411, and an oversized chunked write gets 411 rather than 413.

## Evidence

`docs/COMPATIBILITY.md` ("Where Scorpio deviates from the specification", "Categories of known differences").
