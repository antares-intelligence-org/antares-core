# Compatibility with Scorpio and NGSI-LD

This page summarises what the comparison harness (`compare/`) has actually tested, where
Antares Core and Scorpio agree, where and why they differ, and what Antares Core does not implement.
It is evidence from a fixed set of requests, not a claim of full NGSI-LD conformance. ETSI's conformance suite results are in `docs/CONFORMANCE.md`.

## What was tested

`compare/compare.py` sends the same requests (134 compared steps in 9 areas, plus 38 temporal
steps when Antares Core uses the SQLite store) to Scorpio and Antares Core
and compares status codes, the relevant headers (Content-Type, every Link value,
NGSILD-Results-Count, Location), payloads, and the notifications each broker delivers to a
local sink. Every raw response is kept in `raw.json`, and `report.md` lists every step.

Reference versions: Scorpio `scorpiobroker/all-in-one-runner:java-6.0.2` (digest
`sha256:eade45746bd7…`) with `postgis/postgis:16-3.4`, against ETSI GS CIM 009 V1.9.1
(2025-07) and the v1.9 core context.

The results below, from 2026-11-18 and 2026-11-19, are a historical record of builds made before v0.1. They were not rerun for v0.1 and describe those builds; what v0.1 implements is described in the sections that follow and summarised under "Not implemented in Antares Core".

Results on 2026-11-18:

| Host | Runs | Match | Known difference | Order only | Unexpected |
|---|---:|---:|---:|---:|---:|
| host A (Intel i7-4870HQ laptop, 4 cores, Linux) | 1 | 84 | 37 | 14 | 0 |
| host B (AMD EPYC, 4 vCPU, shared KVM guest) | 3 | 84 to 87 | 37 | 11 to 14 | 0 |

With the SQLite store (`ANTARES_STORE=sqlite`), host A, against one Scorpio instance in one
session, alternating stores with the same Antares Core build:

| Antares Core store | Runs | Match | Known difference | Order only | Unexpected |
|---|---:|---:|---:|---:|---:|
| SQLite, flush | 1 | 91 | 37 | 7 | 0 |
| SQLite, fsync | 1 | 80 | 36 | 19 | 0 |
| memory | 2 | 80 to 83 | 36 | 16 to 19 | 0 |

The split between match, known, and order only moves from run to run with Scorpio's ordering
of equal sort keys, not with the Antares Core store; neither store produced an unexpected
difference.

With the temporal API (SQLite store, which adds 38 temporal steps; the memory store skips them),
later the same day on host A (the last two runs with commit `3d4f067`, the build that adds it):

| Antares Core store | Runs | Compared steps | Match | Known difference | Order only | Unexpected |
|---|---:|---:|---:|---:|---:|---:|
| SQLite, fsync | 4 | 172 | 112 to 114 | 46 | 12 to 14 | 0 |
| memory | 2 | 134 | 81 | 35 | 18 | 0 |

Of the 38 temporal steps, 27 match and 11 are known differences, listed under "Temporal API"
below.

After the first ETSI fix batch (commit `01c4d81`, 2026-11-19), one run on host A with the SQLite
store in fsync mode compared 178 steps (the observation-vs-entry case below adds six): 108 match,
55 are known differences, 15 differ only in order, and none is unexpected. The nine new known
differences come from two fixes: Antares Core now returns a temporal attribute with one instance
as a one-item array (8 steps), and answers a too wide query with BadRequestData where Scorpio
answers InvalidRequest (1 step). Both are listed below.

Earlier builds of the same day were run nine more times on these hosts with the same outcome,
except for one run on host B in which Scorpio's pagination produced a duplicate (see the
pagination defect below). Three of the 37 known differences were the `pick`, `orderBy`, and
`scopeQ` requests, which those builds answered with 501 because they did not implement them then. All three have been implemented since (`docs/UNSUPPORTED.md`, "The list").

Areas covered: entity create, retrieve, delete, and representations (normalized, keyValues,
sysAttrs, attrs projection, `application/ld+json`, content negotiation errors); user `@context`
in the body and in the `Link` header, including one that is fetched remotely; attribute append,
update, partial update, replace, and delete, including `datasetId` multi-instance attributes;
merge and replace of whole entities including NGSI-LD Null (which is never a datasetId: an
instance whose datasetId is `urn:ngsi-ld:null` is BadRequestData); value fidelity (numbers, strings,
DateTime, arrays, objects, GeoJSON, LanguageProperty, VocabProperty, ListProperty,
JsonProperty); queries by id, id list, idPattern, type expressions, attrs, q (numeric, string,
DateTime, OR, AND, parentheses, ranges, patterns, existence), and POST query; geo-queries (near
with min/max distance, within, intersects, POST geoQ); pagination (limit, offset, count, Link
traversal with and without filters, boundaries, malformed and overflowing values); batch create,
upsert, update, merge, and delete with partial failures; the subscription lifecycle and
notification delivery (normalized and keyValues, q filters, watched attributes); type and
attribute discovery in an isolated tenant; tenant isolation; and, with the SQLite store, the
temporal API (below).

"Order only" means both brokers returned the same items in a different order where the
specification does not define one. Without `orderBy`, Antares Core returns query results in creation
order, every time. Scorpio's order varies between runs (see below), which is why that column moves.

A deleted attribute is notified as `"name": "urn:ngsi-ld:null"` only when nothing more is needed
(clause 5.8.6). When some of its instances survive the write, the key holds the survivors and
each deleted instance, default or datasetId, as an object whose value, object or languageMap is
NGSI-LD Null; the same object is used for a datasetId, with `sysAttrs` (adding `createdAt`,
`modifiedAt` and `deletedAt`) and with `showChanges`. Only instances of the subscription's
`datasetId` member are notified, deleted ones included (Table 5.2.12-1).

With `notification.showChanges` (clause 5.2.14.1), each instance that a write modified or deleted
carries its value from before the write as `previousValue`, `previousObject`,
`previousLanguageMap`, `previousJson`, `previousVocab`, `previousValueList` or
`previousObjectList`, matched by datasetId; an instance the write left unchanged, such as the
sibling of a deleted instance, carries none. Every attribute of a deleted entity is notified as
deleted with its previous value. A subscription with `showChanges` and the keyValues format is
BadRequestData.

The simplified (keyValues) representation follows clause 4.5.4: a LanguageProperty, VocabProperty
or JsonProperty is `{"languageMap": ...}`, `{"vocab": ...}` or `{"json": ...}`, and an attribute
with several instances is `{"dataset": {"@none": ..., "<datasetId>": ...}}`. In a keyValues
notification, an instance the write deleted appears in that map as `urn:ngsi-ld:null` (clause 5.8.6).

The concise representation (clauses 4.5.2.3, 4.5.3.3, 4.5.18.3, 4.5.20.3, 4.5.21.3, 4.5.22.3,
4.5.24.3 and 4.7.3) is accepted in every entity write (create, append, update, merge, replace,
the batch operations, Partial Attribute Update, and the temporal append and instance update) and
returned for `format=concise`, `options=concise` and the `concise` notification format. Input is
turned into the normalized representation before JSON-LD expansion: an attribute with a `type` is
normalized as a whole, sub-attributes included, as clause 4.5.2.3 says; otherwise the type is
inferred from its one value member (`value`, `object`, `objectList`, `valueList`, `languageMap`,
`vocab`, `json`), GeoProperty when the value is a GeoJSON geometry, and anything else is a
Property value. A GeoJSON geometry given directly is a GeoProperty value (clause 4.7.3). An array
is several instances when each item is an object with a type or a value member, and otherwise one
Property value. A Partial Attribute Update fragment keeps its own members (the stored attribute
supplies the type) and only its sub-attributes are normalized; a Replace Attribute payload is the
whole new attribute and is normalized like any other. With `Accept: application/geo+json`, a
concise GeoProperty without sub-attributes, which is the geometry itself, is the Feature's geometry. A payload with two value members
is rejected as before. Payloads forwarded to Context Sources are sent normalized, the
representation every source supports (clause 4.3.6.1).

On output the type is left out where those rules infer it back, a Property or GeoProperty with
nothing but its value is that value, and a ListRelationship's objects are URIs. Two choices keep
the representation lossless where the shortest form would not be. A Property whose value is a
GeoJSON geometry keeps `"type": "Property"`, since without it clause 4.7.3 makes it a
GeoProperty; and a value that would be read back as an attribute or as several instances (an
object with a type or value member, an array holding objects) stays under `value`, as do all
instances of a multi-attribute. ListProperty and ListRelationship are `{"valueList": [...]}` and
`{"objectList": [...]}` as clauses 4.5.21.3 and 4.5.22.3 and the Annex C.2.2 example show; the
Annex C.2.2 bullets ("represented directly by the array") would make a ListProperty read back as
a Property with an array value, so they are not followed. In notifications the previous values
and deleted instances (clause 5.8.6) are added before the entity is made concise, so they keep
their members (`previousValue`, `{"languageMap": {"@none": "urn:ngsi-ld:null"}}` and so on). The
temporal API's formats (Table 6.3.12-1) do not include concise, so temporal evolutions are
returned normalized, temporalValues or aggregatedValues only.

A subscription with `timeInterval` (clause 5.11) is not notified on changes: once the interval has
elapsed since its last notification (or its creation), it is notified with every subscribed
entity that matches its query, geoquery and Scope query, up to `ANTARES_MAX_LIMIT` entities, and
when none matches nothing is sent and it is looked at again one interval later. The schedule is
checked every second. With `throttling`, a notification within that many seconds of the previous
one is not sent (it is dropped, not delayed); the period is kept in memory, so it starts afresh
after a restart.

Query Subscriptions lists subscriptions in identifier order, on both stores and after a restart,
so pages of an unchanged set are stable; clauses 5.8.4.4 and 5.5.9 name no order, and the ETSI
test 031_01_01 assumes creation order (`docs/GATE_3C39B2A.md`).

A subscription keeps its entity types, watchedAttributes and notification.attributes as written,
with the @context they were written in. Retrieve and Query Subscriptions compact those names with
the request's @context, so a name the request's @context does not define is given as its full IRI
rather than as a term the core @context would read differently; an Update Subscription fragment
written with another @context is turned into the subscription's own (clause 5.5.7).

The @context a subscription is written in is processed when the subscription is created, which is
refused if that fails. An inline one is served at its `/jsonldContexts` URL as sent, followed by the
core @context, also after the same release reopens a data file that it created; other data files are
outside this description. A client may delete that entry. It is served again when the subscription is
next used without error, or after a restart. The catalog serves these bytes (clause 5.13.1): an entry
does not say that the documents its @context names are still held. When they are not, reading the
subscription answers an error and it sends no notification. Custom @contexts in Context Source
Registration Subscriptions are not verified (`docs/KNOWN_ISSUES.md`, KI-4), and neither is the loading
of remote @contexts: the context checks run with `ANTARES_REMOTE_CONTEXTS=false`, while the default is
`true`.

An `application/ld+json` notification carries the @context on the Notification and on each Entity
in `data`, since clause 5.2.3 makes it a member of every NGSI-LD Entity encoded as JSON-LD (Table
5.3.1-1 likewise places it in a FeatureCollection `data`).

## Categories of known differences

Every known difference carries one of four labels, with the clause that decides it:

| Category | Meaning |
|---|---|
| spec | the specification decides; the note names the side that deviates |
| compat | the specification is silent or ambiguous; the brokers chose differently |
| resource | an operational limit; Antares Core makes it configuration (`docs/CONFIGURATION.md`) |
| defect | a bug or unimplemented behaviour; the note names the side |

## Where Scorpio deviates from the specification

These are the cases where the harness shows Scorpio 6.0.2 doing something the specification
rules out. Antares Core follows the specification in each.

| Clause | Scorpio behaviour | Antares Core |
|---|---|---|
| 6.3.4 | a GET without an `Accept` header is answered 406; the spec says to assume `application/json` | 200 as JSON |
| 6.3.4 | a 406 body is ProblemDetails; the spec says it lists the available representations | the list |
| JSON-LD 1.1 API | sends two `rel=json-ld#context` Link headers (user and core context); a JSON-LD processor must reject that | one Link header |
| 5.6.3.4, 5.6.3.5 | append with `noOverwrite` reports 204 even when an attribute was not appended | 207 with `notUpdated` |
| 5.6.4.4 | partial update of a missing attribute creates it (204); the spec requires `ResourceNotFound` | 404 |
| 5.6.5.3 | delete of one attribute instance by `datasetId` answers 404 for an instance Scorpio itself lists | deletes it |
| 4.9 | `q` ranges (`a==1..2`) and patterns (`a~=regex`) fail with a jsonpath syntax error | evaluated |
| 5.7.2.4 | `type=Car&q=a\|b` returns entities of other types matching the second operand (the type selection is lost for a top-level OR); `q=(a\|b)` is correct | type selection kept |
| 6.3.10, 5.5.9.1 | pagination Link `type` is always `application/ld+json`; `next` is sent on the last page; `q` is left unencoded in link targets (not a valid URI) | request media type, no `next` on the last page, encoded targets |
| Table 6.3.10-1 | `limit=0` without `count=true` is accepted | 400 |
| 5.6.9.4 | batch update of an unknown entity reports `InvalidRequest` and omits the success array | 207 with `ResourceNotFound` for that entity |
| 5.7.2.4 | a too wide query (no type, attrs, `q` or geo-query) answers `InvalidRequest`; the spec requires `BadRequestData`. The ETSI suite also shows Scorpio accepting a query with an id list only (019_03_05) | `BadRequestData` (since `01c4d81`) |
| 5.2.14 | `notification.attributes` with one element comes back as a bare string | an array |
| 5.2.14 | an entity-creation notification for a subscription without `attributes` carries only the attributes of another subscription on the same type | all attributes |

