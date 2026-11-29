# 0019. Refuse a subscription whose notification context names another edition's core context

- Status: Accepted (supersedes the silent substitution of November 18 for subscriptions)
- Date: 2026-11-20
- Decided by: Bo
- Related: [0017](0017-json-ld-context-handling.md)

## Context

A request naming the v1.8 core context failed with a protected-term redefinition, so on November 18 every core context version was made to count as the broker's v1.9 core context. For subscriptions that substitution was invisible at subscription time and failed silently on every change: the v1.8 and v1.9 core contexts are both `@protected` and define `attributeCount`, `attributeDetails` and `entityMap` differently. The full analysis, with four options, is in `docs/DECISION_046_20.md`.

## Decision

Option B: any write that would make a subscription's notification `@context` name another NGSI-LD edition's core context (Create or Update Subscription and Context Source Registration Subscription, through `jsonldContext` or, on create without it, the subscription's own `@context`) is refused with BadRequestData, per clauses 5.8.1.4, 5.8.2.4 and 4.4. Recognition parses the exact ETSI core-context location. Update Subscription now loads the `jsonldContext` it sets, as clause 5.8.2.4 requires. An `ngsildConformance` other than "1.9" answers 422 OperationNotSupported and a malformed one 400, until the clause 4.3.6.8 amendment is needed by a real client.

## Alternatives considered

A: keep the substitution. C: disclose it only. D: an explicit, tested compatibility mode with its own pinned context (recommended as a future target, not adopted in this form).

## Consequences

Suite tests 046_20 and 046_07_03 stay raw failures. Stored subscriptions are not rewritten. General ingestion keeps reading other core editions as v1.9 (open, see [0017](0017-json-ld-context-handling.md)). A future v1.8 profile would need its own pinned context, tests and a real compatibility need.

## Evidence

`docs/DECISION_046_20.md` (the full decision record), `docs/KNOWN_ISSUES.md` (KI-2).
