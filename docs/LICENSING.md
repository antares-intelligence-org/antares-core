# Licensing and provenance

Antares Core is licensed under the Apache License, Version 2.0 (`LICENSE`). `NOTICE` lists the
third-party material that ships with it. This page records what was checked before anything was
incorporated, what was deliberately left out, and the questions that remain open.

## What is in the repository

| Material | Origin | License | How it is used |
|---|---|---|---|
| All Rust source, scripts, harness, docs | written for this project | Apache-2.0 | the project itself |
| `contexts/ngsi-ld-core-context-v1.9.jsonld` | ETSI, `https://uri.etsi.org/ngsi-ld/v1/ngsi-ld-core-context-v1.9.jsonld` | BSD-3-Clause (ETSI) | vendored unchanged and compiled into the binary so the broker works offline; the license text is in `contexts/README.md` and must accompany binary distributions |
| `conformance/fixtures/etsi-contexts/ngsi-ld-core-context-v1.8.jsonld` | ETSI, `https://uri.etsi.org/ngsi-ld/v1/ngsi-ld-core-context-v1.8.jsonld` | BSD-3-Clause (ETSI) | test fixture only, unmodified, not compiled into the binary; license text in `contexts/README.md`, attribution in `NOTICE` item 1 |
| `contexts/w3c-data-integrity-v2.jsonld` | W3C, `https://w3id.org/security/data-integrity/v2` | W3C Software and Document License (2023) | vendored unchanged and compiled in, because processing the NGSI-LD core context requires it; notice and full license text in `contexts/README.md` and `NOTICE` |
| `compare/docker-compose.scorpio.yml` | adapted from Scorpio's `compose-files/docker-compose-java-aaio.yml` | BSD-3-Clause (NEC) | test-time environment only; attribution in `NOTICE` |
| `compare/fixtures/test-context.jsonld` and every test entity | written for this project | Apache-2.0 | synthetic data under `https://example.org/antares-test/` and `urn:ngsi-ld:` ids; no real people, places, customers, or organisations |
| ETSI NGSI-LD conformance test suite | `https://forge.etsi.org/rep/cim/ngsi-ld-test-suite`, commits `5c39851` and `1e48215` | BSD-3-Clause (ETSI) | not included: `conformance/run_etsi.sh` fetches it at test time; `docs/` and `conformance/triage.json` quote test names and failure-message excerpts it produced, and `conformance/fixtures/etsi-contexts/` holds two of its `@context` files (unchanged) and two broker responses to one of its tests, with the license text in `conformance/ETSI-LICENSE.txt` and attribution in `NOTICE` |
| Short quotations of ETSI GS CIM 009 in `compare/cases.py` and the docs | ETSI GS CIM 009 V1.9.1 (2025-07) | ETSI copyright | one-sentence quotations with clause numbers, used to justify a test verdict; the specification itself is not included |

## Reference implementations that were read, not copied

The task was to reverse-engineer Scorpio's behaviour, so Scorpio's source code was read to
understand its responses (for example the `ORDER BY createdAt` in its query builder that explains
a pagination defect). No Scorpio code was copied or translated into Antares Core. Antares Core is a
fresh Rust implementation written against the ETSI specification, with Scorpio as the
behavioural reference that the comparison harness checks against at runtime.

| Project | License | Use |
|---|---|---|
| ScorpioBroker (NEC) | BSD-3-Clause | external reference broker, run from its published Docker image; source read for behaviour |
| Cassiopeia NGSI-LD broker (GeoNet.MRN e.V.) | MIT | read as an example of a compact broker design; nothing copied |
| `jsonld` crate | MIT OR Apache-2.0 | dependency (JSON-LD 1.1 processing) |
| `ngsi-ld` crate | MIT OR Apache-2.0 | dependency (parsing of the `q` query language) |

Even though nothing was copied, all of these licenses are permissive and compatible with
Apache-2.0, so incidental similarity of ideas does not raise a compatibility question.

## Rust dependencies

`scripts/license_audit.py` lists the license expression of every crate in the dependency graph
(from `cargo metadata`) and flags any expression that is not purely permissive. Run it with:

