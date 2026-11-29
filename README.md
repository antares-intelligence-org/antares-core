# Antares Core

Antares Core is an NGSI-LD context broker written in Rust. The crate and the executable are
named `antares-core`, `/health` reports `"broker": "antares-core"`, and configuration uses the
`ANTARES_*` environment variables.

> **No authentication, so localhost by default.** Antares Core v0.1 has no authentication or
> authorization of its own: anyone who can reach its port can read, change and delete every
> entity, subscription and registration in every tenant. That is why it binds to
> `127.0.0.1:1026` by default, the safe default, so only processes on the same machine can reach
> it. Atrium, now in design, is intended to be the way to expose it. Until then, put Core behind
> an authenticating proxy on a restricted network. The next milestone after v0.1 makes Core
> authenticate and authorize its own callers, with an audit log, so that Atrium becomes defense
> in depth rather than the only boundary. To listen elsewhere, set `ANTARES_BIND` (for example
> `ANTARES_BIND=0.0.0.0:1026` for every IPv4 interface). Binding beyond localhost, including
> when Core and the proxy run on separate hosts or containers, lets anyone who can reach the port
> use it unauthenticated, so do it only behind such a proxy on a restricted network. Remote
> `@context` fetching is on by default, which lets clients make the broker fetch URLs; set
> `ANTARES_REMOTE_CONTEXTS=false` where that is not wanted. `docs/CONFIGURATION.md` and
> [ADR 0029](docs/adr/0029-default-bind-and-authentication.md) give the details.

It implements the core of the ETSI
NGSI-LD API (ETSI GS CIM 009 V1.9.1): entities and attributes, JSON-LD contexts, queries with
`q`, type expressions, and geo-queries, batch operations, subscriptions with HTTP notifications,
discovery, and multi-tenancy. It uses the NEC Scorpio broker as its behavioural reference, and a
comparison harness sends identical requests to both brokers to show where they agree and where
they differ.

The project is a working prototype. It runs as a single binary with no database server and has
two stores. The memory store keeps entities in RAM with an optional append-only log replayed at
startup; it is the fastest, but the whole data set must fit in memory (roughly half its NGSI-LD
size). The SQLite store keeps entities, their indexes, and subscriptions in one embedded database
file read through a bounded cache, so it serves data sets larger than the machine's memory and
restarts without replaying anything. `docs/STORAGE.md` explains the choice and the differences.
The SQLite store also serves the temporal API: it records the history of every write in the same
transaction and answers temporal retrieval and queries, including `q`, geo-queries and the
aggregated representation. Antares Core is not a complete NGSI-LD implementation. It stores and
discovers Context Source Registrations, notifies registration subscriptions of them, and
forwards entity retrieval, query and the single-entity and batch provision operations to the
registered sources (distributed operations); temporal and type/attribute discovery operations act
on local data only, and a few retrieval options and the temporal
API with the memory store are not implemented;
`docs/COMPATIBILITY.md` lists exactly what is and is not there, with evidence.

## Quick start

You need Rust (`rustup` installs it; CI and the v0.1 build use 1.100.0, and the declared minimum, 1.96, is
not tested) and a C compiler (`cc`), which two dependencies build from C source.

```sh
cargo build --release
export ANTARES_BIND=127.0.0.1:1026               # the default, written out; see the note at the top before changing it
./target/release/antares-core                      # keeps data in memory only
ANTARES_DATA_FILE=antares.jsonl ./target/release/antares-core   # memory store, kept across restarts
ANTARES_STORE=sqlite ANTARES_DATA_FILE=antares.db ./target/release/antares-core   # on disk, larger than RAM
```

Create an entity, read it back, and query:

```sh
curl -i -X POST http://127.0.0.1:1026/ngsi-ld/v1/entities \
  -H 'Content-Type: application/json' \
  -d '{"id": "urn:ngsi-ld:Vehicle:A1", "type": "Vehicle",
       "speed": {"type": "Property", "value": 42},
       "location": {"type": "GeoProperty", "value": {"type": "Point", "coordinates": [13.40, 52.52]}}}'

curl -s http://127.0.0.1:1026/ngsi-ld/v1/entities/urn:ngsi-ld:Vehicle:A1

curl -sG http://127.0.0.1:1026/ngsi-ld/v1/entities \
  -d type=Vehicle --data-urlencode 'q=speed>40' -d options=keyValues

curl -sG http://127.0.0.1:1026/ngsi-ld/v1/entities -d type=Vehicle -d geometry=Point \
  --data-urlencode 'georel=near;maxDistance==2000' --data-urlencode 'coordinates=[13.401,52.521]'
```

