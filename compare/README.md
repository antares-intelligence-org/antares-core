# Comparison harness

`compare.py` sends the same NGSI-LD requests to a running Scorpio and a running Antares Core,
compares what comes back, and writes `report.md` (every step with its verdict) and `raw.json`
(every raw status, header value, and payload, for both brokers). Everything is Python standard
library; nothing needs installing.

## Run it

Start the reference environment (Scorpio 6.0.2, PostGIS, and the notification sink, all pinned
by digest and bound to 127.0.0.1):

```sh
docker compose -f compare/docker-compose.scorpio.yml up -d
```

Start Antares Core from the repository root through the launch guard
(`conformance/README.md`, "Launch safety"), which refuses a bind that is not loopback and
verifies the listeners:

```sh
cargo build --release
STATE=$(python3 -I conformance/launch_guard.py start --binary target/release/antares-core \
  --bind 127.0.0.1:1026 --base /tmp/compare-brokers --name compare --store sqlite)
# ... run the harness, then:
python3 -I conformance/launch_guard.py stop $STATE
```

`compare/run_fresh.sh TAG COMMIT OUT` does all of it against a new compose project of its own
(`antares-compare-TAG`, Scorpio on 127.0.0.1:29290, sink on 127.0.0.1:29299), checks the project
publishes to loopback only, and stops the stack afterwards without removing it.

Then run the harness:

```sh
python3 -I compare/compare.py \
  --scorpio http://127.0.0.1:9090 --antares http://127.0.0.1:1026 \
  --scorpio-sink http://sink:9999 --antares-sink http://127.0.0.1:9999 \
  --sink-read http://127.0.0.1:9999 \
  --host-label "my laptop" --out compare/results
```

`--scorpio-sink` is how Scorpio (inside Docker) reaches the sink, `--antares-sink` how
Antares Core (on the host) reaches it, and `--sink-read` how the harness reads what was delivered.
`--only <regex>` runs just the cases whose name matches the regular expression.

The temporal cases run only when Antares Core uses the SQLite store (`/health` reports it). Scorpio
records the history of core API writes asynchronously, in batches, while Antares Core records it
in the same transaction, so before reading a temporal evolution the harness polls both brokers
until the write is visible (up to 30 s) and prints how long each took. Each such case first
waits for a throwaway "fence" write to become visible, because Scorpio 6.0.2 loses a whole
history batch after some requests (see the merge case in `cases.py`); the fence keeps a batch
lost by an earlier case from taking the next case's writes with it. A broker that is not ready at
the timeout is compared as it is, and the wait times are kept in `raw.json`. Ports can be moved with
`SCORPIO_PORT` and `SINK_PORT` when starting the compose file.

Scorpio's images are built for amd64. On an arm64 machine they run under emulation, which is
slow and was seen to make Scorpio answer 503 to some requests late in a run; use an x86_64 host
for results you intend to quote.

## Reading the report

Each step gets one of four verdicts. **match** means status, compared headers, and normalized
payload are equal. **known** means a difference that is understood and labelled with a category
(spec, compat, resource, or defect) and the clause that decides it; the label is in
`cases.py`. **order** means the same items came back in a different order where the
specification defines none. **diff** means an unexpected difference, which is a bug in one of
the brokers or in the harness and needs investigation.

Normalization is deliberately narrow: timestamps become `<timestamp>` (the member must still be
present), generated ids become `<generated>`, the URLs each broker uses to reach the sink or its
own served contexts become placeholders, integral floats equal integers, and error bodies are
compared by error type and status because titles and details are free text. Nothing else is
normalized, so a semantic difference always shows up.

Every run and case uses a fresh random prefix for entity ids and types, so runs do not interfere with
each other or with data already in the brokers, and every case cleans up after itself.

## Adding a case

Cases live in `cases.py`. A `Case` is a name, an area, and a list of `Step`s; a step is an HTTP
method, a path, an optional body, and options such as `known=(category, note)` for an accepted
difference, `compare=False` for setup requests; `notif(path, n)` adds a step that compares the n
notifications the sink received. `{P}` in paths and bodies is replaced by a prefix unique to
the run and case, and `{SINK}` and `{CTX}` by the per-broker sink and test-context URLs. Keep fixtures
synthetic: the test context maps terms under `https://example.org/antares-test/`.
