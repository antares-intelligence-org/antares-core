# Contributing to Antares Core

Antares Core is licensed under the Apache License 2.0 (`LICENSE`), and Scientix.ai Inc holds the copyright stated in `NOTICE`. Contributions are accepted under the same licence, with a Developer Certificate of Origin (DCO) sign-off on every commit ([ADR 0003](docs/adr/0003-license-and-dependencies.md), addendum of 2026-11-29).

## The Developer Certificate of Origin

By signing off a commit, you certify the Developer Certificate of Origin, version 1.1, as published at https://developercertificate.org/. In short, you certify that you have the right to submit the contribution under the project's open source licence, and that you understand a record of the contribution, including your sign-off, is public and kept indefinitely. The published text is the one that applies; read it before your first sign-off.

## Signing off commits made with git

A sign-off is a trailer line at the end of the commit message, in this form:

```
Signed-off-by: Your Name <you@example.com>
```

The name and email must be your own, and the email must be the commit's author email. Git adds the line for you:

```sh
git commit --signoff        # or -s
```

To sign off commits you have already made on a branch, rebase them with `git rebase --signoff <base>`, then push the branch again.

## Commits made on github.com

Commits made in GitHub's web editor are a separate case. Git's `--signoff` does not apply to them. GitHub has a repository setting that adds a sign-off to web-based commits. Whether that setting is turned on for this repository is a repository setting, not something this file can show. Check the commit message: if the `Signed-off-by` line is missing, the commit is not signed off.

## The DCO check

`.github/workflows/dco.yml` runs `scripts/dco_check.py` on every pull request. The script reads each commit between the pull request's base and head, skips merge commits, and fails if a commit has no `Signed-off-by` line whose email matches the commit's author email. Its tests are `scripts/test_dco_check.py`. The check reports on a pull request. Whether a failed check blocks a merge depends on the repository's branch rules, which this file does not set.

## Before you open a pull request

Run the checks CI runs (`.github/workflows/ci.yml`): `cargo fmt --check`, `cargo clippy --all-targets --locked -- -D warnings`, `cargo test --locked`, `python3 scripts/license_audit.py --strict`, and the name guard (`python3 scripts/test_name_guard.py` and `python3 scripts/name_guard.py`). Decision records live in `docs/adr`; a change that makes a product or engineering decision adds or amends one.
