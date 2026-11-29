# 0021. Notify on actual change, and encode deletions explicitly

- Status: Accepted
- Date: 2026-11-18 to 2026-11-20
- Decided by: not recorded; documented in `docs/COMPATIBILITY.md`

## Context

Clause 5.8.6 notifies changes, and Table 5.2.12-1 separates entity events from attribute events. A write that repeats a value is a write but not a change. Deleted attributes and instances need an encoding a subscriber can act on.

## Decision

An attribute counts as updated only when its value changed. The default triggers are attributeCreated and attributeUpdated. Delete Entity fires entityDeleted, not attributeDeleted for each attribute, and a deleted entity is notified with `deletedAt`. A deleted attribute is notified as its name with NGSI-LD Null, a deleted ListRelationship as `["urn:ngsi-ld:null"]`, and deleted instances appear beside surviving ones; with `showChanges`, `previousValue` goes only on instances the write changed.

## Alternatives considered

Treating an entity deletion as a deletion of each attribute. The earlier `[{"object": null}]` encoding.

## Consequences

History follows writes and notifications follow changes ([0013](0013-history-in-the-write-transaction.md)). Suite tests 046_22_12 and 046_22_13 are dispositioned as going beyond the specification.

## Evidence

`docs/COMPATIBILITY.md`.
