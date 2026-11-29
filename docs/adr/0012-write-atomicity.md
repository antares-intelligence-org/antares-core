# 0012. Write atomicity: savepoint units, acknowledgement by transaction generation, effects published at commit

- Status: Accepted (batch noOverwrite reporting Open)
- Date: 2026-11-21
- Decided by: not recorded; designed in `docs/WRITE_SESSION_DESIGN.md`
- Related: [0011](0011-durability-modes-and-group-commit.md), [0023](0023-ordered-notification-delivery.md)

## Context

A source review of the SQLite write path found five gaps: an operation could be committed partly; a failed COMMIT could acknowledge another request's lost writes; in-memory mirrors and notifications could run ahead of the commit, so a notification could describe a write that was rolled back; temporal writes could be split across transactions; and Purge Entities reported all or nothing while committing partially.

## Decision

All writes go through one writer connection and one shared transaction, committed after each mutating request (group commit across requests). Each operation is one SAVEPOINT unit under the writer's unit lock. A request's acknowledgement is tied to the generation of the transaction its units joined (`settle`), which keeps the last 4,096 outcomes and fails closed with 500 for one it no longer knows. In-memory mirrors, context loader changes and notifications are queued on the transaction and run only after a successful COMMIT, and are dropped on rollback. Delivery bookkeeping takes the write gate like every other subscription writer. Purge Entities is one unit.

## Alternatives considered

A per-request session that owns an exclusive transaction (design A in `docs/WRITE_SESSION_DESIGN.md`): the same guarantees, but it blocks every writer for a request's lifetime and ends group commit. A unit per entity for purge, with a partial report.

## Consequences

No schema change and no new configuration. A large purge holds the write gate for its whole run. The memory store cannot undo a write, so a purge there is not atomic. NGSI-LD batches stay non-atomic by specification: a 207 commits the elements that succeeded. Whether a batch update with `noOverwrite` should list a partly written element under `errors` while committing its written part is open, pending a reading of clause 5.6.9.

## Evidence

`docs/WRITE_ATOMICITY.md`, `docs/WRITE_SESSION_DESIGN.md`, `tests/write_contract.rs`.
