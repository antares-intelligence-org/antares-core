# ETSI conformance

The Scorpio comparison in `docs/COMPATIBILITY.md` shows where two brokers agree on requests we
wrote. This page reports what ETSI's own NGSI-LD conformance test suite says about both brokers,
run the same way against each. How the runs are made, and the rules that turn Robot Framework
results into outcomes, are in `conformance/README.md`. The per-run records, with the classified
result of every test case, are kept with the development records and are not published in this
repository; each section below names the run it reports.

## Latest gate run (`f3694d1`, frozen suites)

Both brokers ran on host A on 2026-11-21 on the same frozen clones as the `3c39b2a` gate below
(run `2026-11-21-f3694d1-r1`). On the pinned v1.8.1 suite
Antares Core passes 911 and fails 122, Scorpio passes 615 and fails 418; of the 1,033 tests both
executed, both pass 602, only Antares Core 309, only Scorpio 13, neither 109. Against `3c39b2a-r2`,
Antares Core moved on one case in each suite, 054_02_02 (Replace Entity without an Entity ID, `3f4f8ae`)
from FAIL to PASS, and on none from PASS to FAIL; the Scorpio-only passes are the same tests, and
every Antares Core failure whose message changed was read and shows no new cause. The run was scored
with the `triage.json` of `f3694d1`, in which eight reviewed open readings became suite-beyond
(`docs/GATE_3C39B2A.md`), so 010_04_01 is the one open reading left among the v1.8.1 shared gaps.
The develop suite is information: 82 of its 170 shared gaps are unreviewed. This is not a parity
claim.

## Gate run `3c39b2a` (frozen suites)

Both brokers ran on host A on 2026-11-20, the first gate on suite clones proven clean at their
pins before and after every run (run `2026-11-20-3c39b2a-r2`;
the record and the full inventory are in `docs/GATE_3C39B2A.md`). On the pinned v1.8.1 suite
Antares Core passes 910 and fails 123, Scorpio passes 615 and fails 418; of the 1,033 tests both
executed, both pass 602, only Antares Core 308, only Scorpio 13, neither 110. Against the archived
`4245939-r2` run, Antares Core moved on one case, 046_07_03, from PASS to FAIL, and the 110 shared
gaps are the same tests with the same dispositions. This is not a parity claim: the review
status in `docs/GATE_3C39B2A.md` lists what is still open.

Two of the 13 Scorpio-only passes fail by the v1.8 refusal policy (`509bc0a`,
`docs/DECISION_046_20.md`). Both are raw FAILs, not adjusted passes:

| Tests | Verdict | Why Antares Core fails them |
|---|---|---|
| 046_20 | open reading, refused by policy | the subscription's `jsonldContext` is the v1.8 core context; since the 2026-11-20 decision the subscription is refused at creation (BadRequestData), so the test fails in its setup (201 expected, 400 received); see "The open readings" below |
| 046_07_03 | refused by policy | the setup's subscription has no `jsonldContext` and its `@context` is `["...ngsi-ld-core-context-v1.8.jsonld"]`, which becomes its notification `@context` (clause 5.8.1.4); Antares Core refuses it with BadRequestData for the same reason as 046_20, so the test fails in its setup (201 expected, 400 received). It passed in `4245939`, before the refusal |

The other 11 keep the dispositions in the table of the `4245939` run below, with the same
failures in this run.

## Run `4245939`

Both brokers ran on host A on 2026-11-19 from empty databases, each against a Scorpio 6.0.2 stack
created for the run (run `2026-11-19-4245939`; the binary's
`/health` reported commit `4245939`). Its change since `09f66b9` is the temporal record of a
deleted ListRelationship: an instance whose `objectList` is `["urn:ngsi-ld:null"]`, with
`deletedAt` set, where it was shaped like a Property's (clauses 4.5.7, 4.5.8, 4.5.22.2); see
"ListRelationship" in `docs/COMPATIBILITY.md`. Antares Core was started, checked and stopped by
`conformance/launch_guard.py` (explicit loopback bind, fresh data directory, `/health` against
the commit, loopback-only listeners, verified stop), and each Scorpio project was checked to
publish to loopback only. The runner, `triage.json`, the signed-tag suite commit, the fixture
trees, the exclusions and the image digests are those of run `09f66b9`; the driver changed only
to start the broker through the guard. `evidence.txt` records them with the binary and source
archive hashes and a SHA-256 manifest of the original Robot outputs, which are kept outside the
repository.

The first attempt's v1.8.1 run lost 045_01_01 to a 504: the broker's first fetch of the suite's
compound `@context` from forge.etsi.org failed in transit, as in the first attempt on `6a70607`.
That attempt is kept in `first-attempt/` and the gate was run again. The rerun's v1.8.1 suite
completed; its develop suite did not start, because Docker on host A has no address pool left for
a new compose network (the stopped stacks of earlier runs keep theirs, and removing them is a
cleanup this work does not do), and the launch guard refused the project with no containers
running. The develop rows below are therefore the first attempt's, which ran complete on its own
fresh stacks with no fetch failure. Runs `09f66b9` and earlier stay in their directories with
their evidence. The sections after this one record how the earlier runs went and are kept as
they were.

