# Storage

Antares Core has two entity stores behind one small interface (`src/store/mod.rs`,
`trait EntityStore`). The memory store keeps every entity in RAM and is the fastest option for
data sets that fit there. The SQLite store keeps entities, their indexes, and subscriptions in one
database file read through a bounded cache, so the data set is limited by disk rather than
memory. `ANTARES_STORE` selects the store; `docs/CONFIGURATION.md` lists the settings.

## The problem

The memory store needs roughly half the normalized size of the data in RAM, and its restart
replays the whole log. A 50 GB data set would need about 26 GB of memory and a replay of roughly
140 GB of log; on a 16 GB host it cannot start at all. Measured: under a 2 GB memory limit the
memory store was killed by the kernel after loading about 1 GB of entities (see
`docs/BENCHMARKS.md`). The goal of this work was an embedded store, with no separate database
server, whose memory use is set by configuration and not by the data, while keeping the NGSI-LD
behaviour identical.

## Choice: SQLite, embedded

Three embedded options were evaluated against what the broker needs: replacing an entity in
place, a secondary index on type and on attribute names, geo search, ordered pagination, crash
safety with a choice between flushing and syncing, a single file to deploy and back up, and a
schema that can later move to PostgreSQL.

| | SQLite (`rusqlite`, bundled) | redb | fjall |
|---|---|---|---|
| Model | relational, B-trees, SQL | copy-on-write B-tree key/value | LSM-tree key/value |
| Secondary indexes | built in | written by hand | written by hand |
| Geo index | R*Tree module built in | none | none |
| Crash safety | WAL; `synchronous` FULL or NORMAL | copy-on-write commits | write-ahead journal |
| Inspectable | `sqlite3` CLI, any SQL tool | library only | library only |
| Path to PostgreSQL | same tables and queries, modest SQL changes | redesign | redesign |
| License | public domain; crates MIT | MIT OR Apache-2.0 | MIT OR Apache-2.0 |

SQLite was chosen because it provides the indexes, the R*Tree for geo-queries, and the durability
modes the broker needs without writing them, and because a relational schema now is the shortest
path to the PostgreSQL/PostGIS backend that comes next. redb and fjall are good stores, but either
would have meant hand-building and maintaining secondary indexes and a spatial index. They were
compared on paper, not benchmarked against each other; a write-heavy workload is where an LSM
store such as fjall might win, and that is worth measuring if write throughput becomes the
constraint.

## Schema

All in one file (`ANTARES_DATA_FILE`), WAL mode:

| Table | Contents |
|---|---|
| `entities(seq, tenant, id, body)` | each entity once, LZ4-compressed expanded JSON-LD; `seq` is the creation sequence that gives query order |
| `entity_types(tenant, type, seq)` | one row per entity type, primary key in that order |
| `entity_members(tenant, member, seq)` | one row per top-level member (what the `attrs` filter tests) |
| `entity_values(tenant, member, value, seq)` | one row per value of each attribute, as `q` compares it: numbers, strings (the first 128 bytes) and booleans; an attribute with more than 64 values has one row that says so |
| `entity_locations` (R*Tree) | bounding box of each entity's `location` |
| `census_types`, `census_attrs`, `census_links` | counts behind `/types` and `/attributes`, kept up to date on every write, so discovery never scans entities |
| `names(id, iri)` | IRIs and tenant names stored once and referenced by integer |
| `subscriptions(tenant, id, body)` | subscriptions, also held in memory because they are read on every change |
| `temporal_entities(tseq, tenant, id, created, modified, deleted)` | one row per entity that has a temporal evolution |
| `temporal_types(tenant, type, tseq)` | the types of each temporal evolution, for Query Temporal Evolution by type |
| `temporal_instances(iseq, tseq, attr, instance_id, dataset, observed, created, modified, deleted, body)` | one row per attribute instance, LZ4-compressed, with its times as integers (microseconds) and indexed by entity, attribute and `observedAt` |

A query is translated into one SQL statement that selects entity sequence numbers on the indexes
and fetches bodies only for the page. The driving index is chosen deliberately and the join order
fixed (`CROSS JOIN`), so SQLite cannot fall back to scanning the tenant: the ids of a selector,
else the location box, else the values `q` looks for, else the types (one ordered index range per
type, merged), else attribute names. When one index range is the whole selection (a list of types or attribute names), the page
and the count are cut from that index alone.

