# 0024. Periodic and throttled subscriptions, and HTTP as the only transport

- Status: Accepted
- Date: 2026-11-18
- Decided by: not recorded; documented in `docs/COMPATIBILITY.md`

## Context

Clause 5.11 defines `timeInterval` subscriptions that notify periodically and `throttling` that sets a minimum time between notifications. MQTT is an optional notification transport.

## Decision

A `timeInterval` subscription is notified periodically and never on changes; a ticker checks every second which are due, and a Context Source one is notified every period, empty or not, because clause 5.11.7 asks for notifications regardless of changes. Throttling drops a notification inside the period rather than delaying it. Notifications are sent over HTTP only.

## Alternatives considered

Delaying throttled notifications. Supporting MQTT.

## Consequences

The throttling period is held in memory and starts afresh after a restart. Periodic notifications are judged when they run and are outside the ordering and commit-time promises of [0023](0023-ordered-notification-delivery.md). The suite's 12 MQTT tests are excluded for every broker and never counted as passes.

## Evidence

`docs/COMPATIBILITY.md`, `conformance/README.md`.
