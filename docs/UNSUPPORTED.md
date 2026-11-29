# Unsupported features

This page lists what Antares Core does not implement from ETSI GS CIM 009 V1.9.1, how it answers a
client that asks for it today, and what the specification says that answer should be. It is kept
apart from the conformance counts in `docs/CONFORMANCE.md` on purpose: a feature that is missing
stays missing whatever status code reports it, and changing how a gap is reported is not progress
on the gap.

## What V1.9.1 sanctions

V1.9.1 has no general "not implemented" error. NotImplemented is not among the error types of
Table 5.5.2-1, and HTTP 501 appears in only three places: NoMultiTenantSupport (Table 6.3.2-1),
a Context Source that cannot supply its identity (clause 5.15.1.4), and a registered Context
Source that cannot produce an additional representation (clause 6.3.7). For a broker, clause 5.5.6
says: "If the NGSI-LD endpoint is not capable of executing the requested operation, an error of
type OperationNotSupported shall be raised", which Table 6.3.2-1 maps to 422. The update and merge
operations repeat it for NGSI-LD Null (5.6.2.4, 5.6.4.4, 5.6.17.4). For an unknown or unsupported
query parameter, clause 6.3.20 says InvalidRequest (400) "should" be raised.

Antares Core answered missing features with 501 NotImplemented until 2026-11-19, and since then
answers them with 422 OperationNotSupported and a detail naming the feature ("... is not supported
by Antares Core"). Of the three 501 cases V1.9.1 sanctions, one applies: Antares Core answers its
Context Source identity for the default Tenant and 501 for a named Tenant, whose alias it cannot
supply (`docs/COMPATIBILITY.md`, "Context Source identity"). It supports Tenants, and it does not
offer additional representations as a registered Context Source. The column "Antares Core today" below gives the
status code; whatever the code, every row is a missing capability, and the ETSI runs keep counting
these answers as "unsupported" (the rule in `conformance/README.md`, amended on 2026-11-19 to
recognise the OperationNotSupported error type rather than a bare 422). No unsupported answer was
added to turn a failure into "unsupported".

## The list

Notification triggers other than the defaults (clause 5.2.12, 11 not-implemented tests in run
`01c4d81`) were implemented in `da62b14` and are no longer listed. `/jsonldContexts` management (clause 5.13, 61
not-implemented tests in run `01c4d81`) was implemented after `7ef7e06`; what it leaves out is listed. Attribute projection (`pick`, `omit`,
clause 4.21; 57 unsupported tests in run `01c4d81`) was implemented for entities, queries and
notifications after that, and for the temporal API in `db9ed92`. The Language Filter (`lang`, clause 4.15) followed, with the
same scope, and then the `datasetId` filter of entity retrieval and queries (clauses 4.5.5,
5.7.1.4, 5.7.2.4; 6 unsupported tests), which notifications apply too. Entity ordering (`orderBy`, clause 4.23; 18 unsupported tests) followed
for Query Entities, with the limits listed, and the Scope Query Language (`scopeQ`, clause 4.19) for
Query Entities and subscriptions, with the scope grammar of clause 4.18 checked on writes. Temporal
queries order by `id` (`asc` or `desc`), the only member Table 6.18.3.2-1 allows them; ordering a
temporal entity by an attribute would need a rule for which of its instances counts, which V1.9.1
does not give, so other members are BadRequestData. The aggregated temporal representation (clause 4.5.19; 9
unsupported tests) followed, and then the Scope's temporal evolution with `scopeQ` on the temporal
API (clauses 4.5.6, 4.18, 4.19, Annex C.5.16), with the limits `docs/COMPATIBILITY.md` lists under
"Scope over time". `expandValues` (clause 4.9) followed for Query Entities, Query Temporal
Evolution and subscriptions, as `docs/COMPATIBILITY.md` describes under "Values expanded before a
query"; a Context Source Registration Subscription refuses it with 422 OperationNotSupported.
ListRelationship validation and its `q` semantics (clauses 4.5.22, 4.9) followed, as
`docs/COMPATIBILITY.md` describes under "ListRelationship", with the Relationship behaviours it
leaves as they were. Ordering by distance from a Point (clause 4.23) followed for Query Entities,
GET and POST, as `docs/COMPATIBILITY.md` describes under "Ordering by distance (local Query
Entities)", with the limits listed.

