# 0039. Rename to Antares Core everywhere, with no compatibility aliases, and a guard against the old name

- Status: Accepted
- Date: 2026-11-29
- Decided by: Bo, for removing the old name before release; the identifiers below chosen by Claude (Core engineer) [bot] under authority delegated by Bo to Kyron (chief of staff) [bot]; the public record kept free of the old name on review by Radar (coordinator and independent reviewer) [bot]
- Related: [0003](0003-license-and-dependencies.md), [0004](0004-configuration-from-the-environment.md), [0006](0006-seven-engineering-principles.md), [0035](0035-release-from-a-new-public-organization.md), [0037](0037-v0-1-candidate.md)

## Context

The broker was built under a working name that [0035](0035-release-from-a-new-public-organization.md) retired, leaving the product name open. The v0.1 tree prepared for publication still carried that name in the crate, the executable, `/health`, the user agent, log lines, one environment variable, the harness and the documentation, explained by a note that older documents use it. On November 29, 2026 Bo ruled: "We really need to scrub [the old name] out - we can't release with that." (the brackets replace the name). v0.1 does not ship while the old name appears anywhere public, and that includes this record.

## Decision

The product is Antares Core. Every identifier the public tree, the executable and its release archive carry uses that name:

| What | Now |
|---|---|
| Product name in prose, logs and error messages | Antares Core |
| Cargo package and executable | `antares-core` |
| Rust library crate | `antares_core` (so `RUST_LOG=antares_core=debug`) |
| `/health` `broker` member | `"antares-core"` |
| HTTP user agent for context fetches, forwarding and notifications | `antares-core/<version>` |
| Startup and shutdown log lines | `Antares Core listening`, `Antares Core stopped` |
| JSON-LD job concurrency setting | `ANTARES_JSONLD_CONCURRENCY` |
| Default work directory of the conformance drivers | `~/antares-core/src`, `~/antares-core/results` |

Each replaces an identifier built on the old name. The JSON-LD concurrency setting is renamed too: its earlier spelling meant JSON-LD but read as the old name, and the guard below cannot tell the two apart. The `ANTARES_*` prefix of every other setting stays, since it is the product's name, not the old one. The literal before-and-after mapping is kept with the private development records, for audit, and is not repeated here.

No compatibility alias is kept: no second executable name, no fallback for the old spelling of the concurrency setting, no old `broker` value. v0.1 is the first release and has no users whose configuration an alias would protect, and an alias would keep the old name in the code and the binary.

Earlier records stay as they were decided, except for three sentences that named the old name: [0003](0003-license-and-dependencies.md) ("Alternatives considered", the first commit's copyright holder) and [0035](0035-release-from-a-new-public-organization.md) ("Context", the retired working name) now point here, and [0004](0004-configuration-from-the-environment.md) ("Consequences") describes running the executable with `--version` without naming it. Nothing else in them changed, and the product-name part of 0035 is settled by this record.

`scripts/name_guard.py` fails if the old name appears in any tracked file or path, in any case and with a hyphen, underscore, space, dot or nothing between its two parts. CI runs it, with its tests, on every push. It allows no exception: `scripts/name-guard-allow.txt` is empty, and an entry in it would need Bo's explicit permission.

## Alternatives considered

Keeping the old executable and crate names for v0.1 and renaming later, which the prepared tree did: rejected by Bo's ruling. Keeping aliases for the old executable name or environment variable: not needed without users. Keeping the old spelling of the concurrency setting and allowing it in the guard: it would keep a string that reads as the old name in the configuration of every deployment. Carrying the literal mapping in this record and allowing this one file in the guard, which a first draft did: withdrawn on independent review, because Bo's ruling admits no public exception. Rewriting the earlier records wholesale: they would no longer show what was decided when.

## Consequences

The release artifact is a new build. Evidence gathered on builds made under the old names, including the staged v0.1 artifact of November 27, does not transfer, and neither does evidence on any build of a draft of this rename; every gate that needs a binary runs again on the build of the tree that is released ([0037](0037-v0-1-candidate.md)). The SQLite schema, the data file format and every other setting are unchanged, so a data file written by an earlier build opens as before. Measurements in `docs/` taken before the rename describe the same broker and now use its current name. A deployment that set the old spelling of the JSON-LD concurrency setting must set `ANTARES_JSONLD_CONCURRENCY` instead; the old variable is ignored.

## Evidence

Bo's ruling of November 29, 2026; `scripts/name_guard.py`, `scripts/test_name_guard.py`, `scripts/name-guard-allow.txt`; `.github/workflows/ci.yml` ("Name guard").
