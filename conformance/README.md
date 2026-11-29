# ETSI conformance runs

The comparison harness in `compare/` shows where Antares Core and Scorpio agree on a fixed set of
requests. It is not a conformance test. This directory runs the ETSI NGSI-LD API conformance test
suite against a broker and classifies every test case, so that conformance claims rest on ETSI's
tests rather than on ours.

## The suite and its versions

The suite is published by ETSI at <https://forge.etsi.org/rep/cim/ngsi-ld-test-suite> under the
BSD-3-Clause license (copyright ETSI; the vendored mock server inside it is BSD-3-Clause,
copyright Andrei Novikov). `prepare_etsi.sh SUITE` clones it at a pinned commit into a work
directory (`ETSI_WORK`, default `~/etsi-ngsi-ld`); none of it is copied into this repository.
The pins are in `etsi_pins.sh`.

ETSI has not published a suite for ETSI GS CIM 009 V1.9.1, the version Antares Core targets. Two
versions are run, and they answer different questions:

| Suite | Commit | Role |
|---|---|---|
| `v1.8.1` | `5c39851` (tag `v1.8.1`, "TCs up to v1.8.1"; the tag carries a signature that this harness does not verify) | the gate: a released, citable suite |
| `develop` | `1e48215` (2026-11-18) | informational: more test cases, but its expectations follow the successor specifications ETSI TS 104 175, 104 176 and 104 243, which differ from V1.9.1 in places |

Every failure is checked against the V1.9.1 clause it tests. A test whose expectation contradicts
V1.9.1 is reported as a suite/specification mismatch, not as a broker failure; that review is
recorded with the results, test by test, and kept apart from the mechanical counts below.

## Classification

These rules were fixed before the first full run:

| Outcome | Rule |
|---|---|
| pass | Robot Framework reports PASS |
| unsupported | Robot reports FAIL and the broker answered 501, or 422 OperationNotSupported, to at least one request of the test, that is, the broker itself says it does not implement the feature |
| fail | Robot reports FAIL otherwise |
| not run | the test is in the suite but was excluded, skipped, or not executed; the reason is kept |

The only exclusion is the tag `sub-mqtt-notification` (MQTT notifications need an MQTT broker,
which this setup does not run). A dry run lists every test case first, so excluded and
unexecuted tests are counted rather than silently missing.

The 501 rule is mechanical and applies to both brokers alike: a broker that answers 400 or 500 to
a feature it lacks is counted as failing, not as unsupported.

One correction to how the rule was detected, made after the first full run and applied to every
run since: a 501 was first looked for only in the responses logged inside the test itself. A
request made in a parent suite's setup, or by a keyword that raises on an error status, shows its
501 only in the failure message ("201 != 501", "501 Server Error"); those are now counted too. It
moved 8 Antares Core tests in the v1.8.1 suite from fail to unsupported and changed nothing for
Scorpio. The rule itself is unchanged.

A second amendment, on 2026-11-19, follows Antares Core's move from 501 to the answer V1.9.1
prescribes for an operation a broker cannot execute: 422 with the error type OperationNotSupported
(clause 5.5.6, Table 6.3.2-1). A 422 counts as unsupported only when the logged response carries
that error type; a 422 of any other type (Scorpio answers UnprocessableContextSourceRegistration
to some federation requests) stays a failure, and tests that expect 422 OperationNotSupported as
their correct answer (051_04, 051_09, 053_03) are left out of the rule. Reclassifying the four
baseline runs and the 01c4d81 run with the amended rule changed no outcome.

Each run needs a broker with an empty database. Tests with fixed identifiers fail on what earlier
runs left behind, so Scorpio runs in a compose project created for the run (its own PostGIS
database), and Antares Core on a new data file.

## Reviewing failures

`classify.py --triage triage.json RUN_DIR` applies a review to the failures of a run.
`triage.json` assigns each root cause a verdict, checked against the V1.9.1 clause it tests:
antares-defect, not-implemented (a missing feature answered without 501), suite-version (the
v1.8.1 suite expects what an earlier version required and V1.9.1 changed), suite-beyond (the test
expects what V1.9.1 does not require, contradicts it, or is broken), open-reading (V1.9.1 permits the
answer and the suite reads it differently), or environment (the run itself failed the test, for
example a remote `@context` the broker could not fetch; the request log shows it). Failures no rule matches are listed as unreviewed rather than
guessed. The review covers Antares Core; Scorpio's failures are classified but not reviewed.

