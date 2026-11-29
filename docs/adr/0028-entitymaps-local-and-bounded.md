# 0028. EntityMaps for local scope only, held in memory, refused rather than evicted at capacity

- Status: Accepted (seven readings await Bo's confirmation)
- Date: 2026-11-19 to 2026-11-20
- Decided by: not recorded; readings listed for Bo to confirm in `docs/COMPATIBILITY.md`

## Context

EntityMaps (clause 5.14) let a client page over a fixed selection. No clause sets a capacity, and silently dropping a live map would break a client mid-walk.

## Decision

Maps are created only with `local=true`, held in memory per tenant until `expiresAt` (default lifetime one hour, at most one day), and bind the `@context` and filters they were created with. At the per-tenant or process cap (1,000 each by default) creation is refused with 409 and no live map is dropped; a map above 10,000 entities is refused with TooManyResults and never truncated. A process-level refusal reveals nothing about other tenants. Query Entities pages over a map; ordering with a map answers 422.

## Alternatives considered

Evicting a live map at the cap (rejected).

## Consequences

Every map is lost on restart. Selection work and selections in flight are not bounded. Non-local maps and using a map outside Query Entities are not implemented (422).

## Evidence

`docs/COMPATIBILITY.md` ("EntityMaps (local scope)", "Query Entities over an EntityMap"), `docs/CONFIGURATION.md` ("EntityMaps").
