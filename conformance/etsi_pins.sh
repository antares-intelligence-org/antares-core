# Pinned inputs of the ETSI suite runs, sourced by run_etsi.sh and prepare_etsi.sh.
#
# The tag v1.8.1 carries an OpenPGP signature. Nothing in this harness verifies it, and no record
# it writes says it is verified (docs/PARITY_AUDIT_56.md).

ETSI_IMAGE=python@sha256:5e2bdb1b0d542d5039cffb8181c65930093949194a65c365dfb1b0fe13a4fa5b  # python:3.12-slim
ETSI_REPO=https://forge.etsi.org/rep/cim/ngsi-ld-test-suite.git

# etsi_pin SUITE: sets ETSI_COMMIT, ETSI_TAG and ETSI_PIN_OVERRIDE. ETSI_SUITE_PIN replaces the
# commit for the harness's own tests on synthetic clones; the override is recorded, and a run
# that uses it never pairs as a gate run.
etsi_pin() {
  case "$1" in
    v1.8.1) ETSI_COMMIT=5c3985187668b4a62f70954c323fc7be7839e353 ETSI_TAG=v1.8.1 ;;  # "TCs up to v1.8.1"
    develop) ETSI_COMMIT=1e4821515e9f6799411f2706ca689580917388c2 ETSI_TAG= ;;       # develop on 2026-11-18
    *) echo "unknown suite $1" >&2; return 2 ;;
  esac
  ETSI_PIN_OVERRIDE=""
  if [ -n "${ETSI_SUITE_PIN:-}" ]; then
    ETSI_PIN_OVERRIDE=$ETSI_SUITE_PIN
    ETSI_COMMIT=$ETSI_SUITE_PIN
  fi
}
