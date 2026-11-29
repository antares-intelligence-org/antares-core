#!/usr/bin/env bash
# Runs the ETSI NGSI-LD API conformance test suite against one broker.
#
# The suite (https://forge.etsi.org/rep/cim/ngsi-ld-test-suite, BSD-3-Clause, (c) ETSI) is a clone
# at a pinned commit in a work directory; it is not copied into this repository. This runner never
# changes that clone: it does not clone, fetch or check out (conformance/prepare_etsi.sh does that,
# explicitly and beforehand), and it mounts the clone read-only.
#
# Usage: conformance/run_etsi.sh SUITE NETWORK BROKER_URL OUT_DIR [TESTS]
#   SUITE       v1.8.1 (the gate) or develop (informational; see conformance/README.md)
#   NETWORK     Docker network of the runner container: "host" for a broker on this host, or
#               "container:<name>" to share the network of a broker container. Either way the
#               broker reaches the suite's notification, context source and context servers at
#               127.0.0.1:8085-8087, and the runner reaches the broker at BROKER_URL.
#   BROKER_URL  base URL without /ngsi-ld/v1, as seen from that network, e.g. http://127.0.0.1:9090
#   OUT_DIR     where output.xml, the dry run, the console log and the provenance go
#   TESTS       optional: a path under the suite to run instead of TP/NGSI-LD (for a smoke test)
#
# Frozen worktree (conformance/suite_provenance.py, docs/PARITY_AUDIT_56.md): before the run the
# clone must be at the pin, with an empty `git status --porcelain=v1 --untracked-files=all
# --ignored`, and OUT and the Python environment must be outside it, or the run is refused (exit 3)
# with the raw status kept in OUT. The same status and diff are taken after the run; any change
# marks the run invalid (exit 4), with its outputs kept. OUT/provenance.json records the suite
# commit, tree and tag, the selections, the runner facts and both snapshots, and states that the
# tag signature is not verified.
#
# The suite runs in a pinned Python image, so both brokers are tested by the same interpreter and
# libraries. Environment: ETSI_WORK (default ~/etsi-ngsi-ld) holds the clones (WORK/SUITE) and,
# outside them, the Python environments (WORK/venv-SUITE).
set -euo pipefail

SUITE=${1:?suite: v1.8.1 or develop}
NETWORK=${2:?network: host or container:<name>}
BROKER=${3:?broker base URL}
OUT=${4:?output directory}
TESTS=${5:-TP/NGSI-LD}
HERE=$(cd "$(dirname "$0")" && pwd)
. "$HERE/etsi_pins.sh"
etsi_pin "$SUITE"
CALLBACK=127.0.0.1
PORT=8085
WORK=${ETSI_WORK:-$HOME/etsi-ngsi-ld}
DIR="$WORK/$SUITE"
VENV="$WORK/venv-$SUITE"
PROV=(python3 -I "$HERE/suite_provenance.py")

# Tests that need infrastructure this setup does not provide. They are reported as "not run".
EXCLUDE=(--exclude sub-mqtt-notification)   # needs an MQTT broker

# OUT is checked before it is created, so a refused run writes nothing into the clone.
if python3 -I -c 'import os, sys; o, d = (os.path.realpath(p) for p in sys.argv[1:]); sys.exit(o == d or o.startswith(d + os.sep))' \
    "$OUT" "$DIR"; then :; else
  echo "run_etsi: refused: the output directory $OUT is inside the suite clone $DIR; nothing was written" >&2
  exit 3
