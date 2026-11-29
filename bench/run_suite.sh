#!/usr/bin/env bash
# Runs the startup, load and latency suite for Scorpio and Antares Core on one host, one broker at
# a time, and writes JSON results plus a log to $OUT. Synthetic data only.
#
#   bench/run_suite.sh            # from the repository root, after `cargo build --release`
#
# Requirements: docker compose (Scorpio stack from compare/docker-compose.scorpio.yml), python3,
# a Linux /proc for Antares Core memory readings. Environment knobs: OUT, ENTITIES, LARGE_ENTITIES,
# SCORPIO_PORT, SINK_PORT, ANTARES_PORT, MODES (Antares Core store modes to run), SKIP_SCORPIO=1.
set -euo pipefail
cd "$(dirname "$0")/.."

OUT=${OUT:-bench/results/$(hostname)-$(date -u +%Y%m%dT%H%M%SZ)}
ENTITIES=${ENTITIES:-100000}
LARGE_ENTITIES=${LARGE_ENTITIES:-10000}
SCORPIO_PORT=${SCORPIO_PORT:-29090}
SINK_PORT=${SINK_PORT:-29999}
ANTARES_PORT=${ANTARES_PORT:-21027}
COMPOSE="docker compose -f compare/docker-compose.scorpio.yml"
SCORPIO=http://127.0.0.1:$SCORPIO_PORT
ANTARES=http://127.0.0.1:$ANTARES_PORT
BIN=./target/release/antares-core
mkdir -p "$OUT"
exec > >(tee -a "$OUT/suite.log") 2>&1

log() { printf '\n== %s\n' "$*"; }
antares_pid() { for p in $(pgrep -x antares-core); do grep -qa "ANTARES_BIND=127.0.0.1:$ANTARES_PORT" /proc/$p/environ && echo $p; done; }
stop_antares() { local p; p=$(antares_pid || true); [ -n "$p" ] && kill $p && sleep 1 || true; }
mem() { grep -E 'VmRSS|VmHWM' /proc/$1/status | tr -s ' ' | tr '\n' ' '; echo; }

log "host"
uname -srm; lscpu | grep -E 'Model name|^CPU\(s\)' || true; free -m | head -2; uptime
docker --version; python3 --version
curl -s "$ANTARES/health" >/dev/null 2>&1 && { echo "port $ANTARES_PORT busy"; exit 1; }

if [ "${SKIP_SCORPIO:-0}" != 1 ]; then
log "scorpio: cold start (fresh database volume, images already pulled)"
SCORPIO_PORT=$SCORPIO_PORT SINK_PORT=$SINK_PORT $COMPOSE down -v --remove-orphans >/dev/null 2>&1 || true
python3 -I bench/startup.py --url "$SCORPIO" --detach -- env SCORPIO_PORT=$SCORPIO_PORT SINK_PORT=$SINK_PORT $COMPOSE up -d
sleep 10
docker stats --no-stream --format '{{.Name}} {{.MemUsage}}' antares-compare-scorpio-1 antares-compare-postgres-1 | sed 's/^/idle /'
log "scorpio: warm start (restart the broker container, database kept)"
python3 -I bench/startup.py --url "$SCORPIO" --detach -- docker restart antares-compare-scorpio-1
sleep 5

log "scorpio: $ENTITIES small entities"
python3 -I bench/bench.py --url "$SCORPIO" --label scorpio-small --entities "$ENTITIES" --size small \
  --containers antares-compare-scorpio-1 antares-compare-postgres-1 --out "$OUT/scorpio-small.json"
log "scorpio: $LARGE_ENTITIES large entities"
python3 -I bench/bench.py --url "$SCORPIO" --label scorpio-large --type BenchLarge --entities "$LARGE_ENTITIES" --size large \
  --batch 50 --containers antares-compare-scorpio-1 antares-compare-postgres-1 --out "$OUT/scorpio-large.json"
log "scorpio: warm start with data loaded"
python3 -I bench/startup.py --url "$SCORPIO" --detach -- docker restart antares-compare-scorpio-1
$COMPOSE down >/dev/null 2>&1 || true
fi

for mode in ${MODES:-volatile flush fsync sqlite-flush sqlite-fsync}; do
  stop_antares
  DATA="$OUT/antares-$mode.jsonl"; rm -f "$DATA"
  case $mode in
    volatile) ENVS="" ;;
    flush) ENVS="ANTARES_DATA_FILE=$DATA" ;;
    fsync) ENVS="ANTARES_DATA_FILE=$DATA ANTARES_FSYNC=true" ;;
    sqlite-flush) DATA="$OUT/antares-$mode.db"; rm -f "$DATA"*; ENVS="ANTARES_STORE=sqlite ANTARES_DATA_FILE=$DATA" ;;
    sqlite-fsync) DATA="$OUT/antares-$mode.db"; rm -f "$DATA"*; ENVS="ANTARES_STORE=sqlite ANTARES_DATA_FILE=$DATA ANTARES_FSYNC=true" ;;
  esac
  log "antares-core ($mode): cold start, empty"
  env ANTARES_BIND=127.0.0.1:$ANTARES_PORT RUST_LOG=warn $ENVS python3 -I bench/startup.py --url "$ANTARES" -- $BIN
  PID=$(antares_pid); echo -n "idle "; mem $PID
  log "antares-core ($mode): $ENTITIES small entities"
  python3 -I bench/bench.py --url "$ANTARES" --label "antares-$mode-small" --entities "$ENTITIES" --size small --pid $PID --out "$OUT/antares-$mode-small.json"
  log "antares-core ($mode): $LARGE_ENTITIES large entities"
  python3 -I bench/bench.py --url "$ANTARES" --label "antares-$mode-large" --type BenchLarge --entities "$LARGE_ENTITIES" --size large \
    --batch 50 --pid $PID --out "$OUT/antares-$mode-large.json"
  if [ "$mode" != volatile ]; then
    stop_antares
    log "antares-core ($mode): restart with data ($(du -ch "$DATA"* | tail -1 | cut -f1) on disk)"
    env ANTARES_BIND=127.0.0.1:$ANTARES_PORT RUST_LOG=warn $ENVS python3 -I bench/startup.py --url "$ANTARES" -- $BIN
    PID=$(antares_pid); echo -n "after replay "; mem $PID
  fi
done
stop_antares
log "done: $OUT"
