# Benchmarks

These numbers compare Antares Core and Scorpio on one machine, with the same synthetic data, the
same client, and one broker running at a time. They show how the two behave under this workload
on this host. They are not a capacity rating for either broker, and the ratios should not be
carried over to other hardware, data shapes, or Scorpio versions without measuring again.

## Method

`bench/run_suite.sh` runs everything below and writes one JSON file per run plus a log;
`bench/summarize.py` turns that directory into the tables on this page. The client is
`bench/bench.py` (Python standard library, HTTP/1.1 keep-alive, `Accept: application/json`).

Startup is measured by `bench/startup.py` as the time from the start command until the broker
answers a real query (`GET /ngsi-ld/v1/entities?type=...`) with 200, not just a health check.
For Scorpio, "cold" starts the compose stack on a fresh database volume (images already pulled)
and "warm" restarts the broker container with the database kept. For Antares Core, "cold" starts
the binary with no data; "restart with data" replays the data log of the preceding run.

Each load phase batch-creates entities with 8 concurrent clients (`entityOperations/create`,
500 small or 50 large entities per request) and reports entities per second. Then, on the loaded
data: 2,000 sequential `GET /entities/{id}` on random ids; 500 sequential
`GET /entities?type=T&limit=100&offset=<random>`; and 20 seconds of 16 concurrent clients doing
80% get-by-id and 20% type queries. Small entities have 5 attributes (Property, Property with
`observedAt`, GeoProperty, Relationship; about 0.4 KB normalized). Large entities have 60
attributes, 55 of them text Properties (about 21 KB normalized). The large set is loaded on top
of the small set.

Memory is the process RSS for Antares Core (`/proc/<pid>/status`) and the sum of the broker and
PostgreSQL containers for Scorpio (`docker stats`), read after the latency phases.

Durability is reported per run because it changes what an acknowledgement means. Scorpio
acknowledges after PostgreSQL commits with its default `synchronous_commit=on`, which is
comparable to Antares Core's fsync and sqlite-fsync modes. The volatile and flush modes are faster and weaker; see
`docs/CONFIGURATION.md`.

## Host and versions

Host A: Intel Core i7-4870HQ (4 cores, 8 threads, 2014 laptop), 16 GB RAM, SSD, Linux 7.2
(Arch-based), Docker 29.7, Python 3.14. The machine was otherwise idle apart from two small
unrelated containers.

Scorpio: `scorpiobroker/all-in-one-runner:java-6.0.2@sha256:eade45746bd7…` with
`postgis/postgis:16-3.4@sha256:44126d872ac9…`, default settings from
`compare/docker-compose.scorpio.yml`. Its JVM runs with default ergonomics
(`MaxRAMPercentage=25`, so a maximum heap of about 3.9 GiB on this host).

Antares Core: release build of the code in this repository on 2026-11-18 (see the README for the
build state), default configuration apart from the durability mode.

## Results (host A, 2026-11-18)

### Startup

| Event | Seconds until a query is answered |
|---|---:|
| scorpio: cold start (fresh database volume, images already pulled) | 8.61 |
| scorpio: warm start (restart the broker container, database kept) | 3.01 |
| scorpio: warm start with data loaded | 14.57 |
| antares-core (volatile): cold start, empty | 0.02 |
| antares-core (flush): cold start, empty | 0.02 |
| antares-core (flush): restart with data (log replay of 704M) | 6.01 |
| antares-core (fsync): cold start, empty | 0.02 |
| antares-core (fsync): restart with data (log replay of 704M) | 5.61 |

### 100,000 small entities (about 0.4 KB normalized)

| Broker | Load (entities/s) | GET by id p50 / p95 (ms) | Type query, 100 per page, p50 / p95 (ms) | Mixed, 16 clients (req/s, p95 ms) | Memory after load (MiB) |
|---|---:|---:|---:|---:|---:|
| Scorpio 6.0.2 + PostgreSQL | 5,215 | 1.61 / 4.76 | 59.02 / 127.96 | 364, 292.58 | 3723 |
| Antares Core volatile | 27,734 | 0.32 / 1.08 | 14.03 / 26.77 | 1,318, 52.09 | 197 |
| Antares Core flush | 20,979 | 0.29 / 0.48 | 14.42 / 16.72 | 1,159, 57.46 | 410 |
| Antares Core fsync | 15,284 | 0.26 / 0.37 | 13.9 / 15.3 | 1,307, 52.19 | 334 |

