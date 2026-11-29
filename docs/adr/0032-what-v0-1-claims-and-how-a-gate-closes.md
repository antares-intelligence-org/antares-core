# 0032. What v0.1 claims, and how a release gate closes

- Status: Accepted
- Date: 2026-11-22 to 2026-11-23
- Decided by: Bo set the program goals and asked for the definition of done; the gates were recorded by Radar (coordinator) [bot]
- Related: [0031](0031-conformance-method.md), [0035](0035-release-from-a-new-public-organization.md), [0037](0037-v0-1-candidate.md)

## Context

A first release needs a claim narrow enough to prove and an exit rule that cannot be argued around. "Green CI" or a good conformance number is not the same as a release an independent engineer can install and verify.

## Decision

Version 0.1 claims a single-node HTTP broker with SQLite in WAL mode with full sync, local and managed JSON-LD contexts, current and temporal data, HTTP notifications, and only the platforms verified on the delivered package. It makes no claim of certification, of parity with Scorpio, of being fastest, of power-loss safety, of PostgreSQL or high availability, of Windows, or of macOS signing. Six gates must close: current data, batch and discovery; temporal; HTTP notifications and tenants; JSON-LD and HTTP errors; first use and continuity; and scope. A gate closes only when its claimed behaviour passes on the exact nominated artifact, with checked evidence, an independent reviewer, and no unresolved in-scope failure. "Not run" never means pass, a disclosure never covers an in-profile failure, and original verdicts are preserved. One native Linux binary is qualified with build and runtime custody captured from its own build; verdicts from one build never transfer to a differently built one. The test of done: an independent engineer installs the exact advertised package, follows the versioned guide, and verifies the scope.

## Alternatives considered

Releasing on CI status or conformance totals.

## Consequences

Remote context loading, legacy-store import and custom contexts on Context Source subscriptions are outside the claim. Evidence names the commit and git tree it ran on; because the release is published from a new organization ([0035](0035-release-from-a-new-public-organization.md)), the expensive native gates run on the release commit there.

## Evidence

This record; the gates' evidence is published with the release.