`q` starts from `entity_values` when a term every match must meet is an equality with numbers,
strings, URIs or booleans, or a range of numbers or strings, on an attribute itself (not a
sub-attribute or a member), and, for a range, when it selects few enough rows to be worth sorting.
The index only chooses candidates and every one is still evaluated on its body, so it cannot
change an answer as long as it holds every value the bodies hold. Its keys are therefore always taken
from the body as stored, never from the entity a write was given: a JSON number does not always parse
back to the float that was written (`56798680755436037e-24` is kept as `5.6798680755436063e-8`), and
writing, replacing, deleting and the upgrade all read the stored body the same way. Inequality, patterns, existence, dates and times, and paths into an attribute are evaluated
on the bodies the other indexes give, reading from each body only the members the filter names. The
memory store keeps the same index in memory. A file written before this index existed is indexed
when it is first opened (schema 3), and an older build then refuses it. A unit test (`sqlite_plans_use_indexes`) asserts the plans, and the conformance test
(`sqlite_matches_memory_store`) checks every filter and page shape against the memory store.

## Transactions and durability

All writes go through one writer connection. The first write after a commit opens a transaction
that stays open until the HTTP layer commits it at the end of the mutating request, so a batch of
500 entities is one transaction, as in the memory store's group commit. Readers use separate
connections and see only committed transactions. In fsync mode the write-ahead log is synced at
every commit (`synchronous=FULL`, plus `fullfsync` on macOS, where plain `fsync` does not flush the
drive cache); in flush mode it is not (`synchronous=NORMAL`), which survives a broker crash, and
after a power loss leaves a consistent database that may lack the last commits.

Startup does not replay anything: SQLite recovers from its write-ahead log when the file is
opened. A query that runs past `ANTARES_QUERY_TIMEOUT_MS` is stopped inside SQLite (a progress
handler), so an abandoned query does not keep a connection busy.

