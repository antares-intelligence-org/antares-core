# Configuration

Antares Core reads its configuration from environment variables at startup. Every variable is
optional. Invalid values (not a number, zero where a minimum applies, overflow, a default page
size above the maximum, `ANTARES_FSYNC` without a data file, the SQLite store without a data
file, an unknown store name, a boolean other than
`true`/`false`/`yes`/`no`/`1`/`0`) stop the broker with an error naming the variable, rather than falling
back silently. `GET /health` reports the effective limits and durability mode of a running
broker, and which store it uses.

## Variables

| Variable | Default | Meaning |
|---|---|---|
| `ANTARES_BIND` | `127.0.0.1:1026` | Listen address. Localhost by default because the broker has no authentication of its own; see "Security notes" before changing it |
| `ANTARES_BASE_URL` | `http://localhost:<port>` | Public base URL used in served `@context` links |
| `ANTARES_STORE` | `memory` | `memory`: all entities in RAM, with an optional log. `sqlite`: entities and indexes in a SQLite database on disk, for data sets larger than memory (see `docs/STORAGE.md`) |
| `ANTARES_DATA_FILE` | unset | Memory store: append-only JSON-lines data log; unset means volatile (everything is lost on exit). SQLite store: the database file, required |
| `ANTARES_FSYNC` | `false` | With a data file: make each write request durable on the storage device before answering it |
| `ANTARES_SQLITE_CACHE_MB` | `256` | SQLite store: page cache shared by all its connections, in MiB. The operating system's file cache comes on top |
| `ANTARES_SQLITE_READERS` | CPU count | SQLite store: read connections (queries running at once); writes use one more connection |
| `ANTARES_TEMPORAL_RECORD` | `true` | SQLite store: record every core API write in the temporal evolution of the entity, in the same transaction. `false` keeps only what is written through the temporal API |
| `ANTARES_ORDER_MAX_ENTITIES` | `10000` | Matches a query with `orderBy` may sort in memory; above it the query is refused with TooManyResults (403) |
| `ANTARES_ENTITY_MAP_LIFETIME_S` | `3600` | Lifetime of an EntityMap created without `entityMapLifetime` |
| `ANTARES_ENTITY_MAP_MAX_LIFETIME_S` | `86400` | Longest lifetime an EntityMap is given or extended to; longer requests are capped |
| `ANTARES_ENTITY_MAPS_MAX` | `1000` | Live EntityMaps held per tenant; above it a new map is refused with Conflict (409), and no live map is dropped |
| `ANTARES_ENTITY_MAPS_TOTAL_MAX` | `1000` | Live EntityMaps held by the process across all tenants; above it a new map is refused with Conflict (409), and no live map is dropped. Must be at least `ANTARES_ENTITY_MAPS_MAX` |
| `ANTARES_ENTITY_MAP_MAX_ENTITIES` | `10000` | Entities one EntityMap may hold; above it the creation is refused with TooManyResults (403) |
| `ANTARES_TEMPORAL_MAX_INSTANCES` | `1000` | Instances of one attribute in one temporal response; above it the response is partial (206 with `Content-Range`) |
| `ANTARES_REMOTE_CONTEXTS` | `true` | Allow fetching remote `@context` documents named by clients |
| `ANTARES_DEFAULT_LIMIT` | `50` | Page size when a query sends no `limit` |
| `ANTARES_MAX_LIMIT` | `1000` | Largest `limit` accepted; above it, 403 `TooManyResults` |
| `ANTARES_MAX_RESPONSE_BYTES` | `16777216` (16 MiB) | Largest query response body; above it, 403 `TooManyResults` |
| `ANTARES_MAX_BODY_BYTES` | `33554432` (32 MiB) | Largest request body; above it, 413 |
| `ANTARES_QUERY_TIMEOUT_MS` | `30000` | Time budget of one query; above it, 403 `TooComplexQuery` |
| `ANTARES_JSONLD_CONCURRENCY` | CPU count | JSON-LD expansion and compaction jobs running at once |
| `ANTARES_NOTIFY_CONCURRENCY` | `64` | Notification deliveries in flight at once |
| `ANTARES_NOTIFY_QUEUE` | `10000` | Notifications waiting for delivery; beyond it new ones are dropped, logged, and counted in `/health` |
| `ANTARES_NOTIFY_TIMEOUT_MS` | `10000` | Timeout of one notification delivery |
| `ANTARES_FORWARD_TIMEOUT_MS` | `10000` | Timeout of one request forwarded to a registered Context Source (distributed operations, clause 4.3.6); a source that does not answer in time is left out of the result |
| `ANTARES_CONTEXT_TIMEOUT_MS` | `10000` | Timeout of one remote `@context` fetch |
| `RUST_LOG` | `info` | Log filter (`tracing` syntax, for example `warn` or `antares_core=debug`) |

