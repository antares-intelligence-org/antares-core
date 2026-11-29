# Decision record: a subscription whose jsonldContext names a legacy core context (046_20)

Status: decided by Bo on 2026-11-20 and implemented after `759f8c7`. Option B: the silent
substitution is removed from subscriptions; see "Decision" below. There is no opt-in mode this
round, no equivalence check and no relabelling. Option D as proposed below, with its
equivalence-guarded label, is not adopted. A future explicit v1.8 profile would have to use its
pinned context and transformations, be tested separately, and answer a real compatibility need.
This record makes no conformance or parity claim, and the archived verdicts below are evidence,
not an oracle. 046_20 stays a raw failure until a correctly scoped rerun.

## Decision

**What is refused.** Antares Core now refuses, with BadRequestData (400), any write that would make
a subscription's notification @context name the core context of another NGSI-LD edition.

- Which writes: Create Subscription and Update Subscription (`/subscriptions`), and Create and
  Update Context Source Registration Subscription (`/csourceSubscriptions`), which use the same
  Subscription data type.
- Which contexts:
  - a `jsonldContext` that names another edition's core context;
  - on create without `jsonldContext`, the subscription's own @context, which clause 5.8.1.4
    makes the notification @context. This covers the body's `@context` as a string or as a list
    (also next to custom or inline contexts) and the Link header.
- Which IRIs: those at the ETSI core-context location with a version other than the broker's
  (`https://uri.etsi.org/ngsi-ld/v1/ngsi-ld-core-context-v<edition>.jsonld`, with `<edition>`
  other than 1.9). Recognition parses that exact location (`ld::core_reference`), so a context
  with the same file name on another host, or another file on the ETSI host, is an ordinary
  custom context and is processed as one.

**Why it is a 400.** Clauses 5.8.1.4 and 5.8.2.4 answer an invalid jsonldContext with
BadRequestData, and clause 4.4 puts the broker's core context implicitly last.

- For edition 1.8 the combination is shown to be invalid from frozen bytes: two `@protected`
  core contexts that define `attributeCount`, `attributeDetails` and `entityMap` differently.
- For other editions Antares Core holds no copy. It refuses them the same way rather than vouch
  for the combination. Whether those should be OperationNotSupported instead is noted below.

**Update now checks availability.** Update Subscription loads the `jsonldContext` it sets and
answers LdContextNotAvailable or BadRequestData, as clause 5.8.2.4 requires. Before this change
only creation did. The checks run in the clause 5.8.2.4 order: an unknown target (404) comes
first, then the fragment, then the context. The context is loaded outside the write lock, and
nothing is stored unless every check passes.

**`ngsildConformance`.** A write that sets it is checked:

- a value that is not `major.minor` (no leading zeros) is BadRequestData, for the Table 5.2.12-1
  restriction;
- `"1.9"`, the edition Antares Core produces, is accepted and needs no amendment;
- any other edition, older or newer, is OperationNotSupported (422). Clause 5.5.6 says "If the
  NGSI-LD endpoint is not capable of executing the requested operation, an error of type
  OperationNotSupported shall be raised", and the clause 4.3.6.8 amendment that clause 5.8.6
  requires is not implemented. The detail names clauses 5.8.6 and 4.3.6.8.

The text gives no softer path for subscriptions. Clause 4.3.6.8's "endeavour" and the Prefer and
Preference-Applied answer apply to context consumption requests and Context Sources, not to
notifications.

**What is unchanged.**

- The current core context, custom contexts, and wrappers that end with the current core
  context work as before. A custom document that embeds another edition's core context is still
  refused by processing it, as before.
- General JSON-LD ingestion is unchanged. A request @context that only names terms is read as
  every request's is, and a core reference of any version there is still the broker's core
  context. That includes a create that also sets `jsonldContext`, and every PATCH: a PATCH never
  changes the stored subscription @context.

**Stored subscriptions.** Records written by an earlier build are neither rewritten nor
purged.

- A record whose `jsonldContext` names the v1.8 core context keeps it, shows it on retrieval,
  and its notifications still use the v1.9 core context, as before. That is the old silent
  substitution, now confined to such records.
- A stored `ngsildConformance` of another edition is still not acted on.
- A PATCH that does not set those members succeeds and leaves them as they are.
- A PATCH that sets them is checked like a new write, so moving a record to the v1.9 core
  context or to `"1.9"` is how its owner ends the substitution.

