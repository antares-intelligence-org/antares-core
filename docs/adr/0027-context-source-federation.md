# 0027. Forward to registered Context Sources with claim semantics and explicit partial results

- Status: Accepted
- Date: 2026-11-18 to 2026-11-19
- Decided by: not recorded; documented in `docs/COMPATIBILITY.md`

## Context

NGSI-LD lets a broker federate data held by other systems registered as Context Sources (clauses 4.3.6, 5.12, 6.3.17). Registrations can be exclusive, redirect, inclusive or auxiliary, and a source can be slow, missing or looping back.

## Decision

Retrieve Entity, Query Entities, and the single-entity, batch and purge operations are forwarded to matching sources, preferring retrieveEntity, then queryEntity, then queryBatch, with the request narrowed to what each registration offers. Exclusive and redirect registrations claim their attributes, which are not stored locally; inclusive ones get the rest, and auxiliary sources only fill gaps. Returned entities are merged by datasetId, then newest `observedAt`, then `modifiedAt`. A loop detected through Via answers 508; partial success answers 207; problems with a source are reported in NGSILD-Warning headers (199, 299, 111). Each forwarded request is bounded by `ANTARES_FORWARD_TIMEOUT_MS`.

## Alternatives considered

None recorded.

## Consequences

Temporal and discovery operations act on local data only (422 for the distributed forms). A refusal entry in an UpdateResult can put a registration identifier where an attribute name is expected; documented and not fixed.

## Evidence

`docs/COMPATIBILITY.md`, `docs/UNSUPPORTED.md`.