### 10,000 large entities (about 21 KB normalized), loaded on top

| Broker | Load (entities/s) | GET by id p50 / p95 (ms) | Type query, 100 per page, p50 / p95 (ms) | Mixed, 16 clients (req/s, p95 ms) | Memory after load (MiB) |
|---|---:|---:|---:|---:|---:|
| Scorpio 6.0.2 + PostgreSQL | 678 | 3.05 / 7.92 | 125.59 / 230.6 | 57, 1983.77 | 6032 |
| Antares Core volatile | 3,181 | 0.92 / 1.14 | 90.25 / 120.77 | 184, 468.02 | 596 |
| Antares Core flush | 2,701 | 0.89 / 1.24 | 97.48 / 125.13 | 177, 475.45 | 681 |
| Antares Core fsync | 2,619 | 0.85 / 0.98 | 120.12 / 146.8 | 198, 414.22 | 564 |

Memory for Scorpio is the sum of the broker and PostgreSQL containers (docker stats); for Antares Core it is the process RSS. 'Memory after load' is measured after the latency phases.

After a restart with data (log replay), the same 110,000 entities took 131 MiB of RSS; the
higher figures right after loading include memory the allocator retains from the load itself.
Idle RSS with no data was 23 MiB.

## What the numbers show

On this host, Antares Core was faster than Scorpio on every measured operation and in every
durability mode, including fsync mode, whose acknowledgement guarantee is the comparable one.
Batch writes benefit from group commit: a request of 500 entities costs one `fdatasync`, much as
one PostgreSQL transaction commits a batch in Scorpio. Single-entity reads take about 0.3 ms
against Scorpio's 1.6 ms for small entities, and 0.9 ms against 3.1 ms for large ones.

Antares Core answers its first query about 20 ms after it starts. Restarting with data is bound
by log replay, which reads and re-indexes every entity: about 6 seconds for a 704 MB log, against
14.6 seconds for Scorpio's warm restart with the same data loaded.

The memory columns are not a like-for-like comparison and should not be quoted as one.
Antares Core keeps every entity in memory, so its memory grows with the data set: after a restart,
110,000 entities of about 250 MB in normalized form took 131 MiB, roughly half their size.
Extrapolating (not measured), 50 GB of NGSI-LD data would need about 26 GB of RAM and a restart
would replay a log of roughly 140 GB; on this 16 GB host it would not run at all. Scorpio keeps
its data in PostgreSQL on disk, and its memory is bounded by its JVM settings, not by the data.
Scorpio's figure is mostly JVM memory that the JVM grows into because it is allowed to: heap up
to a quarter of RAM by default (about 3.9 GiB here) plus off-heap buffers, kept once grown.
Capping the heap (`-Xmx`) would lower it, at a cost in garbage collection that was not measured
here. The speed comparison holds only for data sets that fit in RAM. For anything larger, the memory
store is not an option; the SQLite store, measured below, is the one to use.

Single-client numbers on a laptop CPU are sensitive to power management. An earlier build that
handed every JSON-LD job to a separate thread showed get-by-id medians anywhere between 0.75 and
2.5 ms for the same binary; running small jobs on the request thread removed both the cost and
the variance. Repeat runs before quoting a single latency figure.

## Memory store and SQLite store, same session (host A, 2026-11-18)

The same suite, run later the same day with the final build, for the memory store in fsync mode
and the SQLite store in both modes, one after the other (Scorpio not running):

| Event | Seconds until a query is answered |
|---|---:|
| memory store (fsync): restart with data (log replay of 704 MB) | 5.97 |
| SQLite store (flush): restart with data (106 MB database) | 0.02 |
| SQLite store (fsync): restart with data (106 MB database) | 0.02 |