## Scorpio defects that are not specification questions

An empty query page is answered 200 with no body and no Content-Type, where clients expect `[]`
(6.4.3.2). A non-numeric or overflowing `limit` is answered 405 MethodNotAllowed instead of 400
InvalidRequest.

Scorpio orders query results only by `createdAt` (its query builder appends
`ORDER BY createdAt` with no tie-breaker). Entities created in one batch share millisecond
timestamps, so PostgreSQL may order those ties differently for each `limit`/`offset` page. In one
of five full harness runs on host B, following `next` links over seven unchanged entities with
`limit=2` returned one entity twice and never returned another. Clause 5.5.9.1 allows pages to
shift only when the result set changes between requests. The harness marks this step as a known
Scorpio defect; it is intermittent and was not reproduced in 20 direct traversals or on
host A. Antares Core orders by a unique creation sequence, so its pages cannot overlap.

## Choices where the specification is open

Replace Attribute (5.6.19) is described as taking an "Attribute Fragment" in the operation
clause, while the HTTP binding figure shows an Entity Fragment (`{"brandName": {...}}`). Scorpio
accepts only the second form; Antares Core accepts both.

Discovery responses (`/types`, `/attributes`) name types and attributes by IRI. Scorpio returns
compact IRIs such as `ngsi-ld:default-context/Vehicle`, Antares Core returns full IRIs; both expand
to the same IRI.

A subscription's `jsonldContext` points to Scorpio's own served copy of the core context, and to
the ETSI core context URL in Antares Core.

An `offset` past the end of the result set returns an empty page from both; they differ only in
the empty-page body described above.

Unencoded `<`, `>` and `"` in a query string (for example `q=speed>40` typed into curl) are
rejected by Antares Core's HTTP layer (the `http` crate's URI parser, used by `hyper`) with an
empty 400, before the request reaches the broker. Scorpio accepts them. The specification
requires clients to percent-encode reserved characters (clause 4.9, "URI-encoding
(percent-encoding) is required if the query string contains reserved characters"), so this is
within the specification, but it is a usability gap for hand-written requests. `|`, `[`, `]`,
`{`, `}` and `^` are accepted unencoded. The harness always encodes, so it does not exercise
this.

A URL parameter that the operation does not define is refused with InvalidRequest (clause
6.3.20, which says "should") on Create Entity, Query Entities, Create Subscription, Create or
Update Temporal Evolution, Query Temporal Evolution, Query Subscriptions and Retrieve Available
Entity Types. Scorpio does the same on the first five and ignores unknown parameters on the last
two. The accepted names are the operation's table in clause 6
plus `local` (clause 6.3.18). A parameter the specification defines but Antares Core does not
implement is answered 422 OperationNotSupported instead. Other operations still ignore unknown
parameters.

GeoJSON (`Accept: application/geo+json`, clauses 4.5.16, 4.5.17, 6.3.15) is produced by Retrieve
Entity and Query Entities (GET and POST) and by notifications whose `endpoint.accept` asks for
it; every other operation answers 406. The geometry is `geometryProperty` (default `location`),
its default instance unless a datasetId is selected; a notification always uses `location`.
`Prefer: body=json` moves the @context to a Link header (for a notification, a `Prefer` key in
`receiverInfo`).

Query Context Source Registrations returns each matching registration whole; clause 5.10.2.5
says implementations should return only the matching RegistrationInfo elements, and the ETSI
suite expects the whole registration. Context Source Notifications do carry only the matching
elements, as clause 5.11.7 says they should.

Registration subscriptions (clause 5.11) leave several points open, and Antares Core settles them
this way. The watched attributes and the notification attributes are matched together: a
registration matches when its information offers any of them, or offers no attribute names.
Without `timeInterval`, the notification on subscription and after an update is sent only when
some registration matches, so that a receiver is not sent an empty notification with the
`newlyMatching` reason. With `timeInterval`, every period is notified, empty or not, because
clause 5.11.7 asks for notifications regardless of changes; the reason is `newlyMatching`, the
only one of Table 5.3.3 that fits a full list. Notifications of `noLongerMatching` carry the
registration as it now is (as it was, when deleted).

Retrieve Entity and Query Entities (GET and POST) are forwarded to the Context Sources whose
registrations match the request (clause 5.12) and offer `retrieveEntity`, `queryEntity` or
`queryBatch` (clause 4.20), in that order of preference: a source that offers only `queryBatch`
is asked with a batch query. The forwarded request is narrowed to what the registration offers
(its entity ids, types and attributes), carries the requester's @context in a Link header, the
registration's `tenant` and `contextSourceInfo`, and a Via header naming this broker by the
authority of `ANTARES_BASE_URL`. Returned entities are merged as clause 4.5.5 says: by datasetId,
the most recent `observedAt`, then `modifiedAt`, wins; auxiliary sources only fill attributes
nothing else provided. Without EntityMaps, a distributed query asks each source for `offset +
limit` entities and pages the merged list (local entities first), so its count is the local count
plus the remote-only entities seen. A source that fails, times out
(`ANTARES_FORWARD_TIMEOUT_MS`) or answers with something that is not NGSI-LD is left out, and the
answer names it in an `NGSILD-Warning` header (clause 6.3.17): 199 for no answer in time or a
registration loop, 299 for an error answer other than 404, 111 for a payload that is not valid
NGSI-LD, which is rejected whole. The header holds one comma-separated warning list (IETF RFC 7234,
section 5.5) with this broker as the warn-agent; responses are not cached, so 110 is never sent.

Create Entity, Update Attributes, Append Attributes, Partial Attribute Update, Delete Attribute,
Delete Entity, Merge Entity, Replace Entity and Replace Attribute are forwarded as clauses 5.6.1.4
to 5.6.6.4 and 5.6.17.4 to 5.6.19.4 describe. Exclusive and redirect registrations claim the
attributes they register (the whole entity when they register none); claimed attributes go to the
registered endpoint and are not stored locally, and inclusive registrations receive what remains,
which is also stored locally. Auxiliary registrations take no writes. A registration takes part
only through the RegistrationInfo elements, and within them the EntityInfo elements, that offer the
entity by its id (or idPattern) and one of its types; attributes it registers for other entities
are not claimed. Clause 4.3.6.1 says a forwarded request carries no types the registration does
not offer, so an entity payload (Create, Merge and Replace Entity, the batch operations) sent to a
registration whose matching elements all name entity types carries only those of the entity's
types; a registration with an element that names no entities receives every type. The local entity
keeps all its types. A claiming registration that
does not accept the operation makes its part fail with Conflict; for Delete Entity, which the
ETSI suite (D002_02_exc) expects to succeed locally in that case, such a registration takes no
part. Partial success is 207 with a BatchOperationResult (Create Entity, Delete Entity) or an
UpdateResult (the attribute operations, Merge and Replace). Replace Entity replaces the local entity
with the attributes no exclusive or redirect registration claims, and Update Attribute and Replace
Attribute send their payload unchanged. A source answering 207 is read as its UpdateResult: the
attributes it did not update are reported as not updated. Data an exclusive or redirect
registration claims may be held at only one of the places asked, so its absence there (404) is
not reported; with inclusive registrations the data is expected both locally and at the source,
so a 404 from either is a failed part and the answer is 207 (the ETSI suite reads clause 4.3.6 the
same way in D002_02_01_inc, D002_02_02_inc and D004_01_inc). When every part fails with more than
one error, the answer is 207 with an empty `success` list, since one ProblemDetails cannot hold
them. A failed forward is 502 Bad Gateway, 504 Gateway Timeout or 404 Not Found
(clause 6.3.17); a request whose Via header already names this broker is 508 Loop Detected. These
three have no NGSI-LD error type, so their ProblemDetails type is `about:blank` (IETF RFC 9457).
The batch operations (clauses 5.6.7.4 to 5.6.10.4, 5.6.20.4) send each matching registration one
batch request with the parts of the entities it is concerned with, or, when it does not accept the
batch operation, one single-entity request per entity (Create Entity; Create then Replace Entity or
Update Attributes for upsert; Update or Append Attributes; Merge Entity; Delete Entity). Errors
from a source carry its `registrationId`; an entity whose part was done at a source is not an
error because it does not exist locally. Purge Entities (clause 5.6.21.4) purges locally, then
sends the same request to each matching registration that accepts `purgeEntity`; an exclusive or
redirect registration that does not is a failed part (Conflict), and failed parts make the
answer 207 with their `registrationId`.

Partial Attribute Update reaches only the instance its fragment names: the default instance
without a datasetId, the named one with it (clause 5.6.4.4). A missing target instance is
ResourceNotFound and nothing is created, even when the attribute has other instances; with an
inclusive registration that part is reported in a 207 beside the forwarded part (ETSI
D005_01_inc, `docs/GATE_3C39B2A.md`). Test: `src/http/partial_update_instance_tests.rs`.

Page size defaults (50) and maximum (1000) are the same on both and configurable on both; the
specification leaves them to the implementation (5.5.9.1). See `docs/CONFIGURATION.md`.

Replace Entity and Merge Entity without an Entity ID (PUT or PATCH on `/entities/`) answer
BadRequestData, as clauses 5.6.18.4 and 5.6.17.4 say for an Entity ID that is "not present"; the
binding of both is `/entities/{entityId}`, which is `/entities/` with the identifier left out.
A verb that no operation binds to a resource answers 405 with `Allow` (clause 6.3.2).

**Attribute names in a 207 UpdateResult.** Append Attributes (with `noOverwrite`), and a write
that a Context Source carries out only in part, answer 207 with an UpdateResult (clauses 5.2.18,
5.2.19), whose `updated` and `notUpdated[].attributeName` list Attributes "represented by their
name". Antares Core writes each name as its full IRI, the Fully Qualified Name it stored (clause
5.5.7: update-related operations "shall expand terms to URIs, in order to obtain and store Fully
Qualified Names"); it no longer compacts the names with the request's @context. This is an
intentional change of the response shape, and it is a reading: no clause or example of V1.9.1
says whether the name is the term or the IRI, and there is no explicit "shall" on the output
form. The reason for the IRI is attribute identity. The core context types `attributeName` as
`@vocab` but leaves `updated` untyped, so under ordinary JSON-LD expansion a term in `updated`
stays a plain string and the attribute it named is lost, while an IRI is kept in both lists. A
client that relied on terms in this body has to compact the names itself. One existing entry is
not an attribute name: when a registration that claims part of the Entity does not accept the
operation, the federated write adds a `notUpdated` entry whose `attributeName` is that
registration's id, with the reason "registration ... does not accept ..." (`forward_parts` in
`src/provision.rs`). That placeholder predates this change and is now written as it is, so a
client may find a registration IRI where it expects an attribute IRI. This change does not fix
how such refusals are reported, and it was read from the code, not exercised. Clause 6.3.6 still
applies to the header: "If the target response's MIME type is "application/json" such response
shall include a Link to the associated JSON-LD @context", and only responses without a body and
error responses go without, so the 207 keeps its Link (the request's own context, or the copy
Antares Core serves of an inline one). A 204 and an error still carry neither names nor Link, and
the batch operations' 207 bodies, which hold Entity ids rather than names, are unchanged. The ETSI
test 010_04_01 expects both lists as IRIs; it was not run for this change, its archived raw
verdicts (both brokers FAIL) and its triage bucket are unchanged, and no outcome is claimed.
Tests: `src/http/update_result_iri_tests.rs` (generated names, vocabularies, ids and datasetIds;
a Link-header context, an inline context URL and an inline context object; a name without a
term, a full IRI with and without a term, a partly skipped multi-instance attribute, one term
under two contexts; both lists expanded by the broker's own JSON-LD processor; 204, error and
batch controls) and `src/http/update_result_link_tests.rs` (the Link). Reverting to compacted
names fails both.

