# 0003. Apache-2.0, copyright Scientix.ai Inc, permissive dependencies only

- Status: Accepted (contributor terms settled by the addendum of 2026-11-29: DCO; the third-party licence bundle Open)
- Date: 2026-11-18
- Decided by: Bo, on 2026-11-18, for Apache-2.0, checking the licence of everything incorporated, and Scientix.ai Inc as copyright holder; the dependency choices that follow (permissive licences only, the operating system's root certificates) made by Claude (Core engineer) [bot] under that direction

## Context

The broker is written to be published. Its dependency tree has several hundred crates, it vendors the ETSI NGSI-LD core context and a W3C context it needs offline, and one common TLS dependency (`webpki-roots`) carries the Mozilla root store under CDLA-Permissive-2.0.

## Decision

The project is licensed Apache-2.0 with `LICENSE` and `NOTICE` files, and Scientix.ai Inc is the author and copyright holder. Only permissive dependency licences are allowed, checked by `scripts/license_audit.py --strict` in CI. `reqwest` uses the operating system's root certificates (`rustls-tls-native-roots`) instead of `webpki-roots`, to remove the CDLA question rather than answer it. The ETSI core context and the W3C data-integrity context are vendored unchanged, compiled in, and keep their own notices. The ETSI test suite is fetched at test time and never vendored.

## Alternatives considered

Naming the project's authors collectively, under the working name then in use, as copyright holder (the first commit did; replaced the same day; see [0039](0039-rename-to-antares-core.md)). Using `webpki-roots`.

## Consequences

Notices must ship with binaries. Trusted root certificates come from the host. Whether outside contributors sign a CLA or a DCO, and how a third-party licence bundle is produced for releases, is still open and must be settled before the first public release.

## Evidence

`docs/LICENSING.md`, `NOTICE`, `.github/workflows/ci.yml` (licence audit step).

## Addendum, 2026-11-29: contributor terms

Decided by Bo: "DCO is fine - we need to protect main branch so any contribution is still gated." Outside contributions are accepted under Apache-2.0 with a Developer Certificate of Origin 1.1 sign-off on every commit, not a contributor licence agreement. A DCO keeps contributing to a sign-off line that git writes (`git commit --signoff`), with no separate agreement to sign. Scientix.ai Inc remains the copyright holder named in `NOTICE` for the code it authors, and contributors keep the copyright in their own contributions, licensed under Apache-2.0.

`CONTRIBUTING.md` explains the sign-off. It treats sign-off with git separately from GitHub's repository setting for web-based commits, because the two are different mechanisms. `scripts/dco_check.py` runs on every pull request (`.github/workflows/dco.yml`) and fails if a commit has no `Signed-off-by` line matching its author email. That is a check, not enforcement. A failed check blocks a merge only if the repository's branch rules require it, and those rules are set on the hosted repository, not in this tree. This addendum claims nothing about whether they are in force.

The rules planned for `main`, as ruled by Kyron (Chief of Staff) [bot] on 2026-11-29 after Bo ruled out freezing his own pull requests ("Freezing my own pull requests would be detrimental - so we should hold until we have other collaborators"): every change to `main` comes through a pull request; the hosted CI check and the independent DCO check must pass; force pushes and deletion are blocked; and the rules apply to admins too. No approving review is required while Bo is the only maintainer with write access. Required code-owner review, with one approval and stale approvals dismissed on a new push, turns on once a second maintainer with write access exists. Until then a pull request is gated by its checks and by a maintainer choosing to merge it, not by a second person's review.

The commit that first publishes this source is the copyright holder's own release of its code, pushed before the pull-request rule exists. It carries no sign-off line, and is not rewritten to add one. The sign-off requirement applies to every commit contributed after it.