## Running

Both brokers are tested by the same container image (`python:3.12-slim`, pinned by digest) so the
interpreter and libraries are identical. The runner shares the broker's network, so the broker
reaches the suite's notification, context source and context servers at 127.0.0.1:8085-8087:

```sh
# Antares Core on this host, SQLite store, started through the launch guard (see below)
STATE=$(python3 -I conformance/launch_guard.py start --binary target/release/antares-core \
  --bind 127.0.0.1:21027 --base /tmp/etsi-brokers --name v181 --store sqlite --fsync)
conformance/run_etsi.sh v1.8.1 host http://127.0.0.1:21027 results/etsi-antares
python3 -I conformance/launch_guard.py stop $STATE

# Scorpio in a compose project of its own, so its database starts empty
SCORPIO_PORT=29190 SINK_PORT=29199 docker compose -p etsi -f compare/docker-compose.scorpio.yml up -d
python3 -I conformance/launch_guard.py check-compose etsi
conformance/run_etsi.sh v1.8.1 container:etsi-scorpio-1 http://127.0.0.1:9090 results/etsi-scorpio

python3 conformance/classify.py results/etsi-antares
python3 conformance/classify.py results/etsi-scorpio
python3 conformance/classify.py --report antares=results/etsi-antares scorpio=results/etsi-scorpio
```

After a fix, `classify.py --movement BEFORE AFTER` lists every test whose outcome changed between
two runs of the same suite, so a gain is never reported without the losses next to it.

The steps of a gate run are those of `etsi_final.sh` and the launch guard described below.
The full gate on host A is `etsi_final.sh TAG [COMMIT]` (through the launch guard below): both suites, each against a new Antares Core data
file and a Scorpio compose project named after the commit, run in parallel. `etsi_evidence.sh
COMMIT` then records, next to the raw outputs, what the run used (binary and source archive hashes,
suite and fixture tree hashes, image digests, script hashes) and a SHA-256 manifest of the raw
files. It reads the suite clones from `ETSI_WORK`, so it must be given the same `ETSI_WORK` as
the run (the evidence names it as `work=`), and it never overwrites an existing `evidence.txt` or
`SHA256SUMS` (exit 3). `fourway.py SCORPIO_RUN ANTARES_RUN OUT.json triage.json` splits the tests both brokers
executed by Robot's own PASS and FAIL, keeps tests not run out of the split, and gives every shared
gap its triage disposition.

The pagination tests (020_13, 020_14, 021_15, 021_16) assume a temporal instance limit below 20,
which V1.9.1 leaves to the implementation (clause 6.3.10). To check the pagination itself rather
than the default, run those files with an explicit cap, for example
`ANTARES_TEMPORAL_MAX_INSTANCES=10` and the file paths as the fifth argument of `run_etsi.sh`.
Scorpio 6.0.2 offers no equivalent: with `scorpio.history.lastn`, `max-lastn`, `default-limit` and
`max-limit` all set to 10 it still returned all 20 instances with 200.

`fixtures/etsi-contexts/` freezes the suite's `@context` files and one pair of broker responses,
for the offline JSON-LD check of the response `@context` question (`src/ld/context_check.rs`).

Each run directory keeps `run.txt` (suite commit, broker, image, times), the dry run, Robot's
`output.xml` with every request and response, the console log, and `results.json` with the
outcome of every test case.

## A frozen suite

A run is only as good as the suite it ran. `docs/PARITY_AUDIT_56.md` found every archived gate
run made on a suite clone with one unidentified tracked change, plus an environment inside the
clone. The runner now keeps the clone frozen and proves it:

- `prepare_etsi.sh SUITE` is the only script that changes a clone: it clones, fetches and checks
  out the pin, and creates the Python environment outside the clone (`ETSI_WORK/venv-SUITE`). It
  refuses a clone that has tracked changes, untracked files or ignored files, prints them, and
  changes nothing. Removing such material, for example the `.venv-docker/` of earlier runs, is
  the operator's decision. The requirements install the vendored HttpCtrl library in editable
  mode, and pip writes into an editable project (it refreshes the tracked egg-info), so the
  install runs on a disposable staging copy of the clone's files (`ETSI_WORK/.prepare-SUITE.*`)
  mounted at the same `/suite` path; the clone is never mounted writable. `venv_check.py` then
  imports each editable package with the clone and the environment mounted read-only, as in a
  run, and the environment is moved into place only if every one resolves from the clone. The
  staging copy is removed on exit, and an environment directory without `bin/robot` is refused
  as it is.
- `run_etsi.sh` never clones, fetches or checks out. It mounts the clone and the environment
  read-only, writes only to OUT, and calls `suite_provenance.py`:
  - **Before the run**, the clone must be at the pin, any named tag must point to it, and
    `git status --porcelain=v1 --untracked-files=all --ignored` must print nothing. OUT and the
    environment must lie outside the clone. Otherwise the run is refused (exit 3) before
    anything executes.
  - **After the run**, the same status and `git diff --binary HEAD` are taken again. Any change
    marks the run invalid (exit 4), and its outputs are kept.
  - The raw snapshots are kept in OUT as `suite-status-{before,after}.txt` and
    `suite-diff-{before,after}.patch`, with their SHA-256 in `provenance.json`.
- **`provenance.json` records:**
  - the suite commit, tree and tag object, with `tag_signature: "not verified by this harness"`;
  - the selections (tests, excludes, variables);
  - the runner facts: image and image id, environment variables, mounts, Robot version, and
    the SHA-256 of `pip freeze`;
  - whether the pin was overridden.
- **`suite_provenance.py pair A B`:** two runs pair only when both are valid, neither overrides
  the pin, and everything but the broker address, network and broker variables agrees.
  `etsi_final.sh` writes it to `SUITE-pairing.txt`. A refused, invalid or unpaired suite is
  classified and kept, then fails the gate (exit 4) before the next suite, so it is never counted.
- **`gate-provenance.txt` (written by `etsi_final.sh`):** the commit, the source archive's SHA-256
  (`ETSI_SOURCE_ARCHIVE`, default `/tmp/antares-etsi/h.tar`; the gate refuses to start without
  it), the binary's SHA-256, the compose file and its pinned images, the runner image and the
  script hashes.
- **`run_targeted.sh`** fails its check (exit 4) on a refused or invalid run.

`ETSI_SUITE_PIN` replaces the pinned commit for the harness's own tests. It is recorded, and such
a run never pairs as a gate run. The tests are run with:

- `python3 -I conformance/test_suite_provenance.py` (synthetic git clones, fake `docker`, a `git`
  shim that refuses network commands);
- `python3 -I conformance/test_prepare_staging.py` (the staged editable install against a fake
  `docker` that refuses it on a read-only `/suite` as pip did, and `venv_check.py` against real
  imports of synthetic packages);
- `python3 -I conformance/test_evidence.py` (the clones described are those under `ETSI_WORK`,
  and earlier evidence is kept);
- `python3 -I conformance/test_run_lifecycle.py`.

## Launch safety

Brokers and containers that the harnesses start go through `conformance/launch_guard.py`
(standard library Python; tests in `conformance/test_launch_guard.py`, run with
`python3 -I conformance/test_launch_guard.py`). The rules it enforces:

- A host-launched Antares Core binds an explicit loopback address: a literal 127.0.0.0/8 or ::1
  address with an explicit port. A missing bind, a hostname (`localhost` included), a wildcard
  (`0.0.0.0`, `::`), any other address, port 0 and a port already in use are refused before
  anything is started; the tests prove the binary is not executed and no data directory is made.
- Each broker gets a fresh data directory of its own (`--base` plus a unique suffix) and an
  environment built from scratch (PATH, the `ANTARES_*` settings given, `RUST_LOG`); an inherited
  `ANTARES_BIND` or data file cannot leak in, and `ANTARES_BIND`, `ANTARES_STORE` and
  `ANTARES_DATA_FILE` are set by the guard only.
