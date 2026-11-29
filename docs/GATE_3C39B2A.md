# ETSI gate at 3c39b2a on frozen suites (run 3c39b2a-r2)

This is the first gate run on suite clones that were proven frozen before and after each run, and
it is not a parity claim. It records what the run used, what moved case by case, and an
inventory of every pinned-suite test that Scorpio passes and Antares Core does not, and of every
shared gap, each with the disposition on record and the raw message of this run. A disposition
on record is an earlier review, matched to this run by test id and message pattern
(`conformance/fourway.py`, `conformance/triage.json`); it is not re-proven by matching, and the
review status below says what has and has not been looked at again. Raw outputs and their
hashes stay on host A; the derived files are in the run record, kept with the development records and not published in this repository (run `2026-11-20-3c39b2a-r2`).

## What ran

Antares Core `3c39b2a`, binary sha256 `0295d74b806045319a23b79615142e407d6c72dff0af20ba592d2357998a3ae0`
built once from `git archive 3c39b2a` (sha256 `a6bb878c…`), harness `b19375f` (only
`conformance/` differs from `3c39b2a`). SQLite store with fsync, a new data directory per suite,
started and stopped by the launch guard on 127.0.0.1:21027. Scorpio 6.0.2
(`sha256:eade4574…`) with PostGIS 16-3.4 (`sha256:44126d87…`) in a compose project created for
each suite and published to loopback only; runner image `python@sha256:5e2bdb1b…`. Suites:
v1.8.1 at `5c398518` (tree `c3023531`) as the gate, develop at `1e482151` (tree `59b25131`) as
information. Both runners of each suite saw a clean clone at the pin before and after, and both
suites paired. The 12 MQTT notification tests (058_*) were not run for either broker and are not
counted.

## Raw verdicts

| Suite | Antares Core PASS / FAIL | Scorpio PASS / FAIL | both pass | Antares Core only | Scorpio only | shared gap |
|---|---|---|---:|---:|---:|---:|
| v1.8.1 (gate) | 910 / 123 | 615 / 418 | 602 | 308 | 13 | 110 |
| develop (information) | 1,176 / 181 | 780 / 577 | 770 | 406 | 10 | 171 |

## What moved

Against `4245939-r2`, the archived v1.8.1 reference, Antares Core moved on one case: 046_07_03 PASS
to FAIL. Scorpio moved on three (021_14_02 and 046_11_01 PASS to FAIL, 046_12_01 FAIL to PASS),
cases on which it has moved both ways before. The set of 110 shared gaps is the same, with the
same dispositions. Of the 110, 24 Antares Core messages differ in text; after setting aside random
entity identifiers, timestamps and the order Robot reports differences in, one differs in
substance (031_01_01, below).

046_07_03 (Check URI Expansion Is Observed) is a raw FAIL. Its setup creates a subscription whose
`@context` is `["https://uri.etsi.org/ngsi-ld/v1/ngsi-ld-core-context-v1.8.jsonld"]` and gets 400
BadRequestData where it expects 201. Since `509bc0a` Antares Core refuses a subscription whose
notification `@context` would name another edition's core context, the request `@context` when
there is no `jsonldContext` included (`docs/DECISION_046_20.md`). It is the same policy as
046_20, which now fails in its setup for the same reason; neither is counted as a pass, and
neither has a rule in `triage.json`, so the four-way split reports both as unreviewed.

Against the first attempt of `4245939` (which also ran develop), v1.8.1 adds 045_01_01 FAIL to
PASS (that attempt lost it to a failed context fetch), and develop shows 14 FAIL to PASS (five
019_26 language-qualified `q` queries, nine EntityMap creation, retrieval and deletion validation
cases) and 046_07_03 PASS to FAIL. The `4245939` runs used the earlier clones, which were not
proven frozen, so these movements are information.

## Review status

The pinned suite is the gate. Of its 13 Scorpio-only passes, 11 carry a disposition from the
review recorded in `docs/CONFORMANCE.md`, matched by message; this run's messages are the same
failures (status codes and error types listed below). 046_07_03 and 046_20 are failures by the
v1.8 refusal policy, recorded as raw fails. All 110 shared gaps carry a disposition (99
suite-beyond, 10 open readings, 1 suite-version), unchanged from `4245939-r2`.

