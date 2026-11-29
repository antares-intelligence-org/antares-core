# Parity decision record: the 12 Scorpio-only v1.8.1 cases (audit 56)

Status: recorded 2026-11-20 at `509bc0a`. Documentation only. No behaviour change, no fixture,
scorer or denominator change, and no public issue. This record makes no parity, conformance or
certification claim. Archived verdicts are evidence, not an oracle, and every raw failure below
stays a raw failure.

## The raw comparison

| Run `4245939-r2`, suite `v1.8.1` | Requested | Pass | Fail | Not run | Skip |
|---|---:|---:|---:|---:|---:|
| Antares Core | 1045 | 911 | 122 | 12 | 0 |
| Scorpio 6.0.2 | 1045 | 616 | 417 | 12 | 0 |

The 12 not run are the 058_* MQTT tests, excluded identically for both (`--exclude
sub-mqtt-notification`). Of the 1,033 run by both:

- 604 pass on both;
- 307 pass only on Antares Core;
- 12 pass only on Scorpio;
- 110 pass on neither.

These counts were recomputed from the `v1.8.1` result files of run `2026-11-19-4245939`, the run record, kept with the development records and not published in this repository.

The two runs are paired:

- same suite commit `5c3985187668b4a62f70954c323fc7be7839e353`;
- same runner image `python@sha256:5e2bdb1b…`;
- both started at 2026-11-19T19:27:28Z;
- Antares Core binary sha256 `b46bc6bb…`, `/health` commit `4245939`;
- Scorpio image `scorpiobroker/all-in-one-runner:java-6.0.2@sha256:eade4574…`.

In the off-repo archive, all 19 files of `SHA256SUMS` match their hashes, including the raw Robot
outputs that `evidence.txt` lists. The committed `results.json` and `run.txt` files are byte-identical to the archived ones. The
committed `evidence.txt` differs from the archived one in two lines only: the host name and an
absolute path are redacted.

The first attempt (910/615) and the develop run (1163/780 out of 1369) are separate runs. They
are not part of these figures. The develop run is cited below only as supporting evidence, on the
same binary and the same Scorpio image.

## The 12 Scorpio-only cases

Every clause cited here reads the same in V1.8.1 and V1.9.1, so none of the 12 is an
edition or optional-feature mismatch. None of the source paths involved has changed in behaviour
since `4245939` (read, not run).

### Fixture contradicts the specification text

| Test | Antares Core raw | Scorpio raw | Text the fixture contradicts | Upstream (`1e48215`) |
|---|---|---|---|---|
| 043_01_01, 043_01_02, 043_01_03, 043_01_05, 028_07_02 | 504 LdContextNotAvailable | 503 | Table 6.3.2-1: LdContextNotAvailable is 504 | Corrected by `b3bb243`. Antares Core passes all five on the same binary; Scorpio fails them |
| 019_01_06 QueryWithAndScope | 400 for `scopeQ=/a;/b` | 200 | Clause 4.19 ABNF: `andOp` occurs only inside `%x28 … %x29` | Corrected (019_01_06_05 sends `(/a;/b)`). Antares Core passes |
| 016_02_06 | 400 BadRequestData for `PATCH …/attrs//{instanceId}` | 405 | Clause 5.6.14.4: a missing attribute name is BadRequestData. Clause 6.3.2: 405 is for a wrong verb on a resource. IETF RFC 3986 keeps empty segments | Unchanged |
| 050_02_01 | 400 BadRequestData for a JSON object with no `@context` | 400 InvalidRequest | Clause 5.13.2.4 applies clause 5.5.4, which gives InvalidRequest only to a body that is not valid JSON | Unchanged |

### Unresolved: ambiguous text or confounded evidence

| Test | Antares Core raw | Scorpio raw | Why it stays open |
|---|---|---|---|
| 018_14_02 | `[entity]` | `entity` | The clauses below pull in opposite directions |
| 001_02_02 | 400 BadRequestData for the body `[]` | 400 InvalidRequest | The clauses below give two readings, and the suite contradicts itself |
| 046_05_01 | no notification within 5 s | notified | Clause 4.9 reading is clear; attributing the cause to it is not proven (below) |
| 046_20 | v1.9 core `@context` | v1.8 URL | Decided in `docs/DECISION_046_20.md`; remains a raw failure |

**001_02_02.** Clause 5.5.4 supports Antares Core:

