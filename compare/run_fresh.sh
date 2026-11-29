#!/usr/bin/env bash
# Comparison harness against a fresh, isolated reference stack: a new compose project
# (antares-compare-TAG; an existing one is refused) on its own loopback ports, checked by
# conformance/launch_guard.py to publish to loopback only, and an Antares Core started through the
# guard (explicit loopback bind, fresh data directory, no arguments, /health checked against
# COMMIT, loopback-only listeners, verified stop). It never touches another compose project, such
# as the long-lived antares-compare stack. The stack is stopped afterwards, not removed.
# OUT/STATUS reads "complete" only when compare.py succeeded, the broker stop was verified and the
# stack stopped (conformance/run_lifecycle.sh); otherwise "failed" or "interrupted", not counted.
# Usage (repository root, after cargo build --release): compare/run_fresh.sh TAG COMMIT OUT
set -u
TAG=$1; COMMIT=$2; OUT=$3
GUARD=(python3 -I conformance/launch_guard.py)
P=antares-compare-$TAG
SCORPIO_PORT=29290; SINK_PORT=29299; ANTARES=127.0.0.1:21030
mkdir -p $OUT
. conformance/run_lifecycle.sh
lc_begin $OUT/STATUS $OUT/run.log
lc_new_stack $P compare/docker-compose.scorpio.yml $OUT/compose-up.log SCORPIO_PORT=$SCORPIO_PORT SINK_PORT=$SINK_PORT
if ! "${GUARD[@]}" check-compose $P > $OUT/compose-check.txt 2>&1; then
  cat $OUT/compose-check.txt
  lc_fail "launch guard refused compose project $P" 2
fi
for i in $(seq 1 120); do
  [ "$(curl -s -o /dev/null -w '%{http_code}' "http://127.0.0.1:$SCORPIO_PORT/ngsi-ld/v1/entities?type=Probe")" = 200 ] && break
  sleep 2
done
STATE=$("${GUARD[@]}" start --binary target/release/antares-core --bind $ANTARES --base /tmp/antares-etsi/brokers-compare-$TAG \
  --name compare --store sqlite --env RUST_LOG=warn --expect-commit $COMMIT) || lc_fail "launch guard refused the start" 2
lc_broker $STATE
python3 -I compare/compare.py --scorpio http://127.0.0.1:$SCORPIO_PORT --antares http://$ANTARES \
  --scorpio-sink http://sink:9999 --antares-sink http://127.0.0.1:$SINK_PORT --sink-read http://127.0.0.1:$SINK_PORT \
  --scorpio-label "scorpiobroker/all-in-one-runner:java-6.0.2 (fresh project $P)" \
  --host-label "host A" --out $OUT > $OUT/compare.log 2>&1 &
lc_child $!
wait $!
RC=$?
LC_CHILDREN=()
cat $OUT/compare.log >> $OUT/run.log
lc_stop_broker
STOPPED=$?
cp $STATE $OUT/launch.json
[ $STOPPED -eq 0 ] || lc_fail "launch guard: stop of $STATE not verified" 3
lc_stop_stack || lc_fail "compose stop of $P failed" 3
tail -1 $OUT/compare.log
[ $RC -eq 0 ] || lc_fail "compare.py exited $RC" $RC
lc_complete
