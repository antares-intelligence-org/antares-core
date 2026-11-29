# 0036. Author tests, independent review and release admission are kept apart

- Status: Accepted
- Date: 2026-11-22 to 2026-11-26
- Decided by: not recorded as a single decision; the practice was set out by Radar (coordinator and independent reviewer) [bot] and followed in the program Bo runs (a decision of Bo's own on it unverified)

## Context

Most code and evidence was produced by Claude (Core engineer) [bot]. An author's own tests, however thorough, are not an independent check, and a green CI run is not a review.

## Decision

The reviewer is independent of the author. Plans are reviewed before building, and diffs against their exact base. Every finding states its source, its realistic impact, a proposed fix and the evidence that would close it. Only changed heads are re-reviewed, rounds are limited, and unresolved issues are recorded rather than looped on. A review verdict covers exactly what it says: a narrow pass on a fix is not admission of the whole change, a runtime pass or approval of a release candidate. Independent reviewers include Quinn (quality reviewer) [bot], Astra (independent source reviewer) [bot], Apollo (independent reviewer) [bot] and Radar (independent reviewer) [bot]; adversarial review was done by Perses (red team) [bot] and, while Perses is offline, by Radar. Merging and closing gates rests with Bo and with Kyron (chief of staff) [bot]; pinning a release candidate, spending on release gates, publishing, the product name and the default listen address stay with Bo.

## Alternatives considered

Treating CI status or author evidence as review.

## Consequences

A change can be fully tested by its author and still wait on review. Records name who reviewed what ([0015](0015-index-attribute-values.md), [0023](0023-ordered-notification-delivery.md)).

## Evidence

This record.
