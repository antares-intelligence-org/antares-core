# 0033. Performance is a release criterion, not only conformance

- Status: Accepted
- Date: 2026-11-25
- Decided by: Bo
- Related: [0015](0015-index-attribute-values.md)

## Context

The broker's conformance results were strong, but a workload study at 20,000 records showed it falling behind 100 requests per second on lookups by attribute value. The question was whether that was acceptable for a first release.

## Decision

Conformance is important and performance is also important: there is no benefit in shipping a substandard product. Poor performance is acceptable only when NGSI-LD itself is the cause. A performance shortfall found in the broker's own design is fixed on a separate change, never on a frozen reference, and the measurement is rerun.

## Alternatives considered

Shipping with the limitation documented.

## Consequences

An isolation study found the cause in the broker's design, not in NGSI-LD or Rust, which led to the value index ([0015](0015-index-attribute-values.md)) and its write cost.

## Evidence

[0015](0015-index-attribute-values.md).
