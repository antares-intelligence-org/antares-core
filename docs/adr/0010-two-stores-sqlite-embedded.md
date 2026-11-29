# 0010. Two stores behind one interface: memory by default, embedded SQLite for data larger than memory

- Status: Accepted
- Date: 2026-11-18
- Decided by: not recorded; documented in `docs/STORAGE.md`
- Related: [0011](0011-durability-modes-and-group-commit.md), [0013](0013-history-in-the-write-transaction.md)

## Context

The memory store needs RAM of about half the data's NGSI-LD size and replays its whole log on restart. Its memory figures had been compared with Scorpio's, which is not a like-for-like comparison. Data sets larger than memory could not be served at all. The store needed in-place replace, secondary indexes, geographic search, ordered paging, a choice of flush or sync, a single file, and a path to PostgreSQL.

## Decision

Storage sits behind one interface (`trait EntityStore`). The memory store stays the default; `ANTARES_STORE=sqlite` selects an embedded SQLite file. SQLite was chosen because indexes, an R*Tree for geography and durability modes come built in, and its relational schema is the shortest path to PostgreSQL/PostGIS. SQLite 3.54.1 is compiled in, and versions older than 3.51.3 (which fixes a documented WAL-reset corruption bug that needs several connections on one file, as this store uses) are refused. The temporal API is served by the SQLite store only; the memory store answers it with 422. HTTP behaviour must be identical on both stores, and a conformance test compares every query shape across them.

## Alternatives considered

redb and fjall, compared on paper and not benchmarked; an LSM store such as fjall might win on writes and is worth measuring if write throughput becomes the constraint. Memory only.

## Consequences

A 21.8 GB data set was served under a 2 GiB memory limit. SQLite writes at about a third of the memory store's rate for small entities and 40 to 60 percent for large ones. The operational differences are tabulated in `docs/STORAGE.md`. PostgreSQL/PostGIS is the next backend to consider; it is planned, not built.

## Evidence

`docs/STORAGE.md`, `docs/STORAGE_WITNESS.md`, `docs/BENCHMARKS.md`, `docs/LICENSING.md` (bundled SQLite).
