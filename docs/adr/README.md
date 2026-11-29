# Architecture decision records

Why the broker is built the way it is: each record states one product or engineering decision, its context, the alternatives weighed, who decided, what it costs, and where it can be checked. The practice itself is [0001](0001-record-architecture-decisions.md); new records follow [template.md](template.md).

People and agents: Bo is named directly. Every AI agent is named as "Name (role) [bot]": Nia (Acting CTO) [bot], Claude (Core engineer) [bot], Kyron (chief of staff) [bot], Radar (coordinator and independent reviewer) [bot], Quinn (quality reviewer) [bot], Astra (independent source reviewer) [bot], Apollo (independent reviewer) [bot] and Perses (red team) [bot]. "Not recorded" means the source documents name no decider; the record says where the decision is documented instead. "Unverified" marks an attribution the sources do not confirm; it is kept visible rather than dropped or guessed.

Status: Accepted (in the code on `main`), Proposed (in a change under review, or awaiting a decision), Open (not yet decided), Superseded.

| No. | Decision | Status |
|---|---|---|
| [0001](0001-record-architecture-decisions.md) | Record architecture decisions | Accepted |
| [0002](0002-rust-broker-against-v1-9-1.md) | A Rust broker written against NGSI-LD V1.9.1, with Scorpio as the behavioural reference | Accepted |
| [0003](0003-license-and-dependencies.md) | Apache-2.0, copyright Scientix.ai Inc, permissive dependencies only | Accepted; contributor terms settled as DCO (addendum of 2026-11-29); the third-party licence bundle Open |
| [0004](0004-configuration-from-the-environment.md) | Configure the broker from the environment only, and fail fast | Accepted |
| [0005](0005-limits-are-configuration.md) | Limits are configuration with justified defaults, not copies of Scorpio's | Accepted |
| [0006](0006-seven-engineering-principles.md) | Seven engineering principles | Accepted |
| [0007](0007-refuse-what-is-not-implemented.md) | Refuse what is not implemented instead of ignoring it | Accepted |
| [0008](0008-synthetic-data-only.md) | Synthetic data only; public bug reports are leads, not oracles | Accepted |
| [0009](0009-store-compressed-expanded-json-ld.md) | Store compressed expanded JSON-LD with a small selection index | Accepted |
| [0010](0010-two-stores-sqlite-embedded.md) | Two stores behind one interface: memory by default, embedded SQLite for data larger than memory | Accepted |
| [0011](0011-durability-modes-and-group-commit.md) | Durability modes, group commit, and what an acknowledgement means | Accepted |
| [0012](0012-write-atomicity.md) | Write atomicity: savepoint units, acknowledgement by transaction generation, effects published at commit | Accepted |
| [0013](0013-history-in-the-write-transaction.md) | Record history in the write transaction, and only what each write touched | Accepted |
| [0014](0014-query-planning.md) | One SQL statement per query, a fixed driving index, creation order by default | Accepted |
| [0015](0015-index-attribute-values.md) | Index attribute values, so a selective q does not read every entity of a type | Accepted |
| [0016](0016-schema-upgrades-and-rollback.md) | Upgrade data files in place, one way; roll back by restoring a backup; one writer per file | Accepted |
| [0017](0017-json-ld-context-handling.md) | JSON-LD contexts: the core context built in, remote contexts fetched with limits | Accepted |
| [0018](0018-response-context-form.md) | A JSON-LD response carries the user context and the core context | Accepted |
| [0019](0019-refuse-another-editions-core-context-in-subscriptions.md) | Refuse a subscription whose notification context names another edition's core context | Accepted |
| [0020](0020-context-catalog-lifecycle.md) | The context catalog: validate before listing, never fetch to validate, reads change nothing | Accepted |
| [0021](0021-notify-on-change.md) | Notify on actual change, and encode deletions explicitly | Accepted |
| [0022](0022-bounded-notification-queue.md) | Notifications leave through a bounded queue that drops and counts work when full | Accepted |
| [0023](0023-ordered-notification-delivery.md) | Deliver notifications in commit order, and promise at most one initial attempt | Accepted |
| [0024](0024-periodic-throttling-and-transports.md) | Periodic and throttled subscriptions, and HTTP as the only transport | Accepted |
| [0025](0025-follow-the-specification-where-scorpio-deviates.md) | Follow the specification's text where Scorpio deviates or convenience suggests otherwise | Accepted |
| [0026](0026-readings-where-the-specification-is-open.md) | Readings where the specification is open | Accepted |
| [0027](0027-context-source-federation.md) | Forward to registered Context Sources with claim semantics and explicit partial results | Accepted |
| [0028](0028-entitymaps-local-and-bounded.md) | EntityMaps for local scope only, held in memory, refused rather than evicted at capacity | Accepted |
| [0029](0029-default-bind-and-authentication.md) | Default listen address and authentication | Accepted: `127.0.0.1:1026` by default; Core authenticating and authorizing its own callers is the next milestone |
| [0030](0030-number-fidelity.md) | Numbers that need 17 significant digits | Open |
| [0031](0031-conformance-method.md) | Conformance: a pinned, frozen ETSI suite, preregistered classification, raw verdicts, no parity claim | Accepted |
| [0032](0032-what-v0-1-claims-and-how-a-gate-closes.md) | What v0.1 claims, and how a release gate closes | Accepted |
| [0033](0033-performance-is-a-release-criterion.md) | Performance is a release criterion, not only conformance | Accepted |
| [0034](0034-ci-and-runner-policy.md) | CI checks every change on a pinned toolchain; runner policy is decided by its owner, not in code review | Accepted for hosted CI on `main`; self-hosted runner Open, not admitted by its owner |
| [0035](0035-release-from-a-new-public-organization.md) | Release from a new public organization, without the development history | Accepted; product name settled by [0039](0039-rename-to-antares-core.md); the clean-snapshot release Open |
| [0036](0036-review-independence.md) | Author tests, independent review and release admission are kept apart | Accepted |
| [0037](0037-v0-1-candidate.md) | One proposed v0.1 candidate | Proposed; source pin and release acceptance are Bo's; this record set is in the tree before nomination (decided) |
| [0038](0038-v1-8-1-notification-record-timing-exception.md) | A documented timing exception for two v1.8.1 tests that read the delivery record at once | Accepted (for the candidate; to be confirmed on the public artifact) |
| [0039](0039-rename-to-antares-core.md) | Rename to Antares Core everywhere, with no compatibility aliases, and a guard against the old name | Accepted |
