# 0011. Durability modes, group commit, and what an acknowledgement means

- Status: Accepted
- Date: 2026-11-18
- Decided by: not recorded; documented in `docs/CONFIGURATION.md` and `docs/STORAGE.md`

## Context

A client must know what a success answer promises about its data. Syncing to disk on every individual write is slow; never syncing loses acknowledged writes on a crash. Comparisons with PostgreSQL-backed brokers need a mode equivalent to `synchronous_commit=on`.

## Decision

Five modes, named in `docs/CONFIGURATION.md`: volatile (the default, no data file), flush, fsync, sqlite-flush and sqlite-fsync (`ANTARES_FSYNC=true`). A mutating request is synced once, however many entities it writes (group commit). A failed sync answers 500, which a client must treat as not acknowledged. On SQLite, WAL is mandatory, `synchronous` is FULL in fsync mode and NORMAL otherwise, `fullfsync` is used on macOS, and every connection's settings are read back and reported in `/health`; a mismatch stops the broker. SIGTERM shuts down cleanly so SQLite checkpoints and removes its log.

## Alternatives considered

Syncing each write separately.

## Consequences

No acknowledged write was lost in crash tests that kill the broker under load, in any mode with a data file. The fsync guarantee rests on the operating system and the device; power loss is not tested. A failed sync leaves memory-store changes visible to readers (it has no transactions) and rolls SQLite changes back. Benchmarks must state the mode they used; fsync is the comparable one.

## Evidence

`docs/CONFIGURATION.md` ("Durability modes"), `docs/STORAGE.md` ("Transactions and durability"), `docs/STORAGE_WITNESS.md`, `bench/crash_test.py`.