031_01_01 (Query Subscriptions) was looked at again, because this run's message shows a second
difference besides the one its disposition names. The test (`QuerySubscriptions/031_01.robot`
with `Check Response Body Containing List Containing Subscription elements` in
`resources/AssertionUtils.resource`, read from a clean copy of the pinned tag) writes the three
identifiers it created into its expectation by position, in creation order (`$.[${index}]..id`),
and compares the response list with it position by position. Antares Core lists subscriptions in
identifier order (both stores, and after a restart of the SQLite store), so with random
identifiers the positions differ from run to run. Clause 5.8.4.4 says only that the system "shall
list all the existing subscriptions up to the limit", with the pagination of clause 5.5.9, and
neither clause names an order, so the creation order is the suite's assumption, not a
requirement, and Antares Core does not change its order. The order it keeps is stable: the pages
of an unchanged set are disjoint and list every subscription once
(`src/http/subscription_order_tests.rs`, generated identifiers created out of order, both stores,
a reopened SQLite store; reversing the SQLite order fails it). The disposition on record stands
on its own as well: the ignore list names `"jsonldContext"` and `"notificationTrigger"` with the
quotes, so they are never ignored, and the test fails on them in any order. Verdict unchanged
(suite-beyond, raw FAIL); Scorpio fails it too.

054_02_02 (Replace Entity without an Entity ID), one of the 10 open readings, was reviewed and
changed after this run. Its bucket also names 056_02_02, the Merge Entity twin, which this run
already passes for both brokers: since `0c610b8`, PATCH on `/entities/` answers BadRequestData by
clause 5.6.17.4. Clause 5.6.18.4 has the same rule for Replace Entity ("If the target Entity ID
is not a valid URI or it is not present, then an error of type BadRequestData shall be raised"),
and the binding of both operations is `/entities/{entityId}`, which with the identifier left out
is the path the test sends. Antares Core still answered PUT there with 405, so the reading on
record for PATCH was applied to PUT. Clause 6.3.2's 405 remains for a verb no operation binds to
a resource (`src/http/collection_verb_tests.rs`, both verbs, with and without the trailing
slash, a stored entity left unchanged; removing the route fails it). The raw verdict of this run
stays FAIL and `triage.json` is unchanged; the case can move only in a later gate.

The five shared gaps in the open-reading bucket "response @context is [user context, core
context] where the suite expects the user context as sent" (057_01_01 to 057_01_04, 037_10_02)
were read again against this run's stored messages, the pinned suite and V1.9.1, offline. The
bucket matches on `@context` in the message; the label describes an earlier run, before
`ce481f1`, and neither case fails for that reason now.

- 057_01_01 to 057_01_04 (Batch Merge, then Query Entities with the suite's compound context in
  the Link header and `application/ld+json`). Antares Core sends `"@context":
  ["<compound>"]`: the compound context's own array ends with the v1.9 core context, so since
  `ce481f1` it is sent back alone. The message is only "changed from str to list": the
  expectation file has the same URL as a string. Clause 5.2.3 gives "an array (flattened to a
  single string if necessary)"; nothing makes the string necessary, JSON-LD reads both alike, and
  Antares Core sends an array in every case (`["<core>"]` without a user context). The suite's
  comparison treats a string and a one-element array as equal (`StringOrSingleListContextOperator`
  in `libraries/assertionUtils.py`) except on the path these tests take,
  `ignore_core_context_version=True`, which leaves that operator out; the develop pin `1e48215`
  is the same. Scorpio fails with the same message. Reading: suite-beyond; no change, since no
  clause asks for the string.
