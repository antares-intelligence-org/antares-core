# 0018. A JSON-LD response carries the user context and the core context

- Status: Accepted (reading Open)
- Date: 2026-11-18 (wrapper rule); 2026-11-19 (kept after review)
- Decided by: not recorded; review recorded in `docs/CONFORMANCE.md`

## Context

Clause 5.2.3 gives `[user, core]` as the `@context` of an `application/ld+json` response body. The ETSI suite and Scorpio echo the user's context as sent. Frozen fixtures show that both forms expand to the same graph.

## Decision

A JSON-LD response carries `[user, core]`. When a single wrapper context already ends with the core context, it is returned alone, as Scorpio does. The emission is kept until the reading is decided; it is not changed to win the roughly 73 suite tests that expect the echo.

## Alternatives considered

Echoing the user context exactly as sent.

## Consequences

Those suite tests stay failures with a recorded reading, not a defect. Tests 057_01_* differ only in sending a string where the suite expects a one-element array.

## Evidence

`docs/CONFORMANCE.md`, `docs/GATE_3C39B2A.md`.
