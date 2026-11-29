# 0031. Conformance: a pinned, frozen ETSI suite, preregistered classification, raw verdicts, no parity claim

- Status: Accepted (verification of the suite tag's signature Open)
- Date: 2026-11-18 to 2026-11-20
- Decided by: not recorded for the method; the reclassifications were accepted by the project's approvers on 2026-11-20, who are not named in the gate record (which approvers, and whether Bo was among them, unverified)

## Context

ETSI publishes an NGSI-LD conformance suite (Robot Framework) but none for V1.9.1. Its tags follow successive editions, and its `develop` branch follows successor specifications. An audit of earlier runs found an unidentified tracked change in every archived suite clone, so those figures could not be called clean pinned runs. A conformance number is easy to over-read as a quality or parity claim.

## Decision

The gate is the suite at tag v1.8.1 (commit 5c39851), pinned by hash; the `develop` suite runs for information only; V1.9.1 is the text every failure is judged against. Outcome rules were fixed before the first run and are the same for every broker: pass, fail, unsupported (422 OperationNotSupported only) or not run; "unsupported" is a reviewed label, never a pass. Every Antares failure gets a triage verdict (defect, not implemented, suite version, beyond the specification, open reading, environment, or unreviewed), and an unmatched failure stays unreviewed rather than guessed. Each run uses a fresh database, the suite clone is mounted read-only and must be clean at its pin before and after (a dirty clone is refused, a changed one invalidates the run), and provenance is recorded. The 12 MQTT tests are excluded for every broker. Raw verdicts are always reported first; reclassification happens only after review and never rewrites a scored run; no parity is claimed from totals.

## Alternatives considered

Gating on `develop`. Vendoring the suite. Scoring ad hoc.

## Consequences

Results in `docs/CONFORMANCE.md` are reported as raw counts beside the triage, with the words "not a parity claim". Tests that assume a smaller default than this broker's justified one (for example temporal pagination) are dispositioned as going beyond the specification rather than met by changing the default. The suite tag carries a signature that has not been verified; records say so until a trusted key source is chosen.

## Evidence

`conformance/README.md`, `docs/CONFORMANCE.md`, `docs/PARITY_AUDIT_56.md`, `docs/GATE_3C39B2A.md`, `conformance/triage.json`.
