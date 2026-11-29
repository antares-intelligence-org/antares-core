# 0038. A documented timing exception for two v1.8.1 tests that read the delivery record at once

- Status: Accepted (for the v0.1 candidate it was measured on; to be confirmed on the public artifact)
- Date: 2026-11-26
- Decided by: Kyron (chief of staff) [bot], under gate authority delegated by Bo; the witness that confirms it was preregistered after review by Radar (coordinator and independent reviewer) [bot]
- Related: [0023](0023-ordered-notification-delivery.md), [0031](0031-conformance-method.md), [0032](0032-what-v0-1-claims-and-how-a-gate-closes.md), [0037](0037-v0-1-candidate.md)

## Context

In the paired ETSI comparison of the v0.1 candidate with the frozen source, `046_12_01 Check That lastNotification Is Updated` failed in one of three control rounds and two of three candidate rounds: a regression under the comparison's preregistered rule. A focused repeat found 3 failures in 10 and 4 in 10, a difference the runs could not tell from none. `046_11_01`, which reads the same members, moved the other way. Both tests read the subscription 3 to 4 ms after acknowledging a notification and fail when its delivery record (`status`, `lastNotification`, `timesSent` and the rest) is absent. The broker writes that record after the receiver answers, in its own transaction, and with SQLite and fsync the commit takes a few milliseconds. ETSI GS CIM 009 V1.8.1 (clauses 5.8.6 and 5.2.14.2) makes updating these members mandatory but sets no visibility deadline and no read barrier on the receiver's acknowledgement.

## Decision

The v1.8.1 gate is qualified with one documented exception: `046_12_01` and `046_11_01` may fail because they read the delivery record before it commits. The broker is not changed. The exception covers only that cause and only those two tests; any other v1.8.1 regression is not covered. The raw verdicts are kept and quoted with the exception.

It was made conditional on a preregistered witness, which passed: in 400 trials, 200 on each build, every read about 0.5 ms after the acknowledgement found the record absent, and the first successful read found it present and correct within 4.6 ms (median 3.3 ms). That first successful read bounds when the record was observed; it is not a measured commit time. The proportion of early reads that found it absent was the same on both builds, which says nothing about timing differences between them or about how often the ETSI test fails.

## Alternatives considered

Making the record readable before its commit completes, for example in memory, which changes the broker's durability model. A much larger repeat to bound the difference in failure rates, not run. Holding the gate open.

## Consequences

A client that reads a subscription immediately after acknowledging a notification can find its delivery record not yet there and should read again rather than treat its absence as "not delivered". How long the record takes to appear under load is not measured. The exception was established on the private candidate binary; the gates that need a binary run again on the public artifact, and this record is confirmed or withdrawn by that run.

## Evidence

The comparison, the focused repeat, the investigation and the witness were run on the private candidate; their records are not part of this repository. `docs/NOTIFICATION_DELIVERY.md` describes when the record is written.
