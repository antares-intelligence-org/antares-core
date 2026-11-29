#!/usr/bin/env bash
# Targeted ETSI check on host A: runs the given Robot files of one suite against a fresh
# Antares Core started through conformance/launch_guard.py (explicit loopback bind, fresh data
# directory, no arguments, /health checked against COMMIT, loopback-only listeners, verified
# stop). A check, not a gate: no Scorpio, and the raw outputs stay in OUT. OUT/STATUS reads
# "complete" only when the broker stop was verified (conformance/run_lifecycle.sh); otherwise
# the check is "failed" (exit 3 for an unverified stop) or "interrupted", and is not counted.
# Usage: run_targeted.sh SUITE TAG COMMIT FILE...     (SUITE: v1.8.1 or develop; FILE relative to
#        the suite clone, e.g. TP/NGSI-LD/.../020_26.robot)
set -u
SUITE=$1; TAG=$2; COMMIT=$3; shift 3
cd ~/antares-core/src
GUARD=(python3 -I conformance/launch_guard.py)
OUT=~/antares-core/results/targeted-$TAG
mkdir -p $OUT
. conformance/run_lifecycle.sh
lc_begin $OUT/STATUS $OUT/driver.log
STATE=$("${GUARD[@]}" start --binary target/release/antares-core --bind 127.0.0.1:21031 \
  --base /tmp/antares-etsi/brokers-targeted-$TAG --name $SUITE --store sqlite --env RUST_LOG=warn \
  --expect-commit $COMMIT) || { echo "launch guard refused the start"; lc_fail "launch guard refused the start" 2; }
lc_broker $STATE
cp $STATE $OUT/launch.json
for F in "$@"; do
  D=$OUT/$(basename $F .robot)
  conformance/run_etsi.sh $SUITE host http://127.0.0.1:21031 $D $F > $D.log 2>&1 &
  lc_child $!
  RC=0; wait $! || RC=$?
  LC_CHILDREN=()
  # A refused run (3) or one whose suite clone changed (4) is not reported as a check.
  case $RC in
    3 | 4) lc_fail "run_etsi.sh exit $RC for $F: suite clone not frozen (see $D/provenance.json); outputs kept" 4 ;;
  esac
  python3 -I - $D/output.xml $F <<'PY'
import sys, xml.etree.ElementTree as E
tests = list(E.parse(sys.argv[1]).getroot().iter("test"))
failed = [t for t in tests if t.find("status").get("status") == "FAIL"]
print(sys.argv[2].split("/")[-1], len(tests) - len(failed), "/", len(tests))
for t in failed:
    print("  ", t.get("name")[:60], "|", (t.find("status").text or "")[:400].replace("\n", " "))
PY
done
lc_stop_broker
STOPPED=$?
tail -1 $OUT/driver.log
cp $(dirname $STATE)/broker.log $OUT/broker.log
cp $STATE $OUT/launch.json
(cd $OUT && find . -type f ! -name SHA256SUMS ! -name STATUS -print0 | sort -z | xargs -0 sha256sum > SHA256SUMS)
[ $STOPPED -eq 0 ] || lc_fail "launch guard: stop of $STATE not verified" 3
lc_complete