## Durability modes

| Mode | How to select it | A write is acknowledged after | Survives |
|---|---|---|---|
| volatile | no `ANTARES_DATA_FILE` | it is in memory | nothing; a restart starts empty |
| flush | `ANTARES_DATA_FILE=...` | its log record is written to the operating system | a crash or kill of the broker process |
| fsync | `ANTARES_DATA_FILE=...` and `ANTARES_FSYNC=true` | the log has been synced to the storage device (`fdatasync`) | additionally, an operating system crash or power loss, as far as the device honours the sync |
| sqlite-flush | `ANTARES_STORE=sqlite` and `ANTARES_DATA_FILE=...` | its transaction is committed to the write-ahead log (SQLite `synchronous=NORMAL`) | a crash or kill of the broker process; after a power loss the database is consistent but the last commits may be missing |
| sqlite-fsync | as above, and `ANTARES_FSYNC=true` | its transaction is committed and the write-ahead log synced (`synchronous=FULL`, and `fullfsync` on macOS) | additionally, an operating system crash or power loss, as far as the device honours the sync |

In fsync mode the sync is a group commit: one sync per mutating HTTP request, after all of its
writes and before its response, so a batch of 500 entities costs one sync. A request whose sync
fails is answered with 500 `InternalError` and must be treated as not acknowledged. With the
memory store its changes may already be visible to readers; with the SQLite store they are
rolled back. The SQLite store commits one transaction per mutating request in both of its modes,
and readers see only committed transactions, so a client never reads a write that was not made
durable to the degree of the mode.

At startup the memory store replays its log: a corrupt record (for example a torn last line after a crash) is
logged and skipped, and the log is rewritten with one record per live entity and subscription.
The SQLite store has no replay: SQLite recovers from its write-ahead log when the file is
opened, so startup time does not grow with the data. `bench/crash_test.py` checks that every
acknowledged write survives a `SIGKILL` in all four modes (`--store sqlite` for the SQLite store,
which also runs SQLite's integrity check on the recovered file). It cannot simulate power loss, so the fsync guarantee rests on the operating system
and device, not on that test.

For comparison, Scorpio stores everything in PostgreSQL, whose default `synchronous_commit=on`
corresponds to Antares Core's fsync and sqlite-fsync modes. Benchmarks that compare the two should
say which Antares Core mode they used; `docs/BENCHMARKS.md` reports each.

## Why these limits and defaults

Scorpio is the behavioural reference for this project, not the authority on operational
ceilings. Where Scorpio has a limit, Antares Core makes the corresponding limit configuration,
picks a default it can justify for its own architecture, and documents both.

### Page size: `ANTARES_DEFAULT_LIMIT` and `ANTARES_MAX_LIMIT`

NGSI-LD leaves both numbers to the implementation. Clause 5.5.9.1 of ETSI GS CIM 009 V1.9.1
defines the default page size as "defined by the NGSI-LD implementation", and the API binding
only requires that an over-large `limit` is rejected with `TooManyResults`. Neither 20 nor 50 nor
1000 is normative. Antares Core uses Scorpio's values (Scorpio properties
`scorpio.entity.default-limit=50` and `scorpio.entity.max-limit=1000`, both configurable in
Scorpio too) so that clients written against Scorpio see the same paging.

A larger `ANTARES_MAX_LIMIT` is safe to configure because it is not the only safeguard. Every
query is also bounded by `ANTARES_MAX_RESPONSE_BYTES` (a page that would exceed it is refused
with 403 `TooManyResults`, never truncated), by `ANTARES_QUERY_TIMEOUT_MS`, and by
`ANTARES_JSONLD_CONCURRENCY` for the compaction work. A page of 1000 large entities (about 25 KB
each in the normalized form) is roughly 25 MB, which the default byte limit refuses; raise both
together and measure on the target host. There is no universal "right" ceiling: it depends on
entity size, durability mode, concurrency, and the host.

Paging rules that Antares Core enforces regardless of configuration: `limit=0` is accepted only
with `count=true` (Table 6.3.10-1), malformed or negative `limit`/`offset` values are 400
`InvalidRequest`, pages are ordered by creation and that order is stable (an entity never
appears on two pages of an unchanged result set), and `next`/`prev` links carry every original
query parameter. A count-only request (`limit=0&count=true`) carries no `next` or `prev` link:
it retrieves no elements, so it has no neighbouring page (clauses 5.5.9.1, 6.3.10, 6.3.13).

