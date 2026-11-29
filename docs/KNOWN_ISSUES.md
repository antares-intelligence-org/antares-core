# Known issues

Tracked problems that are understood but not yet fixed. Each entry says how to reproduce it, what
was measured, and what decides the fix.

## KI-1: a `q` that no index serves reads every candidate (both stores)

Status: narrowed on 2026-11-25. Equality and ranges on an attribute's own value are found through
an index on values (`docs/STORAGE.md`). Still open for the rest.

**What happens.** A `q` made only of inequality, patterns, existence, dates or times, or paths into
an attribute (`a.b==1`, `a[b]==1`), or with one of those in every branch of an OR, is evaluated on
the bodies of the candidates the other indexes give (the type, usually), until the page is full.
The work grows with the candidates and with how rarely the filter matches, and can exceed
`ANTARES_QUERY_TIMEOUT_MS` (403 `TooComplexQuery`) on a large type. A range that selects many rows
is evaluated the same way.

**Before.** Every `q` was. Measured on 2026-11-25 with 20,000 entities of one type, an equality that
matches one or two took 84 ms alone and the broker could not serve 100 requests a second of a mix
with half of them; on 1,125,000 entities (2026-11-18) it exceeded the budget.

**Until then.** Narrow such queries by type and location, by id pattern, or by adding an equality
term.

## KI-2: a subscription's `ngsildConformance` is stored and not acted on

Status: narrowed on 2026-11-20 (`docs/DECISION_046_20.md`). New writes are checked: an edition
other than `1.9` is OperationNotSupported (422), a malformed value BadRequestData. Still open for
subscriptions stored before that change, whose value is kept and still not acted on.

**What happens.** V1.9.1 Table 5.2.12-1 and clause 5.8.6 say that a notification "shall undergo
a backwards compatibility operation as defined by clause 4.3.6.8" when the Subscription sets
`ngsildConformance`. Before 2026-11-20 Antares Core accepted any value, stored it, and sent
notifications exactly as without it. Such stored values are kept, and nothing on the
notification path reads them.

**Reproduce.** Only through a record stored before the change, as
`src/http/subscription_edition_tests.rs` (`a_record_stored_before_the_check_is_left_as_it_is`)
simulates by writing one into the store. That test checks that the value is kept. The
notification content for such a record was read from the source and has not been run.

**What decides the fix.** For new writes this is settled: refuse with OperationNotSupported
until the clause 4.3.6.8 amendment is implemented, which needs a real compatibility need. For
stored records, nothing is rewritten or purged without a decision. Whether to report them or
refuse their notifications is open (decision record, "Remaining clause-level decisions", item 4).

## KI-3: a partial temporal response is not a continuation cursor

Status: open, found 2026-11-21 with an in-process probe on the SQLite store (the only store with
the temporal API). The client advice in `docs/CONFIGURATION.md` was corrected the same day.
Responses and defaults are unchanged until the questions below are decided.

**What happens.** When a temporal response is cut (206), each attribute of each entity is cut on
its own, at `ANTARES_TEMPORAL_MAX_INSTANCES` or at `lastN` when that is lower, and
`Content-Range` gives the earliest and latest time of all returned instances together. A dense
attribute can be cut early in that span while a sparse attribute, or another entity, reaches its
end. A client that continues from the header (forwards with `timeAt` at range-end, included or
just after it; backwards with `endTimeAt` at range-end) never receives the cut attribute's
instances inside the span. The last response is a 200 without `Content-Range`, or a 404 when
nothing is left in the window, so the loss is not visible to the client.

**What was measured.** Synthetic observations, each with a unique label, against expectations
derived by hand before the run:

- one entity with three attributes of 10, 3 and 6 instances, Retrieve, cap 4: continuing
  forwards recovered 11 of 19 with either restart; continuing backwards with `lastN=50`
  recovered 11 or 12 (the exclusive window `between T0 and T0` is refused with 400);
- two entities queried by type, cap 3, sub-second times and a tie: continuing forwards lost 2 of
  11 instances, backwards lost 1, an instance of the other entity;
- the default cap of 1000, with 1,001 dense instances and one sparse: forwards lost 1.

No instance outside the queried window appeared, and every instance kept the same `instanceId`
on every page. The probe was a throwaway investigation and is not part of this repository or of
any ETSI result.

**Why.** `assemble` in `src/store/sqlite/temporal.rs` keeps the first instances of each attribute
(`ROW_NUMBER()` over the attribute) and records the span of all returned instances;
`content_range` in `src/http/temporal.rs` writes that span, merged over the entities of a Query,
as "the most recent timestamp in the range of the response" (clause 6.3.10). The clause defines
the header's members and the direction, not the request that continues, and it does not say that
every attribute is complete inside the span. No violation of V1.9.1 is claimed.

**What is verified, what is not, and ties.** Verified: Retrieve of one entity with `attrs` naming a
single attribute recovered every instance, forwards with either restart and backwards with
`endTimeAt` at range-end. Restarting forwards at range-end itself returns the instances at that
time again; they are repeats that `instanceId` identifies. Not verified: Query Temporal
Evolution with one attribute over several entities, which still merges spans across entities and
lost an instance that way in the probe, and any other split of a Query into smaller requests. Not
tested at all: more instances of one attribute at one exact timestamp than the cap allows. Read
from the code, no restart built from a DateTime range can step through such a group: restarting
at that time returns the same instances again, and restarting after it skips the rest.

**What decides the fix.** A rule for a timestamp group larger than the cap, and what a client may
assume about writes made between pages. The options have not been published yet.

**Until then.** When every instance matters, retrieve one attribute of one entity at a time, or
raise `ANTARES_TEMPORAL_MAX_INSTANCES` (with the byte limit) so the response is not cut, and treat
any 206 as possibly incomplete for the attributes that were not asked for alone.

## KI-4: custom @contexts in Context Source Registration Subscriptions are not verified

Status: open, read from the source on 2026-11-23. Not run.

**What happens.** A PATCH of a Context Source Registration Subscription reads the names in its
fragment in the @context the subscription is stored with, whatever @context the request carries, and
does not process the request's @context. An entity subscription's fragment is translated between the
two (clause 5.5.7). Retrieve and Query Context Source Registration Subscriptions return the names as
stored, with the request's @context in the Link header.

**What decides the fix.** Whether custom @contexts are claimed for these subscriptions. Until then no
such claim is made.

**Until then.** Write them, and read and patch them, with the core @context and full IRIs.
