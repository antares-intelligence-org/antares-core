# 0030. Numbers that need 17 significant digits

- Status: Open
- Date: 2026-11-22 (found); 2026-11-25 (index keys made safe)
- Decided by: pending

## Context

A benchmark fixture with longitudes such as 13.274000000000001 failed its exact-readback check: the broker returns such doubles rounded to 15 significant digits on both stores (13.274). The loss is in the JSON processing path, not in SQLite. The value index met the same effect: a number such as `56798680755436037e-24` is kept as `5.6798680755436063e-8`.

## Decision

Not yet made: whether to preserve every double exactly (for example by enabling round-trip float parsing) or to document the rounding as a limit. Meanwhile the value index takes its keys from the stored body ([0015](0015-index-attribute-values.md)), so an index lookup always agrees with what the broker returns.

## Alternatives considered

Preserving exact doubles. Documenting the rounding.

## Consequences

Until decided, a client that writes a double needing 17 significant digits may read back a different double. The benchmark kept its fixture and did not rerun with a rounded one.

## Evidence

Test `a_float_that_changes_when_stored_is_found_by_the_value_it_reads_back` on the value-index change.
