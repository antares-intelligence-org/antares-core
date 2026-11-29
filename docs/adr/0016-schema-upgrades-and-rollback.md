# 0016. Upgrade data files in place, one way; roll back by restoring a backup; one writer per file

- Status: Accepted (in-place upgrade, no rewrite without a decision); Proposed (schema 3, backup and writer rules, with [0015](0015-index-attribute-values.md) and [0023](0023-ordered-notification-delivery.md))
- Date: 2026-11-18 (temporal tables); 2026-11-25 (schema 3 and rollback)
- Decided by: not recorded for the in-place upgrade; the rollback contract follows guidance from Astra (independent source reviewer) [bot]

## Context

A data file written by one build must keep working with the next. Policy changes (subscription contexts, selector shapes, touched-only history) raised the question of rewriting stored records. The value index needs a new table, and the notification change stores a new internal member on subscriptions; an older build does not know either.

## Decision

A build upgrades an older file in place on first open: schema 1 to 2 added the temporal tables; schema 2 to 3 builds the value index in one transaction, so an upgrade interrupted at any point leaves a consistent schema and the next open finishes it. Upgrades are one way: a build refuses a file with a schema newer than it knows and leaves the file unchanged. Stored records are never rewritten or purged because a policy changed, without a decision. Rolling back means draining writers and restoring a backup taken before the upgrade, accepting that writes made since are lost; there is no in-place downgrade. Only one process and one build may write a data file at a time; the SQLite store does not lock the file against a second process, and builds that share a schema version open each other's files. A consistent backup is taken with SQLite's online backup (`.backup`) or `VACUUM INTO`, or by copying the file with its `-wal` and `-shm` with the broker stopped.

## Alternatives considered

An in-place downgrade. Pointing an older build at a newer file.

## Consequences

An older build that opens a file written by a build with the notification change shows the internal subscription generation member in responses; with schema 3 the frozen build refuses such a file anyway. Witnesses on a populated file: the frozen build wrote schema 2 through the API, the new build upgraded a copy and read back byte for byte what the frozen build read, interrupted upgrades recovered, the frozen build refused the upgraded file without altering it, and the pre-upgrade backup restored. Persisted entity and Context Source subscriptions survived the upgrade unchanged.

## Evidence

`docs/STORAGE.md`, `docs/NOTIFICATION_DELIVERY.md` ("Backups, restores, and one writer per data file") on the change; test `a_file_from_before_the_value_index_is_indexed_when_opened`.