| 100,000 small entities | Load (entities/s) | GET by id p50 / p95 (ms) | Type query p50 / p95 (ms) | Mixed (req/s, p95 ms) | RSS after load (MiB) |
|---|---:|---:|---:|---:|---:|
| Memory store, fsync | 18,401 | 0.27 / 0.52 | 24.2 / 49.8 | 1,180, 53.8 | 271 |
| SQLite store, flush | 6,888 | 0.58 / 0.85 | 22.7 / 44.5 | 1,681, 36.3 | 392 |
| SQLite store, fsync | 6,852 | 0.69 / 1.47 | 19.6 / 38.3 | 1,667, 37.4 | 390 |

| 10,000 large entities, on top | Load (entities/s) | GET by id p50 / p95 (ms) | Type query p50 / p95 (ms) | Mixed (req/s, p95 ms) | RSS after load (MiB) |
|---|---:|---:|---:|---:|---:|
| Memory store, fsync | 2,355 | 0.86 / 1.05 | 116.9 / 147.1 | 186, 448.2 | 958 |
| SQLite store, flush | 1,422 | 0.88 / 1.13 | 104.8 / 126.2 | 199, 419.0 | 776 |
| SQLite store, fsync | 958 | 0.92 / 1.05 | 102.4 / 124.7 | 192, 442.6 | 1,089 |

On data that fits in memory, the SQLite store writes at about a third of the memory store's rate
for small entities and 40 to 60 percent for large ones, because every entity also writes index
rows; it is still faster than Scorpio's 5,215 and 678 per second measured on this host. Reads and
queries are within run-to-run noise of the memory store, and the mixed workload is faster: a
type page is cut from the type index and only its 100 bodies are read. Get-by-id right after a
load is slower (0.6 to 0.7 ms against 0.27) while the kernel writes back dirty pages and SQLite
checkpoints its log; measured again once the host had settled, it was 0.31 ms, the same as the
memory store. Restarting is 300 times faster because nothing is replayed.

RSS after load is not the SQLite store's steady state. It includes its page cache (256 MiB by
default) and memory the allocator keeps after the load. After a restart with the same data the
process used 27 MiB, against 131 MiB for the memory store, and under the 2 GiB limit of the run
below it stayed between 120 and 150 MiB while holding 21.8 GB. The memory store's figure grows
with the data; the SQLite store's does not.

The numbers for the memory store differ from the earlier table (type query 24 ms here, 14 ms
there) although the code is the same; single-client latency on this laptop CPU varies between
runs, which is why each comparison above is taken from one session.

## Larger than memory (host A, 2026-11-18)

`bench/big_run.sh` checks the SQLite store with a data set larger than the host's RAM. The broker
runs in a transient systemd scope with `MemoryMax=2G` and no swap; that limit counts the process
and the page cache charged to it, so the broker cannot keep the data in memory even though the
host could cache part of it. The data is 4,500,000 entities of four types, each with a numeric
`n`, a temperature, a status, a point `location`, a relationship, and 4,000 bytes of random
base64 text, so it barely compresses and the file size is an honest measure. In NGSI-LD
normalized form that is about 20 GB. Antares Core ran in sqlite-fsync mode with the default 256 MiB
SQLite cache; the host has 16 GB of RAM, of which about 10 GB were available.

The memory store went first, under the same limit: the kernel killed it (`oom-kill`) after
236,400 entities, about 1 GB of data, 22 seconds in.

