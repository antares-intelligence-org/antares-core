# 0002. A Rust broker written against NGSI-LD V1.9.1, with Scorpio as the behavioural reference

- Status: Accepted
- Date: 2026-11-18
- Decided by: Bo, on 2026-11-18, for a Rust broker with Scorpio as the reference implementation and the architecture left to the builder; the V1.9.1 target not recorded as Bo's (unverified). The Scorpio baseline it is measured against was run by Bo and Nia (Acting CTO) [bot] ([0033](0033-performance-is-a-release-criterion.md))
- Related: [0005](0005-limits-are-configuration.md), [0025](0025-follow-the-specification-where-scorpio-deviates.md)

## Context

The starting point was an established NGSI-LD broker, Scorpio (Java services on PostgreSQL), whose footprint and operating model were heavier than a single healthcare or life sciences deployment needs. Bo and Nia (Acting CTO) [bot] measured a Scorpio baseline on November 17, 2026 and set targets for a lighter broker: cold start under 2 s, warm start under 500 ms, idle memory under 64 MB, and under 256 MB with 100,000 entities. ETSI publishes the NGSI-LD API as GS CIM 009; the current edition was V1.9.1, for which no official test suite exists.

## Decision

Build a new broker in Rust as one binary (axum on tokio) with embedded storage and no database server beside it. ETSI GS CIM 009 V1.9.1 is the text that decides correct behaviour. Scorpio is compared at runtime by the harness in `compare/` and is copied only where the specification leaves a choice open. Scorpio's source (BSD-3) and Cassiopeia's (MIT) were read for behaviour and design and never copied; the broker is written fresh against the ETSI text.

## Alternatives considered

Operating or extending Scorpio itself. Copying Scorpio's code paths, which would have imported its behaviour where it departs from the specification.

## Consequences

The comparison harness is the main correctness instrument, and every known difference is labelled by cause (see [0025](0025-follow-the-specification-where-scorpio-deviates.md)). Building needs Rust and a C compiler. There is no separate database to operate.

## Evidence

`README.md`, `docs/LICENSING.md` ("Relation to other brokers"), `docs/COMPATIBILITY.md`, `docs/BENCHMARKS.md`.