Query strings must be percent-encoded, as NGSI-LD requires of clients (`--data-urlencode` does
that). A raw `<`, `>` or `"` in the URL is rejected with an empty 400 by the HTTP layer before
it reaches the broker; Scorpio is more lenient here (see `docs/COMPATIBILITY.md`).

Subscribe to changes and watch the notifications arrive at a local receiver:

```sh
python3 compare/notify_sink.py 9999 &
curl -i -X POST http://127.0.0.1:1026/ngsi-ld/v1/subscriptions \
  -H 'Content-Type: application/json' \
  -d '{"id": "urn:ngsi-ld:Subscription:fast", "type": "Subscription",
       "entities": [{"type": "Vehicle"}], "q": "speed>100",
       "notification": {"endpoint": {"uri": "http://127.0.0.1:9999/demo"}}}'
curl -s -X PATCH http://127.0.0.1:1026/ngsi-ld/v1/entities/urn:ngsi-ld:Vehicle:A1/attrs \
  -H 'Content-Type: application/json' -d '{"speed": {"type": "Property", "value": 120}}'
curl -s http://127.0.0.1:9999/demo
```

`GET /health` reports the version, commit, durability mode, effective limits, and notification
queue state. All settings are environment variables, described with their rationale in
`docs/CONFIGURATION.md`.

## How it works

Requests are served by `axum` on `tokio`. Incoming payloads are expanded with the `jsonld`
crate (a JSON-LD 1.1 processor) and stored in expanded form, the same model Scorpio uses, so an
entity can be read back with any `@context`. Each request context is processed once into an
active context and cached, which is what keeps JSON-LD from dominating the cost of every
request. Compaction of a page of results runs as one job on a bounded pool of blocking threads;
small jobs whose context is already processed run directly on the request thread.

Both stores keep every entity as LZ4-compressed expanded JSON (expanded JSON-LD repeats the same
IRIs in every attribute and compresses well) plus an index of its id, types, and attribute names,
so most query selection never parses an entity. The memory store holds this in RAM; the SQLite
store holds it in B-tree indexes and an R*Tree for locations, and translates each query into one
statement that walks the most selective index. The global allocator is mimalloc. Without `orderBy`, results come back in creation order, which is
stable across pages. Writes are serialized by a single write gate after expansion, applied in memory, and
appended to the log when one is configured; in fsync mode each mutating request is synced to
disk once, after all of its writes, before it is answered. Notifications are matched on every
change and delivered from a bounded queue by a bounded set of concurrent HTTP clients.

The NGSI-LD v1.9 core context is vendored and compiled in, so the broker works offline except
for user contexts it is asked to fetch.

## Testing

```sh
cargo test                                         # unit tests
python3 bench/crash_test.py --rounds 3             # kill -9 under write load, check every acknowledged write survives
python3 bench/crash_test.py --rounds 3 --fsync
python3 bench/crash_test.py --rounds 3 --store sqlite          # also runs SQLite's integrity check
python3 bench/sync_evidence.py                                  # Linux: fsync calls per acknowledged write, per mode
```

The unit tests include a conformance test that writes the same history to both stores and
compares every query shape, page, count, and the discovery census. `bench/big_run.sh` is the
larger-than-memory test: it runs the broker in a memory-limited cgroup on Linux, loads a data set
larger than the host's RAM, restarts, measures, kills the broker during writes, and verifies
recovery.

`.github/workflows/ci.yml` runs formatting, clippy, the unit tests, the dependency license audit
(`scripts/license_audit.py --strict`), and both crash tests on every push.
`compare/README.md` explains how to run the Scorpio comparison, and `bench/run_suite.sh` runs the
startup, load, latency, and memory suite against both brokers on one host. Both need Docker for
Scorpio and an x86_64 host for trustworthy Scorpio numbers.

## Where things stand

Compatibility: across 135 identical requests in nine areas, the final build shows no unexpected
differences on two independent x86_64 hosts, with either store. On the quieter host 84 steps match exactly, 14
differ only in an order the specification leaves open, and 37 are known, categorized
differences. Most of those are cases where the harness shows Scorpio 6.0.2 deviating from the
specification (for example losing the type selection on a top-level `q` OR, answering 406 when
no `Accept` header is sent, or creating an attribute that a partial update should have
rejected). The rest are features Antares Core does not implement yet. Details and clause
references are in `docs/COMPATIBILITY.md`.

