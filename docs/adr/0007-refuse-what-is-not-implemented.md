# 0007. Refuse what is not implemented instead of ignoring it

- Status: Accepted
- Date: 2026-11-19
- Decided by: not recorded; documented in `docs/UNSUPPORTED.md`

## Context

An early version ignored some unsupported URL parameters and answered others with 501. A client whose request is silently ignored gets an answer that looks right and is not. V1.9.1 has no NotImplemented error type; clause 5.5.6 and Table 6.3.2-1 prescribe 422 OperationNotSupported.

## Decision

Anything the broker does not implement is refused explicitly with 422 OperationNotSupported naming the feature, never silently dropped. Unknown URL parameters on the listed operations answer InvalidRequest (clause 6.3.20). No unsupported answer is added to turn a failing behaviour into "unsupported".

## Alternatives considered

Ignoring the parameter (the first behaviour). 501 Not Implemented (used until November 19).

## Consequences

The conformance classifier counts a 422 as "unsupported" only when its error type is OperationNotSupported. `docs/UNSUPPORTED.md` lists the features that are still accepted without being honoured; refusing them at creation is the next step for each.

## Evidence

`docs/UNSUPPORTED.md`, `docs/COMPATIBILITY.md` ("Not implemented").
