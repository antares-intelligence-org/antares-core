# 0015. Index attribute values, so a selective q does not read every entity of a type

- Status: Accepted (merged into `main` on 2026-11-26; supersedes the "no speculative value indexes" policy of November 18)
- Date: 2026-11-25
- Decided by: not a decision of Bo's; the change answers Bo's rule that performance is a release criterion ([0033](0033-performance-is-a-release-criterion.md)). Designed by Claude (Core engineer) [bot]; reviewed by Quinn (quality reviewer) [bot], Astra (independent source reviewer) [bot] and Radar (independent reviewer) [bot]; merged after exact-head review, at the direction of Kyron (chief of staff) [bot] acting under authority delegated by Bo
- Related: [0005](0005-limits-are-configuration.md), [0014](0014-query-planning.md), [0016](0016-schema-upgrades-and-rollback.md)

## Context

On November 18 the project decided to build no value indexes until a representative healthcare workload was defined (KI-1 in `docs/KNOWN_ISSUES.md`), because a selective `q` on a type of 1.1 million entities exceeded the 30-second budget and there was no basis for choosing which index. On November 25 a workload study showed the broker falling behind 100 requests per second on lookups by attribute value at 20,000 records, and an isolation study traced it to the broker's design (every record of a type decompressed and parsed per query), not to NGSI-LD or Rust. Bo ruled that poor performance is acceptable only when NGSI-LD itself is the cause.

## Decision

Add an index of attribute values (`entity_values(tenant, member, value, seq)`) to both stores. It holds numbers, booleans and strings (their first 128 bytes) of an attribute's own value; an attribute with more than 64 values gets one marker row. It serves equality on numbers, strings, URIs and booleans, and ranges of numbers or strings, when a term every match must meet uses it and, for a range, when it selects few enough rows. The index only chooses candidates; every candidate is still evaluated on its body, so it cannot change an answer as long as it holds every value the bodies hold. Its keys are therefore taken from the body as stored, never from the entity a write was given, because a JSON number does not always read back as the float that was written. A condition that needs more than 64 ranges or 1,024 bound values is left to normal evaluation, so a legitimate broad query never exceeds SQLite's statement limits.

## Alternatives considered

Keeping the November 18 policy. Expression indexes, or pushing JSON comparisons into SQL (the options listed in KI-1).

## Consequences

In the workload study the indexed build kept up at 100 and 500 requests per second with reads around 1 to 2 ms. Creating 20,000 entities took 17 to 34 percent longer; the cause is not yet traced. Inequality, patterns, existence, dates and times, and paths into an attribute still read bodies (KI-1 narrowed, not closed). The SQLite file is upgraded to schema 3 ([0016](0016-schema-upgrades-and-rollback.md)). The index limits are code constants, an open exception to [0005](0005-limits-are-configuration.md). An independent review found that keys taken from the written input could miss floats after a write, update or delete; fixed. A later review found that a valid wide disjunction could fail with "too many terms in compound SELECT"; fixed by the fallback above.

## Evidence

`docs/STORAGE.md`, `docs/KNOWN_ISSUES.md` (KI-1), `docs/BENCHMARKS.md`; tests `a_query_too_wide_for_the_value_index_is_still_answered`, `a_float_that_changes_when_stored_is_found_by_the_value_it_reads_back`, `queries_on_values_match_the_evaluator`, `sqlite_plans_use_indexes`.
