# Regression leads from public issue reports

Public issue reports against other NGSI-LD brokers describe situations real deployments meet.
This page turns some of them into functional regression requirements for Antares Core, one slice
at a time. A report is a lead: it is not normative, it is not proof that the other broker's
current version has the defect, and passing our test is not a parity or conformance claim. Each
requirement is tested with our own synthetic data, not with the reporter's fixtures, and the
specification decides what the right behaviour is.

## Named tenants keep their subscriptions and contexts across a restart

Leads: [ScorpioBroker#663](https://github.com/ScorpioBroker/ScorpioBroker/issues/663) (open when
read on 2026-11-19: a subscription created in a non-default tenant; after a restart the broker
does not start, and the reporter finds the subscription stored in the tenant but its @context in
the default one). Related pointers, not tested here:
[#617](https://github.com/ScorpioBroker/ScorpioBroker/issues/617) (a custom @context with a
tenant; the same restart failure reported on an earlier release) and
[#648](https://github.com/ScorpioBroker/ScorpioBroker/issues/648) (subscriptions not notified on
matching updates in one deployment).

Requirement. Two named tenants, each with its own subscription and its own @context, keep both
when the store is closed and opened again; afterwards a matching change in a tenant is notified
only to that tenant's subscription, rendered with that subscription's @context, and nothing is
notified across tenants or to the default tenant.

What Antares Core does, checked at `60744e8` before this entry. A subscription is stored in its
tenant's row of the subscription table with the caller's @context entries inside it
(`_context`, `src/subs.rs`), so it does not depend on a context kept under another tenant.
Hosted @contexts (clause 5.13) are kept under a reserved store key that no request can name and
are restored at startup (`crate::build`, `http::contexts::restore`). Existing tests covered parts
of this: `store::tests::subscriptions_persist` (a tenant's subscription survives a reopen at the
store level) and `http::contexts::tests::hosted_contexts_are_restored_from_the_store`. No test
combined named tenants, distinct contexts and notification routing after a reopen.

Evidence added. `src/http/tenant_restart_tests.rs` (synthetic orchards): the north tenant
subscribes through a hosted @context, the south tenant through an inline one, and `Tree` and
`yield` expand to different IRIs in each. The SQLite store (fsync mode) is closed after the
application is dropped, with the test holding the only reference, and opened again with a fresh
JSON-LD processor that cannot fetch remote documents, the hosted @contexts restored as at
startup. Afterwards each tenant lists only its own subscription, with its own IRIs; neither is
visible from the default tenant or the other tenant; a change in the default tenant, a change in
the south tenant written with the north vocabulary, and a north change below the subscription's
`q` notify nothing; a matching north change and a matching south change each notify only the
owning subscription, with the tenant header, the subscription id and the owning @context in the
body; each subscription's `timesSent` is 1. Removing the restore of hosted @contexts makes the
test fail (504 LdContextNotAvailable when the north subscription is read), so it depends on that
step. No broker behaviour changed: there was no defect to fix.

Notifications in this test go to endpoints under the reserved `.invalid` domain and are captured
in process by a test-only seam (`src/delivery_capture.rs`, compiled only for tests), after the
request is built and before it would be sent; the delivery bookkeeping then runs as for a 2xx.
No socket is opened.

Not verified. A restart of the broker process (the binary stopped and started again, with its
background tickers) and delivery over HTTP to a real receiver: the test reopens the store and
rebuilds the application in one process and captures notifications before the network.
Contexts that are remote documents (not hosted, not inline) after a restart, which depend on the
remote server and the remote-context setting, and the in-memory store's log replay, are not
covered. #617 and #648 are not examined beyond this reading.

## AND-ed `q` terms on one multi-instance Relationship