- InvalidRequest is reserved for a body that "is not a valid JSON document";
- `[]` is valid JSON of the wrong type for Create Entity, which is BadRequestData.

Table 5.5.2-1 supports the suite: it describes InvalidRequest as a request that "includes wrong
content". The frozen suite is not consistent with itself:

- the same bytes `[]` (`data/entities/batch/empty.jsonld`) sent to Create Batch (003_03_02) and
  Delete Batch (006_03_02) expect BadRequestData, and both brokers pass those tests;
- there `[]` is the right top-level type, only empty, so the two cases are not identical.

What would settle it: an ETSI reading of whether "wrong content" in Table 5.5.2-1 covers a
well-formed body of the wrong JSON type, or a later edition that says so.

**046_05_01.** The subscription's `q` is `name=="Eiffel%20Tower"`. Clause 4.9 asks for
percent-encoding only when the filter is part of the URI, and here it sits in the JSON body.
Antares Core compares it as written (`src/subs.rs:49`), so the value does not match
`Eiffel Tower` and no notification is due.

The raw run shows entity create 201, subscription 201, PATCH 204, then a 5 s timeout. Develop
passes on the same binary, but upstream changed two things at once:

- the `%20` became a space;
- every `@context` URL moved from `/rep/cim/` to `/rep/data/`.

So the develop pass does not isolate the cause. The attribution rests on reading the source. What
would settle it: a run where only the `q` differs, which is a run and is not made here.

## 018_14_02: the flat-join shape of Retrieve Entity

The specific clause is §4.5.23.3, the same in both editions:

> With the flattened representation, the Context Broker response shall always consist of an
> array of Entities.

The general clause is §5.7.1.5 (Retrieve Entity output): "A JSON-LD object representing the
target Entity". V1.9.1 adds that member filters apply "to all Entities in the payload in the
case of Linked Entity retrieval", which presumes more than one Entity.

Annex C.2.2 of V1.9.1 says: "When flattened Linked Entity retrieval (see clause 4.5.23.3) is
specified, an array of normalized Entities is returned."

The frozen suite expects an array for a flat Retrieve when a linked entity exists:

- 018_10_02 and 018_13_02: their expectation files start with `[`, and both brokers return arrays
  (their failures concern `objectType`, not shape);
- 018_14_02 is the only case with no linked entity, and there the suite expects a bare object.

The disagreement is therefore narrow: does "always" hold when nothing is appended? Antares Core
answers an array in both cases (`src/http/entities.rs:333`). Scorpio switches shape with the data.

**Interoperability risk.** This is a difference in the shape of a successful response, not in an
error label. A client written against Scorpio's behaviour that reads an object breaks on
Antares Core in this case. A client written against Antares Core's behaviour, or against
§4.5.23.3, must handle Scorpio returning an array or an object depending on whether a linked
entity exists.

**What would settle it.** Any one of:

- an ETSI statement, erratum or later edition that addresses a flat Retrieve with no linked
  entity, by naming that case or by placing §5.7.1.5 explicitly under §4.5.23.3;
- a suite fixture for 018_14_02 that expects an array;
- a statement of intent from the suite maintainers.

No local text decides it beyond what is cited here.

**Default.** No behaviour change and no public issue. Raising it with ETSI or the suite
maintainers is Bo's decision.

## Why the old figures are not a clean pinned rerun

The committed suite content is pinned:

- the tag `v1.8.1` (object `cf1d4b900b957d50329498bfaa34c89e0f54e334`) points to commit
  `5c3985187668b4a62f70954c323fc7be7839e353`;
- the recorded root tree `c3023531…` matches a clean local checkout, as do the recorded `data`,
  `resources` and `TP` trees.

Two blockers remain.

**1. The suite working tree had one unknown tracked modification.** Every archived manifest
(`09f66b9`, `1d0b5e6`, `35f961d`, `56e712d`, `6a70607`, `6a70607-r2`, `4245939`, `4245939-r2`)
records `tracked_changes=1` for both the v1.8.1 and the develop clones. Earlier result sets
record no suite state.

`conformance/etsi_evidence.sh` records only the count. It does not record the file name or the
diff, so the modification cannot be identified from local artifacts. Read offline:

- **The harness writes nothing tracked.** `conformance/run_etsi.sh` only checks out the pinned
  commit, passes `--variable` overrides and sets `ETSI_QUIET_IO=1`.
