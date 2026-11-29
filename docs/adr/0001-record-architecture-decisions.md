# 0001. Record architecture decisions

- Status: Accepted
- Date: 2026-11-26
- Decided by: Bo

## Context

Antares Core was built quickly, between November 18 and 26, 2026, by Bo working with several AI agents that wrote code, reviewed it, ran evidence and coordinated the work. The reasons for its design were spread across commit messages, long design documents, review comments and a private coordination record. The code will be published from a new public organization, and the private history will not move with it. Without a deliberate record, a reader of the public repository would see what the broker does but not why, who decided, or what was given up.

## Decision

Every product and engineering decision is recorded as an architecture decision record in `docs/adr/`, one Markdown file per decision, numbered in the order the records were written, with an index in `docs/adr/README.md`. Records name Bo directly and every agent as "Name (role) [bot]", so a reader can tell a human decision from an agent's recommendation or review. A new decision, or a change to one, adds or supersedes a record in the same pull request as the change.

Process detail (where evidence was run, how reviews were routed) appears only where it explains a product decision. Records contain nothing that is private: no internal machine or account names, no addresses, no customer or partner names, and no third-party material that is not public.

## Alternatives considered

A single chronological decisions log was simpler to write but harder to supersede one decision at a time. Drafting outside the repository first would have kept the records apart from the code they explain. Recording only the decisions still open for v0.1 would have left the earliest and most fundamental choices undocumented.

## Consequences

Records written on November 26 reconstruct earlier decisions from the documents and history that existed then; each says where it comes from, and a decision with no recorded alternatives says so rather than inventing them. Existing design documents in `docs/` remain the detailed reference; the records point to them.

## Evidence

Bo's instruction of November 26, 2026, and the choices he made that day on scope, naming and location.
