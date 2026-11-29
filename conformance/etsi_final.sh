#!/usr/bin/env bash
# Full ETSI gate on host A for one commit: each suite runs against a fresh Antares Core database and
# a fresh Scorpio stack. The Scorpio compose project is named after the run, so its database
# volume is new; nothing earlier is removed. Both brokers run in parallel.
#
# Launch safety (conformance/launch_guard.py): Antares Core is started by the guard on an explicit
# loopback address with a fresh data directory of its own, no arguments and a clean environment;
# its /health must report the expected commit and it must listen on loopback only, and it is
# stopped by its recorded PID with the port verified closed. Each Scorpio compose project is
# created by this run (an existing one is refused) and checked to publish to loopback only
# before any test runs. The run stops at the first refusal.
#
# Terminal status (conformance/run_lifecycle.sh): $R/STATUS reads "complete" and the log ends
# with ALL-DONE only when every broker stop was verified and every stack stopped. A stop the guard
# cannot verify ends the run ("failed", exit 3) before the next suite; an interruption stops this
# run's jobs, broker and stack ("interrupted"). Only a "complete" run is counted.
#
# Frozen suite (conformance/suite_provenance.py, docs/PARITY_AUDIT_56.md): the suite clones are
# prepared beforehand with conformance/prepare_etsi.sh; this driver does not touch them. Each
# runner refuses a clone that is not clean and at the pin, and marks its run invalid if the clone
# changes during it. After a suite, its two runs must pair: both valid, no pin override, and the
# same suite commit, tree, tag, selections and runner facts. A refused, invalid or unpaired suite
# is classified and kept, then fails the run (exit 4) before the next suite, so it is never
# counted. $R/gate-provenance.txt records the commit, the source archive and binary hashes, the
# pinned images, the script hashes, and that the tag signature is not verified.
#
# Usage: etsi_final.sh TAG [COMMIT]     (COMMIT defaults to TAG; TAG names the run)
#        ETSI_SOURCE_ARCHIVE: the git archive the binary was built from (default
#        /tmp/antares-etsi/h.tar); the run is refused without it.
set -u
H=$1
COMMIT=${2:-$1}
cd ~/antares-core/src
GUARD=(python3 -I conformance/launch_guard.py)
R=~/antares-core/results/etsi-$H-final
BASE=/tmp/antares-etsi/brokers-$H
mkdir -p $R
. conformance/run_lifecycle.sh
lc_begin $R/STATUS $R/driver.log
SOURCE_ARCHIVE=${ETSI_SOURCE_ARCHIVE:-/tmp/antares-etsi/h.tar}
[ -f "$SOURCE_ARCHIVE" ] || lc_fail "source archive $SOURCE_ARCHIVE is absent, so the source cannot be identified" 2
BINARY_SHA=$("${GUARD[@]}" build-id target/release/antares-core)
echo "binary_sha256=$BINARY_SHA" >> $R/driver.log
{
  echo "run=$H commit=$COMMIT"
  echo "source_archive=$SOURCE_ARCHIVE sha256=$(sha256sum "$SOURCE_ARCHIVE" | cut -d' ' -f1)"
  echo "binary_sha256=$BINARY_SHA"
  echo "compose=compare/docker-compose.scorpio.yml sha256=$(sha256sum compare/docker-compose.scorpio.yml | cut -d' ' -f1)"
  sed -n 's/^ *image: */compose_image=/p' compare/docker-compose.scorpio.yml
  echo "runner_image=$(sed -n 's/^ETSI_IMAGE=\([^ ]*\).*/\1/p' conformance/etsi_pins.sh)"
  echo "tag_signature=not verified by this harness"
  echo "## Scripts"
  sha256sum conformance/etsi_final.sh conformance/run_lifecycle.sh conformance/launch_guard.py \
    conformance/run_etsi.sh conformance/etsi_pins.sh conformance/prepare_etsi.sh \
    conformance/suite_provenance.py conformance/classify.py conformance/triage.json 2>&1
} > $R/gate-provenance.txt
for SUITE in v1.8.1 develop; do
  P=antares-etsi-${SUITE//./}-$H
  lc_new_stack $P compare/docker-compose.scorpio.yml $R/$P-up.log SCORPIO_PORT=29190 SINK_PORT=29199
  if ! "${GUARD[@]}" check-compose $P >> $R/driver.log 2>&1; then
    lc_fail "launch guard refused compose project $P" 2
  fi
  for i in $(seq 1 120); do
    [ "$(curl -s -o /dev/null -w '%{http_code}' 'http://127.0.0.1:29190/ngsi-ld/v1/entities?type=Probe')" = 200 ] && break
    sleep 2
  done
  echo "$SUITE scorpio ($P) ready after ~$((i * 2)) s" >> $R/driver.log
  if ! STATE=$("${GUARD[@]}" start --binary target/release/antares-core --bind 127.0.0.1:21027 --base $BASE \
      --name $SUITE --store sqlite --fsync --env RUST_LOG=warn --expect-commit $COMMIT 2>> $R/driver.log); then
    lc_fail "launch guard refused the Antares Core start for $SUITE" 2
  fi
  lc_broker $STATE
  python3 -I -c 'import json,sys; print(json.dumps(json.load(open(sys.argv[1]))["health"]))' $STATE \
    > $R/antares-$SUITE-health.json
  conformance/run_etsi.sh $SUITE host http://127.0.0.1:21027 $R/$SUITE-antares &
  A=$!
  conformance/run_etsi.sh $SUITE container:$P-scorpio-1 http://127.0.0.1:9090 $R/$SUITE-scorpio &
  S=$!
  lc_child $A $S
  RA=0; wait $A || RA=$?
  RS=0; wait $S || RS=$?
  LC_CHILDREN=()
  lc_stop_broker
  STOPPED=$?
  cp $(dirname $STATE)/broker.log $R/antares-$SUITE.log
  cp $STATE $R/antares-$SUITE-launch.json
  [ $STOPPED -eq 0 ] || lc_fail "launch guard: stop of $STATE not verified ($SUITE)" 3
  lc_stop_stack || lc_fail "compose stop of $P failed ($SUITE)" 3
  for B in antares scorpio; do
    [ -f $R/$SUITE-$B/output.xml ] && python3 -I conformance/classify.py $R/$SUITE-$B
  done
  PAIRED=0
  python3 -I conformance/suite_provenance.py pair $R/$SUITE-antares $R/$SUITE-scorpio > $R/$SUITE-pairing.txt 2>&1 ||
    PAIRED=$?
  if [ $RA -ne 0 ] || [ $RS -ne 0 ] || [ $PAIRED -ne 0 ]; then
    lc_fail "suite $SUITE not counted: runner exit antares=$RA scorpio=$RS, pairing exit $PAIRED (see $SUITE-pairing.txt and each run's provenance.json); raw outputs kept" 4
  fi
done
lc_complete
echo ALL-DONE