**Which attributes an UpdateResult lists.** `updated` holds the Attributes "actually updated"
(clause 5.6.2.5) or "actually appended" (clause 5.6.3.5), and the lists are per Attribute, not per
instance (clause 5.2.18). Append with `noOverwrite` that appends one instance of an attribute and
skips another names that attribute in both lists: in `updated`, because an instance was appended,
and in `notUpdated`, whose reason then ends with the skipped instances (`skipped: the default
instance`, or the datasetIds). Before 2026-11-21 such an attribute was listed only under
`notUpdated`, although its new instance was written and recorded. A wholly skipped attribute is
reported as before. Update Attributes no longer lists an attribute whose only change was an NGSI-LD
Null that matched no instance: nothing was updated, so it is in neither list, and a request made only
of such Nulls still answers 204. The batch report is unchanged: batch update with `noOverwrite`
still lists an entity under `errors` when any of its instances was skipped, even when others were
written. The tests are in `src/ops.rs` and `src/http/update_result_iri_tests.rs` (H5).

**Entity deletion and the attribute triggers.** The notificationTrigger values of Table 5.2.12-1
name entity events ("entityCreated", "entityDeleted") apart from attribute events
("attributeCreated", "attributeUpdated", "attributeDeleted"), and "entityUpdated" is "equivalent
to the combination" of the three attribute events. Antares Core reads Delete Entity as the
"entityDeleted" event: it notifies a subscription listing "entityDeleted" that watches an
attribute the Entity had, and not one listing only attribute events or the default ones. The
content follows clause 5.8.6: "If the notification was triggered by the deletion of an Entity
and the notification.showChanges member is not set to true, only the deletedAt system property
shall be provided. In case notification.sysAttrs is set to true, also createdAt and modifiedAt
shall be provided." A deleted attribute (Delete Attribute, or a Null in an update) is notified to
"attributeDeleted" and "entityUpdated" subscriptions as its name with "urn:ngsi-ld:null", or an
object when a datasetId, sysAttrs or showChanges asks for more.

The creation side is not symmetric, and the reason is a clause, not a preference: a Create Entity
also notifies "attributeCreated" subscriptions, because the default triggers are
"attributeCreated" and "attributeUpdated" and clause 5.8.6 sends a notification "whenever there
is a change in the watched Attributes"; otherwise a default subscription would never hear of an
Entity created with its watched attribute. No default includes "attributeDeleted", and a separate
"entityDeleted" exists to ask for deletions, so nothing forces the same on the deletion side.
Whether deleting an Entity is also a deletion of each of its attributes, the text does not say;
this is a reading. Test: `src/http/entity_deletion_trigger_tests.rs` (generated crates and
attribute names, six subscriptions, notifications captured in process; it fails if an entity
deletion reaches an "attributeDeleted" subscription, or reaches one watching an attribute the
Entity lacked).

## Language-qualified `q` on a LanguageProperty

A bracket after a LanguageProperty in a Query Term names the target language: clause 4.9 defines
the target value as "the Value associated to the matching key-value pair held within the
languageMap ... where the key matches the target language", and, with no target language, "a value
from any of the key-value pairs". Antares Core evaluates `name[en]=="Ridge Path"` against the strings
held under `en`, `name[*]` and the unqualified `name` against the strings of every key, and a key
holding an array of strings by each of its elements, as the clause's equal and unequal examples
do. `!=` matches when no selected string is the given one, value lists, patterns and comparisons
apply to the selected strings, and several instances (datasetIds) are read as for any Property,
"any Value of such instances". Language tags compare without regard to case (IETF RFC 5646 clause
2.1.1, cited by clause 4.5.18.2), so `name[pt-br]` finds `pt-BR`. Up to `6fa9dbd` the language tags
were dropped before the bracket was applied, so every language-qualified term and `[*]` matched
nothing; unqualified terms were already right. A bracket after an ordinary Property still enters
its compound value (examples 9 and 10), a member named like a language tag included.

Left open and pinned, not claimed: when no instance has the requested language, the term matches
nothing, with `!=` and with existence (`name[ko]`) alike, as before this change. Clause 4.9 makes a
compound value's unresolved trailing path a non-existent target element, but says nothing of a
missing language key, so `name[ko]!="x"` matching every LanguageProperty without Korean is another
reading. Existence with a language present (`name[en]`) matches, by the same rule. `orderBy` with a
language bracket is not covered. The tests are in `src/http/language_q_tests.rs` (synthetic park
trails in English, French, German, Japanese, Spanish and Brazilian Portuguese, through GET and POST
queries and subscriptions, with exact sets of ids). This is supplemental evidence, not a fresh
paired conformance result for the develop suite's 019_26.

## `q` through a Relationship

Query Entities and the POST query accept a Query Term through one Relationship, `hosts{humidity}==40`
(clause 4.9, the `LinkedEntityRelation` production and example 13), or through several,
`building{room{temperature}}==30` (the recursive `LinkedEntityPath`). An entity matches when an
object of its Relationship, or of its ListRelationship, any instance, names an entity stored
locally in the same tenant that meets the inner term (`humidity==40`), evaluated as an ordinary
term on that entity: every operator, value lists, ranges, patterns and existence. A Property with
the same name is not followed, and an object naming no local entity does not match (clause
4.5.23.1). Linked terms combine with ordinary ones under AND, OR and parentheses. The matching
linked entities are found first, with the attribute index narrowing them, and the term then
compares objects with their ids; `join=flat` or `inline` renders as before. A nested path is
resolved from the inside out: the local entities that meet the innermost term, then those whose
own Relationship targets one of them, and so on, so each hop is evaluated on the entity the
Relationship actually targets, never on a sibling instance's target, a linking entity's own
attribute of the same name, or another tenant's entity. A path that returns to an entity already
on it (a building whose room is the campus itself) is followed as written: clause 4.9 evaluates
the term on the targeted entity, and the loop guard of clause 4.5.23.1 is applied to rendering
the linked entities, not to `q`.

Clause 5.7.2.4 makes a linked term without Linked Entity retrieval (`join` absent or `@none`, by
GET or POST), or deeper than `joinLevel`, BadRequestData, which Antares Core checks first.
The depth is the number of Relationships followed; `joinLevel` is 1 when `join` is given without
it, so `building{room{temperature}}` needs `joinLevel=2` or more. Antares Core does not answer, with
422 OperationNotSupported: an Entity Type hint at any level
(`sensor{Device:humidity}`, example 14, which the ABNF of the same clause only derives before a
further `{`, so where the hint applies is itself unsettled); and a linked term on a query that a
Context Source Registration concerns, unless `local=true`, instead of answering from local data
alone. Subscriptions, the temporal API, `csf` and `orderBy` do not take linked terms. A
subscription whose `q` has one is still accepted when created, because `q` is only parsed then
and compiled later; its behaviour afterwards is not tested here. The tests are in `src/http/linked_q_tests.rs` (synthetic stations and sensors,
two tenants, a dangling object, a dataset instance, a ListRelationship, and a Property named like
the Relationship) and `src/http/linked_q_nested_tests.rs` (campuses, buildings, rooms and sensors,
two and three hops, the same kinds of decoys at each hop, and a loop). They are supplemental evidence, not a fresh paired conformance result.

## Values expanded before a query (`expandValues`)

`expandValues` names the attributes whose values are expanded against the request's @context,
with JSON-LD type coercion, before the query runs (clauses 4.9, 5.7.2.4). Antares Core reads it on
Query Entities (GET parameter and POST Query member), on Query Temporal Evolution (both forms),
and as a Subscription member, where it is checked on creation and update and applied with the
subscription's own @context each time a change is evaluated; a forwarded query carries it next to
`q`. It is a String of attribute names, as Tables 5.2.12-1 and 5.2.23-1 define it; an empty
item, a name that is not an attribute name, or another JSON type is BadRequestData.

Entities are stored expanded, so a VocabProperty's `vocab` and a Relationship's `object` are held
as IRIs, because the core @context coerces `vocab` with `@vocab` and `object` with `@id`. For a
Query Term whose attribute is listed, each string the term compares with, quoted or written as an
unquoted URI, is coerced the way the member it meets was coerced: against a VocabProperty value it
expands like `vocab` (a term of the request's @context, a compact IRI, or the core `@vocab`), and
against a Relationship object like `object` (a compact or absolute IRI; a bare term does not
become a vocabulary IRI). A literal, such as a Property's string value, is not coerced by the core
@context, and clause 5.5.7 lists VocabProperty values among the short-hand strings that are
expanded but not Property values, so a listed Property is still compared literally. An
attribute's `valueType` is a member the core @context also coerces with `@vocab` (clause 4.5.2:
"shall be type coerced into a datatype URI"), so a term ending at it, such as `address.valueType`
(Annex C.10), compares like `vocab` when `expandValues` names valueType itself; naming only the
attribute (`expandValues=address`) does not list it. `objectType` is not changed by this. Numbers,
booleans, dates and times are compared as they are; patterns (`~=`) are regular expressions, not
values, and are left alone. Attributes that are not listed keep the literal comparison, so
nothing changes for a request without `expandValues`. The request's @context decides what a
value means (clause 5.5.7), with the core @context last and protected (clause 4.4), so a user
`@vocab` does not displace the core one.

Two choices are Antares Core's own. `expandValues` without `q`, or naming an attribute `q` does not
use, has nothing to expand and is accepted. An attribute named in both `expandValues` and
`jsonKeys`, whose values clause 4.9 says are not to be expanded, is BadRequestData; `jsonKeys` is
otherwise accepted and not acted on, as before. A Context Source Registration Subscription refuses
`expandValues` with 422 OperationNotSupported: registrations are matched by the attribute names
in `q` (clause 5.12), never by values. A bare term such as `gender==Male` (the form of Example 12
in clause 4.9) is outside the clause 4.9 grammar, which needs `"Male"`, and stays BadRequestData.
The tests are `src/query/coerce_tests.rs`, `src/http/expand_values_tests.rs` (synthetic transit
stops and two user @contexts mapping the same term to different IRIs),
`src/http/value_type_expand_tests.rs` (generated assets, datatype terms, prefixes and a second
@context per seed, with and without the flag) and `src/http/forward_tests.rs`.

## ListRelationship

A ListRelationship (clause 4.5.22) holds an ordered list of objects. In the normalized
representation `objectList` is an array of Relationship Objects, each "a JSON object containing a
single Attribute with a key called 'object'" whose value is a URI (clause 4.5.22.2); in the concise
representation an item may also be the URI itself, and the type may be left out (clauses
4.5.22.3, 5.2.37). Antares Core accepts both item forms, mixed if need be, whether or not the type
is given, and turns URIs into Relationship Objects before JSON-LD expansion, so a stored list
always holds the same shape and keeps its order and repeated objects. Output follows the
requested representation: objects in the normalized one, URIs in the concise one.

One rule checks every objectList written, through create, replace, append, update, merge, the
batch operations, Replace Attribute and Partial Attribute Update (whose fragment is merged into
the stored instance and is checked on its own), and the temporal create, append and instance
update. The objectList must be one ordered array; each item must be an object whose only member
is `object`, holding exactly one URI. An item without `object`, with another member beside it,
with a number, a boolean, a nested array or a string that is not a URI is BadRequestData, as is a
ListRelationship that carries `object`, which clause 4.5.22.2 prohibits, or no objectList at all.
NGSI-LD Null as the only object (`["urn:ngsi-ld:null"]`) is the deletion encoding (clause 4.5.0)
and deletes the attribute in a merge. Sub-attributes of a ListRelationship (a nested
Property or Relationship, `datasetId`, `observedAt` and the rest) are ordinary sub-attributes.
An empty objectList is accepted: clause 4.5.22.2 requires an ordered array and does not say it
must hold an object.

In `q` (clause 4.9), "the target object is defined as the array of objects". `==` matches when
the value is one of the objects, `!=` when it is none of them, a value list when any of its
values is (or, for `!=`, none is) among the objects, and an unquoted URI and a quoted string
compare the same way. A range is written with the equal operator and is compared object by
object. Every other operator (`<`, `<=`, `>`, `>=`, `~=`, `!~=`) does not match a ListRelationship,
as clause 4.9 requires. A path into a sub-attribute (`stops.checkedOn>2`) compares that
sub-attribute as usual.

