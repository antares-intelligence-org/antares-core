# 0035. Release from a new public organization, without the development history

- Status: Accepted (product name and the clean-snapshot release Open, for Bo)
- Date: 2026-11-25 to 2026-11-26
- Decided by: Bo

## Context

The broker was developed in a private repository with fast, agent-driven history that includes internal names and process detail. The working product name has been retired ([0039](0039-rename-to-antares-core.md)).

## Decision

The development repository stays private and is temporary. The code moves to a new public organization (Antares Intelligence) before the first public release, without its development history. These records ([0001](0001-record-architecture-decisions.md)) are how the decisions that shaped the product stay visible. Evidence binds to git tree hashes as well as commits, so an identical tree published in the new organization can be checked against it as source. That identity does not transfer evidence about binaries: release gates that build binaries run on the commit in the new organization, because each binary reports the commit it was built from.

## Alternatives considered

Publishing the development repository with its history.

## Consequences

Commit identifiers in the private repository are not public references; records cite documents and tests instead. The product name, and the content and process of the clean-snapshot release, are open decisions for Bo. Renaming touches the crate, the binary, the user agent and the `ANTARES_*` configuration prefix; renaming the prefix would break existing configuration, so the name should be settled before or explicitly after v0.1.

## Evidence

This record.