Counts are Antares Core tests in the v1.8.1 gate suite, run `01c4d81` (unsupported: answered 501 in that run, 422 OperationNotSupported since;
not-implemented: failed without either, from `conformance/triage.json`).

| Feature | Clause | Antares Core today | V1.9.1 answer | v1.8.1 tests |
|---|---|---|---|---:|
| Distributed temporal and type/attribute discovery operations (Retrieve Entity, Query Entities and the single-entity, batch and purge provision operations are forwarded to matching Context Sources) | 4.3.6 | these operations act on local data only | 422 OperationNotSupported | counted with the federation tests |
| EntityMaps beyond local scope: creation without `local=true`, temporal EntityMaps, using a map in a retrieval, a purge or a temporal query, and ordering with a map; local maps are created, retrieved, updated and deleted, and Query Entities (GET and POST) pages over them (docs/COMPATIBILITY.md, "EntityMaps (local scope)" and "Query Entities over an EntityMap") | 4.3.6.7, 4.5.25, 5.14 | 422 OperationNotSupported | 422 OperationNotSupported | develop suite only (`ContextSource.EntityMaps`, 23 tests, not rerun) |
| Linked entity retrieval: `containedBy`, linked `q` with an Entity Type hint, on subscriptions or with Context Source Registrations concerned, and `join` on the temporal API (linked `q` and linked `pick`/`omit` on Query Temporal Evolution of Entities are refused with 400 BadRequestData, as clause 5.7.4.4 requires; `join` and `joinLevel` are implemented for Retrieve Entity, Query Entities, the POST query and notifications, and linked `q` through one or more Relationships for Query Entities and the POST query, following locally stored entities only) | 4.5.23, 4.9 | 422 OperationNotSupported | 422 / 400 | counted with the join tests |
| `collation`; ordering by distance from a reference geometry other than a Point (`orderGeometry`), on a sub-attribute, or on a query that Context Source Registrations concern (ordering by distance from a Point is implemented for Query Entities, docs/COMPATIBILITY.md, "Ordering by distance (local Query Entities)") | 4.23 | 422 OperationNotSupported; strings sort case-insensitively, then by code point, not by full ICU root collation | 422 / 400 | counted with the ordering and temporal tests |
| Periodic invalidation of Cached @contexts; the optional lastUsage, numberOfHits, expiresAt and extraInfo members | 5.13.1, 5.13.3.5 | a Cached @context is kept until it is deleted or reloaded through `/jsonldContexts`; the optional members are not reported | - | not counted (the suite tests the members only when present) |
| Temporal API with the memory store | - | 422 OperationNotSupported (the temporal API needs `ANTARES_STORE=sqlite`) | 422 | not tested (runs use SQLite) |
| MQTT notification endpoints (`throttling` and `timeInterval` are implemented; docs/COMPATIBILITY.md) | 5.8 | accepted, not honoured: the subscription is created, each delivery fails over HTTP and is recorded as a failure | 422 OperationNotSupported | 12 tests not run (no MQTT broker in the runs) |

The rows that say "accepted, not honoured" are the worst of these answers: a client learns of the
gap only by never receiving what it asked for. Refusing such a subscription at creation, with 422,
is the next fix for each of them.

The POST form of Query Temporal Evolution (clause 6.24), added in `01c4d81`, answers the Query
members that the GET form refuses (`join`, `joinLevel`, `containedBy`, `csf`, `entityMap`) with
the same answer, so that the two forms agree; it adds no new
kind of gap. Both forms accept `q` and geo-queries.