Conformance: ETSI's own NGSI-LD test suite (release v1.8.1; there is none for V1.9.1) is run
against each release candidate, with the 12 MQTT notification tests excluded because the runs
have no MQTT broker, so MQTT notification is untested. A release's figures are in its release
notes, published with the release on the repository's Releases page rather than in this tree,
because they name the release commit and the checksums of its files. `docs/CONFORMANCE.md` records earlier runs at the commits they name, with every Antares Core
failure checked against V1.9.1, and `docs/UNSUPPORTED.md` lists the missing features. None of
this is a parity claim, and the comparison below is not a conformance claim.

Temporal API: with the SQLite store, 38 more steps compare temporal behaviour; on host A, 27
match and 11 are known differences, again with no unexpected difference in four runs. Most are
Scorpio deviating from the specification (time bounds of `after` and `between`, no history
entry for a deleted attribute, 204 instead of 404 for unknown instances). One is a Scorpio defect
that matters operationally: after a merge that updates an existing attribute, Scorpio 6.0.2
silently lost the history of every write in the same batch.

Performance: on one x86_64 host, with Scorpio 6.0.2 and Antares Core measured one after the other
on the same synthetic data, Antares Core in fsync mode (the comparable durability) loaded 100,000
small entities at about 15,000 per second against Scorpio's 5,200, answered get-by-id in 0.26 ms
against 1.6 ms (p50) and a 100-entity type query in 14 ms against 59 ms, and served 1,300 against 360
requests per second under 16 concurrent clients. This compares an in-memory broker with a
disk-backed one on a data set that fits in RAM; it says nothing about data sets that do not, and
the memory figures of the two are not comparable. `docs/BENCHMARKS.md` gives the full tables,
method, and what the numbers do and do not show.

Larger than memory: on the same 16 GB host, the SQLite store loaded 4.5 million entities (21.8 GB
on disk, about 20 GB of NGSI-LD) while confined to 2 GiB of memory including page cache, with the
process itself at 120 to 150 MiB. It restarted in 0.03 s, answered cold get-by-id in 1.4 ms and
100-entity type and geo queries in 18 to 78 ms (p50), and lost none of 118,200 acknowledged
writes when killed during a load. Under the same limit the memory store was killed by the kernel
after about 1 GB. A `q` filter that matches rarely on a type of a million entities did not finish
within the 30 s budget, because attribute values were not indexed when this was measured. Equality
and ranges in `q` now use a value index (`docs/adr/0015-index-attribute-values.md`); the other
filters still scan, tracked as KI-1 in `docs/KNOWN_ISSUES.md`. On data that fits in RAM,
the SQLite store writes at a third to 60 percent of the memory store's rate and reads at about the
same speed.

Open items, roughly in order of value. First, committed as the next milestone: Core authenticates and authorizes its own callers (mechanism to be decided; candidates are mutual TLS and a Unix socket for a single host), with per-caller authorization and an audit log ([ADR 0029](docs/adr/0029-default-bind-and-authentication.md)). Then a PostgreSQL/PostGIS store, which would also allow a same-database
comparison with Scorpio; indexes for the `q` filters the value index does not serve (patterns,
inequality, existence, dates and times, paths into an attribute; KI-1); `containedBy` and `q` over
linked entities; distributed temporal and type/attribute discovery operations; an allow-list for remote `@context` hosts; accepting unencoded `<`, `>`
and `"` in query strings as Scorpio does; and faster log replay for the memory store.

## Documentation

| Document | Contents |
|---|---|
| `docs/CONFORMANCE.md` | ETSI conformance suite results for both brokers, with every Antares Core failure checked against V1.9.1 |
| `docs/COMPATIBILITY.md` | what was tested, categorized differences from Scorpio, what is not implemented |
| `docs/UNSUPPORTED.md` | every feature Antares Core lacks, how it answers today, and the answer V1.9.1 sanctions |
| `docs/CONFIGURATION.md` | every setting, durability modes, why the limits are what they are, security notes |
| `docs/STORAGE.md` | the two stores, why SQLite, schema, durability evidence, and how they differ |
| `docs/KNOWN_ISSUES.md` | understood problems not yet fixed, with reproduction and what decides the fix |
| `docs/BENCHMARKS.md` | method, hosts, results, and caveats |
| `docs/LICENSING.md` | licenses of everything used or referenced, and open licensing questions |
| `CONTRIBUTING.md` | contributing under the Developer Certificate of Origin: signing off commits and the DCO check |
| `compare/README.md` | running and extending the comparison harness |

## License

Copyright 2026 Scientix.ai Inc. Licensed under the Apache License 2.0; see `LICENSE` and
`NOTICE`. Third-party material and how it was checked is
described in `docs/LICENSING.md`.