- The binary is run with no arguments. A build is identified by the SHA-256 of the file
  (`launch_guard.py build-id`) and by `/health` of an instance started this way, never by
  running it with `--version` or `--help`: the binary does not parse arguments today and would
  start a broker on the default `127.0.0.1:1026` (see `docs/CONFIGURATION.md`).
- Startup is verified: `/health` answers on the requested address (and reports the expected
  commit when `--expect-commit` is given), and every TCP socket the process listens on is a
  loopback address (from `/proc` on Linux, `lsof` elsewhere). Otherwise the process is stopped
  and the start fails. `start` prints a state file (PID, bind, SHA-256, listeners, `/health`).
- Cleanup is verified: `stop` checks that the recorded PID is still the process the guard
  started (executable or command line, and its `ANTARES_BIND`) before signalling it, never by
  pattern, and then that the port is closed. The data directory is kept.
- A compose project publishes ports to loopback addresses only and no container uses the host
  network (`check-compose PROJECT`); `compare/docker-compose.scorpio.yml` publishes Scorpio and
  the sink on 127.0.0.1 and PostgreSQL not at all.

Terminal status and interruption (`conformance/run_lifecycle.sh`, sourced by the three drivers
below; tests in `conformance/test_run_lifecycle.py`, run with
`python3 -I conformance/test_run_lifecycle.py`, which start nothing real):

- Each run writes a `STATUS` file next to its outputs: `running` at the start, `complete` only
  when every broker stop the guard made was verified and every compose project the run created
  was stopped (and, for `compare/run_fresh.sh`, `compare.py` succeeded). Only a `complete` run is
  counted; `etsi_final.sh` prints `ALL-DONE` only then, and `etsi_evidence.sh` records the status.
- A stop the guard cannot verify ends the run at once: `failed: ...`, exit 3, before the next
  suite starts. A refusal (an existing compose project, a compose project that publishes beyond
  loopback, a broker start the guard refuses) is `failed: ...`, exit 2. An unexpected exit is
  `failed: exited before completion`. SIGINT, SIGTERM and SIGHUP are `interrupted by ...`, exit
  130, 143 or 129. A cleanup that could not be verified is named in the status.
- On failure or interruption the run cleans up only what it started: its own background jobs
  (PIDs it recorded that are still its jobs), the broker whose guard state file it holds (stopped
  by the guard, which checks the PID's identity first) and the compose project it created
  (stopped, not removed). Before a compose project is recorded as the run's, the run lists the
  containers, networks and volumes carrying its project label and the network names (compose
  would reuse a network named `<project>_default`); a listing that exits nonzero, prints
  something that is not an id or a name, or returns no network names at all is a refusal, and so
  is any resource found. Such a project is never adopted, and nothing is started or stopped for
  it. Raw outputs, logs and launch state files are kept in every case.
- Not covered: a runner container that a killed job had started (`docker run --rm` in
  `run_etsi.sh`) is not tracked and ends on its own, against a broker that is gone; SIGKILL of the
  driver runs no cleanup and leaves `STATUS` at `running`, which is not counted.

Paths that use it: `etsi_final.sh` (the gate), `run_targeted.sh` (a targeted check on host A,
which replaces the ad hoc scripts used before) and `compare/run_fresh.sh` (the comparison harness
against a new compose project of its own). The ETSI runner container (`run_etsi.sh`) shares the
network of the broker it tests: the host network for Antares Core, which runs on the host, or the
Scorpio container's. It publishes nothing; its notification, context source and context servers
listen on `CALLBACK=127.0.0.1`, so on the host they are loopback listeners too.

Paths outside the guard, as inspected: the benchmark scripts (`bench/crash_test.py`,
`bench/sync_evidence.py` and `bench/run_suite.sh`, `bench/big_run.sh` with
`bench/startup.py`) set `ANTARES_BIND=127.0.0.1:<port>` themselves but do not verify listeners
or stop by a checked PID (`big_run.sh` takes the newest `antares-core` process); they are not part
of the conformance runs and should be moved onto the guard when next touched. The README and
`docs/CONFIGURATION.md` describe running the broker with its default bind, which is product
documentation, not a harness.