| SQLite store | Result |
|---|---|
| Load, 8 clients, 100 entities per request | 4,500,000 entities in 26.5 min, 2,831 per second on average (3,400 at the start, 2,670 at the end) |
| Database on disk | 21.8 GB (`antares.db`) plus a WAL of 10 MB |
| Process RSS during load and queries | 120 to 150 MiB; the rest of the 2 GiB limit was page cache |
| Restart with data | 0.03 s until a query is answered |
| GET by id, random, cold | 1.4 ms p50, 2.0 ms p95 |
| Type query, 100 per page, offset under 10,000 | 17.6 ms p50, 44 ms p95 |
| Type query, 100 per page, random offset in a type of 1,125,000 | 46 ms p50, 476 ms p95 |
| Geo `near` 2 km with a type | 37 ms p50, 54 ms p95 |
| Geo `within` a 0.05 degree box, about 110 matches | 78 ms p50, 93 ms p95 |
| `q=n<500` on a type (half the type matches), 100 per page | 37 ms p50, 55 ms p95 |
| `q=n==k` on a type (1 in 1,000 matches), 10 per page | did not finish: 403 TooComplexQuery after the 30 s budget |
| Type query with `count=true` (1,125,000 matches) | 47 ms p50, 868 ms worst of 5 |
| `GET /types` | 0.4 ms p50 |
| PATCH one attribute of a random entity (one fsync each) | 6.7 ms p50, 9.1 ms p95 |
| `kill -9` after 45 s of further writes, then restart | 118,200 acknowledged entities, 0 missing; restart 0.03 s; SQLite `quick_check` ok (20 minutes on 21.8 GB) |

What this shows: the SQLite store serves a data set larger than the machine's memory, from a
bounded and flat memory footprint, restarts in milliseconds, and loses no acknowledged write when
killed mid-load. What it does not show: the page cache was not dropped between phases (that needs
root), so some reads hit pages the operating system still held; with 21.8 GB of data and about
10 GB of free RAM, most random reads went to the SSD. A selective `q` on a large type is the clear
weakness. `q` has no index on attribute values, so a filter that matches rarely reads entity
bodies until the page is full, and on 1.1 million entities that exceeds the time budget. The
query was stopped inside SQLite when the budget ran out, rather than running on in the background.
This is tracked as KI-1 in `docs/KNOWN_ISSUES.md`; which attributes get value indexes will be
decided from a representative healthcare workload, not speculatively.

Update, 2026-11-25: attribute values have an index now, which serves equality and ranges on an
attribute's own value in every workload; KI-1 says what it leaves open. The figures above are from
before it and were not run again at this size.

## How the numbers got here

The first measurements of the prototype on 2026-11-18 were poor, and they shaped the current
design. With entities stored as `serde_json` trees, the process used 2.1 GiB for 100,000 small
entities, and a 100-entity type query took 266 ms on host B (a shared 4-vCPU VM), because each
entity was compacted separately and the large NGSI-LD core context was re-processed every time.
Five changes, each measured on its own, brought the numbers to the tables above:

| Change | Effect measured |
|---|---|
| Compact a whole page in one JSON-LD run | type query 33 ms to 4 ms on an M-series Mac (20,000 entities) |
| Store serialized text plus a small id/type/attribute index instead of `Value` trees | 2.1 GiB to 0.46 GiB RSS at 100,000 small entities; type query 266 ms to 46 ms (host B) |
| Process each `@context` once and cache the active context | load 1.7k to 5.5k entities/s, get-by-id 2.6 ms to 1.2 ms (host B) |
| Skip re-serializing the context into every compaction result; run small jobs inline | single-entity compaction 80 µs to 22 µs; get-by-id p50 on host A from 0.75 to 2.5 ms (varying) to about 0.3 ms |
| LZ4-compress stored entities, mimalloc allocator | 456 to 262 MiB at 100,000 small entities; 1.80 to 0.76 GiB with 10,000 large ones added (host B) |

Each change was checked against the comparison harness (no change in any response) and the
crash test (no acknowledged write lost) before it was kept.

## Reproducing

On an x86_64 Linux host with Docker, from the repository root:

```sh
cargo build --release
docker compose -f compare/docker-compose.scorpio.yml pull
bench/run_suite.sh                          # about 30 minutes; results in bench/results/<host>-<time>/
python3 bench/summarize.py bench/results/<host>-<time>
```

`ENTITIES` and `LARGE_ENTITIES` change the data set size. The suite deletes and recreates the
Scorpio compose stack, including its database volume.