- **It is not a quiet-IO backport.** `ETSI_QUIET_IO` is read only by develop's
  `libraries/logUtils.py`, added upstream in `f389b3c`, an ancestor of `1e48215`. The v1.8.1
  `logUtils.py` does not read it. Consistently, the r2 v1.8.1 console echoes 4,290 request
  blocks, while develop's echoes none. The v1.8.1 change is something else.
- **The 12 cases are unaffected as far as raw requests show.** For each of the 12 Scorpio-only
  tests, the requests and expectations recorded in `output.xml` match the tag's fixtures: the
  `[]` body, the `@context`-less object, `//` in the path, the unparenthesised `scopeQ`, `%20`
  in `q`, 503 in the failure messages, and the object expectation for 018_14_02.

That establishes nothing for the other 1,021 executed tests. The missing evidence is
`git status` and `git diff HEAD` of both suite clones on host A. Host A is not accessed here.

**2. The tag signature is unverified.** The tag carries a v4 DSA/SHA-256 OpenPGP signature. Its
issuer fingerprint, read from the tag object without verifying it, is
`B40718FE7D73C38EF79E7ACBED91BA07690D1138`, made 2026-10-09T13:04:51Z.

Every manifest says `verify=unverified-here`, and no copy of that public key exists locally. Until
the key is obtained from a trusted source and checked, the pin rests on Git object hashes alone,
not on the signer. The phrase "signed-tag suite commit" in `docs/CONFORMANCE.md` means the tag
carries a signature, not that it was verified.

## Requirements for the next gate

These change nothing in the current fixtures, `classify.py`, `triage.json` or the denominator
(1045 requested, 12 MQTT excluded, 1,033 executed).

1. **Exact pins, recorded before the run.**
   - Suite: commit `5c3985187668b4a62f70954c323fc7be7839e353`, tree
     `c30235312f72a0361b2e984d1f20285e4dbf723e`, tag object
     `cf1d4b900b957d50329498bfaa34c89e0f54e334`.
   - Antares Core: source commit, source archive SHA-256, binary SHA-256 and `/health` commit.
   - Images: Scorpio, runner and sink, by digest.
2. **Clean tree before.** Run `git status --porcelain=v1 --untracked-files=all` on the suite
   clone; it must print nothing.
   - Any tracked change refuses the run.
   - The virtual environment must live outside the clone, so that "clean" means clean.
3. **Clean tree after.** Run the same check on the suite clone after the run.
   - A non-empty result marks the run "not a clean pinned rerun", whatever its verdicts.
   - Save the `git diff --binary HEAD` output, with its SHA-256, in the manifest.
4. **Signature.** Verify the tag against fingerprint `B40718FE…690D1138`, with the key obtained
   from a source Bo trusts, in an environment set up for it. Record the result. If it is not
   done, the record says "unverified" and the gate is called pinned by hash only.
5. **A separate instrumentation manifest.** Write `instrumentation.txt` next to `evidence.txt`,
   listing everything outside the frozen suite that touches the run without being a verdict:
   - every `--variable` override and environment variable, including `ETSI_QUIET_IO`, which the
     v1.8.1 suite does not read;
   - the exclude list;
   - the callback host and ports;
   - the runner command line;
   - the Python and Robot versions;
   - the virtual environment's `pip freeze` with its hash.

   Nothing in it may alter a fixture, an expectation or a scorer. The verdicts come only from
   `output.xml`, classified by the unchanged `classify.py`.
6. **Pairing.** Antares Core and Scorpio run from the same pins, with the same excludes. A broker
   whose run is incomplete is reported as such, never merged with another attempt.

**Implemented later the same day** (source and synthetic tests only; no gate has been run). See
"A frozen suite" in `conformance/README.md`:

- items 2, 3 and 5 by `prepare_etsi.sh`, the read-only `run_etsi.sh` and `suite_provenance.py`;
- item 6 by `suite_provenance.py pair` in `etsi_final.sh`;
- item 1 by `gate-provenance.txt` and each run's `provenance.json`.

`etsi_evidence.sh` no longer calls `git tag -v`. It records the full status and states that the
signature is not verified.

Item 4 stays open: no record claims a verified signature, and the key has not been obtained. The
existing clones on host A are untouched. The next gate needs them prepared, which means a decision
about their `.venv-docker/` and the unidentified tracked change.
