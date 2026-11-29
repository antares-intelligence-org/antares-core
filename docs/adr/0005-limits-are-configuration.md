# 0005. Limits are configuration with justified defaults, not copies of Scorpio's

- Status: Accepted
- Date: 2026-11-18
- Decided by: Bo, with analysis by Radar (coordinator) [bot]
- Related: [0002](0002-rust-broker-against-v1-9-1.md), [0015](0015-index-attribute-values.md)

## Context

Scorpio is the reference for API behaviour, and it has operational caps: for example a `limit` maximum of 1000 that answers 403 TooManyResults, which in Scorpio is itself a configurable property. Copying those caps would make another system's constraints part of this broker's architecture. There is no universal safe ceiling: it depends on the host, entity size, durability mode and concurrency, and is bounded by response bytes, query time and processing concurrency, not by entity count alone.

## Decision

Every cap, timeout or size limit is an `ANTARES_*` setting whose default is justified for this broker's own architecture and documented in `docs/CONFIGURATION.md` ("Why these limits and defaults"). The error contract above a ceiling stays the one the specification and Scorpio use. Behaviour that clients see, such as the default page size (50) and maximum (1000), stays compatible with Scorpio, because a different default would break clients without protecting anything.

## Alternatives considered

Copying Scorpio's caps as fixed values.

## Consequences

Defaults must be justified and re-measured when the architecture changes. The value index ([0015](0015-index-attribute-values.md)) currently keeps its limits (128-byte strings, 64 values per attribute, 64 ranges and 1,024 bound values per condition) as code constants; that is a known exception to this decision and is recorded as open there.

## Evidence

`docs/CONFIGURATION.md`.
