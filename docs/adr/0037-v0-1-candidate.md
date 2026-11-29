# 0037. One proposed v0.1 candidate

- Status: Proposed (nominating the source pin and accepting the release are both Bo's)
- Date: 2026-11-26
- Decided by: pin and release pending Bo; proposed by Claude (Core engineer) [bot] at the direction of Kyron (chief of staff) [bot]. Including this record set in the source tree before nomination decided by Bo on 2026-11-26, relayed by Kyron (chief of staff) [bot]
- Related: [0015](0015-index-attribute-values.md), [0023](0023-ordered-notification-delivery.md), [0029](0029-default-bind-and-authentication.md), [0032](0032-what-v0-1-claims-and-how-a-gate-closes.md)

## Context

The frozen source selected for qualification on November 23 lacked the value index and the ordered notification delivery, both of which independent review held and then cleared on their corrected forms. Only one candidate should be carried, so that every gate runs once on the exact bytes that ship.

## Decision

Proposed, in two separate steps.

First, a source pin is nominated: the frozen source plus the value-index change ([0015](0015-index-attribute-values.md)) and the notification change ([0023](0023-ordered-notification-delivery.md)) in their reviewed forms, and no other source change, identified by its git tree hash. Nominating the pin does not accept a release. It fixes the exact tree that the build-dependent tests then run on, so those tests can bind to it. No other candidate is carried in parallel.

Second, the release is accepted only after those tests pass on builds of the nominated tree: a native Linux build with custody, the ETSI comparison against the frozen source's build, and a Linux upgrade witness, with the write cost traced or accepted.

This record set is merged into the source before the pin is nominated, so the nominated tree is the release tree and no second tree has to be explained. Bo decided this on November 26, after independent review recommended it over recording a file-by-file difference between the nominated and released trees. The documentation drift found while writing these records is not part of that decision; fixing it before nomination would change the tree and needs its own review. Tree identity is a statement about source only. A matching tree after the move to the new organization ([0035](0035-release-from-a-new-public-organization.md)) shows the sources are the same; it does not transfer evidence from one binary to another. Build, ETSI and upgrade evidence counts only for the binary it ran on, so those tests run on the binaries that are released.

## Alternatives considered

The frozen source alone, without the index and notification changes.

## Consequences

Known limits a user would meet: the value index serves equality and ranges only; writes cost more (17 to 34 percent in one measurement, untraced); no schema downgrade; notifications can be dropped when the queue is full and failed deliveries are not retried; MQTT is untested; nothing locks a data file against a second writer; and, unless [0029](0029-default-bind-and-authentication.md) is decided first, the broker listens on all interfaces without authentication. Before the pin is nominated: exact-head reviews of both changes, and this record set merged.

## Evidence

[0015](0015-index-attribute-values.md), [0016](0016-schema-upgrades-and-rollback.md), [0023](0023-ordered-notification-delivery.md).