Existence and comparison are decided apart, for every attribute type. Clause 4.9 says that for
every operator, existence included, "a matching entity shall contain the target element"; it
does not ask the element to hold a value. So an entity matches `stops` when it has the attribute,
even when its objectList (or a ListProperty's valueList) is the empty array, and an entity
without the attribute, the sub-attribute on the path or the member a trailing `[...]` path names
(which clause 4.9 makes "non-existent for the purpose of query resolution") matches no term on it,
`!=` included. Once the element is there, an empty array is compared by inclusion, as clause 4.9
compares every array: equal needs the value to be "included in the target value", unequal needs
it "not included", and a value list under unequal needs the array to "not include any of the
list values". An empty array includes nothing, so `!=` matches it, with a URI, a string, a value
list, a number or a range alike, and `==` does not. The ordering and pattern operators compare a
target value, which an empty array does not have, so they do not match it (for a ListRelationship
they never match). This rule applies only to a target element with no value at all; a value of
another data type keeps the rules clause 4.9 gives for it (unequal matches, equal and the
ordering operators do not), and an attribute with several datasetId instances is compared over
the values its instances hold, so an empty instance next to a non-empty one adds no match of its
own. Up to `6a70607`, an empty list was treated as a missing attribute: `stops` and
`stops!="urn:..."` did not match it, though it was accepted and retrieved. The tests are in
`src/query/q.rs` (the evaluator) and `src/http/list_relationship_tests.rs` (GET and POST queries,
a subscription and the temporal API). The same evaluator serves Query Entities (GET and POST), Query Temporal
Evolution (both forms, each instant against its own list) and subscriptions, so the semantics
are the same everywhere. A ListRelationship listed in
`expandValues` has its compared strings coerced like a Relationship's `object`; this follows
from reading the list's objects the way a Relationship's object is read, and the `expandValues`
code itself is unchanged.

Output follows the representation asked for, and every form keeps the list's order and its
repeated objects. Entity retrieval and queries give Relationship Objects in the normalized
representation, URIs in the concise one, and in keyValues the URIs (per datasetId when there are
several instances). The simplified temporal representation (`temporalValues`) gives each data
point as "an ordered array of Relationship objects (URIs)" with its time, as clause 4.5.9 and its
Example 7 show, while the normalized temporal representation keeps the Relationship Objects. Up
to `56e712d` the simplified form repeated the Relationship Objects. A deleted ListRelationship in
a notification is `"objectList": ["urn:ngsi-ld:null"]` in the normalized representation as in
the concise one: clause 4.5.22.2 names "an array consisting of a single NGSI-LD Null" for
"encoding a deleted ListRelationship" in notifications and temporal evolutions, and NGSI-LD Null
is the string `urn:ngsi-ld:null` (clause 3.1; clause 4.5.0: "if an array is required, an array
with one single NGSI-LD Null is used"). Up to `56e712d` the normalized notification sent
`[{"object": "urn:ngsi-ld:null"}]`, a Relationship Object whose object is Null, which is not that
encoding. The clause says the array "can be used", but it defines no other encoding of a deleted
ListRelationship, so Antares Core treats it as the one to send. `previousObjectList` has "the same
representation as objectList" and stays Relationship Objects in the normalized representation
and URIs in the concise one. Objects are compacted against the @context like any IRI, so a prefix
the request's @context defines (`"port": "urn:ngsi-ld:Port:"`) shortens them (`port:Oban`) in
every form alike. The tests are in `src/temporal.rs`, `src/notification.rs` and
`src/http/list_relationship_tests.rs`.

Deleting a ListRelationship (Delete Attribute, clause 5.6.5) records the same encoding in the
temporal evolution: the instance the store keeps for the deletion is a ListRelationship whose
`objectList` is `["urn:ngsi-ld:null"]`, with `deletedAt` set (clauses 4.5.7 and 4.5.8 record a
deleted Property or Relationship as an instance with NGSI-LD Null and `deletedAt`; clause 4.5.22.2
names the one-Null array for "encoding a deleted ListRelationship" in temporal evolutions). Up to
`055ed73` that instance was shaped like a Property's (`"value": "urn:ngsi-ld:null"`, and an empty
pair in the simplified form). A Relationship's deletion record keeps `"object": "urn:ngsi-ld:null"`
and a Property's `"value": "urn:ngsi-ld:null"`; the notification of the deletion is unchanged
(clause 5.8.6: the bare name with NGSI-LD Null when nothing of the attribute survives, a Null
instance per deleted dataset instance otherwise). With `datasetId`, Delete Attribute removes only
that instance; without one, the default instance; a repeat or an attribute that is not there is
404 ResourceNotFound. The tests are in `src/http/list_relationship_deletion_tests.rs`.

A deleted ListProperty is recorded the same way, by Delete Attribute and by Merge Entity or a
partial update whose `valueList` is the one-Null array: an instance whose `valueList` is
`["urn:ngsi-ld:null"]`, with `deletedAt` set. Clause 4.5.21.2 names that array for "encoding a
deleted ListProperty" in temporal evolutions and says a ListProperty never has `value`; up to
`4245939` the record was `"value": "urn:ngsi-ld:null"`, which that clause prohibits. A ListProperty
updated to an empty list is a value, not a deletion. Temporal `q` and aggregation see the record as
before (both already read the one-Null array as NGSI-LD Null). The tests are in
`src/http/list_property_deletion_tests.rs`.

A deleted LanguageProperty is recorded with `"languageMap": {"@none": "urn:ngsi-ld:null"}` and
`deletedAt`, by Delete Attribute (the last instance, one dataset instance beside a surviving
sibling, or `deleteAll`) and by Merge Entity with the Null map. Clauses 4.5.18.2 and 4.5.18.3 name
that object as the encoding used "in temporal evolutions for encoding a deleted LanguageProperty"
and say a LanguageProperty never includes `value`; clause 4.5.9 gives its simplified data point as
`[{"languageMap": {"@none": "urn:ngsi-ld:null"}}, time]`. Up to `389bae7` the record was
`"value": "urn:ngsi-ld:null"`, and its simplified data point `{"languageMap": null}`. Notifications
already used the Null map (clause 5.8.6). Earlier samples, aggregation (the record counts in
`totalCount` only) and the deletion records of other types are unchanged. The tests are in
`src/http/language_property_deletion_tests.rs`. Left as they are: with the language filter
(clause 4.15), a deletion record has only the `@none` entry and becomes a Property whose value is
NGSI-LD Null, without the `lang` sub-property the clause asks for, since no language is returned; a
deleted VocabProperty or JsonProperty is still recorded with `value` NGSI-LD Null, although clauses
4.5.20 and 4.5.24 say neither type ever has `value`, and V1.9.1 names no temporal encoding for them
(notifications use `vocab` and `json`); and the temporal API does not offer `format=concise`.

**Open interpretation: the deletion record of a VocabProperty or JsonProperty.** V1.9.1 says how
a deleted Property is recorded (clause 4.5.7, "its value set to the URI "urn:ngsi-ld:null"") and
names a type's own encoding only for LanguageProperty, ListProperty and ListRelationship (clauses
4.5.18, 4.5.21, 4.5.22). For the other two specialized Properties the readings compete. Read
literally, clauses 4.5.7 and 4.5.0 ("used as a Property value") give `"value": "urn:ngsi-ld:null"`,
which Antares Core records today; clauses 4.5.20.2 and 4.5.24.2 forbid `value` on both types, and
Tables 5.2.35-1 and 5.2.38-1 make `vocab` and `json` mandatory. Following the other specialized
types and clause 4.5.0 ("in all places where URI strings are valid JSON values"), a VocabProperty
would be recorded with `"vocab": "urn:ngsi-ld:null"`, the form its notifications already take
(clause 5.8.6). A JsonProperty could take `"json": "urn:ngsi-ld:null"`, which raw JSON cannot tell
apart from that string as data, or the JSON null literal of clauses 4.5.0 and 5.2.1
(`{"@type": "@json", "@value": null}`), which those clauses offer as a value rather than as a
deletion. The normalized record therefore stays as it is for both types, pinned and not endorsed.
One projection was wrong under every reading and is fixed: the simplified data point of a deleted
VocabProperty is `[{"vocab": "urn:ngsi-ld:null"}, time]` (clause 4.5.9 gives the data point as
`{"vocab": <vocab>}`, a String by Table 5.2.35-1); up to `124e036` it was `{"vocab": null}`. A deleted
JsonProperty's simplified data point stays `[{"json": null}, time]`, which matches only the
JSON-null reading. The tests are in `src/http/vocab_deletion_simplified_tests.rs`. Not specific to
these types and left as it is: without a temporal query on `deletedAt` or `modifiedAt`, a deletion's
data point is paired with `null`, since the record has no `observedAt`.

Deleting one dataset instance while others survive is recorded too, for every attribute type: a
deletion record, shaped as above and carrying the instance's datasetId (none for the default
instance), for the one instance that Delete Attribute with or without `datasetId`, Update
Attributes or Merge Entity with NGSI-LD Null removed. Clause 4.5.5 says a deletion with a datasetId
affects only that instance, and without one only the default instance; clauses 4.5.7 and 4.5.8
record a deleted Property or Relationship as an instance with NGSI-LD Null and `deletedAt`; and
clause 4.5.0 uses that encoding for deleted elements in notifications and in the temporal
representation alike, where the notification of such a deletion already carried the datasetId
(clause 5.8.6). Up to `22dd499` nothing was recorded for the removed instance unless its whole
attribute went. The tests are in `src/http/instance_deletion_history_tests.rs`.

A core write records the instances it touched and nothing else (adopted 2026-11-21; docs/STORAGE.md,
"Write intent"). Each operation reports what it wrote and what it deleted, per attribute and
datasetId, and the history records exactly that: an instance it wrote, even with its current value
and in the same microsecond as the state it replaces, and a deletion record for an instance it
removed. Untouched sibling instances are no longer recorded again. Before this change, a write to
one instance also recorded a copy of every surviving instance of the attribute, with the sibling's
`observedAt`, so the copy landed in the sibling's earlier aggregation period and grew its
`totalCount` and `sum` after the fact; clause 4.5.19.1 defines `totalCount` as "the number of times
the value has been updated inside the period", which touched-only now matches. Clause 4.3.1 only
says a broker "should consider updating the Temporal Evolution of an Entity whenever the 'current
state' is modified via the Core API", so this is a chosen contract, not a conformance fix. Histories
written before the change keep their copies; nothing rewrites them, so an aggregation over a period
that spans the upgrade counts both. `src/http/sibling_history_tests.rs`,
`src/http/write_intent_tests.rs`, `src/http/write_intent_upgrade_tests.rs` and the holdout cases in
`contract/ledger/fixtures.json` (run by `src/intent_tests.rs`) pin it. The temporal API is not
affected: it records the instances it is given, identical ones included. The develop suite's 020_26 expects `timeproperty=deletedAt` without `timerel` to select only the deleted instances and
to pair them with `deletedAt` in the simplified form, and expects `deletedAt` without `sysAttrs`;
clause 4.11 applies `timeproperty` to a temporal query, Table 6.19.3.1-1 leaves it optional with
`timerel` optional, and Table 6.3.11-1 shows `deletedAt` with `sysAttrs`, so Antares Core returns the
whole evolution, pairs observedAt and shows `deletedAt` only with `sysAttrs`. With a temporal query
on `deletedAt` (`timerel` and `timeAt`), only the deletion instances are returned and each is paired
with its `deletedAt`.

