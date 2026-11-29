# 0004. Configure the broker from the environment only, and fail fast

- Status: Accepted (command-line flags Proposed)
- Date: 2026-11-18
- Decided by: not recorded; implementation choice documented in `docs/CONFIGURATION.md`

## Context

A broker deployed in containers is usually configured through its environment. A misread setting that silently falls back to a default hides a misconfiguration until it causes harm.

## Decision

Every setting is an `ANTARES_*` environment variable, documented in `docs/CONFIGURATION.md`. An invalid value stops the broker at startup with an error naming the variable. The binary does not parse its command line.

## Alternatives considered

Silent fallback to defaults (rejected). A command-line parser (not built yet).

## Consequences

Any argument is ignored, so running the executable with `--version` starts a broker with the default configuration; a build is identified by its SHA-256 or by `/health`, which reports the commit it was built from. Packaging plans for `--version` and `--help` to exit before binding. Harnesses never run the binary with flags.

## Evidence

`docs/CONFIGURATION.md` ("Variables", "Command-line arguments").