Lead: [ScorpioBroker#674](https://github.com/ScorpioBroker/ScorpioBroker/issues/674) (open when
read on 2026-11-19). The reporter expects `;`-AND-ed terms on the same multi-instance
Relationship, one on its object and one on a sub-Property, to be met by the same instance, and
cites [#547](https://github.com/ScorpioBroker/ScorpioBroker/issues/547), which concerned members
of one compound Property value. Evidence only: no behaviour was changed.

What V1.9.1 clause 4.9 says. A Query Term "defines a predicate which serves as a matching
condition for Entities". The AND operator selects "those [entities] which meet at the same time
the conditions posed by all the Query Terms affected by such an operator"; AND binds tighter than
OR unless parentheses associate terms (examples 6 and 7). With several instances and "no
datasetId is explicitly addressed", the target object of a Relationship "shall be any object of
such instances", and the target value of a Property "any Value of such instances". A dotted path
addresses a sub-Property "starting with the top-level element as subject". A trailing path in
brackets enters a Property's compound value (examples 9 and 10); "if the evaluation ... does not
result in a defined value, the target element shall be considered as non-existent". Neither the
grammar nor the text has a way to bind two terms to one instance, and the clause's only
instance-related rule is per term ("any"). The `datasetId` request parameter of Query Entities
(clause 5.7.2) selects which instances are returned and is listed after the query filters; it
is not a `q` construct. The clause therefore supports evaluating each term on its own over all
instances and combining the results per entity. Requiring a same-instance match is a reading the
text does not state; whether it is intended is a question for the specification, not settled
here. The clause is not decisive in the sense of naming the case, so behaviour stays as it is.

What Antares Core does, at `bb418d7`. Every term is evaluated by `QTerm::matches`
(`src/query/q.rs`) over all instances of the attribute, and AND or OR combine the per-term results
for the entity. GET and POST queries (both stores evaluate `q` in Rust after index narrowing) and
subscriptions (`compiled.filter.matches`) reach the same evaluator through `EntityFilter`, so
they agree. The `datasetId` parameter filters returned instances at rendering, after `q`.

Evidence added (synthetic crates in bays). `src/query/q_instance_tests.rs`, pure tests:
- the #674 shape, `storedIn=="urn:ngsi-ld:Bay:A";storedIn.level=="high"`, matches a crate whose
  bay A instance is low and whose bay B instance is high, and does not match a single-instance
  crate in bay A on the low level;
- distinct base attributes, OR, AND before OR without parentheses and the parenthesized form,
  unequal ("no object equals"), and existence behave the same way on multi- and single-instance
  crates;
- `storedIn[id]==...`, the report's spelling, never matches: a Relationship's object has no
  members, so the trailing path does not resolve;
- multi-instance Property values (`reading>40;reading<10` with readings 5 and 50) and members of
  compound values in different instances are not correlated either.

`src/http/q_instance_consistency_tests.rs`: with the #674-shaped `q`, GET `/entities`, POST
`/entityOperations/query` and a subscription (notifications captured in process) select the same
two of four crates.

Supported interpretations, recorded and not chosen between: per-term over all instances (the
current behaviour, matching the clause's per-term "any"), or same-instance correlation for terms
sharing a base attribute (the reporter's expectation, not stated in V1.9.1). If correlation were
adopted, open questions include whether it applies across a Relationship's object and its
sub-Properties only or also to Property values, how it interacts with OR and with `!=`, and how it
applies to the default instance versus named datasets.

## Simplified temporal representation of Property, GeoProperty and untimed Property

Lead: [ScorpioBroker#654](https://github.com/ScorpioBroker/ScorpioBroker/issues/654) (open when
read on 2026-11-19, reported against Scorpio 5.0.9): with `format=temporalValues`, a GeoProperty
with observedAt came back in the normalized form, and a Property without observedAt came back as
one-element arrays. The reporter's expected pairs are written time first, the reverse of the
clause's examples, so they are not used as an oracle. Not counted as a conformance gain: no ETSI
test was run and nothing was changed.

V1.9.1 text used. Clause 4.5.9: for each Property, `values` holds "as many array elements as
Property instances ... being represented", each "exactly two array elements: the first element
shall be a Property value and the second element shall correspond to the associated Temporal
Property (for instance observedAt)"; for each GeoProperty, the same with "a GeoProperty value" in
a JSON-LD object "labelled with the type GeoProperty" holding only `values`. Clause 4.11:
`timeproperty` names the Temporal Property a temporal query applies to, observedAt by default.
Clause 5.7.3.4: lastN "shall correspond to the last n timestamps (in descending ordering) of the
temporal property (by default observedAt) within the concerned temporal interval", and instances
are selected by the temporal query (S1). Clause 5.7.3.5 gives the output as the Temporal
Evolution of clause 5.2.20 and says nothing about an empty selection.

What Antares Core does, at `52dbe92`, pinned by `src/http/temporal_values_tests.rs` (synthetic hive
sensors, in-process SQLite) for a provisioned history (POST `/temporal/entities` with explicit
observedAt) and for live writes (POST `/entities` then PATCH):
- the Property with observedAt is `{"type": "Property", "values": [[value, observedAt], ...]}`;
  the GeoProperty is `{"type": "GeoProperty", "values": [[geometry, observedAt], ...]}`, in both
  `format=` and `options=temporalValues`; the clause's shape, so the #654 GeoProperty symptom does
  not occur;
- repeated values at distinct times stay separate data points (41 twice, the same point twice);
- a temporal query on observedAt selects by it, and the untimed Property drops out of the result;
- lastN keeps the last n by observedAt and lists them oldest first;
- `timeproperty=modifiedAt` pairs every attribute, the untimed one included, with the time the
  instance was recorded: one time for everything one provisioning request wrote, distinct
  increasing times for successive live writes (the two recording paths differ here, as they
  should: modifiedAt is when the system recorded the instance, clause 4.8);
- negative control: Retrieve with a window holding no data answers 404 ResourceNotFound.

Readings V1.9.1 leaves open, recorded and not changed:
- With no temporal query, an instance without the associated Temporal Property is paired with
  `null` (`["rest", null]`). The clause asks for one element per instance represented and
  exactly two elements each, but defines no second element when the Temporal Property is absent.
  Other readings: leave such instances out (the reporter's expectation), or pair a system time.
- lastN for instances without the temporal property keeps the latest recorded ones; the clause
  counts timestamps of the temporal property only.
- lastN results are listed oldest first; the clause orders the selection descending but does not
  order the output.
- An empty selection on Retrieve is 404 here; clause 5.7.3.4 removes the entity from S1, and
  clause 5.7.3.5 does not say whether that is ResourceNotFound or an empty evolution.
- A live update that writes an attribute with a value and observedAt equal to the current ones is
  recorded as a new data point (it is a modification at a new modifiedAt); clause 4.5.7 describes
  the evolution as the sequence of instances and has no rule for identical successive ones.
