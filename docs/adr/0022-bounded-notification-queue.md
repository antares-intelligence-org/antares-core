# 0022. Notifications leave through a bounded queue that drops and counts work when full

- Status: Accepted
- Date: 2026-11-18
- Decided by: not recorded; documented in `docs/CONFIGURATION.md`
- Related: [0023](0023-ordered-notification-delivery.md)

## Context

A slow or unreachable subscriber must not make the broker grow memory without bound or slow its writes.

## Decision

Notification work is queued off the request in a bounded queue (`ANTARES_NOTIFY_QUEUE`, default 10,000), delivered with bounded concurrency (`ANTARES_NOTIFY_CONCURRENCY`, 64) and a per-delivery timeout (`ANTARES_NOTIFY_TIMEOUT_MS`, 10 s). When the queue is full, new work is dropped, not delayed: it is logged and counted in `/health`. A failed delivery is recorded on the subscription and not retried.

## Alternatives considered

Delaying writes until the queue drains.

## Consequences

Delivery is not guaranteed. A subscriber that must not miss a change has to reconcile by querying the broker, for example when `/health` shows `dropped` rising.

## Evidence

`docs/CONFIGURATION.md` ("Concurrency and queues").