**Tests.**
- `src/sub_editions.rs`: unit tests.
- `src/ld/mod.rs`: `core_references_name_the_current_edition_another_edition_or_none`.
- `src/http/subscription_edition_tests.rs`: create and update, every form, look-alikes,
  persistence, stored records, `ngsildConformance`, Context Source Registration Subscriptions.
- `src/http/notification_context_tests.rs`: delivered @context, now captured in process.
- `src/http/subscriptions.rs`: the creation test, whose v1.8 case now expects 400.

## The case

Test 046_20 of the ETSI suite (tag `v1.8.1`, commit `5c39851`; the develop fixture is the same)
creates a subscription with `"jsonldContext":
"https://uri.etsi.org/ngsi-ld/v1/ngsi-ld-core-context-v1.8.jsonld"` and `accept:
application/ld+json`, updates an entity's `name` (with a `datasetId`), and compares `data[0]` of
the notification, ignoring `id`, with an expectation whose `@context` is that v1.8 URL.

The archived raw evidence (run `09f66b9`, Robot `output.xml`, read only) shows:

- Antares Core fails on one difference only, in both suites: `data[0]['@context']` is
  `["...core-context-v1.9.jsonld"]` where the v1.8 URL is expected. Every other member of
  `data[0]` matches.
- Scorpio 6.0.2 passes both suites. It sends `data[0]['@context']` as `["...v1.8.jsonld"]` (an
  array; the suite's comparison accepted it) and no top-level `@context`. Outside `@context`, its
  `data[0]` has the same members and values as Antares Core's.

Because the two bodies are the same apart from the label, this payload cannot show whether
Scorpio compacted with the v1.8 core context or compacted with another core and wrote the v1.8
label. Its pass is not evidence either way.

## Primary text

V1.8.1 (2024-03) and V1.9.1 (2025-07) read the same on every point below except the last.

- Clause 4.4 (both): the core @context is "implicitly present", "protected", and is treated
  "as if it were in the last position of the @context array". Each edition names exactly one
  core context: `...-v1.8.jsonld` in V1.8.1, `...-v1.9.jsonld` in V1.9.1. Neither says what a
  broker does with the other edition's core context.
- Table 5.2.12-1 and clause 5.8.1.4 (both): jsonldContext is "the JSON-LD @context to be used
  when sending a notification"; a referenced @context that "is invalid" is BadRequestData at
  creation.
- Clause 5.8.6 (both): "The @context to be used is the one specified in the jsonldContext
  field".
- Clause 6.3.8 (V1.9.1): the HTTP binding of notifications. It defines no warning or
  disclosure for a context the broker did not use. `NGSILD-Warning` (clause 6.3.17) is defined
  for distributed GET operations on `/entities` only.
- V1.9.1 only: Table 5.2.12-1 adds `ngsildConformance` ("major.minor"; "the notification shall
  undergo a backwards compatibility operation as defined by clause 4.3.6.8 and be amended to
  conform to the supplied version"), repeated in clause 5.8.6. Clause 4.3.6.8 and Tables
  4.3.6.8-1 to 4.3.6.8-3 give payload fallbacks by version (for example `valueType`, introduced
  in 1.9: "Remove attribute from payload"). They say nothing about which core @context the
  amended payload carries. V1.8.1 has no `ngsildConformance`.

## The two frozen core contexts

The v1.8 bytes are `conformance/fixtures/etsi-contexts/ngsi-ld-core-context-v1.8.jsonld`
(SHA-256 `4ac48e7d...6cca`) and the v1.9 bytes `contexts/ngsi-ld-core-context-v1.9.jsonld`
(`b076a0ea...34c4`). Compared term by term with a standalone script (plain JSON, no JSON-LD
library, no network):

- Both declare `@version` 1.1, `@protected` true and the same `@vocab`
  (`https://uri.etsi.org/ngsi-ld/default-context/`).
- 179 terms are shared. Three are defined differently: `attributeCount`, `attributeDetails`
  and `entityMap`. That is why `[v1.8, v1.9]` and `[v1.9, v1.8]` fail as protected term
  redefinitions (`src/ld/core_version_check.rs`).
- 30 terms exist only in v1.9, among them `valueType`, `objectLists`, `jsonldContext`,
  `ngsildConformance`, `orderBy`, `ordering`, `collation` and the Snapshot and aggregation terms.
  A v1.8 reader expands each of these keys through `@vocab` instead.
- 2 terms exist only in v1.8: `geometryProperty`, and `objectsLists`, which v1.9 renamed
  `objectLists`.
- 37 IRIs differ in their candidate terms or definitions, all among the above (plus
  `rdf:langString`). The notification envelope and ordinary entity members (`Property`,
  `GeoProperty`, `LanguageProperty`, `ListRelationship`, `value`, `object`, `objectList`,
  `languageMap`, `datasetId`, `observedAt`, `unitCode`, `expiresAt`) are defined identically.

So a body compacted with the v1.9 core context means the same under a v1.8 label exactly when
it uses none of the differing terms. 046_20's payload uses none, which is why the existing
argument that "a v1.8 label changes v1.9-only terms" is true in general but does not apply to
that test's data.

## Three questions that the test mixes

**Wire truthfulness.** Does the `@context` of a notification name the context the body was
compacted with, or one proven to read the same for that body? Antares Core today: yes, it compacts
with v1.9 and says v1.9. A v1.8 label over v1.9 compaction is truthful only for bodies without
the differing terms.

**Subscription-time contract.** Does the subscriber learn, when subscribing, that it will not
get the context it named? Antares Core today: no. Creation answers 201 with no warning, the stored
subscription returns the v1.8 URL, and only each notification's `@context` shows the
substitution (`src/http/notification_context_tests.rs`).

**Spec-version compatibility.** Does the subscriber get a payload that conforms to an earlier
edition? V1.9.1's mechanism for this is `ngsildConformance`, not jsonldContext. Antares Core today
stores a subscription's `ngsildConformance` and does not act on it: no code reads it when
notifying. That is a separate silent ignore, recorded here and not changed.

## Options

**A. Keep the substitution (today).** `Ld::context` drops a core reference of any version from a
user context (`src/ld/mod.rs`, `is_core_context`), so a v1.8 jsonldContext becomes the v1.9 core
context. Truthful on the wire, silent at subscription time, no version compatibility. 046_20
keeps failing on the label.

**B. Explicit refusal.** Answer a jsonldContext that names a core context other than the
broker's with BadRequestData at creation. The literal reading supports it: the @context "to be
used" with the core context implicitly last is `[v1.8, v1.9]`, which JSON-LD 1.1 rejects, and
clause 5.8.1.4 makes an invalid jsonldContext BadRequestData. The detail would say how to
proceed: omit jsonldContext, name the v1.9 core context, or use `ngsildConformance` once it is
supported. This never lies and makes the contract explicit. It also refuses clients that send
the v1.8 URL only out of habit, and 046_20 then fails at creation instead of on the label.
Requests that carry a v1.8 core Link header would keep their current handling, which is input
and not a promise about output.

**C. Disclosure.** Accept, and tell the subscriber. The text gives no subscription-time
channel: `NGSILD-Warning` is scoped to distributed GETs, and rewriting the stored jsonldContext
to the v1.9 URL would alter the client's own field, which clause 5.8.1.4 initializes only when
it is absent. Disclosure could only be documentation and logs. That is honest but does not
resolve the mismatch.

**D. An explicit, scoped compatibility mode.** It is off by default and turned on deliberately,
either by a deployment setting naming the legacy core versions it honours or by
`ngsildConformance` on the subscription. For a jsonldContext that is exactly a supported legacy
core context, Antares Core would:

1. amend the payload to that edition with the clause 4.3.6.8 fallbacks (for 1.8, remove
   `valueType` and `expiresAt` on attributes and the other 1.9 members the tables list);
2. compact with the core context;
3. check that every key and term value in the body is defined identically in both core
   versions, then label it with the legacy core URL;
4. never send a body that fails the check under the legacy label. It is reported as a failed
   notification with the reason.

The legacy core document would be vendored frozen bytes, hash-pinned, and never fetched. Under
that mode 046_20's body would be labelled v1.8 truthfully. Without the mode, B or A applies.

## Recommendation

Make D the target and B the default without it. D is the only option that gives a v1.8
subscriber what it asked for without a label that misstates the body, and it uses the
mechanism V1.9.1 actually defines for older editions (`ngsildConformance`, clause 4.3.6.8)
instead of inferring a version from a URL. B is the honest default when the mode is off,
because A keeps the subscription-time contract silent and C has no channel in the text.

The `ngsildConformance` silent ignore should be settled together with this: either implement
the clause 4.3.6.8 amendment or refuse the member with OperationNotSupported until it is
implemented.

Bo decided B for this round (see "Decision" above). D is not adopted in this form.

## Remaining clause-level decisions for Bo

Settled on 2026-11-20:
- a jsonldContext naming another edition's core context is refused (B), not aliased (A);
- no label may name a context other than the one used for compaction (no D-style relabelling);
- `ngsildConformance` is checked: 400 when malformed, 422 for an edition other than 1.9.

Still open:

1. Editions other than 1.8 (clauses 5.8.1.4, 5.8.2.4, 5.5.6): they are refused with
   BadRequestData by policy, without bytes to show the combination invalid. OperationNotSupported
   would be the alternative.
2. The unversioned core name (`.../ngsi-ld-core-context.jsonld`) names no edition and is still
   read as the broker's core context, including as a jsonldContext.
3. Request contexts that only name terms (clauses 4.4, 5.5.7) still alias a core reference of
   any version, for subscriptions and every other operation. That is general ingestion, left
   unchanged in this pass.
4. Stored records with another edition's jsonldContext or `ngsildConformance`: leave them as
   they are (today), report them, or refuse their notifications. Nothing is rewritten or
   purged without a decision.
5. A future explicit v1.8 profile: only on a real compatibility need, using the pinned v1.8
   context and the clause 4.3.6.8 transformations, with its own tests.

## Test and evidence plan (offline)

Every case below is synthetic and offline: no request to any endpoint, no DNS, no external
JSON-LD loading, no listener, and no change to forwarding guards. Contexts are inserted into
the in-memory loader from frozen bytes, and notification capture uses the in-process delivery
recorder (`src/delivery_capture.rs`) instead of a socket.

**Independent check of the contexts (done for this record).** A standalone Python script
(standard library only) read both frozen core contexts and produced the term and IRI
differences above. A second script decided, for hand-written compacted bodies, whether the v1.9
and v1.8 labels read the same, modelling the core context as last and a user term as replaced
by a core term of the same name. Results:

| Synthetic body | v1.8 label reads the same? |
|---|---|
| Kiosk with a Property (`datasetId`, `observedAt`) and a GeoProperty | yes |
| Kiosk with a Property carrying `valueType` | no: v1.9 core `ngsi-ld:hasValueType`, v1.8 `@vocab` |
| Kiosk whose subscriber context defines `valueType` itself | no: the v1.8 label gives the subscriber's IRI, v1.9 the core one |
| Kiosk with a ListRelationship (`objectList`) | yes |
| Kiosk with a LanguageProperty (`languageMap`) | yes |
| A Notification envelope (`subscriptionId`, `notifiedAt`, `triggerReason`, `data`) | yes |

This is a model of term definitions, not a JSON-LD processor. It complements the existing
processor-based evidence in `src/ld/core_version_check.rs`, which was rerun for this record
(4 passed, offline).

**For any implemented option.** Use three subscriber cases with their own identifiers and values,
none taken from the suite:

1. Custom context: a context mapping a made-up term to an `example.invalid` IRI. Expect that
   term in the body and `[custom, v1.9]` as `@context`, unchanged under every option.
2. Legacy core: jsonldContext naming the frozen v1.8 core context, with one body free of the
   differing terms and one carrying `valueType`.
   - A: v1.9 label on both.
   - B: 400 at creation, nothing stored.
   - D: amended body without `valueType`, v1.8 label, and the check passes on both.
   - D with the check forced to fail (a body using `objectLists`): no notification under the
     v1.8 label.
3. Current core: jsonldContext naming the v1.9 core context. Expect `[v1.9]` under every option.

For every case, assert the stored subscription as retrieved, the creation status, and that
expanding the received body with exactly the `@context` it carries (frozen bytes, in-memory
loader) yields the same expanded graph as the broker's stored entity.

**Not run.** No fresh paired gate, no ETSI suite run, and no rerun of 046_20 for this record.
The archived verdicts and the raw evidence are unchanged.