How to take a consistent backup, restore it, and why only one broker process and one build may
write a data file are described in `docs/NOTIFICATION_DELIVERY.md` ("Backups, restores, and one
writer per data file").

## Linked SQLite and durability evidence

The SQLite store links SQLite 3.54.1 (source id `2026-10-16 14:45:20 555e07ef…`), compiled into
the binary by `libsqlite3-sys` 0.40 with the `bundled` feature. `GET /health` reports the linked
version and the settings SQLite actually applied, read back from every connection at open (the
store refuses to start if a read connection differs from the writer):

| Setting | sqlite-flush | sqlite-fsync |
|---|---|---|
| `journal_mode` | `wal` (startup fails otherwise) | `wal` |
| `synchronous` | `NORMAL` | `FULL` |
| `fullfsync`, `checkpoint_fullfsync` | off | on (only changes behaviour on macOS) |
| `wal_autocheckpoint` | 1000 pages | 1000 pages |
| `journal_size_limit` | 64 MiB | 64 MiB |
| `page_size` | 4096 | 4096 |
| `mmap_size` | 0 (reads go through the page cache and `read`) | 0 |

**WAL-reset bug.** SQLite documents a corruption bug in WAL mode that needs two or more
connections writing or checkpointing the same file at the same instant; it affects 3.7.0 through
3.51.2 and is fixed in 3.51.3 of 2026-03-13 ([wal.html, section 11](https://sqlite.org/wal.html#walresetbug);
[release history](https://sqlite.org/changes.html), entry for 3.51.3: "Fix the WAL-reset database
corruption bug"). This store opens several connections on one file, so the condition applies in
principle. The linked 3.54.1 (2026-10-16) is later than the fix, and `SqliteStore::open` refuses
to run with anything older than 3.51.3, which matters only if the build is changed to use a
system SQLite. The fix's backports to 3.44.6 and 3.50.7 are not accepted, because they were not
checked. Nothing was done to reproduce the bug.

**Ordinary checkpoints.** SQLite checkpoints automatically when the log reaches 1000 pages,
from the writer connection, and when the last connection closes; SIGTERM and Ctrl-C now stop the
broker cleanly so that the close happens. The unit test
`checkpoints_keep_data_and_a_clean_close_removes_the_log` writes past the threshold while another
connection holds an old snapshot, checks that a passive checkpoint then transfers every frame,
that a clean close leaves no log behind, and that all entities, their order, and the census are
intact after reopening.

**Process crashes (SIGKILL).** `bench/crash_test.py --store sqlite` kills the broker with SIGKILL
under 8 concurrent writers, restarts it on the same file, checks that every acknowledged entity is
present, and runs `PRAGMA integrity_check`. On host A (Linux 7.2, btrfs on SSD, and tmpfs), every
round of both modes passed with a live log of about 4 MB at the moment of the kill, so recovery
replayed the log rather than opening a clean file. The larger-than-memory run repeated this on a
21.8 GB database: 118,200 acknowledged entities, none missing, `quick_check` ok
(`docs/BENCHMARKS.md`).

**Syncs per write.** `bench/sync_evidence.py` counts the `fsync` and `fdatasync` calls the broker
makes, with an `LD_PRELOAD` counter, for 200 single-entity creates in each mode. On host A, on
btrfs on SSD:

| Mode | Syncs during 200 writes | Per write | At clean stop | ms per write |
|---|---:|---:|---:|---:|
| memory store, fsync | 200 | 1.00 | 0 | 3.82 |
| memory store, flush | 0 | 0 | 0 | 0.40 |
| sqlite-fsync | 203 | 1.01 | 3 | 4.01 |
| sqlite-flush | 3 | 0.01 | 3 | 0.55 |

In sqlite-fsync mode every acknowledged write request is preceded by a sync of the log; the extra
calls are checkpoints. In sqlite-flush mode only checkpoints sync.

**What is not shown.** None of these tests can simulate power loss or a kernel crash. The fsync
modes ask the operating system to make each acknowledged write durable before answering, and the
counts above show that they do; whether a synced write survives power loss depends on the
kernel, the file system, and the device honouring the flush, and was not tested. In flush mode, a
power loss can lose the most recent acknowledged commits; SQLite documents that the database
stays consistent in that case, which was likewise not tested here.

## Temporal evolution

The temporal API (clauses 5.6.11 to 5.6.16, 5.7.3, 5.7.4) is served by the SQLite store only;
with the memory store its endpoints answer 422 OperationNotSupported. Every core API write that changes attributes is
recorded as new attribute instances in the same transaction as the entity change, so a write that
was acknowledged is in the history, and a write that failed or was lost in a crash is in neither.
A write of an attribute counts even when it repeats the current value: it is recorded as an
instance, while subscribers are not notified of it, since clause 5.8.6 notifies only a value
"different than the existing one". The history follows writes; notifications follow changes.
Deleting an attribute records an instance whose value is NGSI-LD Null (`urn:ngsi-ld:null`), and
deleting an entity sets `deletedAt` on its evolution (shown with `options=sysAttrs`); the history
itself is removed only by Delete Temporal Evolution. `ANTARES_TEMPORAL_RECORD=false` turns the
recording of core API writes off and keeps only what is written through the temporal API.

Each recorded instance keeps two kinds of time apart: when the value was observed (`observedAt`,
supplied by the client) and when it was entered (`createdAt` and `modifiedAt`, set by the broker).
A reading taken three days ago and entered today is found by `timeproperty=observedAt` three days
back and by `timeproperty=createdAt` today; a correction of a reading keeps its `observedAt` and is
a new instance, so the erroneous and the corrected value are both in the history. This is not an
as-of history: the temporal API selects instances by one of these times, and nothing in it
reconstructs what the broker held, or what a client could have known, at an earlier moment. The
harness case "synthetic healthcare workflow" in `compare/cases.py` exercises this on both brokers.
The same lifecycle runs in process, without a listener or any fetch, in
`src/http/observation_lifecycle_tests.rs`: readings with unitCodes entered late, a new reading, its
correction, a repeated write, history by observation and entry time, a correction of the history
through Modify Attribute Instance (clause 5.6.14) that leaves the current state and the
subscriber alone, and the notifications captured in process. It is synthetic evidence of
behaviour on this broker, not part of any ETSI result.

`lang` (clause 4.15) reduces each instance of a LanguageProperty as it does in an entity, and
`pick` and `omit` (clause 4.21) project the temporal representation as they project an entity:
a temporal entity left without any member is not returned, and Retrieve answers ResourceNotFound.

Instances are returned per attribute in the order of the time property (`observedAt` unless
`timeproperty` says otherwise), at most `ANTARES_TEMPORAL_MAX_INSTANCES` per attribute; beyond
that the response is partial, 206 with `Content-Range` as clause 6.3.10 describes. That range is
the span of the instances returned, not a point from which every attribute can be continued
(`docs/KNOWN_ISSUES.md`, KI-3). `lastN` takes
the most recent instances. The bounds follow clause 4.11: `before` excludes `timeAt`, `after`
includes it, `between` includes `timeAt` and excludes `endTimeAt`. Query Temporal Evolution
selects entities by id, id pattern, and type, and returns those with at least one matching
instance. `q` and geo-queries are checked against the instances within the interval, of every
attribute, one matching instance satisfying an equality, ordering or pattern term, while `!=` and
`!~=` need every instance to differ (clause 5.7.4.4; an open interpretation, see
docs/COMPATIBILITY.md); that check reads each
candidate's instances in the interval, so a selective type or id narrows it best. The aggregated
representation (clause 4.5.19, `aggrMethods` and `aggrPeriodDuration`) is computed in `src/aggregate.rs`
from the same instances: periods start at `timeAt` for `after` and `between`, and at the earliest
selected instance otherwise, follow each other without gaps (calendar months for `M` and `Y`), and
only periods that hold instances are listed, as in Annex C.5.14. A zero duration, the default, is
one period over the queried range. Each method follows Tables 4.5.19.1-1 to -3 by the values' data
type, with `null` where a table says N/A; deletion records count only in `totalCount`; `stddev` is
the population standard deviation; each datasetId is aggregated apart. Scope changes are kept as instances of the `scope` member in `temporal_instances`, like an
attribute's, and a Scope query reads all of an entity's Scope instances to work out which Scopes
it held when (`src/scope_history.rs`; `docs/COMPATIBILITY.md`, "Scope over time"). The unit tests in `src/store/temporal_tests.rs` cover the time bounds,
`lastN`, the partial-response cap, instance operations, tenants, persistence across a reopen,
and the upgrade of a file written before the temporal tables existed.

Scorpio records history differently: it buffers core API writes and writes them to PostgreSQL
in batches (every 5 s by default, `scorpio.history.syncchecktime`), so a write is visible in its
temporal API seconds after it was acknowledged; since the buffer is in memory, a write
acknowledged just before a crash could be missing from the history (inferred, not tested). With Scorpio 6.0.2, a batch that contains a merge updating an
existing attribute was lost as a whole, including unrelated writes in the same batch, with no
log entry (`docs/COMPATIBILITY.md`). Recording in the write transaction costs Antares Core index
rows and body bytes on every write; it has not been measured separately yet, and
`ANTARES_TEMPORAL_RECORD=false` is the switch if it matters.


### Write intent

A core API write records what the operation itself reports it did, never what a comparison of the
entity before and after suggests (`src/intent.rs`). Each operation in `src/ops.rs` returns, next to
the new entity, a ledger of `(attribute IRI, datasetId or the default instance, Wrote | Deleted)`:

- Wrote: every instance it stored from the payload or merged a patch into, whatever its value,
  including a value equal to the old one.
- Deleted: an instance that existed at that point of the operation and that it removed. A Null that
  matches nothing deletes nothing.
- One net act per key: a Null and then a value for one dataset is one Wrote; an instance created
  and removed within one operation leaves nothing.
- An operation that fails reports and writes nothing. Append with `noOverwrite` is partial per
  instance: what it skips is not in the ledger.

The history then gets, at the operation's one time, the instance as stored for each Wrote key and
a deletion record built from the instance as it was for each Deleted key. Untouched instances are
not recorded again (touched-only, adopted 2026-11-21; `CopySiblings` in `src/intent.rs` keeps the
earlier behaviour as a test seam). The Scope is still recorded by `scope_history::change`, when its
set of scopes changes.

The ledger never reads a timestamp. The clock is read once per write, after the write gate is
taken, and that one value stamps the written instances, the deletion records, the entity's
`modifiedAt`, the evolution's `modified`, and the change event. The entity change, the records the
ledger names and the change event form one write unit (docs/WRITE_ATOMICITY.md): a unit that fails
leaves none of them, and the event is published only when the unit commits. Purge Entities is one
unit over all its entities and reads the clock once per entity. Two writes with equal times, or a
write after the clock stepped back, are both recorded as read; records with equal times are served
in write order (the store's `iseq`), and `lastN` takes the latest by the same rule. A recorded write
is identified by its ledger key and the new `instanceId` the store gives it, never by its content.

## Differences from the memory store

The HTTP behaviour is the same: the Scorpio comparison shows no unexpected difference with either
store, and the conformance test compares every query shape. The differences are operational.

| | Memory store | SQLite store |
|---|---|---|
| Data set limit | RAM (about half the normalized size) | disk |
| Memory use | grows with the data | `ANTARES_SQLITE_CACHE_MB` plus working memory; the OS file cache comes on top and is reclaimable |
| Restart | replays the whole log | opens the file |
| Visibility of a write | readers can see it before it is committed | readers see it only after its request commits |
| Failed sync | changes stay visible, request answered 500 | transaction rolled back, request answered 500 |
| Volatile mode | yes (no data file) | no; a file is required |
| Temporal API | 422 OperationNotSupported | yes, recorded in the write transaction |
| Writes | serialized, in memory | serialized, one writer connection; slower per entity (index rows) |
| Long query | runs to completion after the HTTP timeout | stopped at the timeout |
| Point reads | always in memory | a cold read waits for one disk read on the request thread |

## What comes next

PostgreSQL/PostGIS is the next backend to consider. The interface is expressed in NGSI-LD terms
(expanded entities and the compiled filter), and the SQLite schema maps onto PostgreSQL tables
with a GiST index in place of the R*Tree. It would also allow comparing Antares Core and Scorpio on
the same database. DuckDB is a candidate for analytics over a copy of the data rather than for
serving requests; MongoDB is a candidate to evaluate, not planned. The temporal tables map onto
PostgreSQL in the same way; a time-partitioned instance table is the obvious change once
history volumes are known from a representative workload.
