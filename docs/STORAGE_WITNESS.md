# SQLite reopen witness

`tests/sqlite_reopen_witness.rs` checks one part of the sqlite-fsync contract in
`docs/CONFIGURATION.md` ("Durability modes"). A write the broker acknowledged is readable, with
its values, after the store has been closed and opened again. A request the broker rejected
before writing leaves nothing behind. The test runs offline and in process: it builds the broker
through `Config::from_lookup` and `antares_core::build`, sends requests with `oneshot`, and opens
no socket. It needs no setup.

```sh
cargo test --test sqlite_reopen_witness                     # temp dir, removed on success
ANTARES_WITNESS_DIR=/path/to/new/dir cargo test --test sqlite_reopen_witness -- --nocapture
```

With `ANTARES_WITNESS_DIR`, the directory keeps `witness.db` and `report.json`. The report records
each check's requirement, its expected value, its observed value, and its verdict. A failing run
also keeps its directory and prints the path.

## The contract it checks

| Check | Contract |
|---|---|
| C1 to C3 | `ANTARES_STORE=sqlite`, `ANTARES_DATA_FILE`, and `ANTARES_FSYNC=true` give `sqlite-fsync`, with SQLite reporting `journal_mode=wal`, `synchronous=FULL`, `fullfsync` and `checkpoint_fullfsync` on. The test reads the pragma values; `fullfsync` takes effect only on macOS. |
| B1 | A batch create whose entities are all new answers 201 with the created ids in request order. |
| P1, P2 | Update Attributes on an existing attribute answers 204; on a missing entity it answers 404 ResourceNotFound. |
| A1 | The running broker serves every acknowledged id and value. |
| Z1 to Z3 | After the app, its background tasks, and their runtime are dropped, SQLite has removed `-wal` and `-shm`, which it does only when the last connection closes. |
| O1 to O3 | On the closed file, every acknowledged id and value is read back by three observers: raw SQLite on an immutable connection, with no product code and `integrity_check` ok; a fresh `open_store` handle; and a newly built broker. |
| M1, M2, R1, R2 | A request rejected before any write leaves nothing in current state or in history, after a reopen. The test sends two such requests: a partial attribute update naming an existing and a missing instance (404), and an update carrying a valid attribute and one of unknown type (400). |
| M3, M3b, R1, R3, R4 | A mixed batch create answers 207. Its valid element is created and survives a reopen. The other two elements are reported in `errors`, which lists validation failures first. |

## 207 is not rollback, and neither is a rejection

These are three different things, and the test treats them separately:

- **A 207 partial commit is the specified result** of a batch operation, which NGSI-LD does not
  make atomic. Its success part is acknowledged and durable, and the witness counts it as
  acknowledged.
- **A prevalidation rejection (M1, M2) leaves nothing** because the operation fails before it
  reaches the store. `ops::partial_update_attribute` and `entity::validate_attributes` both return
  their error before any `put`.
- **No transaction rollback happens in either case.** The HTTP layer commits after every mutating
  request, whatever its status, and rolls back only when the COMMIT itself fails. This test does
  not exercise a write that fails after storing something. `docs/WRITE_ATOMICITY.md` describes
  what establishes atomicity today and proposes an explicit per-operation contract.

## A corrected expectation

The first scratch run of this witness (2026-11-21) failed check M3. Its expectation was the
author's, not a documented requirement: it assumed `errors` in request order, and a `null`
`entityId` for an element whose id is not a URI.

The broker answered 207 with the right `success` list. It names that element by its submitted id
(`"not a uri"`, from `batch.rs` `element_id`), and it lists validation failures before store
failures, because it re-sorts only `success` and `created` into request order. M3 now compares
`errors` as a set, and M3b pins the observed order. Every `report.json` repeats the original
expectation under `supersededExpectations`.

## Evidence at 7fde091

The test ran on 2026-11-21, on macOS 26.2 (arm64), with rustc 1.100.0, `--frozen --offline`, and
SQLite 3.54.1 (bundled). `/health` reported commit `7fde091b4965`. Two runs into fresh
directories passed 22 of 22 checks each, and a third run without a directory passed and removed
its temp dir. Hashes:

- test file: `7de280f1…29de1`
- `Cargo.lock`: `1b5de3a5…3f92c2`
- databases: `16a2e2d5…700459` and `77df0318…2c7f93`

The databases differ by their generated instance ids and timestamps.

Defaults in the runs were a 256 MiB cache and 12 readers. The reader count follows
`ld_concurrency` and so varies with the machine.

In M1 the error detail says "Attribute …windSpeed on Entity …w001 was not found". The attribute
exists; only its sodar instance is missing, so the message does not say which instance caused the
rejection. The test does not assert the detail text.

## What it does not prove

The close here is clean, with every connection dropped and the WAL checkpointed. The witness
therefore proves nothing about:
- **Crashes:** a process crash (`bench/crash_test.py` covers SIGKILL), a kernel crash, or power
  loss.
- **The device:** whether the device honours the sync.
- **Failure paths:** disk-full or I/O errors, a failed COMMIT, or task or host replacement.
- **Performance.**

It also does not cover:
- **Other configurations:** concurrent writers, a WAL past the autocheckpoint, other tenants, the
  memory store, or sqlite-flush.
- **Other commits:** any commit other than the one it runs on.
