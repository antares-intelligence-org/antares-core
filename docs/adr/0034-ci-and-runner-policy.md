# 0034. CI checks every change on a pinned toolchain; runner policy is decided by its owner, not in code review

- Status: Accepted (hosted CI on `main`); Open (self-hosted runner, not admitted by its owner)
- Date: 2026-11-18 (CI); 2026-11-26 (runner change separated)
- Decided by: CI pipeline not recorded; separating the runner change recommended by Radar (independent reviewer) [bot]
- Related: [0006](0006-seven-engineering-principles.md)

## Context

Every change needs the same checks. During the value-index work the CI workflow was also changed to run ordinary pull-request CI on the organization's long-lived shared self-hosted runner, with forks kept on hosted runners and the checkout action pinned. An independent review pointed out that this is runner policy, which code review cannot approve, and that it had been bundled into an unrelated change.

## Decision

CI runs `cargo fmt --check`, clippy with warnings denied, the tests, the strict licence audit and the crash tests in every durability mode, on the Rust toolchain pinned to 1.100.0. Where CI runs is runner policy, decided by the runner's owner, not by code review.

The state on November 26, kept apart because each has a different standing:

- On `main`, CI runs on GitHub-hosted `ubuntu-24.04`. This is the accepted decision.
- The value-index change first carried the workflow that moves pull-request CI to the shared self-hosted runner. Its reviewed head now restores the workflow to `main`'s, so merging it does not change where CI runs.
- The runner change is carried as its own branch. The isolation it relies on (nothing installed outside the job's folder, two build jobs, the build removed at the end, code from forks never run on it) is written into that branch's workflow as proposed mitigations; none has been verified in operation on the runner.
- On November 26 a pull request was opened for the runner change, and its workflow ran on the shared runner before the owner had admitted it: the job was set up, the code was checked out and the toolchain step had started when the run was cancelled. The workflow's build-removal step then reported success, which is that step's exit status, not a verified check of the runner's state. The pull request was closed and the change kept as a branch, which runs nothing, until the owner reopens the pull request to decide.
- The runner's owner has not admitted the runner change. Until that happens, the self-hosted runner is not an accepted CI venue.

## Alternatives considered

Keeping the runner change inside the value-index change.

## Consequences

A code review's pass says nothing about where CI may run, and a change that edits the workflow runs that edit as soon as its pull request opens, so runner changes are proposed as branches first; that rule was learned from the run above.

## Evidence

`.github/workflows/ci.yml`, `README.md`.
