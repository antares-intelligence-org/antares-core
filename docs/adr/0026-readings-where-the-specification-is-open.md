# 0026. Readings where the specification is open

- Status: Accepted (individual readings marked Open below)
- Date: 2026-11-18 to 2026-11-23
- Decided by: not recorded for most readings; the EntityMap readings await Bo's confirmation, and raising test 018_14_02 with ETSI is Bo's decision
- Related: [0025](0025-follow-the-specification-where-scorpio-deviates.md)

## Context

V1.9.1 leaves many details open or states them in clauses that point different ways. Each needs one answer that clients can rely on, and the answer must be recorded as a reading, not presented as the standard.

## Decision

The broker settles them as recorded in `docs/COMPATIBILITY.md` ("Choices where the specification is open" and the sections after it). The main groups:

1. NGSI-LD Null deletes the matching instance per datasetId in Update and Merge, and is BadRequestData in create, append, replace and batch create; it is never a valid datasetId.
2. A query with only identifiers or only an `idPattern` is too wide (BadRequestData); `local=true`, `type=*`, `q`, a geo-query, or a type or attrs narrow it enough.
3. Replace Attribute and Partial Attribute Update act only on the instance their datasetId names, and never create one.
4. `attrs` with `pick` or `omit` is BadRequestData (a stated reading).
5. "id takes precedence over idPattern" applies to EntitySelectors in bodies only.
6. Each `q` term is evaluated over any instance, without same-instance correlation; `!=` holds when no value matches, on the core and temporal APIs alike (open).
7. Linked `q` follows local entities only, bounded by `joinLevel`.
8. A 207 UpdateResult names attributes by full IRI and links its `@context`.
9. Subscriptions are listed in identifier order.
10. A flat Retrieve with `join` always answers an array (raising the clause conflict with ETSI is Bo's decision, open).
11. Language-qualified `q` compares tags case-insensitively; a language no instance has matches nothing (open).
12. The concise representation stays lossless.
13. Ordering by distance uses a Point reference, haversine distance to the closest point, and creation order for ties.
14. `/info/sourceIdentity` serves the default tenant and answers 501 for a named one.
15. NGSILD-Tenant is echoed on every response for a named tenant (non-ASCII values open).
16. Temporal readings: `timeproperty` without `timerel` returns the whole evolution, ordering by `id` only, population standard deviation, and the simplified-representation readings listed in `docs/REGRESSION_LEADS.md` (open).
17. Temporal deletion records use the Null encoding each attribute type specifies (VocabProperty and JsonProperty open).
18. Valid JSON of the wrong shape is BadRequestData, only invalid JSON is InvalidRequest; a trailing slash is routed as the path without it.

## Alternatives considered

Each reading in `docs/COMPATIBILITY.md` records what it was weighed against.

## Consequences

Suite tests that assume another reading stay failures with a recorded disposition. A changed reading is a new decision and supersedes this record for that item.

## Evidence

`docs/COMPATIBILITY.md`, `docs/PARITY_AUDIT_56.md`, `docs/REGRESSION_LEADS.md`.