### Temporal instances: `ANTARES_TEMPORAL_MAX_INSTANCES`

A temporal response grows with the number of attributes times the number of instances each has,
so the page size alone does not bound it. The specification lets a broker return part of the
instances and say so (206 Partial Content with a `Content-Range: DateTime start-end/size`
header, clause 6.3.10). The cap applies to each attribute of each entity on its own, and the
`Content-Range` is the span of the instances returned, over every attribute and entity in the
response. It is not a cursor. When the response holds more than one attribute or entity, an
attribute that was cut can have instances inside that span that were not returned, so asking
for the next range with `timeAt` (or, backwards, `endTimeAt`) taken from the header can miss
instances, and the last response does not show it
([KI-3](KNOWN_ISSUES.md#ki-3-a-partial-temporal-response-is-not-a-continuation-cursor)). Clause
6.3.10 defines the header but not the request that continues from it, so this describes how
Antares Core fills the header, not a claim about the specification. The default of 1000
matches `ANTARES_MAX_LIMIT`, so one attribute's instances in one response are bounded like the
entities of one page. `lastN` larger than the cap is cut to the cap and also answered with 206.
A list response (Query Temporal Evolution) is in addition bounded by
`ANTARES_MAX_RESPONSE_BYTES`; a single retrieved entity is bounded by this cap and the number of
its attributes. Raise it with the byte limit and measure; Scorpio's own temporal limits were not
used as guidance.

### Ordering: `ANTARES_ORDER_MAX_ENTITIES`

A query with `orderBy` (clause 4.23), by value or by distance, has to see every match before it
can return any page, so it reads all matches into memory and sorts them, where an unordered query
stops at the end of the requested page. The cap bounds that memory and time per request: at a few kilobytes per expanded
entity, 10000 matches stay in the tens of megabytes and sort in milliseconds. Above the cap the
query is refused with TooManyResults rather than sorted partially, since a partial sort would
return a wrong order; narrow the query (type, q, geo) or raise the cap and measure. Scorpio's
ordering limits were not used as guidance.

### EntityMaps

An EntityMap (clause 5.14) is held in memory until it expires. The text leaves the lifetime to
the broker ("possibly overriding the requested duration"). One hour by default is long enough to
page through a large result by hand and short enough that abandoned maps do not accumulate; one
day as the maximum keeps a requested `P1Y` from pinning memory for a year. A map over the Entity
cap is refused with TooManyResults rather than truncated, because a truncated map would look
complete. Maps do not survive a restart: a broker started over the same data file has the
Entities and no maps. Scorpio's settings were not used as guidance.

Live maps are held under two limits. A tenant holds at most `ANTARES_ENTITY_MAPS_MAX`, and the
process holds at most `ANTARES_ENTITY_MAPS_TOTAL_MAX` across all tenants; the broker refuses to
start when the first is larger than the second. At either limit a new map is refused with
Conflict (409) and no live map is dropped, because its client relies on the `expiresAt` it was
given. The two refusals say different things on purpose. The tenant's refusal names its own
earliest expiry, which is the caller's own data. The process refusal says only that the broker
holds its maximum and to retry later, because the maps filling the process may belong to other
tenants, and their number, ids and expiries are not the caller's to see; the broker logs a
warning carrying the held count and the ceiling, and nothing about tenants or maps. A map that
expires or is deleted frees its place under both limits.

Expired maps are reclaimed across tenants. The store keeps every live map in one index ordered by
expiry, and each EntityMap operation (create, retrieve, update or delete, in any tenant) first
removes every map at or past its expiry. A tenant that is never addressed again therefore does
not keep its expired maps past the next EntityMap operation anywhere, the index never holds more
entries than there are maps (at most the ceiling), and each expired map costs one removal. A
map past its `expiresAt` cannot be used whether or not it has been reclaimed yet; a broker that
receives no EntityMap operation keeps expired maps in memory until it does, within the ceiling.

The default ceiling equals the default per-tenant limit, so a single tenant behaves as before and
several tenants share the same worst case instead of multiplying it: a thousand maps at up to ten
thousand Entity ids each, about a gigabyte at roughly a hundred bytes per id, and a few megabytes
in practice. A deployment with many tenants can lower the per-tenant limit below the ceiling (100
per tenant under a ceiling of 1000, say) so that no single tenant can take every place.

What the ceiling bounds is the number of live maps the process holds and, with
`ANTARES_ENTITY_MAP_MAX_ENTITIES`, the Entity ids they hold. It does not bound the work of
creating a map, and four limits remain, recorded here rather than hidden. First, the Entity cap
bounds the matches a creation collects (at most cap + 1, read as full Entity bodies before their
ids are kept), not the work of finding them: candidates that fail `q` or the geo-query are read
and dropped without limit, and the targets of a Linked Entity term are collected in full, as for
Query Entities; only `ANTARES_QUERY_TIMEOUT_MS` bounds that work (the SQLite store stops its
statement at the deadline, the memory store first lists every Entity that passes the id, type and
attribute selection and its worker finishes after the request has been answered with
TooComplexQuery). Second, the place is checked before selection and again when the map is added,
but not reserved: creations running at the same time may all do their selection, and those that
no longer fit are refused when they are added, so the ceiling holds for stored maps but not for
selections in flight. Third, a tenant label that holds no Entities still gets an empty map, as
its Query Entities answers an empty list; such maps count against both limits like any other.
Fourth, the ceiling covers EntityMaps only, not the other per-tenant state of the broker. The
follow-up is an ids-only store selection, so that the Entity cap bounds memory by ids rather than
bodies, and a memory-store query worker that stops at the deadline.

### Body and response size

`ANTARES_MAX_BODY_BYTES` (32 MiB) is generous enough for a batch of 1000 typical entities and
small enough that a single request cannot exhaust memory. `ANTARES_MAX_RESPONSE_BYTES` (16 MiB)
bounds the memory one query response can pin while it is serialized and sent.

### Concurrency and queues

JSON-LD compaction and expansion are CPU-bound and run on a blocking pool; capping them at the
CPU count keeps request latency predictable under load instead of letting hundreds of jobs
thrash. Notifications are delivered from a bounded queue: when subscribers are slow or down, the
broker drops (and counts) new notifications rather than growing memory without bound. What shares
that queue, what a drop means for a subscriber, and what delivery is and is not promised are described in
`docs/NOTIFICATION_DELIVERY.md`.

## Command-line arguments

Antares Core is configured by environment variables only and does not parse its command line
today: any argument, `--version` and `--help` included, is ignored, and the broker starts with
the configuration above, which by default listens on `127.0.0.1:1026`. Identify a build by the
SHA-256 of the binary or by `/health` (`version`, `commit`) of a running instance, not by passing
flags. The test harnesses enforce this (`conformance/launch_guard.py`).

Planned, not implemented in v0.1: `--version` and `--help` print and exit before any
listener is bound or any store is opened; an unknown argument is an error that exits non-zero
before startup; and no argument changes the bind address implicitly.

## Security notes

`ANTARES_REMOTE_CONTEXTS=true` lets a client make the broker fetch any `http`/`https` URL it
names in a `Link` header or `@context`, which is what NGSI-LD requires for remote contexts and
what Scorpio does too. It is also a server-side request forgery vector on networks where the
broker can reach internal services. Fetches are limited to `http`/`https`, 2 MiB, and
`ANTARES_CONTEXT_TIMEOUT_MS`, and fetched contexts are cached, but destinations are not
filtered. Deployments that do not need arbitrary remote contexts should set
`ANTARES_REMOTE_CONTEXTS=false` (the vendored core context and contexts sent inline still work).
An allow-list of context hosts is on the open items list in the README.

### Listen address: `ANTARES_BIND`

Antares Core v0.1 has no authentication or authorization of its own. Anyone who can reach its
port can read, change and delete every entity, subscription and registration in every tenant.
So it binds to `127.0.0.1:1026` by default, the safe default: only processes on the same machine
can reach it. Atrium, now in design, is intended to be the way to expose it. Until then, put
Core behind an authenticating proxy on a restricted network. Like Scorpio's default
deployment, it expects such a gateway in front of it
([ADR 0029](adr/0029-default-bind-and-authentication.md)).

To listen elsewhere, set `ANTARES_BIND` to a socket address: one interface's address, or
`ANTARES_BIND=0.0.0.0:1026` for every IPv4 interface. The broker logs the address it listens on at startup (`Antares Core listening`, with
`bind`).

Binding beyond localhost lets anyone who can reach the port use the broker unauthenticated.
That includes running Core and the proxy on separate hosts or in separate containers: inside a
container, `127.0.0.1` is the container's own loopback, so a published port reaches nothing
unless `ANTARES_BIND` is set to the container's interface, and then whatever can reach that
interface can use the broker. Do it only behind such a proxy, on a network restricted to the
proxy.

This is a v0.1 limit, not the design. The next milestone makes Core authenticate and authorize
every caller itself, independent of Atrium, with per-caller authorization and an audit log. The
mechanism is still to be decided; the candidates are mutual TLS, and a Unix socket for callers
on a single host. Atrium is then defense in depth rather than the only boundary
([ADR 0029](adr/0029-default-bind-and-authentication.md)).
