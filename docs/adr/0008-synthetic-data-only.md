# 0008. Synthetic data only; public bug reports are leads, not oracles

- Status: Accepted
- Date: 2026-11-18
- Decided by: not recorded; documented in `docs/LICENSING.md` and `docs/REGRESSION_LEADS.md`

## Context

The broker is aimed at healthcare and life sciences, where real data is regulated, and the repository is meant to be public. Public bug reports against other brokers describe situations real deployments meet, but their fixtures belong to their reporters and their expectations are not always what the specification says.

## Decision

All test data is synthetic: `example.org` vocabulary, `urn:ngsi-ld:` identifiers, no real people, places, customers or organisations. A public report against another broker is a lead: the specification decides the expected behaviour, and the test is written with our own data. Each fix gets tests that fail when the fix is reverted.

## Alternatives considered

Reusing reporters' fixtures, or treating another broker's behaviour as the expected result.

## Consequences

Performance and scale figures come from synthetic workloads and say so. No customer workload informs a default without being re-expressed as synthetic data.

## Evidence

`docs/LICENSING.md`, `docs/REGRESSION_LEADS.md`.