fi
mkdir -p "$OUT"
OUT=$(cd "$OUT" && pwd)
BROKER_VARS="--variable url:$BROKER --variable temporal_api_url:$BROKER"
VARS="--variable notification_server_host:$CALLBACK --variable notification_server_port:$PORT"
VARS+=" --variable context_source_host:$CALLBACK --variable context_source_port:$((PORT + 1))"
VARS+=" --variable context_server_host:$CALLBACK --variable context_server_port:$((PORT + 2))"
RUN_ENV="HOME=/tmp PYTHONDONTWRITEBYTECODE=1 ETSI_QUIET_IO=1"
IMAGE_ID=$(docker image inspect --format '{{.Id}}' "$ETSI_IMAGE" 2> /dev/null) || IMAGE_ID=unavailable
{
  echo "suite=$SUITE commit=$ETSI_COMMIT tests=$TESTS"
  echo "broker=$BROKER network=$NETWORK callback=$CALLBACK ports=$PORT-$((PORT + 2))"
  echo "excluded=${EXCLUDE[*]}"
  echo "image=$ETSI_IMAGE"
  echo "started=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
} > "$OUT/run.txt"

if ! "${PROV[@]}" before --suite "$SUITE" --suite-dir "$DIR" --pin "$ETSI_COMMIT" \
    --pin-override "$ETSI_PIN_OVERRIDE" --tag "$ETSI_TAG" --venv "$VENV" --out "$OUT" \
    --select "tests=$TESTS" --select "exclude=${EXCLUDE[*]}" --select "variables=$VARS" \
    --instrument "image=$ETSI_IMAGE" --instrument "image_id=$IMAGE_ID" --instrument "env=$RUN_ENV" \
    --instrument "suite_mount=$DIR:/suite:ro" --instrument "venv=$VENV:/venv:ro" \
    --instrument "broker=$BROKER" --instrument "network=$NETWORK" --instrument "broker_variables=$BROKER_VARS"; then
  echo "refused=suite clone not frozen or not prepared (see provenance.json)" >> "$OUT/run.txt"
  echo "run_etsi: refused before the run; nothing was executed (see $OUT/provenance.json)" >&2
  exit 3
fi

# Inside the container: the versions, then a dry run that lists every test case with its tags (so
# excluded and unexecuted ones can be counted), then the real run. The clone and the environment
# are read-only; everything written goes to /out.
DOCKER_RC=0
docker run --rm --user "$(id -u):$(id -g)" -e HOME=/tmp -e PYTHONDONTWRITEBYTECODE=1 -e ETSI_QUIET_IO=1 \
  -v "$DIR:/suite:ro" -v "$VENV:/venv:ro" -v "$OUT:/out" -w /suite --network "$NETWORK" "$ETSI_IMAGE" sh -c "
    /venv/bin/robot --version > /out/robot-version.txt 2>&1 || true
    /venv/bin/python -m pip freeze --all > /out/pip-freeze.txt 2> /dev/null || true
    /venv/bin/robot --dryrun --output /out/dryrun.xml --log NONE --report NONE $VARS $BROKER_VARS $TESTS \
      > /out/dryrun.log 2>&1 || true
    /venv/bin/robot --outputdir /out --log NONE --report NONE ${EXCLUDE[*]} $VARS $BROKER_VARS $TESTS \
      > /out/console.log 2>&1 || true
  " || DOCKER_RC=$?
ROBOT=$(head -1 "$OUT/robot-version.txt" 2> /dev/null || echo unknown)
echo "robot=$ROBOT" >> "$OUT/run.txt"
echo "finished=$(date -u +%Y-%m-%dT%H:%M:%SZ)" >> "$OUT/run.txt"
"${PROV[@]}" note --out "$OUT" --value "robot=$ROBOT" --value "docker_exit=$DOCKER_RC" \
  --file "pip_freeze=$OUT/pip-freeze.txt"

AFTER_RC=0
"${PROV[@]}" after --out "$OUT" || AFTER_RC=$?
if [ $AFTER_RC -ne 0 ]; then
  echo "invalid=suite clone changed during the run (see provenance.json)" >> "$OUT/run.txt"
  echo "run_etsi: the run is invalid; its outputs are kept (see $OUT/provenance.json)" >&2
  exit 4
fi
[ $DOCKER_RC -eq 0 ] || { echo "run_etsi: the runner container exited $DOCKER_RC" >&2; exit 1; }
