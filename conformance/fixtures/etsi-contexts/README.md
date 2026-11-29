# Frozen @context fixtures for the response-context check

These files pin the bytes behind the "response @context" open reading in `docs/CONFORMANCE.md`
(74 v1.8.1 failures), so the check in `src/ld/context_check.rs` runs offline and gives the same
answer every time. They come from the ETSI NGSI-LD API conformance test suite, Copyright 2021 ETSI,
BSD 3-Clause (`conformance/ETSI-LICENSE.txt`); see `NOTICE`, item 6.

| File | Source | SHA-256 |
|---|---|---|
| `compound-v1.8.1.jsonld` | `resources/jsonld-contexts/ngsi-ld-test-suite-compound.jsonld` at suite commit `5c39851` (tag v1.8.1) | `700e8bfd3600e1c607cd6a0d05766c287564012bea6dfc66ef698bccb0200da3` |
| `compound-develop.jsonld` | the same file at suite commit `1e48215` (develop); byte-identical to what the URL the tests send served on 2026-11-19 01:41 UTC, after a redirect from `rep/cim/` to `rep/data/` | `c2905e943de9d59733c3a94a8f432b62022e0ed3813c4ff84e42bc1aed1b8a61` |
| `ngsi-ld-test-suite.jsonld` | `resources/jsonld-contexts/ngsi-ld-test-suite.jsonld`, identical at both commits and live | `7191c26b77d94079ce816eecccad21f5a364908d35c6ddac10c01e4fac667f62` |
| `response-001_01_02-antares.json` | Antares Core's 200 response to the GET in test 001_01_02, baseline run `3d2509c`, as logged in Robot Framework's `output.xml` (re-serialized JSON, not wire bytes) | `081950c51139318dd4238998aae1b4ccc0f2f5d2547c85c6392e467c455bd2cc` |
| `response-001_01_02-scorpio.json` | Scorpio 6.0.2's 200 response to the same GET, same run | `9a22dfc53ca6bb71bf3520480c692a2240a0b24602008ad256b1302a0528f70c` |

`ngsi-ld-core-context-v1.8.jsonld` is the previous NGSI-LD core context, fetched unmodified from
<https://uri.etsi.org/ngsi-ld/v1/ngsi-ld-core-context-v1.8.jsonld> on 2026-11-19 (SHA-256
`4ac48e7d00cb0378546570ab0dbc46b3717da78ca4cb0fac98b0e32665046cca`; Copyright 2019 ETSI, BSD
3-Clause, license text in `contexts/README.md`). It is the context the suite's test 046_20 names as a
subscription's jsonldContext; `src/ld/core_version_check.rs` uses it to show that it cannot be
processed together with the v1.9 core context.

The core context is the copy vendored in `contexts/ngsi-ld-core-context-v1.9.jsonld`
(`b076a0ea02a6824acc763bb03c50d854a0820df9ecba6bc37ee5548c79dd34c4`), byte-identical to
<https://uri.etsi.org/ngsi-ld/v1/ngsi-ld-core-context-v1.9.jsonld> on the same date.

Test 001_01_02 fails for Antares Core only on `@context` ("Item root['@context'][1] added to
iterable") and passes for Scorpio, so the pair isolates the question.
