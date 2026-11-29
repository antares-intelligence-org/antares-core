# 0006. Seven engineering principles

- Status: Accepted
- Date: 2026-11-20 (approved on or before)
- Decided by: Bo and Nia (Acting CTO) [bot]

## Context

Work on the broker was done largely by AI agents, quickly and in parallel. A short set of principles gives every change the same test, independent of who or what made it.

## Decision

Work on the broker is held to seven principles:

1. Name by durable function.
2. Integrate through published contracts.
3. Externalize behaviour-changing configuration.
4. State belongs to its component.
5. Contracts evolve deliberately.
6. Secrets are references, never values.
7. Capability does not imply authority.

## Alternatives considered

A set of review questions (is it buildable, what are the constraints, failure points, leverage, assumptions, evidence, is it the same story) was used once in their place and corrected: those are review prompts, not these principles.

## Consequences

Several later records apply them directly: limits as configuration ([0005](0005-limits-are-configuration.md)), publishing effects only at commit ([0012](0012-write-atomicity.md)), deliberate schema evolution ([0016](0016-schema-upgrades-and-rollback.md)), and keeping CI runner policy apart from a code change ([0034](0034-ci-and-runner-policy.md)).

## Evidence

The principles as approved; this record is their public statement.