`docs/PARITY_AUDIT_56.md` audits the 12 tests only Scorpio passes in this run. It separates
fixtures that contradict the text from open ambiguities (018_14_02, 001_02_02, 046_05_01). It also
records two blockers to calling these figures a clean pinned rerun: an unidentified tracked change
in the suite clones on host A, and a tag signature that has never been verified. "Signed-tag"
above means the tag carries a signature, not that it was checked.

A later check on commit `1499cf6` (the temporal record of a deleted ListProperty, clause
4.5.21.2) ran both suites against Antares Core alone, through the launch guard, because Docker on
host A had no address pool left for the Scorpio stacks
(run `2026-11-19-1499cf6-antares-only`). No Antares Core outcome
changed from the rows below in either suite (v1.8.1 911 pass, 122 fail; develop 1163 pass, 193
fail, 1 unsupported; 12 not run in each), and every v1.8.1 failure keeps its verdict. It is a check,
not the gate: no Scorpio ran, so there is no split or comparison for that commit, and its Scorpio
gate and comparison harness are unverified.

| Suite | Broker | Tests | Pass | Fail | Unsupported | Not run |
|---|---|---:|---:|---:|---:|---:|
| v1.8.1 (gate, rerun) | Antares Core `4245939` | 1045 | 911 | 122 | 0 | 12 |
| v1.8.1 (gate, rerun) | Scorpio 6.0.2 | 1045 | 616 | 417 | 0 | 12 |
| develop (information, first attempt) | Antares Core `4245939` | 1369 | 1163 | 193 | 1 | 12 |
| develop (information, first attempt) | Scorpio 6.0.2 | 1369 | 780 | 577 | 0 | 12 |

"Unsupported" means 422 OperationNotSupported for an operation Antares Core cannot execute (clause
5.5.6), counted apart from failures whatever the status code. It is a reviewed label, not Robot's:
Robot reports those tests as FAIL, so the raw develop count for Antares Core is 1,163 PASS and 194
FAIL (the one is 064_01_01, Retrieve the Context Source Identity, answered 422), and the split
below uses Robot's own statuses (`conformance/fourway.py`). The 12 tests not run are the MQTT
notification tests (058_*), excluded for both brokers because the run has no MQTT broker; they
are outside the split, are not passes, and MQTT notification is untested. Of the 1,033 gate
tests both brokers executed, both pass 604, only Antares Core passes 307, only Scorpio passes 12,
and neither passes 110. No gate outcome of either broker changed from run `09f66b9` in the rerun:
the v1.8.1 suite has no ListRelationship deletion test. In the first attempt Scorpio moved by
itself (021_14_02 and 046_11_01 failed, 046_12_01 passed); it has moved both ways between runs. Of the 110 shared gaps, none is a true gap under V1.9.1 (neither an
Antares Core defect nor a missing feature); 1 is older-suite behaviour (the v1.8.1 suite expects
what its own specification version required and V1.9.1 changed), 99 expect what V1.9.1 does not
require or contradict it, and 10 are open readings, each listed with its rule in
`fourway-raw-v1.8.1.md`. These dispositions are reviews, not passes; the counts above are
Robot's.

Every one of the 122 Antares Core failures has a verdict (`triage-v1.8.1-antares.md`): 110 expect
what V1.9.1 does not require or contradict it (the test itself broken included), 11 are open
readings, and 1 expects what the v1.8.1 suite's own specification version required and V1.9.1
changed (011_05_02). Six verdicts changed in the review that came with run `56e712d`, after an
independent check against the raw XML and the V1.8.1 text, and no outcome or count moved with
them. The five
LdContextNotAvailable cases (043_01_01, 02, 03, 05 and 028_07_02) were suite-version and are
suite-beyond: Table 6.3.2-1 maps LdContextNotAvailable to 504 in V1.8.1 (2024-03) as in V1.9.1,
so the pinned suite's 503 is a defect of the suite, not a specification change. 046_20 was
suite-version and is an open reading (see "The open readings" below). None of the 122 is a
confirmed Antares Core defect, and no failure is attributed to a missing feature. The 110 shared
gaps are among these 122. The largest groups are temporal pagination that assumes a default
instance limit below 20 (21), deleted attributes notified as the bare NGSI-LD Null (9),
linked-entity expectations that omit `objectType` (8), temporal ordering by members Table
6.18.3.2-1 does not allow (8), and attributes of temporal-only entities deleted through the core
API (6). This is not a parity claim: 12 tests still pass only on Scorpio, one of them (046_20) an
open reading, and features such as MQTT notification are untested:

| Tests | Verdict | Why Antares Core fails them |
|---|---|---|
| 043_01_01, 043_01_02, 043_01_03, 043_01_05, 028_07_02 | suite beyond (a defect of the pinned suite) | an unreachable `@context` is LdContextNotAvailable, which Table 6.3.2-1 maps to 504 in V1.8.1 (2024-03) as in V1.9.1; the pinned suite expects 503, which neither version says. The suite corrected this upstream in commit `b3bb243` ("change LdContextNotAvailable status from 503 to 504", 2026-09-20), which is in the develop commit `1e48215` and not in the `v1.8.1` tag; Antares Core passes all five in develop |
| 019_01_06 (QueryWithAndScope) | suite beyond | the scopeQ conjunction is sent without the parentheses clause 4.19 requires |
| 018_14_02 | suite beyond | a flat join answers an array (4.5.23.3); the suite expects one object |
| 046_05_01 | suite beyond | the subscription's `q` is percent-encoded inside the JSON body (clause 4.9 encodes it only in a URI) |
| 050_02_01 | suite beyond | valid JSON without `@context` is BadRequestData (5.5.4); the suite expects InvalidRequest |
| 001_02_02 | suite beyond | the body `[]` is valid JSON that is not an entity, so BadRequestData (5.5.4); the suite expects InvalidRequest |
| 046_20 | open reading | the subscription's jsonldContext is the v1.8 core context; in the archived runs Antares Core compacted with its core context (v1.9, clause 4.4) and reported it silently, where the suite wants the v1.8 URL; since the 2026-11-20 decision such a subscription is refused at creation (BadRequestData), which is also a failure of this test; see "The open readings" below |
| 016_02_06 | suite beyond | `/attrs//{instanceId}` has no attribute name, which clause 5.6.14.4 answers with BadRequestData; the suite and Scorpio collapse `//` and expect 405; see below |

Neither of the last two is a defect under V1.9.1, so behaviour and raw verdicts are unchanged.

### The open readings