Two older behaviours are kept on purpose and are known divergences, not part of this change. A
Relationship's `object` is checked for presence at write time, not for being a URI. And clause 4.9
says a Relationship, too, does not match an operator other than equal or unequal, while
Antares Core still orders a Relationship's object as a string and matches it against a pattern. A
ListProperty keeps its semantics (its values are ordered and matched like a Property's). The
tests are `src/http/list_relationship_tests.rs`, on synthetic delivery routes and depots.

## Temporal API

The harness writes through the core API and reads the recorded evolution back (normalized and
simplified representations, `lastN`, the three `timerel` relations, Query Temporal Evolution,
attribute and entity deletion), and it exercises the temporal provision API (upsert, add
attributes, modify and delete an instance, delete an attribute, delete the evolution). Scorpio
records core API writes asynchronously, so the harness polls until a write is visible in each
broker before comparing (`compare/README.md`); Scorpio took 1.5 to 6 s, Antares Core 0 s.

| Clause | Scorpio 6.0.2 behaviour | Antares Core |
|---|---|---|
| 4.11 | `after` excludes `timeAt`, `between` includes `endTimeAt`; the spec makes `timeAt` inclusive and `endTimeAt` exclusive | spec bounds |
| 4.5.7, 4.5.8 | an attribute with one instance is returned as an object; the normalized temporal representation holds an array of instances, which the ETSI suite expects too | one-item array (since `01c4d81`) |
| 5.7.4.4 | Query Temporal Evolution without `timerel` answers 200; the spec requires `BadRequestData` | 400 |
| 4.5.7, 4.5.8 | deleting an attribute through the core API leaves no trace in the history; the spec records an instance with the value NGSI-LD Null | Null instance recorded |
| 5.6.13.4, 5.6.14.4, 5.6.15.4 | an unknown attribute or instance id in an instance operation answers 204; the spec requires `ResourceNotFound` | 404 |
| 5.6.12.3 | Add Attributes to Temporal Evolution rejects two default instances of one attribute in one request (400) | both added |
| 6.3.11 (defect) | a deleted entity's evolution carries an uncompacted `ngsi-ld:deletedAt` even without `options=sysAttrs` | `deletedAt` only with sysAttrs |
| (defect) | `count=true` on Query Temporal Evolution answers 500 (a `ClassCastException` in Scorpio's log) | count in `NGSILD-Results-Count` |
| (defect) | history lost after a merge, below | recorded |

Modify Attribute Instance (clause 5.6.14) names the target attribute in the path and again in the
EntityTemporal Fragment of the body, and accepts the instance alone as well. The two names are the
same attribute when they expand to the same IRI with the call's `@context` (clause 5.5.7: update
operations "shall expand terms to URIs"), so a term in one place and the IRI in the other are
accepted. Until this change they were compared as written, and that request was BadRequestData.
A fragment naming another attribute, or the target twice, is still BadRequestData and changes
nothing. Tests: `src/http/instance_name_expansion_tests.rs` (generated names and IRIs, all four
combinations, in-process SQLite) and `src/http/instance_name_context_tests.rs`, where one Entity
holds four attributes that one term reaches under different contexts (an inline context with an
alias, a Link-header context, a user `@vocab`, none): the target is the IRI the path name expands
to with the call's own context, an alias or the IRI may name it in the fragment, the same term
under another context names another attribute and is refused, naming the target twice is
refused, and every case checks that only the target changed. A user `@vocab` does not displace
the core one (clause 4.4), so under it a term still expands to the default-context IRI.
Reverting to literal matching, or accepting the first of two names, fails it. Not part of any
ETSI result.

**Observation-vs-entry verification.** A synthetic healthcare case enters a systolic blood
pressure observed five days earlier and queries each Temporal Property explicitly with
`timeproperty` (clause 4.11): `observedAt` around the observation, and `createdAt` and
`modifiedAt` around the entry, each finding the reading only in its own window. Both brokers
agree on every window (found where expected, 404 elsewhere); the only difference is the
single-instance shape above. The Rust store test `observation_and_entry_times_are_queried_separately`
does the same with fixed days (observed day 5, entered day 10, corrected day 12) and checks that
a correction moves `modifiedAt` only. This verifies that observation time and entry time are kept
apart and queryable; it is not an as-of reconstruction, which would need the value as it was
known at a past time, and neither broker offers that.

**Scope over time.** Antares Core records the Scope's temporal evolution as clause 4.5.6 describes
it: a Property instance under `scope` whose value is the set of Scopes the entity held from then
on (a string, or an array for several), with `observedAt` copied from `modifiedAt` when the change
came through the core API. Create, replace, update, append, merge and the batch operations record
an instance when they change the set of Scopes, and removing every Scope, or deleting the entity,
records NGSI-LD Null with `deletedAt` (clause 4.18 reserves Null for deleted Scopes). Through the
temporal API, a Scope given as plain strings is one instance observed at the time of the request,
and a reified one keeps its instances, which may carry only the four Temporal Properties.

A Scope is valid from when it is set until it is removed (clause 4.18), so `scopeQ` on Query
Temporal Evolution, in the GET and the POST form, is matched against the Scopes the entity held
during the query interval, including a Scope set before the interval and still in force, and the
attribute instances returned are those observed while a matching Scope held (Annex C.5.16). The
Scope instance in force at the start of the interval is shown with them, as in that example;
without a Scope query the interval is applied to Scope instances like any other (clause 4.11).
Three limits stay. The temporal query still selects only entities with an instance in the
interval first (set S1 of clause 5.7.4.4), so an entity whose Scope matched but which recorded
nothing in the interval is not returned. `q` and geo-queries are checked against every instance
in the interval, not only those observed while a matching Scope held. `lastN` picks the latest
instances before they are restricted to the matching periods, so it can return fewer than asked.
The Rust tests in `src/scope_history_tests.rs` and `src/http/temporal_scope_tests.rs` cover several
Scopes at once, additions and removals, history against current membership, and a restart. Merge
Entity applies a Scope in the fragment too (clause 5.6.17.4), which it ignored before this change.
Scorpio's own temporal Scope support was not compared in the harness.

**History lost after a merge.** After a merge (PATCH `/entities/{id}`, clause 5.6.17) that
updates an existing attribute, Scorpio's temporal API returns 404 for every write that went into
the same history batch, including writes to unrelated entities, and they do not appear later
(checked again more than two minutes afterwards). Writes in later batches are recorded. A merge that only deletes
an attribute with NGSI-LD Null, an update through PATCH `/entities/{id}/attrs`, replace, batch
create and delete, and creation in a new tenant did not cause it. Scorpio logged nothing. This was
reproduced on host A more than five times with Scorpio 6.0.2; the cause inside Scorpio was not traced. In
three of four full runs the loss also hit the harness's fence write at the start of the first
temporal case, with no merge in the preceding cases' recent requests, so there is probably
another trigger that was not identified. For the harness this showed up as
unexplained differences until the fence was added; for a user it means Scorpio's history can
silently miss acknowledged writes.

**Partial responses.** Clause 6.3.10 defines the members of `Content-Range` on a 206 temporal
response and the direction of pagination, but not the request that continues from it, nor that
every attribute is complete inside the returned span. Antares Core cuts each attribute of each
entity on its own and writes the span of everything returned, so continuing from the header
can miss instances when the response holds more than one attribute or entity
(`docs/KNOWN_ISSUES.md`, KI-3). This is recorded as a limit of Antares Core where the specification
is open, not as a deviation and not as a difference from Scorpio: the harness compared no partial
responses, since Scorpio returned every instance with 200 even with its limits lowered
(`docs/CONFORMANCE.md`, "Temporal pagination with an explicit cap").

**Open interpretation: `!=` over several instances.** When a `q` term's attribute holds several
values at once, Antares Core reads `!=` (and `!~=`) as "no value equals" and `==`, the ordering
operators and `~=` as "some value matches" (`src/query/q.rs`). That covers several datasetId
instances on the core API, pinned by `src/query/q_instance_tests.rs` ("Unequal is 'no target object
equals'"), and on Query Temporal Evolution every instance of the attribute within the interval,
which the evaluator sees together (clause 5.7.4.4, set S2: the query "shall be checked against all
the Attribute instances"). So an entity whose attribute held "off" and then "on" within the interval
does not match `lamp!="on"`. V1.9.1 points both ways. Clause 4.9 says that for several instances
"the target value shall be any Value of such instances", which read per instance would let the
"off" instance match; and for an array-valued target its unequal operator is universal ("Is not
included in the target value, if the latter is an array (e.g. matches ["blue","black","green"], but
not ["blue","red","green"])"). Neither clause says which applies to a set of instances, temporal or
by datasetId. This is recorded as an open interpretation, not a defect: behaviour is unchanged, and
the temporal case was observed with a local witness at `966a18b`, not pinned by a test in this tree.
A change would need a decision on both APIs together, since they share the evaluator.

## EntityMaps (local scope)

Antares Core implements the EntityMap operations of clause 5.14 for maps of Entities held locally:
Create EntityMap for Query Entities by GET and POST on `/entityMaps` (clauses 5.14.4, 6.34),
Retrieve, Update and Delete EntityMap on `/entityMaps/{entityMapId}` (clauses 5.14.1 to 5.14.3,
6.32). A map is created only for a request limited to local scope (`local=true`, or `type=*`,
which implies it). It then holds exactly the Entities of the tenant that the "Otherwise" branch
of clause 5.14.4.4 selects: the ids, Entity Types, attributes (any of them: `attrs`, or a `pick`
naming only attributes, its synonym for selection as in Query Entities), id pattern, `q` (Linked
Entity terms included, over local Entities), geo-query and Scope query of the request, without
paging, projection or ordering. Clause 5.14.4.3 marks `limit`, the `entityMap` flag, the
`NGSILD-EntityMap` location and the GeoJSON `geometryProperty` and its `datasetId` as ignored;
`omit`, `lang`, `datasetId`, `join` and the rest of a `pick` are optional inputs there, and they do
not change which Entities the map holds. The map also records its origin, the `@context` and
filters of the creating request, which later requests over it must keep (see the next section).
The answer is
201 with the EntityMap and an `NGSILD-EntityMap` header holding its resource URI
(`/ngsi-ld/v1/entityMaps/{id}`). Every Entity is listed as held locally and `linkedMaps` is
empty. A map fixes its Entities: Entities created or deleted later do not change it.

A request without local scope is refused with 422 OperationNotSupported after its parameters
are validated, as are `csf`, `containedBy`, temporal EntityMaps (`/temporal/entityMaps`, clause
5.14.5), and using a map in Retrieve Entity, Purge Entities and the temporal queries (until
this change the header was ignored, which would have answered for, or purged, Entities outside
the map). Query Entities uses maps, by GET and by POST; see the next section. Without local scope clause 5.14.4.4 makes the content depend on the
deployment's default for split Entities (candidates by id, type and id pattern only, re-filtered
while paging) and on forwarding to the Context Sources that support createEntityMapQueryEntity;
neither is implemented, and a map built from local filters alone would look complete when it
might not be. Too wide requests, invalid ids, `q` and geo-queries, and Linked Entity terms
without `join` are BadRequestData whether or not local scope is given.

The text leaves several points open, and these are the readings taken, for Bo to confirm:

1. The expiry member is `expiresAt`. Clause 4.5.25 calls it `expiredBy`, Table 5.2.39-1
   `expiresAt`; Retrieve EntityMap returns the map "as mandated by clause 5.2.39" and the v1.9
   core context defines `expiresAt` only. This is a reading of the two clauses, not something
   taken from Scorpio, another broker or the ETSI test fixtures.
2. An Entity held locally is listed as `"<entity id>": ["@none"]`. Table 5.2.39-2 says "the key
   "@none" shall be used to refer to an Entity that is held locally" while defining the keys as
   Entity ids and the values as arrays of registration ids; only the value can carry "@none"
   without dropping the Entity id.
3. `local` is accepted on `/entityMaps`. Clause 6.3.18 does not list `/entityMaps` among the
   resources that take it, but clauses 5.14.4.3 and 5.14.4.4 (e) make local scope an input and
   clause 6.34.3.1 points at the Query Entities parameters.
4. The broker sets the expiry ("possibly overriding the requested duration", Table 6.4.3.2-1):
   one hour by default, the requested `entityMapLifetime` (an ISO 8601 duration; a fraction is
   read on seconds only, elsewhere it is 422) between one second and one day otherwise. See
   docs/CONFIGURATION.md.
5. A map past its `expiresAt` "can no longer be used" (clause 4.5.25) and is no longer held, so
   Retrieve, Update and Delete then answer ResourceNotFound, as for a map that never existed.
6. Update changes the expiry only ("Other components shall only be allowed to update the expiry
   timestamp", clause 5.5.14). `entityMap`, `linkedMaps` and `@context` are ignored (clause
   5.14.2.4); `type` must be `EntityMap` and `id` the target's; `expiresAt` must be a DateTime in
   the future and is kept at most one day ahead; any other member is BadRequestData. The fragment
   is checked before the map is looked up.
7. Capacity. What the text provides: clause 4.5.25 defines `expiresAt` as the time "at which
   the EntityMap can no longer be used" and Table 5.2.39-1 makes it mandatory, so a client may
   rely on it; clause 5.5.14 leaves the "caching strategy and expiry time" implementation
   specific; clause 5.14.4.5 stores the map and makes it accessible by its id, and clauses
   5.14.1 to 5.14.3 answer ResourceNotFound for a map that is not known; clauses 4.3.6.7 and
   5.5.14 expect a client to create a new map when one "has expired, or cannot be accessed",
   which a restart causes. Nothing in clauses 4.5.25, 5.2.39, 5.5.14 or 5.14 sets a capacity,
   asks a broker to drop a live map for another, or defines an error type for a resource limit.
   Antares Core's capacity policy, which is a choice and not a reading of those clauses: maps live
   in memory, at most 1000 live per tenant (`ANTARES_ENTITY_MAPS_MAX`) and 1000 across all
   tenants of the process (`ANTARES_ENTITY_MAPS_TOTAL_MAX`). A creation over either limit is
   refused with Conflict (409), "The operation conflicts with the current state of the system"
   (Table 5.5.2-1), the closest of the defined error types; the check runs before any Entity is
   selected and again when the map is added. No live map is dropped. The tenant's refusal names
   its earliest expiry; the process refusal names nothing of other tenants. An expired or deleted
   map frees its place, and expired maps of every tenant are removed on any EntityMap operation.
   A restart loses every map; a broker over the same data file answers ResourceNotFound for
   them. A map of more than 10000 Entities is refused with TooManyResults rather than truncated.
   What these limits do not bound (selection work, selections in flight) is recorded, with the
   follow-up, in docs/CONFIGURATION.md.

The tests are in `src/entity_map.rs` (lifetimes, expiry at the microsecond boundary, refusal at
the tenant limit and admission after expiry or deletion, reclaim of expired maps in tenants that
are not addressed again, the process ceiling and a refusal that names nothing of the other
tenants, deletion, expiry and extension keeping the ceiling exact, creations from eight threads
never exceeding it, update fragments, rendering, all with explicit clock values),
`src/http/entity_map_lifecycle_tests.rs` (gauges created out of id order in two other tenants:
refusal without loss of the live maps, by GET and POST, before selection; admission after
deletion and after the issued expiry; a restart over the same data file; a ceiling shared by two
tenants, whose refusal names nothing of the other and frees up on a deletion there, with a query
beside it answering as before), `src/config.rs` (the per-tenant limit may not exceed the
ceiling) and
`src/http/entity_map_tests.rs` (synthetic sensors and a valve in two tenants: the full
lifecycle, twelve selections each checked against hand-written ids and against Query Entities
with the same local parameters, the POST form, refused and invalid requests, unknown and invalid
ids, tenant separation, expiry, capacity and size, and the queries next to the maps, which answer
as before). They are supplemental evidence, not a fresh paired conformance result; the 23
EntityMap tests of the develop suite were last run before this change.

## Query Entities over an EntityMap (local scope)

GET `/entities` uses an EntityMap when the request carries the `NGSILD-EntityMap` header or
`entityMap=true` (Tables 6.4.3.2-1 and 6.4.3.2-2; clauses 5.5.9.3, 4.3.6.7, 5.7.2.4, 6.3.10).
POST `/entityOperations/query` does the same with the header or the Query member
`"entityMap": true` (see "Query Entities over an EntityMap by POST" below). The code is in
`src/http/entity_map_query.rs` and `src/entity_map_paging.rs`.

**Which map is used.**

- A header naming a live map of the request's tenant uses that map (200). The header must be the
  location Antares Core returns (`/ngsi-ld/v1/entityMaps/{id}`) or that path under
  `ANTARES_BASE_URL`.
- Any other URI is a map that "cannot be found" (clause 5.7.2.4), and a new map is created
  (201). This covers an unknown or expired map, another tenant's map, another broker's location
  and a bare map id. So does `entityMap=true` without a header.
- Creating needs `local=true`, as Create EntityMap does (otherwise 422). A live map is used
  without it, because it lists only local Entities and so names no Context Source Registration
  (clause 5.7.2.4: "only the retrieved EntityMap shall be used to determine which Context Source
  Registrations match").
- A live map is used only by a request with the `@context` and filters it was created with;
  see "Same parameters as the creating request" below. Otherwise the request is BadRequestData
  and the map is left as it was.
- Every response carries the map's location in `NGSILD-EntityMap`.
- `entityMapLifetime` sets the lifetime of a map the request creates. It applies only with
  `entityMap=true` (Table 6.4.3.2-1). Without it, it is BadRequestData; before this change it was
  ignored.
- A value of `entityMap` other than `true` or `false` is BadRequestData, and so is a header
  value that is not a URI, or one given twice.

**What a page holds.**

- The map fixes the candidates and their order when it is created, in store order. An Entity
  that matches later never joins.
- Each page re-checks the request's filters on the candidates it reaches, from `offset`, in map
  order: Entity Types, id pattern, attributes, `q` (Linked Entity terms included), geo-query and
  Scope query. A candidate that no longer fits, or no longer exists, is removed from the map
  (clause 5.5.9.3); it does not come back if it fits again.
- Pages are filled to `limit` while candidates remain. After a full page the check goes on to
  the next eligible candidate only, so `next` is offered only when another page has something
  in it.
- Entity identifiers narrow the candidates to the map's Entities with those identifiers, in map
  order, and only those are checked or removed; see "Entity identifiers over a map" below.
  Before this change `id` was ignored over a map.

**Entity identifiers over a map.** What the text says, clause by clause:

- Clause 5.7.2.4 makes the identifier a selection condition of a local query: the Entities
  returned "meet all of the following conditions", the first being "id is equal to any of the
  id(s) passed as a parameter". Its EntityMap text only decides which Context Source
  Registrations match ("only the retrieved EntityMap shall be used to determine which Context
  Source Registrations match the Entity ID").
- Clause 5.5.14: a request referencing a map is "filtered to only consider the Entities
  listed", and later requests "shall use the same parameters ... except for the specification of
  Entity identifiers or parameters related to pagination".
- Together: identifiers given with a map select among the map's Entities, so the result is the
  intersection of the identifiers and the map. An identifier the map does not hold adds
  nothing, whether no Entity has it or an Entity that matches the filters exists but is not in
  the map (it was created later, or did not match when the map was made). No error is defined
  for it, and none is raised: the page is simply without it.
- Removal. Clause 5.5.9.3 says "Entities not or no longer fitting the query shall be removed
  from the Entity map during pagination". Read literally, "the query" could include the
  identifiers, so a request for two Entities would remove every other Entity of the map. Clause
  4.3.6.7 names what removes: "Filtering based on queries, geoqueries, scope queries or attribute
  filters, as provided in the original query request, ... identifiers of Entities not matching
  the filters at the time of checking are removed from the Entity map", which does not include
  identifiers; and clause 5.5.14 allows the identifiers to change from request to request, which
  would make no sense if one request's identifiers emptied the map for the next. Antares Core
  follows clauses 4.3.6.7 and 5.5.14: an Entity the identifiers target is checked against the
  creating request's filters (equal to the request's, see "Same parameters" below) and removed
  if it no longer fits or no longer exists; an Entity they do not target is not checked and not
  removed.
- No identifiers: every Entity of the map is a candidate, as before.
- Positions. With identifiers, `offset` counts positions among the map's targeted Entities in
  map order, and the links keep the identifiers (in the URL for GET, in the Query that a POST
  client sends again), so `next` and `prev` stay within the same targeted sequence.
- POST selectors. Selectors are alternatives, and an identifier belongs to its own selector,
  with that selector's Entity Types and idPattern (Table 5.2.33-1). When every selector
  restricts the same way (types compared after expansion, and idPattern), the identifiers of all
  selectors together are the targets, and a selector without identifiers targets the whole map.
  When selectors restrict differently and some give identifiers (for example
  `[{"type": "A", "id": "x"}, {"type": "B"}]`), whether a map Entity is targeted depends on its
  current Entity Types, so positions in the map could not be fixed by the map and the
  identifiers alone, and the text says nothing about it. That case is refused (422
  OperationNotSupported) before anything is checked. Different restrictions without any
  identifier are served as before.
- The `id` of an EntitySelector is "String or String[]" (Table 5.2.33-1). Every body that
  carries EntitySelectors now reads the array form: the POST query, Create EntityMap by POST,
  subscriptions, Context Source subscriptions and the temporal POST query. Before, an array was
  dropped, which widened the selection to every Entity of the type (for a subscription, it
  notified for all of them). A request whose id is neither a URI nor a non-empty array of URIs is
  BadRequestData: on creation, and on an update only when the update sends `entities`. A
  subscription stored before this check with another shape is not rewritten, still loads (that
  member reads as no identifier, as before), and accepts updates that do not send `entities`.
  Tests: `src/http/selector_id_tests.rs` (notifications to a receiver on 127.0.0.1) and
  `src/http/temporal_filter_tests.rs`.
- A map just created by the request holds exactly that request's selection, identifiers
  included, so its first page is not narrowed again.
- "id takes precedence over idPattern" (Table 5.2.33-1) applies to the EntitySelectors of a POST
  request, with or without a map; GET's flat `id` and `idPattern` both apply (see "id and
  idPattern" below). Over a map, the identifiers target map Entities as above; the idPattern of
  a POST selector with identifiers does not decide their eligibility, and a GET request's
  idPattern does.

Tests: `src/http/entity_map_id_tests.rs` on the memory store and in-process SQLite. One test
generates rosters, identifier sets (with a hive created after the map and an identifier nothing
has) and weight changes, for GET and POST and limits 1 to 3, sends the first request and then
follows each emitted `next` link exactly as emitted, with the same headers and, for POST, the
same body. It compares the pages with the targeted map Entities that still fit, in map order,
and the remaining map with the map minus only the targeted Entities that stopped fitting; it
fails unless untargeted Entities that stopped fitting were kept, outsiders were asked for, and a
walk reached three pages. Another covers POST selector sets (string and array identifiers, an
open selector, a type by IRI), the refused mixed cases with the map unchanged, malformed
identifiers, and an array of identifiers without a map. The paging tests check that an
identifier narrows without pruning and never admits an Entity outside the map.

**id and idPattern.** Table 5.2.33-1 (EntitySelector) says "id takes precedence over
idPattern"; Table 5.2.8-1 says the same of an EntityInfo. Whether it governs a request depends on
the surface, and each is applied only where a clause makes it apply:

- An EntitySelector in a request body: the POST query and the temporal POST query (the Query
  type, Table 5.2.23-1, has `entities` of type EntitySelector[]), including a map created or
  paged through the POST query, and a subscription (clause 5.8.1.4: "the subscribed entities shall be those matching the conditions
  expressed under the EntitySelector, as defined in clause 5.2.33"). A selector that names
  identifiers selects those of its types, whether or not they match its idPattern; a selector
  without identifiers is narrowed by its idPattern; selectors stay alternatives. The idPattern is
  validated either way (an invalid one is BadRequestData). Clause 6.23 also says the POST query
  "mirrors" GET and exhibits the behaviour of clause 5.7.2, whose conditions apply ids and the id
  pattern together; Antares Core follows the data type of the body for POST, which is the reading
  the text supports more directly, and records the tension here. Stored subscriptions are not
  rewritten and are evaluated under the same rule.
- The flat `id` and `idPattern` parameters of GET Query Entities (and a map it creates or pages),
  Create EntityMap (`GET /entityMaps`), GET Query Temporal Evolution and GET Query Context Source
  Registrations both apply, as before: clause 5.7.2.4 selects Entities that meet "all of the
  following conditions", among them "id is equal to any of the id(s) passed as a parameter" and
  "id matches the id pattern passed as a parameter", and clause 5.7.4.4 keeps "only those
  Entities whose id matches the id pattern".
- Matching Context Source Registrations, for discovery and for Context Source subscriptions
  (clause 5.12): the request's identifiers and id pattern, and the EntityInfo's id and idPattern,
  are separate alternatives ("one of the following conditions holds"), as before. Clause 5.12
  does not apply the precedence on either side, so a Context Source subscription whose selector
  names identifiers is still matched through its id pattern.
- A forwarded query carries a GET request's `id` and `idPattern` together, and an
  EntitySelector's identifiers without the idPattern they take precedence over, so the source
  selects what the local request selects. Routing a single Entity to the registrations that offer
  it (Table 5.2.8-1) keeps its earlier behaviour.

`cd81b5d` had applied the precedence to every surface; `GET`, discovery, Context Source
subscriptions and the forwarding of GET requests were narrowed back to their clauses after a
review against V1.9.1.

Tests: `src/http/id_precedence_tests.rs` (generated identifier sets and patterns: GET and POST on
both stores, notifications to a receiver on 127.0.0.1, the temporal POST query, discovery and
Context Source subscription notifications checked against clause 5.12 written out independently)
and `src/http/forward_tests.rs`. Each surface was checked by reintroducing the wrong rule there
(precedence for GET, for either side of clause 5.12, forwarding without the pattern, bodies
without precedence); each was caught.

**Offsets and links.**

- `offset` counts positions in the map as it stands when the request arrives.
- Removals happen only at or after `offset`, among the candidates the request checked. After the
  request, the page therefore occupies positions `offset` to `offset + page length` of the map.
- `next` is `offset + limit` and `prev` is `offset - limit`. Both keep every other request
  parameter and the request's media type.
- When a candidate already served stops fitting, the next page still starts where it should,
  and no still-eligible candidate is skipped. It is removed when a page reaches it again, for
  example through `prev`; that page is then filled forward, so it can repeat an Entity of the
  page after it. Clause 5.5.9.3 lets a page reached through `prev` differ from before.
- `offset` past the end gives an empty page with only a `prev` link.
- Like the `@context` Link header and the tenant, the map reference is a request header, not
  part of a URI. A client follows `next` and `prev` with the same `NGSILD-EntityMap` header.
- Two clients paging the same map concurrently can shift each other's offsets by the removals
  they cause. This is the same as for any offset over a changing result.

**`count` over a map.** Clause 6.3.13: with `count=true` the response carries
NGSILD-Results-Count, "the total number of matching results", "regardless of how many entities
are actually returned"; clause 4.13 keeps counting independent of limiting, so `limit=0` with
`count=true` returns only the count (an empty array), with no `next` or `prev` link (a
count-only request has no neighbouring page; a `prev` keeping `limit=0` would be the request
itself). Over a map, the matching results are the
map's Entities the request targets (all of them, or those its identifiers name) that fit now.
Counting them means checking every one, including those before `offset`. What a check does to the
map:

- Those at or after `offset` that no longer fit, or no longer exist, are removed, as on any page
  (clause 5.5.14: the map loses Entities "that do not match the filters of the query at the time
  of processing").
- Those before `offset` that no longer fit are counted out but kept. Removing them would shift
  the positions of the page the client is on, so its `next` link would skip Entities; clause
  5.5.9.3 places removal "during pagination", and the page that reaches them (through `prev`, or
  a request from an earlier offset) removes them. This is a reading: the text does not say
  whether a count is "processing" that may remove ahead of pagination.
- The count does not decide the links: `next` still comes from the look-ahead to the next
  eligible Entity, so it agrees with what the next page will hold.
- Because Entities before `offset` are kept, a count may be lower than the number of positions
  before the end of the map; the count is of results, not of positions.

`limit=0` without `count` stays BadRequestData (clause 6.3.13), with or without a map. Tests:
`src/http/entity_map_count_tests.rs` (generated rosters, identifier sets, weight changes and
offsets, GET and POST, memory store and in-process SQLite, compared with that model; it fails
unless some Entity before the offset was counted out and kept) and the unit test of
`entity_map_paging::tally`.

**Not offered with a map (422 OperationNotSupported, never ignored).**

- Entity ordering (`orderBy`, `orderFrom`, the POST `ordering` member). The map fixes the order in
  which its Entities are paged (clauses 4.3.6.7, 5.5.9.3), and Table 5.2.23-1 only says ordering
  "only applies if the operation is limited to the local scope"; no text says how a requested
  order would combine with the map's, or what `offset` would count then. Kept refused rather
  than invented.
- A map in Retrieve Entity, Purge Entities and the temporal queries (unchanged).

**Same parameters as the creating request.** Clause 5.5.14: "Subsequent requests referencing
an EntityMap shall use the same parameters as in the original request that created the
EntityMap, except for the specification of Entity identifiers or parameters related to
pagination". Clause 5.5.9.1: "During pagination, the same @context shall be used. An attempt to
use a different @context should result in an BadRequestData error." Each map records its origin
when it is created, by Query Entities, by GET `/entityMaps` or by POST `/entityMaps`
(`src/entity_map_origin.rs`). A request over a live map whose origin differs is BadRequestData,
naming what differs. It is refused before any candidate is checked, so it removes nothing from
the map and does not change its expiry. A map that cannot be found is not compared: a new one is
created, as before.

- The `@context` is compared first, as sent, before anything is expanded with it: the Link
  header's target, or the `@context` of an `application/ld+json` POST body, as a list. The core
  context of this edition (v1.9) applies whether or not it is named, so naming it is the same as
  sending none. Another edition's core context (for example v1.8) and the unversioned core name
  are kept, so each differs from none. Remote contexts are compared by URL and inline ones by
  value. Nothing is fetched to compare them: the same terms under another URL, or inline instead
  of by URL, are another `@context`, and a URL whose content changed while the map lived keeps
  its identity. An array holding one URL is the same as that URL.
- Entity Types and `idPattern` are compared per selector, with the Entity identifiers removed.
  Types are compared as expanded IRIs, so a short name and its full IRI are the same type. A type
  expression keeps its order (`A,B` differs from `B,A`). Selectors are compared as a set, so a
  POST body with two selectors of one type matches a GET with that type; a selector that
  restricts nothing once its identifiers are removed makes the whole set restrict nothing, so
  `type=*` matches `local=true` without a type.
- The attributes an Entity needs one of are compared as an expanded set: `attrs`, or a `pick`
  naming only attributes. `attrs=a,b` therefore matches `attrs=b,a,a` and `pick=a,b`. With
  `attrs` given, or a `pick` that names a member such as `id`, `pick` only shapes the output.
- `q` is compared in the canonical form of its parse, with names as written, so a short name and
  its full IRI in `q` differ (conservative). `geoQ` is compared after parsing, with its
  GeoProperty expanded (`location` when not given). `scopeQ` is compared parsed, and
  `expandValues` and `jsonKeys` as sets of names as written.
- Not compared, as they do not decide which Entities the map holds: `limit`, `offset`, the
  Entity identifiers, `entityMap`, `entityMapLifetime` (it applies only to a new map), `options`,
  `format`, `omit`, `lang`, `datasetId`, `join`, `joinLevel`, `geometryProperty`, the Accept
  header and `local`, whose scope the map supersedes (clause 5.5.14: the map "shall be used for
  the purposes of Entity registration matching"). Ordering is refused with a map; `count` is
  served (see "`count` over a map").

Readings and ambiguities. Clause 5.5.14 states what the client shall do and not what the broker
does when it does not; clause 5.5.9.1 gives BadRequestData for the `@context`, and Antares Core
uses the same error for the other parameters. "The same parameters" is read as the parameters
that decide the map's Entities: a map made by Create EntityMap has no representation to compare
with, and clause 5.14.4.3 lets such a map be created without one. `datasetId` is optional in
clause 5.14.4.3 and selects Attribute instances; Antares Core applies it to the representation
only, so it is not compared. Equivalence is decided by syntax and expansion only, never by
evaluating two filters: two different `q` texts that select the same Entities are refused.
Before this change a request over a map used its own filters, so a client that changed them
removed candidates from the map; that is now BadRequestData.

Identifiers with an idPattern the selector ignores (reviewed 2026-11-20). A map made by a POST
selector of one type, then a request over it whose selector gives that type, identifiers and a
valid idPattern matching none of them. A fresh POST query answers the identifiers and ignores
the pattern ("id takes precedence over idPattern", Table 5.2.33-1). Over the map the request is
BadRequestData and the map is left as it was, because the origin compares each selector's type
and idPattern with its identifiers removed, and the creating selector had no pattern. What the
text decides:

- Is the request within clause 5.5.14? Probably not. The exemption is for "the specification of
  Entity identifiers"; clause 5.7.2.3 lists "A list (one or more) of Entity identifiers" and "An
  id pattern as a regular expression" as two separate inputs, so the id pattern reads as one of
  "the same parameters" the request must keep. Table 5.2.33-1 decides how a selector selects,
  not which parameters a request carried; nothing says that a member a selector ignores is not a
  parameter. Neither point is stated outright, so this is the better reading, not a certainty.
- Is the refusal required? No. Clause 5.5.14 says what a client shall send, not what a broker
  does when it does not; the only error the text gives is clause 5.5.9.1's BadRequestData for a
  changed `@context`, and that is a "should". Refusing is the reading Antares Core already takes
  for every other changed parameter (an idPattern alone is refused the same way), so the case is
  a consequence of that reading, not a separate rule.
- Is relaxing it supported? No clause says an ignored idPattern may differ, so the binding is
  kept. Relaxing it would also make the same member exempt or not depending on whether the
  selector names identifiers, which the text does not do anywhere.

Test: `ids_with_an_ignored_id_pattern_over_a_type_only_map_keep_the_binding` in
`src/http/entity_map_post_tests.rs` (both stores; the fresh query answers the identifier, the
identifiers alone are accepted over the map, the pattern with them is refused and the roster is
unchanged). It is the only test that fails when the origin drops a pattern its selector ignores.

**Tests.**

- `src/entity_map_paging.rs`: the page plan, removal positions, lookahead bounds and locations.
- `src/http/entity_map_paging_tests.rs`: synthetic beehives in two tenants, on the memory store
  and on in-process SQLite. They cover:
  - a fixed roster and order;
  - no loss when a served candidate stops fitting;
  - removal ahead with pages still filled;
  - the `id` parameter;
  - tenant isolation, expiry, unknown and foreign locations;
  - refusals;
  - the lifetime of a created map.
- `src/http/entity_map_tests.rs`: Query Entities with a header answers from the map with the
  creating parameters, and refuses the map without the creating `q`.
- `src/http/entity_map_continuation_tests.rs` and `src/entity_map_origin.rs` (unit tests), on
  the memory store and in-process SQLite with synthetic Entities and contexts, none fetched:
  - accepted: other ids, `limit` and `offset`; a type by its full IRI; `entityMap=true` and a
    lifetime with the header; `options`, `pick` with a member, `format`, `lang`; no `local`;
  - refused, each leaving the map unchanged even when the request's filters would have removed
    candidates: another or no `q`, another type, an `idPattern`, no type, `attrs` or a `pick` of
    attributes added, `scopeQ`, a geo-query, `expandValues`, `jsonKeys`, and the `@context`
    (the same terms under another URL, none, the v1.9 core URL for a map made with a user
    context, the v1.8 core);
  - the current core context named or not; `type=*` against `local=true`; `attrs` as a set and
    `pick` of attributes as its synonym, also when the map is created;
  - maps from GET and POST `/entityMaps`, a POST body `@context` array against the Link, and an
    inline context against the URL of the same terms;
  - roster, expiry and origin compared whole after a refusal.

These are in-process evidence, not a conformance result; no ETSI run includes this change.

**Query Entities over an EntityMap by POST.** POST `/entityOperations/query` takes the same path
as GET, with these readings of the text.

- What substantiates it. Clause 6.23.3.1: the POST method "is associated to the operation
  'Query Entities' and shall exhibit the behaviour defined by clause 5.7.2", whose inputs
  include the flag, the suggested lifetime and "the location of a resource holding an
  EntityMap" (clause 5.7.2.3). Table 6.23.3.1-1 gives 200, or "201 Created (in case an
  EntityMap has been (re)created)", and says the response "shall include an 'NGSILD-EntityMap'
  HTTP header that contains the resource URI of the EntityMap". The flag and the lifetime are
  the Query members `entityMap` (Boolean) and `entityMapLifetime` (String, "Only applicable if
  entityMap is set to true") of Table 5.2.23-1.
- The map location is the NGSILD-EntityMap request header. Clause 6.23.3.1 has no
  request-header table. Clause 6.23.1 says the POST behaviour "mirrors the one in clause
  6.4.3.2", and clause 4.3.6.7 says "the reuse of a previously created EntityMap can be
  requested by passing the same specific field into a request", naming the header of Table
  6.4.3.2-2 as that field for HTTP. No other binding of the location exists, so Antares Core reads
  the header for POST as for GET.
- `entityMap` that is not a Boolean, `entityMapLifetime` that is not a string or is given
  without `"entityMap": true`, and the header given twice or not a URI are BadRequestData. The
  `entityMap` URL parameter belongs to the GET binding (Table 6.4.3.2-1) and stays 422 on POST,
  as before; the URL parameters POST already took (`limit`, `offset`, `count`, `local`,
  `options`, `format`) are read as before.
- The `@context` as sent is the Link header with `application/json`, or the body's `@context`
  with `application/ld+json`. It is compared as for GET: `"@context": "<url>"`, `["<url>"]` and
  a Link to `<url>` are the same `@context`, the v1.9 core URL in the array changes nothing, and
  another URL or an inline object is another `@context` (BadRequestData). Nothing is fetched to
  compare them.
- Pages, removals, offsets and links are those of GET. The `next` and `prev` links point at
  `/entityOperations/query` with the URL parameters; as for any POST page, the client sends the
  same Query body, and the NGSILD-EntityMap header, with them.
- `count` is served as for GET; the `ordering` member and the ordering URL parameters are refused with a map (422),
  as for GET. Creating a map needs `local=true` (422 otherwise).

**GET and POST share maps.** A map made by GET (or by Create EntityMap) can be used by POST, and
one made by POST by GET, when the parameters are the same. Clause 5.5.14 compares "the same
parameters as in the original request", which are the inputs of the operation of clause 5.7.2.
Clause 6.23.1 gives POST as an alternative way to perform that one operation (so that long
URLs need not be built), and clause 6.23.3.1 binds it to the behaviour of clause 5.7.2. Clause
5.14.4.1 creates a map "for paginating through the included Entities" without naming a
binding. Nothing in the text ties a map to the binding that made it, so Antares Core compares the
operation's parameters (the origin of the previous section) and not their spelling in a URL or
a body. Parameters that only one binding can express, such as several selectors with different
types or id patterns in a POST body, simply never match a GET request.

The POST tests are in `src/http/entity_map_post_tests.rs`, on the memory store and in-process
SQLite with synthetic hives and contexts, none fetched: creation (201) and use (200) with the
location header and links; a body `@context` (string, array, with the core URL, another URL,
inline) against the Link header, both ways; accepted variations (ids, selector sets, type IRI,
paging, representation) and refused ones (q, idPattern, types, attrs, pick of attributes,
scopeQ, geoQ, expandValues, jsonKeys), with the roster unchanged after each refusal; maps made
by GET, POST and Create EntityMap used across bindings; another tenant getting its own map;
malformed members, a doubled header, `count`, ordering, the GET URL flag and creation without
local scope. A generated grid (three seeds, limits 1 to 3, generated weight changes) walks
every page of a GET-made and a POST-made map side by side and requires the same pages, the
same `next` decisions and the same remaining roster, and fails unless it walks at least three
pages and removes at least one candidate. `src/http/entity_map_tests.rs` checks POST with the
creating parameters (200) and without the creating `q` (400). In-process evidence only; the
develop suite has no POST-over-map test, and no ETSI run includes this change.

## Ordering by distance (local Query Entities)

Query Entities orders by distance with `orderBy=<attribute>;dist-asc` or `;dist-desc` and the
reference coordinates in `orderFrom` (GET), or with the `ordering` member of the Query
(`orderBy`, `coordinates`, `geometry`) on POST `/entityOperations/query`, which was ignored before
this change. Distance terms mix with value terms (`location;dist-asc,id`).

What the text provides. Clause 4.23.1 offers ascending and descending sort by distance "from a
specified GeoJSON geometry", "limited to GeoProperties", "calculating spherical distance using the
Haversine formula", and says "Sort ordering is never applied to distributed operations". Clause
4.23.2 puts entities whose attribute "is a GeoProperty" first and those whose attribute "is not a
GeoProperty" after them, "sorted by value"; in the value order, Null and "Attribute does not
exist" come last. Clause 4.23.3 has `orderFrom` represent the coordinates of the reference
geometry as in IETF RFC 7946 section 3.1.2. Table 6.4.3.2-1 makes `orderFrom` "one if orderBy uses
order by distance" and `orderGeometry` a GeoJSON type other than GeometryCollection; Table 5.2.43-1
gives OrderingParams the same members, `geometry` defaulting to "Point". Clause 5.7.2.4 makes
ordering by distance without a location, and a location that is not syntactically valid, a
BadRequestData.

What Antares Core does, as choices where the text is silent:

1. The reference geometry is a Point (`orderGeometry` absent or `Point`). Another valid type
   (Example 10 uses a LineString) is OperationNotSupported (422) once its coordinates are checked,
   because the text does not say how far one geometry is from another; an unknown type,
   GeometryCollection, or coordinates that do not fit the type are BadRequestData.
2. The distance is the one `near` uses: haversine distance to the closest point of the entity's
   geometry, whatever its type. An altitude in `orderFrom` plays no part. Longitude and latitude
   are not range-checked, as for `coordinates`.
3. The first instance of the GeoProperty counts, as for ordering by value.
4. Entities whose attribute is not a GeoProperty are ordered by value in the term's direction
   (`dist-desc` sorts them descending); the text says "sorted by value" without a direction.
   Missing attributes come last in both directions.
5. A distance term names an Attribute: `id`, `type`, `scope` or a member path (`location[type]`)
   is BadRequestData; a sub-attribute (`location.observedBy`) is OperationNotSupported.
6. `orderFrom` or `orderGeometry` without a distance term is BadRequestData rather than ignored.
   `collation` stays OperationNotSupported. On POST, an `ordering` member and `orderBy` URL
   parameters together are BadRequestData, as is an unknown OrderingParams member.
7. Filtering (ids, type, attributes, `q`, geo-query, `scopeQ`) comes first, then the sort, then
   `offset` and `limit`; `count` is the filtered total. Equal distances keep creation order. The
   matches are capped by `ANTARES_ORDER_MAX_ENTITIES`, as for any `orderBy`.
8. A query without `local=true` that a Context Source Registration concerns is refused (422)
   when it orders by distance, following clause 4.23.1. Clause 5.7.2.4 goes further: "If the
   ordering parameter is present and the execution of the operation is not limited to the local
   scope ... BadRequestData". Ordering by value has accepted queries without `local=true` since it
   was added, and still does; ordering by distance does the same when no registration concerns
   the query. Applying the clause 5.7.2.4 rule to every `orderBy` is a behaviour change left for a
   decision.

The tests are in `src/query/order_distance_tests.rs` (points on a meridian, a mirrored pair that
ties exactly, a line, attributes that are not GeoProperties, a tie broken by a later term, the
reference geometry and term checks) and `src/http/distance_order_tests.rs` (synthetic sites
around [0,-20] on the memory and SQLite stores, created out of distance order in two tenants: both
directions, a second reference point, `q` with `offset`, `limit` and `count`, a `near` filter
before ordering, the POST `ordering` member, the refused and unsupported inputs, and a
registration concerning the query). They are supplemental evidence, not a fresh paired
conformance result.

## Context Source identity

`GET /ngsi-ld/v1/info/sourceIdentity` is Retrieve Context Source Identity Information (clauses
5.15.1 and 6.33). Clause 5.15.1.4 asks for "a JSON-LD object representing the identity of the
Context Source itself as mandated by clause 5.2.40", and Table 6.33.3.1-1 allows two answers: 200
with that object, or 501 when the Context Source cannot supply it. Antares Core answered 422
OperationNotSupported, which is neither.

For the default Tenant it now answers 200 with the five mandatory members of Table 5.2.40-1 and
nothing else. Each comes from something Antares Core already publishes, so no new setting was
needed. `id` is its base URL (`ANTARES_BASE_URL`, `docs/CONFIGURATION.md`). `contextSourceAlias`
is the authority of that URL, the pseudonym Antares Core already adds to the Via header of a
forwarded request and treats as itself in loop detection; clause 6.3.18 calls that pseudonym "its
own unique Context Source hostAlias (see clause 5.2.40)", so the two are one value. A registration
that copies the alias makes the loop check work across both brokers. `contextSourceUptime` is the
time since the process started, as an ISO 8601 duration in whole seconds (`PT1H2M5S`), and
`contextSourceTimeAt` is the time of the answer. The optional `contextSourceExtras` is left out.
The response is negotiated like every other retrieval: `application/json` with a Link to the
@context in use, `application/ld+json` with the @context in the body, 406 otherwise; HEAD is the
same answer without a body (IETF RFC 9110), with status 200.

A request naming a Tenant gets 501, whether or not that Tenant holds data. Clause 5.2.40 says the
alias "shall be identifying a specific Tenant" in the multi-tenancy case, and it must remain the
Via pseudonym of requests forwarded for that Tenant. Antares Core has one alias for all Tenants, so
any Tenant alias it reported here would not match what it sends in Via. 501 is the answer clause
5.15.1.4 gives for a Context Source that cannot supply its identity. V1.9.1 names that error
NotImplemented but gives it no type URI, so the ProblemDetails type is `about:blank`, as for the
other HTTP errors without an NGSI-LD type. A blank `NGSILD-Tenant` header names no Tenant.

The develop-suite tests that touch this resource (064_01_01, and 061_03_03, which sends HEAD) are
not rerun here. 061_03_03 and the rest of the 061 family expect 204 and no Content-Length for HEAD,
which comes from ETSI TS 104 176 (the tests are tagged `since_ts104_v1.1.1`); V1.9.1 says nothing
about HEAD, so Antares Core keeps the plain HTTP answer. The tests are in
`src/http/source_identity_tests.rs`: generated base URLs with a port and with a path, uptimes from
zero to more than a day, the alias checked against the Via loop check, the three media types and
406, HEAD, Tenants with and without data, a blank Tenant header, the unbound methods, and another
`/info` path that stays 422; two further base URLs (an IPv6 literal, an upper-case host with a
trailing slash) were chosen after the change was written and passed unchanged.

## The Tenant header on responses

Clause 6.3.14: "If the HTTP header "NGSILD-Tenant" is present in the HTTP request, it shall also
be present in HTTP response", and for the default Tenant "the HTTP header is omitted"; clause
5.5.10 says the same of every operation that applies to a Tenant. Antares Core read the header but
never sent it back. Every response to a request under `/ngsi-ld/` that names a Tenant now carries
it, successes and errors alike (404, 400, 406, 415, 405, the 501 of a named Tenant's source
identity), from one layer around the router, so no handler can leave it out. The layer sits outside
the durable-commit step, so a failed commit's 500 carries it as well; no test exercises that path. The value is the Tenant the operation applied to, as the broker reads the header: trimmed
of surrounding spaces. A blank header names no Tenant and targets the default Tenant, so, as for an
absent header, nothing is sent back. Only the request's own Tenant is ever named, and `/health` is
not an NGSI-LD resource, so it gets none. Notifications already carried the header for subscriptions
of a named Tenant, entity subscriptions (`src/http/tenant_restart_tests.rs`) and Context Source
Registration Subscriptions alike, through the one delivery path; that was not changed.

A Tenant header whose value is not visible ASCII cannot be read as text, and Antares Core then
treats the request as one for the default Tenant, without the header in the answer. That is how the
header was read before this change and is left for a separate decision.

The tests are in `src/http/tenant_response_tests.rs`: generated Tenants (plain, dotted, a URN,
padded with spaces) on create, retrieve, query, update, HEAD, types, delete and eight error answers;
the default Tenant absent and blank; three Tenants holding the same entity id; and the notification
of a registration subscription, named and default, shown apart and passing without the change. A
Tenant with inner spaces on the batch upsert and a 200-character Tenant on the temporal API were
chosen after the change was written and passed unchanged.

## Not implemented in Antares Core

| Feature | Clause | Behaviour today |
|---|---|---|
| `collation`, ordering by distance from a reference geometry other than a Point or on a sub-attribute, and ordering by distance on a query that Context Source Registrations concern (`orderBy` by value and by distance from a Point are implemented for Query Entities, see "Ordering by distance (local Query Entities)"; on the temporal API, Table 6.18.3.2-1 allows ordering by `id` only, which is implemented, and other members are BadRequestData) | 4.23 | 422 OperationNotSupported |
| Linked entity retrieval: `containedBy`, linked `q` with an Entity Type hint, on subscriptions or with Context Source Registrations concerned, and `join` on the temporal API (linked `q` and linked `pick`/`omit` on Query Temporal Evolution of Entities are refused with 400 BadRequestData, as clause 5.7.4.4 requires; `join=inline\|flat` with `joinLevel` is implemented for Retrieve Entity, Query Entities, the POST query and notifications, and linked `q` through one or more Relationships for Query Entities and the POST query, following locally stored entities only) | 4.5.23, 4.9 | 422 OperationNotSupported |
| `csf`; using an EntityMap in Retrieve Entity, a purge or a temporal query (the `entityMap` and `entityMapLifetime` parameters or the `NGSILD-EntityMap` header); the `entityMap` URL parameter on the POST query, whose Query member is used instead; the `entityMap` value of `options` or `format`; and Entity ordering together with a map. Query Entities by GET (`entityMap=true` or the header) and by POST (the Query's `entityMap` member or the header) does use and create local EntityMaps; see "Query Entities over an EntityMap (local scope)". `datasetId` and `expandValues` are implemented | 4.3.6.7, 5.5.9.3, 6.3 | 422 OperationNotSupported |
| Temporal API with the memory store | 5.6.11 to 5.6.16, 5.7.3, 5.7.4 | 422 OperationNotSupported; the SQLite store implements it |
| Distributed temporal and type/attribute discovery operations, EntityMaps beyond local scope (temporal EntityMaps, maps without `local=true`; local maps are implemented, see "EntityMaps (local scope)"), and the conflict checks of exclusive and redirect registrations (registrations, their discovery and subscriptions, and the forwarding of Retrieve Entity, Query Entities and the single-entity, batch and purge provision operations are implemented, clauses 4.3.6, 5.9 to 5.12) | 4.3.6, 4.5.25, 5.14, 6.3.17 | these operations act on local data only |
| `/info` endpoints other than `/info/sourceIdentity` (see "Context Source identity") | 5.7 | 422 OperationNotSupported |
| MQTT notification endpoints. `throttling` and `timeInterval` are implemented for entity subscriptions (see the subscription notes above and `src/http/periodic_tests.rs`), and `timeInterval` for registration subscriptions (clause 5.11) | 5.8 | accepted, not honoured: a subscription with an `mqtt` endpoint is created, but notifications are sent over HTTP only, so each delivery to it fails and is recorded as a failure (`status` `failed`, `timesFailed`). Untested against an MQTT broker |
| Content-Length (411), ETag and `If-Match` | 6.3 | not checked |

`docs/UNSUPPORTED.md` keeps this list with the answer V1.9.1 sanctions for each gap (422
OperationNotSupported, which Antares Core has answered since 2026-11-19 instead of 501) and the number of ETSI tests each one accounts for.

Unsupported retrieval parameters are rejected with 422 OperationNotSupported on purpose: silently ignoring `join`
or `csf` would return a result the client did not ask for, with no sign that anything was
wrong. Type and attribute discovery (`/types`, `/attributes`) reads every entity of the tenant on each
call with the memory store; with the SQLite store it reads census tables that every write keeps up
to date (`docs/STORAGE.md`), so it does not scan entities.

The harness does not test these areas against Scorpio except to confirm the unsupported answers, so
nothing above should be read as compatibility evidence for them.
