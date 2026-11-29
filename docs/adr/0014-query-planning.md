# 0014. One SQL statement per query, a fixed driving index, creation order by default

- Status: Accepted
- Date: 2026-11-18
- Decided by: not recorded; documented in `docs/STORAGE.md` and `docs/CONFIGURATION.md`

## Context

On SQLite, a query planner left to itself can fall back to scanning a whole tenant. Paging must be stable; Scorpio orders by `createdAt` without a tie-breaker and was seen returning overlapping pages. Sorting by an attribute needs every match first.

## Decision

Each query is one SQL statement that selects entity sequence numbers on the indexes, with a deliberately chosen driving index and a fixed join order (`CROSS JOIN`), and fetches bodies only for the page; a unit test asserts the plans. Without `orderBy`, results come in creation-sequence order, so pages never overlap. `orderBy` sorts in memory and refuses with TooManyResults above `ANTARES_ORDER_MAX_ENTITIES` (10,000) rather than sorting partially. Type and attribute discovery is answered from census tables kept current on every write. A query past `ANTARES_QUERY_TIMEOUT_MS` is stopped inside SQLite.

## Alternatives considered

Letting SQLite choose plans. Ordering by `createdAt` as Scorpio. A partial sort at the cap.

## Consequences

`q` filters and exact geometry tests read entity bodies of the candidates the other indexes give; see [0015](0015-index-attribute-values.md). The memory store runs an abandoned query to completion.

## Evidence

`docs/STORAGE.md` ("Schema"), `docs/CONFIGURATION.md` ("Ordering").