- 037_10_02 (Query Context Source Registrations with `q`, no Accept header). The message is
  "`location` removed" and "`@context` removed". The registration the test creates
  (`context-source-registration-csourceProperty.jsonld`) has no `location`, while the expectation
  (`context-source-registrations-037-10-02.json`) has a Point, so no broker can return it; both
  pins are the same. Without an Accept header the request library sends `*/*`, and clause 6.3.4
  selects `application/json` for it ("the first one of the list shall be selected"; "If the
  Accept header is not present, "application/json" shall be assumed"), with the `@context` "only
  by using the JSON-LD Link header" (clause 6.3.5). Antares Core's answer follows both. Scorpio
  fails differently (the registration is missing from its answer). Reading: suite-beyond on two
  independent grounds.

`triage.json` and the raw verdicts are unchanged: these stay raw FAILs, and moving the five from
open-reading to suite-beyond is a classifier change for the project's approvers to decide, with the
bucket label corrected at the same time.

046_22_12 and 046_22_13 (open-reading: "entity deletion expected to fire an attributeDeleted-only
subscription ... and the attribute expected as an object") were reviewed against V1.9.1 and the
pinned suite, offline. Each test subscribes to Buildings with `watchedAttributes: ["name"]` and
`notificationTrigger: ["attributeDeleted"]`, deletes the Entity, and expects one notification
holding `deletedAt` and `name` as `{"type": "Property", "value": "urn:ngsi-ld:null"}` (046_22_13
adds sysAttrs, with `createdAt`, `modifiedAt` and `deletedAt` on the Entity and on `name`). The
stored message is the same for both brokers in both suites: "Timeout: request was not received".
Two separate questions:

- Whether the deletion fires that subscription is an open reading. Table 5.2.12-1 lists
  "entityDeleted" apart from "attributeDeleted" and never says an entity deletion is also an
  attribute deletion; Antares Core reads it as "entityDeleted" only (`docs/COMPATIBILITY.md`,
  "Entity deletion and the attribute triggers", with the reason the creation side differs).
- What the notification would hold is not open. Clause 5.8.6: "If the notification was triggered
  by the deletion of an Entity and the notification.showChanges member is not set to true, only
  the deletedAt system property shall be provided. In case notification.sysAttrs is set to true,
  also createdAt and modifiedAt shall be provided." Both expectations add the `name` attribute.
  Read as an attribute deletion instead, 046_22_12 has neither datasetId, sysAttrs nor
  showChanges, so clause 5.8.6 gives "only the name of the attribute as key and the URI
  "urn:ngsi-ld:null" as value", not the object the fixture holds.

So no behaviour satisfies both tests and clause 5.8.6 under either firing reading, and nothing
was changed. The reading is now pinned by `src/http/entity_deletion_trigger_tests.rs`. Refined
disposition: suite-beyond on the content (clause 5.8.6), with the firing question recorded as a
reading. The raw verdicts stay FAIL and `triage.json` is unchanged; the reclassification is for
the project's approvers to decide.

010_04_01 (open-reading: "UpdateResult attribute names compacted with the request @context, the
suite expects expanded URIs") was reviewed against V1.9.1, offline. The stored message, in both
suites, is "Lists are different: Index 0: https://uri.etsi.org/ngsi-ld/default-context/attribute_to_be_added
!= attribute_to_be_added"; Scorpio answers 204 instead of 207 and never reaches the names. Clause
5.2.18 says only "represented by their name", V1.9.1 has no UpdateResult example, and the core
context types `attributeName` as `@vocab` (compacted to a term) while leaving `updated` untyped,
so the text does not decide between term and IRI. The disposition stays open-reading and the
names are unchanged. The review found an adjacent defect that is clear: the 207 body had no Link
to the @context its names were compacted with, which clause 6.3.6 requires of an
`application/json` response with a body. That is fixed (`docs/COMPATIBILITY.md`, "Attribute
names in a 207 UpdateResult"); it does not change this test's outcome, and the raw verdict stays
FAIL with `triage.json` unchanged.

D005_01_inc (open-reading: inclusive Partial Attribute Update with the local default instance
absent) was reviewed against V1.9.1 and the pinned fixtures, offline. What the test addresses:

- Target Entity: a Vehicle created locally from `vehicle-simple-different-attributes.jsonld`,
  which also matches an inclusive registration (`redirectionOps`, which include `updateAttrs`,
  Tables 4.20-1 and 4.20-2) whose endpoint is the suite's mock.
- Target Attribute: `speed` (the path), expanded with the suite's context.
- Instance: the stored `speed` has one instance, with datasetId
  `urn:ngsi-ld:Property:speedometerA4567-speed2`, and no default instance. The fragment
  (`vehicle-speed-two-datasetid-01-fragment.jsonld`) has no datasetId, so it targets the default
  instance.

Clause 5.6.4.4 forwards the input to the inclusive registration ("also forwarded"), and then, for
the local Entity: "If the target Entity does not contain the target Attribute: as a default
instance in case no datasetId is present ... then an error of type ResourceNotFound shall be
raised." The local part therefore fails with ResourceNotFound while the forwarded part succeeds
(the mock's stub answers 204; the run's message shows the test got past `Wait For Request`).
Antares Core answers 207 with the local part in `notUpdated`; Scorpio also answers 207. The test
expects 204, and afterwards expects `speed` to read differently than before. Under clause 5.6.4.4
a fragment without a datasetId can change neither the named instance nor create a default one
(clause 5.5.8 patches an existing instance), so the final check could pass only if the broker
changed an instance the fragment does not target. The expected behaviour does not follow from
V1.9.1, and nothing was changed.

One question remains open but does not decide the test: the response code when the local part
fails and the forwarded part succeeds. Table 6.7.3.1-2 gives 207 "in the case when an error
response is received back from any distributed operation" and 404 when an attribute is "not
known to the system"; neither names this combination, and 204 ("updated successfully") would
hide the local failure. Antares Core reports both parts in a 207, as it does for the other inclusive
operations (`src/http/provision_tests.rs`, `inclusive_sources_report_every_part`). The local rule
is pinned by `src/http/partial_update_instance_tests.rs` (generated attributes held as a named
instance only, default and named, or default only; fragments with no, the named, or an absent
datasetId; it fails if a fragment may fall back to the only instance). Refined disposition:
suite-beyond on clause 5.6.4.4, with the 207-versus-404 combination recorded as a reading. The raw
verdict stays FAIL and `triage.json` is unchanged; the reclassification is for the project's approvers.

The approvers accepted the reviewed reclassifications on 2026-11-20, and `triage.json` was changed
after this run, before the next gate: 046_22_12, 046_22_13 and D005_01_inc move from open reading
to suite-beyond on the clauses above, and two rules ahead of the generic @context rule move
057_01_01 to 057_01_04 (clause 5.2.3, matched on the str-to-list message) and 037_10_02 (clauses
6.3.4 and 6.3.5, matched on the removed location) to suite-beyond. 010_04_01 and 031_01_01 are not
changed. Nothing in this run's directory is rewritten: its `fourway-*.json` and `fourway-*.md`
stay as they were scored, and the next gate is scored with the changed file, whose hash its
evidence records. Applied to this run's stored messages, the change moves exactly these 8 cases
in each suite (v1.8.1 open readings 10 to 2; develop 10 to 2); raw verdicts are untouched, and no
failure becomes a pass.

The develop suite is information. 82 of its 171 shared gaps and 2 of its 10 Scorpio-only passes
(019_34_02, 019_34_05, value-type queries) match no rule and are unreviewed. Until those, and a
review of each disposition against V1.9.1 for this run, are done, no parity statement is made.

## Inventory

#### v1.8.1: Scorpio-only passes (13)

| Test | Disposition on record | Antares Core raw message |
|---|---|---|
| 043_01_01 | suite-beyond: LdContextNotAvailable answered 504, as Table 6.3.2-1 maps it in both V1.8.1 and V1.9.1; th... | FAIL: HTTP status code comparison failed with (expected, actual) ->: 503 != 504 |
| 043_01_02 | suite-beyond: LdContextNotAvailable answered 504, as Table 6.3.2-1 maps it in both V1.8.1 and V1.9.1; th... | FAIL: HTTP status code comparison failed with (expected, actual) ->: 503 != 504 |
| 043_01_03 | suite-beyond: LdContextNotAvailable answered 504, as Table 6.3.2-1 maps it in both V1.8.1 and V1.9.1; th... | FAIL: HTTP status code comparison failed with (expected, actual) ->: 503 != 504 |
| 043_01_05 | suite-beyond: LdContextNotAvailable answered 504, as Table 6.3.2-1 maps it in both V1.8.1 and V1.9.1; th... | FAIL: HTTP status code comparison failed with (expected, actual) ->: 503 != 504 |
| 019_01_06 | suite-beyond: scopeQ conjunction sent without parentheses (/a;/b) | FAIL: HTTP status code comparison failed with (expected, actual) ->: 200 != 400 |
| 018_14_02 | suite-beyond: flat join with no linked entity: the suite expects a single object | FAIL: Type of root changed from dict to list and value changed from {'id': 'urn:ngsi-ld:Building:018-14', 'type': 'Building', 'locatedAt': {'type': 'Relatio... |
| 001_02_02 | suite-beyond: Create Entity with the body [] (an empty JSON array, the suite's empty.jsonld): the suite ... | FAIL: https://uri.etsi.org/ngsi-ld/errors/BadRequestData != https://uri.etsi.org/ngsi-ld/errors/InvalidRequest |
| 016_02_06 | suite-beyond: Modify temporal attribute instance with an empty attribute segment (/attrs//{instanceId}):... | FAIL: HTTP status code comparison failed with (expected, actual) ->: 405 != 400 |
| 028_07_02 | suite-beyond: LdContextNotAvailable answered 504, as Table 6.3.2-1 maps it in both V1.8.1 and V1.9.1; th... | FAIL: HTTP status code comparison failed with (expected, actual) ->: 503 != 504 |
| 046_05_01 | suite-beyond: subscription q percent-encoded inside the JSON payload | FAIL: Timeout: request was not received. |
| 046_07_03 | unreviewed: no rule matched | FAIL: Setup failed: HTTP status code comparison failed with (expected, actual) ->: 201 != 400 |
| 046_20 | unreviewed: no rule matched | FAIL: Parent suite setup failed: HTTP status code comparison failed with (expected, actual) ->: 201 != 400 |
| 050_02_01 | suite-beyond: Add @context with a valid JSON body that has no @context member: the suite expects Invalid... | FAIL: https://uri.etsi.org/ngsi-ld/errors/BadRequestData != https://uri.etsi.org/ngsi-ld/errors/InvalidRequest |

#### v1.8.1: shared gaps (110), by disposition on record

| Tests | Disposition | Clause | Count |
|---|---|---|---:|
| 021_15_01, 021_15_02, 021_15_03, 021_15_04, 021_15_05, 021_15_06, 021_15_07, 021_15_08, 021_16_01, 020_13_01, 020_13_02, 020_13_03, 020_13_04, 020_13_05, 020_13_06, 020_13_07, 020_13_08, 020_13_09, 020_13_10, 020_14_01, 020_14_02 | suite-beyond: temporal pagination assumes a default instance limit below 20 | 6.3.10 (the default limit is implementation specific) | 21 |
| 046_22_09_01, 046_22_09_02, 046_22_09_03, 046_22_10_01, 046_22_10_02, 046_22_10_03, 046_22_11_01, 046_22_11_02, 046_22_11_03 | suite-beyond: deleted attribute notified as the bare NGSI-LD Null where the suite expects an object with type and value | 5.8.6 ('only the name of the attribute as key and the URI urn:ngsi-ld:null as value shall ... | 9 |
| 019_13_01, 019_13_02, 019_16_01, 019_16_02, 018_10_01, 018_10_02, 018_13_01, 018_13_02 | suite-beyond: linked-entity retrieval: entity created with objectType, the v1.8.1 expectations omit it (develop includes it) | 4.5.23, Table 5.2.6-1 (objectType is a Relationship member) | 8 |
| 021_23_01, 021_23_03, 021_23_04, 021_23_05, 021_23_06, 021_23_07, 021_23_08, 021_23_09 | suite-beyond: temporal query ordered by a member other than id (attribute, createdAt, type, sub-property): Table 6.18.3.2-1 allows only the entity member ... | 4.23, Table 6.18.3.2-1 | 8 |
| 047_02_01, 047_04_01, 047_05_01, 047_06_01, 047_08_01, 047_09_01 | suite-beyond: csource subscription on Building never matches the Vehicle/OffStreetParking registration | 5.11.7, 5.12 | 6 |
| 020_17_01, 020_17_02, 020_17_03, 020_18_01, 020_18_02, 020_18_03 | suite-beyond: entity created through the Temporal API, attribute deleted through the Core API (404, no deletion instance) | 4.3.1 (Core API manages the current state, Temporal API the temporal evolution) | 6 |
| 057_01_01, 057_01_02, 057_01_03, 057_01_04, 037_10_02 | open-reading: response @context is [user context, core context] where the suite expects the user context as sent | 5.2.3 (an array with the user and the core @context) and 4.4 (the core @context is implici... | 5 |
| D011_02_red_02, D011_03_inc_02, D011_04_inc_02 | suite-beyond: distributed: a Link header sent with an application/ld+json body (400 is required) | 6.3.5 | 3 |
| 031_02_02, 041_03_01, 041_03_02 | suite-beyond: pagination Link header compared literally: @context link and type application/json for Accept */*, whitespace after ';' | 6.3.10 ('exactly equal to the media type resulting from the original request'), RFC 8288 s... | 3 |
| 033_11, 047_16_01, 047_16_03 | suite-beyond: suite reads the Location header case-sensitively; 033_11 then leaves its registration in the broker, which also matches 047_16's Vehicle sub... | - (RFC 9110 section 5.1, field names are case-insensitive) | 3 |
| 037_11_01, 037_11_02 | suite-beyond: CSR pagination expects three Building registrations where the fixtures have two | 5.5.9 | 2 |
| 020_19_01, 020_20_01 | suite-beyond: Scope removal through the core API on an entity created only through the temporal API, expected as a Scope instance with value [] and delete... | 5.6.5.4 ('If the NGSI-LD endpoint does not know about the target Entity ... ResourceNotFou... | 2 |
| 042_02_01, 042_03_01 | suite-beyond: delete csource subscription keyword raises on the expected 400/404 (v1.8.1 lacks expected_status=any) | 5.11.6 | 2 |
| 046_22_04, 046_22_08 | suite-beyond: deleted attribute in a normalized notification: the suite expects {type, value: urn:ngsi-ld:null} | 5.8.6 ('only the name of the attribute as key and the URI urn:ngsi-ld:null as value') | 2 |
| D011_01_aux, D010_01_aux | suite-beyond: distributed: auxiliary registration without operations, which registration refuses | 5.9.2.4 | 2 |
| D013_01_exc, D013_02_exc | suite-beyond: distributed: batch upsert expects the whole entity at an exclusive registration that claims only speed | 5.6.8.4 ('remove non-matching Attributes from the remaining Entities') | 2 |
| D003_01_exc, D003_02_exc | suite-beyond: distributed: fragment sent as application/json without a Link header, so its terms are core terms that the registration does not claim | 5.5.7, 6.3.5 | 2 |
| D013_01_red, D013_02_red | suite-beyond: distributed: the setup registers its second registration under the first one's id (409 AlreadyExists is correct) | 5.9.2.4 | 2 |
| 046_22_12, 046_22_13 | open-reading: entity deletion expected to fire an attributeDeleted-only subscription (V1.9.1 does not say that deleting an entity is an attribute deletion... | 5.8.6, Table 5.2.12-1 (notificationTrigger) | 2 |
| 028_06, 031_01_01 | suite-beyond: retrieved subscription carries jsonldContext and omits the default notificationTrigger (031_01_01's ignore list quotes the keys, so it never... | 5.8.1.4 ('the jsonldContext field shall be initialized'), Table 5.2.12-1 | 2 |
| 037_07_02 | suite-beyond: CSR geo-query with an invalid Polygon (no ring array, ring not closed) | 4.10, RFC 7946 section 3.1.6 | 1 |
| 037_07_01 | suite-beyond: CSR location fixture is a GeoJSON geometry, the expectation a GeoProperty | Table 5.2.9-1 (location is a GeoJSON Geometry) | 1 |
| 037_10_01 | suite-beyond: CSR query by id alone | 5.10.2.4 (BadRequestData, too wide query) | 1 |
| 054_02_02 | open-reading: PATCH or PUT on /entities without an id answered 405 | 5.6.17.4, 5.6.18.4 (BadRequestData) vs HTTP 405 for a method the collection does not have | 1 |
| 011_05_02 | suite-version: Update Attributes with a scope the entity lacks: V1.9.1 appends it (204), the v1.8.1 suite expects it reported as not updated (207) | 5.6.2.4 ('such Attribute shall be appended to the target Entity') | 1 |
| 010_04_01 | open-reading: UpdateResult attribute names compacted with the request @context, the suite expects expanded URIs | 5.2.18, 5.2.19 ('represented by their name') | 1 |
| 047_03_01 | suite-beyond: csource notification check indexes type[0] of a string type | 5.2.8 (type is String or String[]) | 1 |
| 039_01_01 | suite-beyond: csource subscription retrieved with status; the expectation is the request payload | Table 5.2.12-1 (status is provided by the system when querying a subscription) | 1 |
| D016_01_inc | suite-beyond: distributed: 'Should Contain' applied to a list of entities with an attribute name, which never holds | - | 1 |
| D016_01_red | suite-beyond: distributed: expects the query result of entities held only at redirect sources whose query the mock never answers | 4.3.6 | 1 |
| D005_01_inc | open-reading: distributed: inclusive Partial Attribute Update where the local default instance is absent (the fixture's speed has a datasetId): the local ... | 5.6.4.4 ('If the target Entity does not contain the target Attribute ... ResourceNotFound'... | 1 |
| D011_02_exc_02 | suite-beyond: distributed: queryBatch expected of a registration whose operations (redirectionOps) do not include it | 4.20, 4.3.6 | 1 |
| D001_01_inc | suite-beyond: distributed: registration without operations expected to take a create (the default is federationOps, which has none) | 4.20 ('the default set of operations matches the group defined as federationOps') | 1 |
| D004_01_inc | suite-beyond: distributed: the test evaluates an undefined variable ($payload) after the status check | - | 1 |
| D010_01_exc | suite-beyond: distributed: the test stubs one Context Source URL and counts requests to another | - | 1 |
| 021_25 | suite-beyond: local=true temporal query: the expectation lists only Vehicle 021-06-A, though 021-06-B's September 2020 instances also satisfy timerel=afte... | 5.7.4, 4.11 | 1 |
| 038_05_01 | suite-beyond: suite calls a keyword it does not import | - | 1 |
| 008_01_01 | suite-beyond: upsert of an existing temporal entity: the expectation assumes replaced instances | 5.6.11.4, 5.6.12.4 ('instance(s) shall be added') | 1 |

#### develop: Scorpio-only passes (10)

| Test | Disposition on record | Antares Core raw message |
|---|---|---|
| 019_34_02 | unreviewed: no rule matched | FAIL: 0 != 1 |
| 019_34_05 | unreviewed: no rule matched | FAIL: 0 != 1 |
| 018_14_02 | suite-beyond: flat join with no linked entity: the suite expects a single object | FAIL: Type of root changed from dict to list and value changed from {'id': 'urn:ngsi-ld:Building:018-14', 'type': 'Building', 'locatedAt': {'type': 'Relatio... |
| 020_13_10 | suite-beyond: temporal pagination assumes a default instance limit below 20 | FAIL: HTTP status code comparison failed with (expected, actual) ->: 400 != 200 |
| 020_14_01 | suite-beyond: temporal pagination assumes a default instance limit below 20 | FAIL: 59 != 30 |
| 001_02_02 | suite-beyond: Create Entity with the body [] (an empty JSON array, the suite's empty.jsonld): the suite ... | FAIL: https://uri.etsi.org/ngsi-ld/errors/BadRequestData != https://uri.etsi.org/ngsi-ld/errors/InvalidRequest |
| 016_02_06 | suite-beyond: Modify temporal attribute instance with an empty attribute segment (/attrs//{instanceId}):... | FAIL: HTTP status code comparison failed with (expected, actual) ->: 405 != 400 |
| 046_07_03 | unreviewed: no rule matched | FAIL: Setup failed: HTTP status code comparison failed with (expected, actual) ->: 201 != 400 |
| 046_20 | unreviewed: no rule matched | FAIL: Parent suite setup failed: HTTP status code comparison failed with (expected, actual) ->: 201 != 400 |
| 050_02_01 | suite-beyond: Add @context with a valid JSON body that has no @context member: the suite expects Invalid... | FAIL: https://uri.etsi.org/ngsi-ld/errors/BadRequestData != https://uri.etsi.org/ngsi-ld/errors/InvalidRequest |

#### develop: shared gaps (171), by disposition on record

| Tests | Disposition | Clause | Count |
|---|---|---|---:|
| 061_01_01, 061_01_02, 061_01_03, 061_01_04, 061_01_05, 061_01_06, 061_01_07, 061_01_08, 061_01_09, 061_01_10, 061_01_11, 061_01_12, 061_01_13, 061_01_14, 061_01_15, 061_01_16, 061_03_01, 061_03_02, 061_03_03, 061_04_01, 061_04_04, 061_04_05, 061_04_06, 019_02_08_05, 019_27_05, 062_01_01, 062_01_02, 062_02_01, 062_02_02, 062_02_03, and 52 more | unreviewed: no rule matched |  | 82 |
| 021_15_01, 021_15_02, 021_15_03, 021_15_04, 021_15_06, 021_15_08, 021_16_01, 020_13_01, 020_13_02, 020_13_03, 020_13_04, 020_13_06, 020_13_07, 020_13_08, 020_13_09 | suite-beyond: temporal pagination assumes a default instance limit below 20 | 6.3.10 (the default limit is implementation specific) | 15 |
| 046_22_09_01, 046_22_09_02, 046_22_09_03, 046_22_10_01, 046_22_10_02, 046_22_10_03, 046_22_11_01, 046_22_11_02, 046_22_11_03 | suite-beyond: deleted attribute notified as the bare NGSI-LD Null where the suite expects an object with type and value | 5.8.6 ('only the name of the attribute as key and the URI urn:ngsi-ld:null as value shall ... | 9 |
| 021_23_01, 021_23_03, 021_23_04, 021_23_05, 021_23_06, 021_23_07, 021_23_08, 021_23_09 | suite-beyond: temporal query ordered by a member other than id (attribute, createdAt, type, sub-property): Table 6.18.3.2-1 allows only the entity member ... | 4.23, Table 6.18.3.2-1 | 8 |
| 047_02_01, 047_04_01, 047_05_01, 047_06_01, 047_08_01, 047_09_01 | suite-beyond: csource subscription on Building never matches the Vehicle/OffStreetParking registration | 5.11.7, 5.12 | 6 |
| 020_17_01, 020_17_02, 020_17_03, 020_18_01, 020_18_02, 020_18_03 | suite-beyond: entity created through the Temporal API, attribute deleted through the Core API (404, no deletion instance) | 4.3.1 (Core API manages the current state, Temporal API the temporal evolution) | 6 |
| 057_01_01, 057_01_02, 057_01_03, 057_01_04, 037_10_02 | open-reading: response @context is [user context, core context] where the suite expects the user context as sent | 5.2.3 (an array with the user and the core @context) and 4.4 (the core @context is implici... | 5 |
| D011_02_red_02, D011_03_inc_02, D011_04_inc_02 | suite-beyond: distributed: a Link header sent with an application/ld+json body (400 is required) | 6.3.5 | 3 |
| 033_11, 047_16_01, 047_16_03 | suite-beyond: suite reads the Location header case-sensitively; 033_11 then leaves its registration in the broker, which also matches 047_16's Vehicle sub... | - (RFC 9110 section 5.1, field names are case-insensitive) | 3 |
| 037_11_01, 037_11_02 | suite-beyond: CSR pagination expects three Building registrations where the fixtures have two | 5.5.9 | 2 |
| 020_19_01, 020_20_01 | suite-beyond: Scope removal through the core API on an entity created only through the temporal API, expected as a Scope instance with value [] and delete... | 5.6.5.4 ('If the NGSI-LD endpoint does not know about the target Entity ... ResourceNotFou... | 2 |
| D011_01_aux, D010_01_aux | suite-beyond: distributed: auxiliary registration without operations, which registration refuses | 5.9.2.4 | 2 |
| D013_01_exc, D013_02_exc | suite-beyond: distributed: batch upsert expects the whole entity at an exclusive registration that claims only speed | 5.6.8.4 ('remove non-matching Attributes from the remaining Entities') | 2 |
| D003_01_exc, D003_02_exc | suite-beyond: distributed: fragment sent as application/json without a Link header, so its terms are core terms that the registration does not claim | 5.5.7, 6.3.5 | 2 |
| D013_01_red, D013_02_red | suite-beyond: distributed: the setup registers its second registration under the first one's id (409 AlreadyExists is correct) | 5.9.2.4 | 2 |
| 046_22_12, 046_22_13 | open-reading: entity deletion expected to fire an attributeDeleted-only subscription (V1.9.1 does not say that deleting an entity is an attribute deletion... | 5.8.6, Table 5.2.12-1 (notificationTrigger) | 2 |
| 031_02_02, 041_03_02 | suite-beyond: pagination Link header compared literally: @context link and type application/json for Accept */*, whitespace after ';' | 6.3.10 ('exactly equal to the media type resulting from the original request'), RFC 8288 s... | 2 |
| 037_07_02 | suite-beyond: CSR geo-query with an invalid Polygon (no ring array, ring not closed) | 4.10, RFC 7946 section 3.1.6 | 1 |
| 037_07_01 | suite-beyond: CSR location fixture is a GeoJSON geometry, the expectation a GeoProperty | Table 5.2.9-1 (location is a GeoJSON Geometry) | 1 |
| 037_10_01 | suite-beyond: CSR query by id alone | 5.10.2.4 (BadRequestData, too wide query) | 1 |
| 054_02_02 | open-reading: PATCH or PUT on /entities without an id answered 405 | 5.6.17.4, 5.6.18.4 (BadRequestData) vs HTTP 405 for a method the collection does not have | 1 |
| 011_05_02 | suite-version: Update Attributes with a scope the entity lacks: V1.9.1 appends it (204), the v1.8.1 suite expects it reported as not updated (207) | 5.6.2.4 ('such Attribute shall be appended to the target Entity') | 1 |
| 010_04_01 | open-reading: UpdateResult attribute names compacted with the request @context, the suite expects expanded URIs | 5.2.18, 5.2.19 ('represented by their name') | 1 |
| 047_03_01 | suite-beyond: csource notification check indexes type[0] of a string type | 5.2.8 (type is String or String[]) | 1 |
| 046_22_04 | suite-beyond: deleted attribute in a normalized notification: the suite expects {type, value: urn:ngsi-ld:null} | 5.8.6 ('only the name of the attribute as key and the URI urn:ngsi-ld:null as value') | 1 |
| D016_01_inc | suite-beyond: distributed: 'Should Contain' applied to a list of entities with an attribute name, which never holds | - | 1 |
| D016_01_red | suite-beyond: distributed: expects the query result of entities held only at redirect sources whose query the mock never answers | 4.3.6 | 1 |
| D005_01_inc | open-reading: distributed: inclusive Partial Attribute Update where the local default instance is absent (the fixture's speed has a datasetId): the local ... | 5.6.4.4 ('If the target Entity does not contain the target Attribute ... ResourceNotFound'... | 1 |
| D011_02_exc_02 | suite-beyond: distributed: queryBatch expected of a registration whose operations (redirectionOps) do not include it | 4.20, 4.3.6 | 1 |
| D001_01_inc | suite-beyond: distributed: registration without operations expected to take a create (the default is federationOps, which has none) | 4.20 ('the default set of operations matches the group defined as federationOps') | 1 |
| D004_01_inc | suite-beyond: distributed: the test evaluates an undefined variable ($payload) after the status check | - | 1 |
| D010_01_exc | suite-beyond: distributed: the test stubs one Context Source URL and counts requests to another | - | 1 |
| 021_25 | suite-beyond: local=true temporal query: the expectation lists only Vehicle 021-06-A, though 021-06-B's September 2020 instances also satisfy timerel=afte... | 5.7.4, 4.11 | 1 |
| 028_06 | suite-beyond: retrieved subscription carries jsonldContext and omits the default notificationTrigger (031_01_01's ignore list quotes the keys, so it never... | 5.8.1.4 ('the jsonldContext field shall be initialized'), Table 5.2.12-1 | 1 |
| 008_01_01 | suite-beyond: upsert of an existing temporal entity: the expectation assumes replaced instances | 5.6.11.4, 5.6.12.4 ('instance(s) shall be added') | 1 |