**046_20 (jsonldContext naming the v1.8 core context).** Two questions are mixed in this test.
Which context compacts the notification: Table 5.2.12-1 and clause 5.8.6 make jsonldContext "the
@context to be used", and clause 4.4 makes the core context implicit, protected and last, and
names `ngsi-ld-core-context-v1.9.jsonld` as the core context. What the subscriber is told: the
`@context` of an `application/ld+json` notification (clause 6.3.8). For a custom jsonldContext
both answers coincide and Antares Core keeps the subscriber's context in front of the core context
(`src/http/notification_context_tests.rs`: a term mapped to a made-up IRI compacts to the
jsonldContext's term and the body says `[custom, v1.9]`; a wrapper that ends with the v1.9 core
is sent back alone). For the v1.8 core context they cannot coincide. The two core versions both
declare `@protected` and define `attributeCount`, `attributeDetails` and `entityMap`
differently, so JSON-LD 1.1 rejects `[v1.8, v1.9]` and `[v1.9, v1.8]` as a protected term
redefinition (`src/ld/core_version_check.rs` from frozen bytes, and independently pyld 2.0.4 in
the suite's Python image). The v1.8 URL alone over output compacted with the v1.9 core context
would change what v1.9-only terms mean: `valueType` expands to `ngsi-ld:hasValueType` with v1.9
and to the `@vocab` fallback with v1.8. Compacting with v1.8 instead would set aside the core
context clause 4.4 names. Antares Core therefore treats a core-context reference of any version as
its core context and reports `["...core-context-v1.9.jsonld"]`. The suite fixture (unchanged in
the develop branch, added upstream on 2025-11-18) names the core context of the specification
version the suite was written for. Until `6a70607` that was recorded as a suite-version verdict;
it is now an open reading, because the conflict is in V1.9.1 itself, between jsonldContext as
"the @context to be used" and the one protected core context of clause 4.4, and neither text
says what a broker does with a legacy core version. Antares Core does not change behaviour here,
and a client should know what it does: the substitution is silent. Creating the subscription
answers 201 with no warning, the subscription keeps and returns the v1.8 URL the client sent, and
only the `@context` of each notification (`["...core-context-v1.9.jsonld"]`) shows that the v1.9
core context was used. `src/http/notification_context_tests.rs` pins all three. A client that
relies on v1.8 term definitions (`attributeCount`, `attributeDetails`, `entityMap`) receives v1.9
ones without being told otherwise than by that `@context`. A related limit found here:
a jsonldContext that embeds the v1.8 core context inside its own document is refused with
BadRequestData when the subscription is created (clause 5.8.1.4), because with the v1.9 core
context last it cannot be processed. A review at `dff66c8` (`docs/DECISION_046_20.md`) separates
wire truthfulness, the subscription-time contract and spec-version compatibility. It adds two
points from the primary text: V1.9.1's own mechanism for older editions is the Subscription's
`ngsildConformance` (Table 5.2.12-1, clauses 5.8.6 and 4.3.6.8), which Antares Core stores but does
not act on; and 046_20's payload uses no term that the two core versions define differently, so
for that payload a v1.8 label would read the same, and Scorpio's pass does not show which core
context it compacted with.

Decided on 2026-11-20 (option B in `docs/DECISION_046_20.md`): the silent substitution is removed
from subscriptions. A create or update that would make the notification @context name another
edition's core context is BadRequestData (clauses 5.8.1.4, 5.8.2.4 with clause 4.4), and Update
Subscription now also loads the jsonldContext it sets. `ngsildConformance` other than `1.9` is
OperationNotSupported (clause 5.5.6); a malformed one is BadRequestData. The behaviour described
in the paragraph above is that of the archived runs and of subscriptions stored before the change,
which are not rewritten. The archived verdicts are unchanged, and 046_20 remains a raw failure: it
now fails at creation. No ETSI run has been made since, and no parity claim follows.

**016_02_06 (empty attribute segment).** HTTP routing and the operation's error are separate.
IETF RFC 3986 keeps an empty path segment (clause 3.3; the normalizations of clause 6.2.2 do not
remove it), so `/temporal/entities/{id}/attrs//{instanceId}` is the attribute-instance resource
of clause 6.22 with an empty `attrId`, on which PATCH is defined (6.22.3.1). Clause 5.6.14.4 then
says: "If the target Attribute name is not a valid name or it is not present, then an error of
type BadRequestData shall be raised" (5.6.15.4 says the same for DELETE). 405 is for "a wrong HTTP
verb over a resource" (clause 6.3.2), which requires reading the path as `/attrs/{instanceId}`,
the attribute resource without PATCH. `src/http/temporal_filter_tests.rs` pins both: the empty
segment is BadRequestData for PATCH and DELETE, the collapsed path is 405.

**016_02_04 (trailing slash, passes).** This test passes on both brokers, and it is recorded here
because Antares Core passes it by a rule that is not the one applied to 016_02_06. Antares Core
routes a path ending in `/` as the same path without it, because the specification names
collection resources with a trailing slash. So `/temporal/entities/{id}/attrs/speed/`, whose
instanceId segment is empty, reaches the attribute resource, which has no PATCH, and answers 405,
as the suite expects and Scorpio answers. Read as strictly as 016_02_06 is read above, the empty
last segment is the instance resource with an absent instanceId, and clause 5.6.14.4 would make
that BadRequestData. An empty segment in the middle of the path is BadRequestData and an empty
segment at the end is 405; the asymmetry is disclosed, not changed, and the pass is counted as
Robot reported it.

In the develop suite, which follows the successor specifications, no Antares Core outcome changed
from run `09f66b9`, and the four 020_26 tests still fail, each on what this change does not
cover; the raw outputs are as Robot wrote them. 020_26_03 (a deleted ListRelationship, normalized)
failed on two items, the original instance where the deleted one was expected and the deleted one
shaped like a Property; it now fails on one, "Item root['isParked'][0] added to iterable": the
deleted instance matches, and the original instance is returned as well. The test sends
`timeproperty=deletedAt` without `timerel` and expects only the deleted instance, with
`deletedAt`, without `sysAttrs`; clause 4.11 applies `timeproperty` to a temporal query, Table
6.19.3.1-1 makes both parameters optional, and Table 6.3.11-1 shows `deletedAt` with `sysAttrs`,
so that expectation is an open reading and Antares Core returns the whole evolution. 020_26_04 (the
simplified form) fails on the same reading: it expects the deleted data point paired with
`deletedAt`, where with no temporal query Antares Core pairs observedAt, which a deletion record does
not have. 020_26_01 and 02 are the ListProperty case, whose deletion record was still shaped like a
Property's at `4245939`; `1499cf6` records it as `["urn:ngsi-ld:null"]` (clause 4.5.21.2), after
which 020_26_01 fails only on the original instance, as 020_26_03 does, and 020_26_02 on the
simplified pairing, as 020_26_04 does. Scorpio answers all four with 404. 046_48_01 to 06 still
fail on both brokers and are left: they expect a deleted attribute as an object in a notification
without `showChanges`, datasetId or sysAttrs, where clause 5.8.6 gives only the name and NGSI-LD
Null. Scorpio passes 12 develop tests that Antares Core does not, the same as in run `09f66b9`: five
are gate cases above (018_14_02, 001_02_02, 016_02_06, 046_20, 050_02_01), the other seven are
features (`q` on a LanguageProperty, 019_26_01, 03, 04; `q` on `valueType`, 019_34_02, 05;
`firstN` on the temporal API, 020_13_10, 020_14_01, from TS 104 176). The develop four-way split
from Robot's statuses, over the 1,357 tests both brokers executed, is 768 both, 395 only
Antares Core, 12 only Scorpio and 182 neither (`fourway-raw-develop.md`; Scorpio's 046_11_01 moved
one test from "only Antares Core" to "both"); it is information, not the gate, and its shared gaps
are not reviewed.

The comparison harness was not run on this binary, so its result is unverified. It was to run
against a new, isolated compose project on its own loopback ports (`compare/run_fresh.sh`); the
project could not get a network for the same reason as the develop rerun, the launch guard refused
it, and Antares Core was not started (`harness-fresh-compose-check.txt`,
`harness-fresh-compose-up.log`). The long-lived comparison stack, whose PostgreSQL hit its
connection limit in run `09f66b9`, was not used, restarted or changed.

Before the gate, 020_26, 020_25, 046_47, 046_48 and 046_50 of the develop suite were run on the same
binary as a check (`targeted-SHA256SUMS`): 020_25, 046_47 and 046_50 pass, 020_26 and 046_48 fail
as described above. A synthetic demonstration (greenhouses and benches; not ETSI data) was run on
the `09f66b9` binary and on this one, each through the launch guard: between the two, only the
deletion record of the ListRelationship changed; status codes, the Relationship and Property
records, an untouched sibling ListRelationship and a dataset instance came back the same, ids and
times aside (`demo-SHA256SUMS`). These are checks, not part of the gate.

### Scope over time

`35f961d` implements the Scope's temporal evolution (clauses 4.5.6, 4.18) and `scopeQ` on Query
Temporal Evolution (clauses 4.19, 5.7.4.4, Annex C.5.16); `docs/COMPATIBILITY.md` describes it
under "Scope over time", with its limits. The two v1.8.1 tests that were counted as this missing
feature, 020_19_01 and 020_20_01, still fail, for a reason the feature does not touch. Each test
creates the entity only through the temporal API, then removes its Scope with Delete Attribute on
the core API (`DELETE /entities/{id}/attrs/scope`), ignores the answer, and expects the temporal
evolution to show a Scope instance with value `[]` and `deletedAt`. The entity is not in the core
store, so the core API answers ResourceNotFound (clause 5.6.5.4: "If the NGSI-LD endpoint does not
know about the target Entity ... ResourceNotFound"), and nothing has removed the Scope. Had a
removal happened, clause 4.18 represents it with NGSI-LD Null ("urn:ngsi-ld:null ... shall be
only used and only appear in case of deleted scopes"), which is what Antares Core records, not `[]`.
The verdict is suite-beyond (`conformance/triage.json`), and the raw verdicts are unchanged.
Scorpio fails both tests too. The new behaviour is tested from the clauses rather than from these
two tests: `src/scope_history_tests.rs` and `src/http/temporal_scope_tests.rs` (several Scopes at
once, additions and removals through the core and temporal APIs, a Scope set before the query
interval, conjunctions and wildcards, history against current membership, the GET and POST query
forms, and a reopen of the SQLite file).

## What was run

ETSI has published no test suite for ETSI GS CIM 009 V1.9.1, the version Antares Core targets. The
gate is the signed `v1.8.1` release of the suite (commit `5c39851`, "TCs up to v1.8.1", which
already includes 27 test cases tagged `since_v1.9.1`). The `develop` branch (commit `1e48215`,
2026-11-18) was run as well, for information: it has more test cases, but its expectations
follow the successor specifications ETSI TS 104 175, 104 176 and 104 243.

Both brokers ran on host A on 2026-11-19, in parallel, each from an empty database: Antares Core
commit `3d2509c` with the SQLite store in fsync mode, and Scorpio 6.0.2
(`scorpiobroker/all-in-one-runner:java-6.0.2`, PostGIS 16-3.4) in a compose project created for
the run. The suite ran in the same pinned `python:3.12-slim` container for both. The 12 MQTT
notification tests were not run, because no MQTT broker was available.

A first attempt ran Scorpio against the database it had kept from earlier comparison runs. Tests
with fixed identifiers then failed on leftovers (409 on creation, extra entities in queries), and
Scorpio passed 40 fewer tests; those results were discarded and the runs repeated on fresh
stacks. The Antares Core results of both attempts were identical.

## Results

| Suite | Broker | Tests | Pass | Fail | Unsupported | Not run |
|---|---|---:|---:|---:|---:|---:|
| v1.8.1 (gate) | Antares Core | 1045 | 310 | 344 | 379 | 12 |
| v1.8.1 (gate) | Scorpio 6.0.2 | 1045 | 614 | 419 | 0 | 12 |
| develop (information) | Antares Core | 1369 | 405 | 508 | 444 | 12 |
| develop (information) | Scorpio 6.0.2 | 1369 | 777 | 580 | 0 | 12 |

"Unsupported" means the test failed and the broker answered 501 NotImplemented, so the broker
itself says it lacks the feature. Scorpio never answers 501; it fails on what it lacks. Neither
broker passes the suite: Scorpio passes 59 percent of the gate's tests and Antares Core 30 percent.

By area, in the gate suite (pass / fail / unsupported / not run):

| Area | Antares Core | Scorpio |
|---|---|---|
| Common behaviours | 20 / 8 / 5 / 0 | 30 / 3 / 0 / 0 |
| Context information: consumption (retrieve, query, temporal) | 124 / 58 / 160 / 0 | 206 / 136 / 0 / 0 |
| Context information: provision (create, update, batch, temporal) | 128 / 144 / 0 / 0 | 198 / 74 / 0 / 0 |
| Subscriptions and notifications | 38 / 72 / 0 / 12 | 49 / 61 / 0 / 12 |
| Context source registration, discovery, registration subscriptions | 0 / 1 / 113 / 0 | 49 / 65 / 0 / 0 |
| Distributed operations | 0 / 0 / 101 / 0 | 24 / 77 / 0 / 0 |
| @context management (`/jsonldContexts`) | 0 / 61 / 0 / 0 | 58 / 3 / 0 / 0 |

Most of the "unsupported" answers are federation (context source registrations and distributed
operations), which Antares Core does not implement, and retrieval options such as linked entities,
`pick`/`omit`, and aggregation, which it answers with 501 on purpose.

## The 344 Antares Core failures, checked against V1.9.1

Every failure was assigned to a root cause, and each root cause was checked against the V1.9.1
clause it tests (`conformance/triage.json`; the full table is in
the run record, kept with the development records and not published in this repository, run `2026-11-19-3d2509c`):

| Verdict | Tests | Meaning |
|---|---:|---|
| Antares Core defect | 96 | Antares Core contradicts V1.9.1 |
| Not implemented, answered without 501 | 119 | a feature Antares Core lacks, answered 404, 405, 406 or accepted silently |
| Open reading | 83 | V1.9.1 permits Antares Core's answer; the suite reads it differently |
| Suite beyond V1.9.1 | 26 | the test expects what V1.9.1 does not require, or is broken |
| Unreviewed | 20 | not yet assigned |

The defects, by size: invalid input accepted or reported in the wrong order (21, for example a
query with no type, attrs, `q` or geo-query must be refused as too wide, 5.7.2.4); multi-instance
attributes mishandled after deleting or replacing one `datasetId` instance (20); NGSI-LD Null
handled wrongly, either not deleting in partial update and merge (8) or accepted in create,
append and replace where clause 5.2.1 requires BadRequestData (5); temporal attributes with one
instance returned as an object instead of an array (7) and `datasetId` dropped from temporal
query results (3); deletion notifications without the deleted attribute (8); batches with
`application/ld+json` that demand a `@context` of a list of ids, or fail as a whole for one
entity (5), and empty batches accepted (2); `notification.status` shown before any notification
was attempted (5; Scorpio fails the same tests); appending a type ignored (3); JSON-LD object
values not merged (3); notifications without the `Link` header or `@context` (2); `local=true`
refused (2); and an unreachable `@context` accepted instead of raising LdContextNotAvailable (2).
On that last one, V1.9.1 Table 6.3.2-1 maps LdContextNotAvailable to 504; Antares Core returns
503, as the v1.8.1 suite expects, so it is wrong twice.

The not-implemented group is mostly the `/jsonldContexts` management API (61 tests, clause 5.13),
`showChanges` and previous values in notifications (15), notification triggers other than the
defaults (11), Purge Entities (9), linked entities in notifications (8), GeoJSON (6), and scopes
(6). Several of these are accepted and then silently not honoured, such as a subscription with
`timeInterval`; answering 501 instead is itself a fix this run asks for, because a client should
learn that a feature is missing when it asks for it, not by never receiving a notification.

The open reading is almost entirely one question (74 tests): what `@context` a JSON-LD response
carries. Clause 5.2.3 asks for "an array ... containing a user @context where present, and the
core @context", which is what Antares Core returns. The suite, and Scorpio, return the user's
`@context` as the client sent it, relying on clause 4.4 that the core `@context` is implicitly
present. Both are defensible readings; aligning with the suite would turn these 74 failures into
passes without contradicting V1.9.1, but it is a choice of reading, so it is not made here.
(Correction, after the rerun below: 4 of these 74 also fail on other members, so 70 depend on
`@context` alone.)

The suite-beyond group is the temporal pagination tests (20), which expect a 206 partial response
for 20 instances even with `lastN=20`, that is, they assume an instance limit below 20, where
V1.9.1 clause 6.3.10 leaves that limit to the implementation; tests that modify a temporal
instance by sending the bare instance, where clause 5.6.14.3 specifies a fragment with a
one-item array (5); and one test that calls a keyword the suite does not import.

Scorpio's 419 failures were classified mechanically but not reviewed test by test. Where they
coincide with Antares Core root causes the review applies to both; the rest are evidence about
Scorpio, not a verdict on it.

## After the first fix batch (`01c4d81`)

Commit `01c4d81` fixed a bounded first batch of confirmed gaps: a temporal attribute with one
instance is now a one-item array (4.5.7, 4.5.8); POST `/temporal/entityOperations/query` is
implemented (6.24); `format` and `options` are read by one rule for entities and temporal
evolution, with `format` taking precedence (Table 6.3.12-1) and unknown values answered
InvalidRequest; NGSI-LD Null is recognised in every attribute form, including a languageMap's
`{"@none": "urn:ngsi-ld:null"}`, deletes in Update Attributes and Merge Entity, and is
BadRequestData in create, append, replace and batch create (5.5.4); an empty batch is
BadRequestData (5.6.7.4 to 5.6.10.4); a query with ids alone is too wide (5.7.2.4); and
LdContextNotAvailable is 504 (Table 6.3.2-1). The `@context` emission was not changed.

Antares Core was rerun on host A on 2026-11-19 against both pinned suites, each from a new SQLite
file; Scorpio was not rerun, and its baseline results stand. The baseline results are kept
unchanged in run `2026-11-19-3d2509c`; the new ones are in run `2026-11-19-01c4d81`.

| Suite | Antares Core | Pass | Fail | Unsupported | Not run |
|---|---|---:|---:|---:|---:|
| v1.8.1 (gate) | `3d2509c` | 310 | 344 | 379 | 12 |
| v1.8.1 (gate) | `01c4d81` | 329 | 331 | 373 | 12 |
| develop (information) | `3d2509c` | 405 | 508 | 444 | 12 |
| develop (information) | `01c4d81` | 427 | 492 | 438 | 12 |

In the gate suite 30 tests changed outcome (`classify.py --movement`):

| Before | After | Tests | Test cases |
|---|---|---:|---|
| fail | pass | 19 | 001_02_05 003_03_02 006_03_02 010_12_01 015_01_01 017_01_01 018_16_01 018_16_02 018_16_03 018_16_04 019_03_05 020_04_02 020_04_03 020_24_01 021_20_01 021_20_02 021_20_03 021_26_01 054_04_01 |
| pass | fail | 5 | 043_01_01 043_01_03 045_01_01 046_22_11_02 059_01_02 |
| unsupported | pass | 5 | 021_13_01 021_13_02 021_13_03 021_13_04 021_20_04 |
| unsupported | fail | 1 | 021_16_01 |

In the develop suite 39 tests changed outcome (`movement-develop-antares.md`): 30 gains, of which
043_01_01 and 043_01_03 are two, because develop expects 504; and 8 losses, 046_22_11_02 and
059_01_02 as in the gate plus 046_48_01 to 046_48_06, new in develop. Those six also passed by
accident: they delete a ListProperty or ListRelationship with `["urn:ngsi-ld:null"]`, which was
not recognised as Null before. Four now show the known deletion-notification defect, and two
(046_48_05, 046_48_06) expect Partial Attribute Update to delete the attribute, as 012_05_* do.

Every move was checked. The gains are the fixes above. In the gate, five passes were lost, and
none is a new defect. 043_01_01 and 043_01_03 expect 503 for an unreachable `@context`, and Antares Core now
answers 504 as V1.9.1 requires. 045_01_01 failed because the broker could not fetch the suite's
`@context` from forge.etsi.org during the run (the only test of the run with a fetch error; the
URL now redirects from `rep/cim/` to `rep/data/`). 059_01_02 and 046_22_11_02 had passed by
accident: the first sends an unknown parameter and a malformed ` type`, and used to meet the
too-wide check, whose error type then happened to be what the test wanted for the unknown
parameter (clause 6.3.20, still open); the second deletes a LanguageProperty with Null, which was
ignored before, so the attribute survived into the notification, and now that the deletion
works it shows the known defect that a deletion notification omits the deleted attribute.
021_16_01 moved from unsupported to fail: POST temporal query now runs, and the test is a
pagination test that expects 206 (below).

The review of the failures was redone with the new results (`conformance/triage.json`), and some
earlier verdicts were corrected on a closer reading of V1.9.1:

| Verdict | `3d2509c`, first review | `3d2509c`, revised rules | `01c4d81` |
|---|---:|---:|---:|
| Antares Core defect | 96 | 89 | 68 |
| Not implemented, answered without 501 | 119 | 119 | 119 |
| Open reading | 83 | 82 | 86 |
| Suite beyond V1.9.1 | 26 | 30 | 33 |
| Environment | - | - | 1 |
| Unreviewed | 20 | 24 | 24 |

The middle column applies the revised rules to the baseline, so the last two columns compare like
with like: 21 fewer defects.

The corrections: the four Partial Attribute Update tests that expect an NGSI-LD Null value to
delete the whole attribute (012_05_*) contradict clause 5.6.4.1, which says that operation
"supports the deletion of sub-Attributes but not the deletion of the whole Attribute itself"; they
are now suite-beyond, with the note that Antares Core's own answer (the attribute kept without a
value) is questionable too. The tests that set a `datasetId` to Null (012_02_05, 056_06_01) expect
BadRequestData, but V1.9.1 only says such a datasetId "cannot be deleted" and names no error, so
they are an open reading. The `idPattern` test with `**` (019_03_02) is an open reading because
IEEE 1003.2, which Table 5.2.8-1 cites, leaves adjacent repetition operators undefined. Three
Null tests (011_07_04, 056_03_04, 056_08_01) now fail only on the response `@context` and join
that group; 056_08_02 belongs with the deep-merge defect (language map entries are merged as a
whole). The `@context` rule itself was too wide: four of the 74 tests it claimed (005_05_01,
028_06, 046_19, 046_20) also fail on other members, so they are now unreviewed, and the group is
70 tests in the baseline and 73 in this run, each failing on `@context` and nothing else.

### The response `@context` question, checked offline

Clause 5.2.3 asks for a response `@context` that is "an array ... containing a user @context
where present, and the core @context"; clause 4.4 makes the core `@context` implicit. Antares Core
sends `[user, core]`; the suite expects the user context as the client sent it, which is what
Scorpio sends. The check in `src/ld/context_check.rs` settles what the difference means, from
frozen bytes (`conformance/fixtures/etsi-contexts/`, with SHA-256 sums): the suite's compound
context, at both pinned commits and as the live URL served it on 2026-11-19, already lists the
official core context `ngsi-ld-core-context-v1.9.jsonld` as its last entry, byte-identical to the
copy Antares Core vendors. Expanded as plain JSON-LD with nothing added, Antares Core's response to
test 001_01_02 gives the same graph with its own `@context` and with the suite's; Scorpio's
response to the same test gives that graph too. A control without the core context gives a
different graph, so the check can tell. Together with the failure messages, which name no
other difference for these 73 tests, this says the group compares `@context` syntactically: the
data is the same either way. Emission stays as it is until the reading
is decided.

### Temporal pagination with an explicit cap

The pagination tests (020_13, 020_14, 021_15, and now 021_16, which needs the POST temporal query)
expect a 206 partial response for 20 instances, that is, a default temporal instance limit below
20, which V1.9.1 leaves to the implementation (6.3.10). Both brokers fail all of them at their
defaults. To check the pagination rather than the default, the four files were run against
Antares Core with an explicit cap, `ANTARES_TEMPORAL_MAX_INSTANCES=10`. Scorpio could not be given
a comparable cap: with `scorpio.history.lastn`, `max-lastn`, `default-limit` and `max-limit` all set
to 10 (environment variables on a separate stack), it still returned all 20 instances with 200 and
no Content-Range, so it was not rerun.

With the cap, Antares Core answers every request of the gate's 21 pagination tests with 206 and a
Content-Range, and all 21 still fail, on one point: the suite expects the unit `date-time`, where
clause 6.3.10 says "unit shall be equal to DateTime". The suite stops at that check, so it never
compares the ranges. `conformance/range_check.py` does, from the same `output.xml`: all 21
Content-Range values (start, end, size, backwards with `lastN` and forwards without) are what
clause 6.3.10 specifies (`cap10-range-check-v1.8.1.txt`; where the clause refers to the most or
least recent timestamp "in the range of the response", the checker takes it from the response
body, as the clause does). In the develop suite the same tests
expect the successor mechanism (`Link` headers with rel `intervalbefore` and `intervalafter`, and
200 where V1.9.1 has 206), so all 22 fail there; that is information about the successor
specifications, not about V1.9.1. The pagination tests stay suite-beyond.

### Unsupported features

`docs/UNSUPPORTED.md` lists every missing feature with its clause, Antares Core's answer today, and
the answer V1.9.1 sanctions. V1.9.1 has no general NotImplemented error: for a broker that cannot
execute an operation, clause 5.5.6 prescribes OperationNotSupported (422). Antares Core's 501
answers are therefore a reporting convention, not a conformant answer. Switching them to 422
would move every "unsupported" test to "fail" under the pre-registered rule without changing a
capability; that decision is open, and no 501 was added in this batch to change a count.

## What this changes

The comparison harness answered "where do Antares Core and Scorpio differ on our requests"; with no
unexpected difference, it said little about conformance. ETSI's suite says Antares Core implements
the core entity API, queries, and temporal API with a substantial number of specification
defects, most of them in less travelled paths (NGSI-LD Null, multi-instance attributes, input
validation, notification details), and that it reports missing features inconsistently. None of
the defects found is in the storage layer.
