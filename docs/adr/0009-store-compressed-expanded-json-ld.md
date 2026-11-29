# 0009. Store compressed expanded JSON-LD with a small selection index

- Status: Accepted
- Date: 2026-11-18
- Decided by: not recorded; measured and documented in `docs/BENCHMARKS.md`

## Context

The first prototype held entities as parsed JSON trees: 100,000 small entities took 2.1 GiB and a type query took 266 ms. JSON-LD processing dominated per-request cost. An entity must be readable back with any `@context` a client sends, which means storing it in expanded form, as Scorpio does.

## Decision

Entities are stored as LZ4-compressed expanded JSON-LD text, with a small index of identifier, types and attribute names, so most selection never parses an entity. Each request `@context` is processed once and cached; a page is compacted in one job on a bounded pool, and small jobs run on the request thread. mimalloc is the global allocator. Each change was kept only after it passed the comparison harness and the crash test.

## Alternatives considered

Parsed JSON trees in memory (rejected after measurement). One thread per JSON-LD job (rejected for latency variance).

## Consequences

The same 100,000 entities fit in about 0.2 to 0.3 GiB. A query that filters on attribute values still has to decompress and parse candidates; see [0015](0015-index-attribute-values.md).

## Evidence

`docs/BENCHMARKS.md`, `README.md` ("Design").
