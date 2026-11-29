# 0023. Deliver notifications in commit order, and promise at most one initial attempt

- Status: Accepted (merged into `main` on 2026-11-26)
- Date: 2026-11-25 to 2026-11-26
- Decided by: designed by Claude (Core engineer) [bot]; findings by Astra (independent source reviewer) [bot] and Radar (independent reviewer) [bot]; merged after exact-head review, at the direction of Kyron (chief of staff) [bot] acting under authority delegated by Bo
- Related: [0012](0012-write-atomicity.md), [0016](0016-schema-upgrades-and-rollback.md), [0022](0022-bounded-notification-queue.md)

## Context

Each change was notified by a task of its own, so notifications about one entity could arrive out of order, and a Context Source subscription and a matching registration written close together could be notified twice or not at all. Independent source review of the first fix found three more problems: Context Source work entered the queue without taking a place in it; a delivery's outcome was recorded by subscription id, so a subscription deleted and recreated with the same id inherited the old one's counters; and expiry was judged when the work ran, so the answer depended on write order. A later review found that the delivery documentation promised "exactly one notification", which the bounded queue and the absence of retries contradict.

## Decision

Notification work enters per-key lanes at commit: one lane per entity, and one per tenant for Context Source registrations and subscriptions, so each runs in commit order, one at a time. Context Source work takes a place in the shared bounded queue before anything is copied for it, and is dropped and counted like any other work when the queue is full. Each subscription carries an internal generation, set by the broker at creation, kept by updates, never shown and never taken from a client, and an outcome is recorded only on the generation it was delivered for. Context Source work is judged at the commit of its write with one clock reading. For a matching registration and subscription without `timeInterval`, whichever was written first, the broker makes at most one initial attempt to notify that subscription about that registration, only if the work was admitted and the pair was eligible at the commit; this is an attempt, not guaranteed delivery.

## Alternatives considered

One task per change (the earlier behaviour). Promising exactly one notification (withdrawn).

## Consequences

A slow endpoint delays later notifications about the same entity, bounded by the delivery timeout. Context Source work queued before a DELETE or PATCH is still delivered as the subscription was at its commit; entity work reads subscriptions when it runs. Periodic notifications are outside these promises ([0024](0024-periodic-throttling-and-transports.md)). The generation member is stored without a schema change ([0016](0016-schema-upgrades-and-rollback.md)).

## Evidence

`docs/NOTIFICATION_DELIVERY.md`; tests in `src/http/notification_order_tests.rs` and `src/http/notification_admission_tests.rs` (memory and SQLite), each shown to fail when its part of the fix is reverted.