```sh
python3 scripts/license_audit.py            # report
python3 scripts/license_audit.py --strict   # also exit 1 on a flagged crate nobody has reviewed (used in CI)
```

At the time of writing all 382 crates are under MIT, Apache-2.0, BSD-2/3-Clause, ISC, Zlib,
0BSD, BSL-1.0, Unlicense, or Unicode-3.0, alone or as alternatives. The one flagged crate is
`r-efi` (`MIT OR Apache-2.0 OR LGPL-2.1-or-later`): Antares Core uses it under MIT/Apache-2.0, and
it is only compiled for UEFI targets, so it is not part of Linux or macOS builds.

Two choices were made to keep the dependency licenses simple:

`reqwest` is built with `rustls-tls-native-roots`, which takes trusted certificate authorities
from the operating system. The alternative, `webpki-roots`, bundles Mozilla's root store under
CDLA-Permissive-2.0, a data license that is permissive but uncommon; avoiding it removes the
question rather than answering it. TLS itself comes from `rustls` (Apache-2.0/MIT/ISC) and
`ring` (Apache-2.0 AND ISC).

The NGSI-LD v1.9 core context references the W3C data-integrity context in a scoped
definition, and the core context cannot be processed without it. It is therefore vendored
(see the table above). Its license is the W3C Software and Document License, a permissive
license compatible with Apache-2.0 whose condition is that the full notice travels with copies;
`contexts/README.md` carries it and `NOTICE` points to it.

Two dependencies were added for memory efficiency after measuring (see `docs/BENCHMARKS.md`):
`mimalloc` and `libmimalloc-sys` (MIT, wrapping Microsoft's mimalloc C library, MIT) as the
global allocator, and `lz4_flex` (MIT, pure Rust) to compress stored entities. mimalloc is
compiled from C source, so building Antares Core needs a C compiler; `ring` already required one.

The SQLite store (see `docs/STORAGE.md`) uses `rusqlite` 0.43 and `libsqlite3-sys` 0.40 (both
MIT), built with the `bundled` feature, which compiles the SQLite 3.54.1 amalgamation into the
binary. SQLite itself is in the public domain and carries no notice requirement; it is listed in
`NOTICE` for transparency. Its other new dependencies (`hashlink`, `fallible-iterator`,
`fallible-streaming-iterator`) are MIT OR Apache-2.0.

## Obligations for binary distributions

Apache-2.0 and the permissive licenses above require that copyright and license notices travel
with redistributed binaries. A release archive should therefore include `LICENSE`, `NOTICE`,
`contexts/README.md` (ETSI BSD-3-Clause text), and the license texts of the Rust dependencies,
in particular those under BSD, ISC, Zlib, and Unicode-3.0 that require the notice itself to be
reproduced. Each binary release archive therefore carries `THIRD-PARTY-LICENSES.txt`, generated
for that release from reviewed notice texts bound to the release's `Cargo.lock`, with one section
per crate linked into the executable, together with the Rust standard library's and the build
image's C runtime notices. The file is not in this repository, which distributes no dependency
source code.

## Test-time software that is not distributed

The comparison environment pulls `scorpiobroker/all-in-one-runner` (BSD-3-Clause),
`postgis/postgis` (PostgreSQL License for PostgreSQL, GPL-2.0-or-later for PostGIS), and
`python:3.13-alpine` (PSF and others) from Docker Hub, pinned by digest. They run as separate
programs next to Antares Core during tests, are not linked with it, and are not redistributed by
this repository, so their licenses place no obligations on Antares Core.

## Open questions

Antares Core is authored by Scientix.ai Inc, which holds the copyright stated in `NOTICE`.
Outside contributors sign off each commit under the Developer Certificate of Origin 1.1; no
contributor license agreement is used (`CONTRIBUTING.md`; ADR 0003, addendum of 2026-11-29).

Quoting the ETSI specification is limited to short, attributed passages. If the project later
wants to include larger extracts (for example tables of error types), ETSI's terms of use for
its deliverables should be checked first.
