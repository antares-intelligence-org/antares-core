# 0013. Record history in the write transaction, and only what each write touched

- Status: Accepted
- Date: 2026-11-18 (history in the transaction); 2026-11-21 (touched instances only)
- Decided by: not recorded; documented in `docs/STORAGE.md`

## Context

Scorpio buffers history for about five seconds and was seen losing whole batches. In healthcare, readings arrive late and are corrected, so observation time and entry time both matter. Clause 4.3.1 says only that an implementation "should consider" recording history; the first implementation also recorded copies of a written attribute's untouched sibling instances, which inflated `totalCount` and sums in aggregation.

## Decision

Every core write records its history in the same SQLite transaction as the entity change: an acknowledged write is in the history, and a failed one is in neither. Deletions are recorded as NGSI-LD Null instances with the encoding each attribute type specifies. Since November 21 each operation returns a ledger of exactly what it wrote and deleted per (attribute, datasetId), and only those instances are recorded; the write time is read once per write, inside the write gate. `observedAt` comes from the client and `createdAt`/`modifiedAt` from the broker, and a correction is a new instance. `ANTARES_TEMPORAL_RECORD=false` stops recording core writes.

## Alternatives considered

Asynchronous batches, as Scorpio. Recording copies of untouched siblings (the first behaviour).

## Consequences

History follows writes while notifications follow changes, so a repeated value is recorded and not notified. Histories written before November 21 still contain sibling copies and are not rewritten. There is no as-of (bitemporal) reconstruction of what was known at a past time. The temporal API needs the SQLite store. The cost of recording has not been measured separately.

## Evidence

`docs/STORAGE.md` ("Temporal evolution", "Write intent"), `docs/COMPATIBILITY.md` ("Temporal API").
