#!/usr/bin/env bash
# Larger-than-memory run for the SQLite store, on Linux with a user systemd and the cgroup v2
# memory controller (systemd-run --user --scope -p MemoryMax=...). Synthetic data only.
#
#   bench/big_run.sh        # from the repository root, after `cargo build --release`
#
# The broker runs in a transient scope whose memory limit (MEMORY_MAX) counts the process and the
# page cache it uses, so it cannot keep the data set in memory even when the host could. Phases:
#   1. the memory store under the same limit, loading until it is killed or finishes (shows the
#      failure mode the SQLite store exists to remove)
#   2. the SQLite store: load ENTITIES, restart, measure reads/queries/updates
#   3. interrupted writes: kill -9 during a further load, restart, verify every acknowledged
#      entity, run SQLite's quick_check
# Knobs: OUT, ENTITIES, PAYLOAD (bytes of random text per entity), MEMORY_MAX, CACHE_MB, FSYNC,
# PORT, SKIP_MEMORY_STORE=1.
set -euo pipefail
cd "$(dirname "$0")/.."

OUT=${OUT:-bench/results/big-$(hostname)-$(date -u +%Y%m%dT%H%M%SZ)}
ENTITIES=${ENTITIES:-4500000}
PAYLOAD=${PAYLOAD:-4000}
MEMORY_MAX=${MEMORY_MAX:-2G}
CACHE_MB=${CACHE_MB:-256}
FSYNC=${FSYNC:-true}
PORT=${PORT:-21027}
URL=http://127.0.0.1:$PORT
BIN=$PWD/target/release/antares-core
DB=$OUT/antares.db
mkdir -p "$OUT"
exec > >(tee -a "$OUT/big.log") 2>&1

log() { printf '\n== %s %s\n' "$(date -u +%H:%M:%S)" "$*"; }
PID=""
CG=""
start_broker() {  # $1 = scope name, then env assignments
  local unit=$1; shift
  python3 -I bench/startup.py --url "$URL" --timeout 600 -- systemd-run --user --scope --quiet --unit="$unit" \
    -p MemoryMax="$MEMORY_MAX" -p MemorySwapMax=0 \
    env ANTARES_BIND=127.0.0.1:$PORT RUST_LOG=warn ANTARES_SQLITE_CACHE_MB=$CACHE_MB "$@" "$BIN"
  PID=$(pgrep -nx antares-core)
  CG=/sys/fs/cgroup$(cut -d: -f3 "/proc/$PID/cgroup")
  echo "pid=$PID cgroup=$CG memory.max=$(cat "$CG/memory.max")"
}
stop_broker() { [ -n "$PID" ] && kill "$PID" 2>/dev/null && while kill -0 "$PID" 2>/dev/null; do sleep 0.2; done; PID=""; }
trap stop_broker EXIT

log "host"
uname -srm; lscpu | grep -E 'Model name|^CPU\(s\)' || true; free -m | head -2; df -h "$OUT" | tail -1
echo "entities=$ENTITIES payload=$PAYLOAD memory_max=$MEMORY_MAX cache_mb=$CACHE_MB fsync=$FSYNC"
curl -s "$URL/health" >/dev/null 2>&1 && { echo "port $PORT busy"; exit 1; }

if [ "${SKIP_MEMORY_STORE:-0}" != 1 ]; then
  log "memory store, flush mode, under MemoryMax=$MEMORY_MAX"
  start_broker antares-big-memory ANTARES_DATA_FILE="$OUT/memory.jsonl"
  python3 -I bench/big_data.py load --url "$URL" --count "$ENTITIES" --payload "$PAYLOAD" --pid "$PID" --cgroup "$CG" \
    --progress 15 || true
  sleep 1
  if kill -0 "$PID" 2>/dev/null; then echo "memory store still running"; stop_broker; else
    echo "memory store process is gone: $(journalctl --user -u antares-big-memory.scope --no-pager 2>/dev/null | grep -iE 'oom|memory' | tail -2)"
    PID=""
  fi
  rm -f "$OUT/memory.jsonl"
fi

SQLITE_ENV=(ANTARES_STORE=sqlite ANTARES_DATA_FILE="$DB" ANTARES_FSYNC=$FSYNC)
log "sqlite store: cold start, empty"
start_broker antares-big-sqlite-1 "${SQLITE_ENV[@]}"
log "sqlite store: load $ENTITIES entities"
python3 -I bench/big_data.py load --url "$URL" --count "$ENTITIES" --payload "$PAYLOAD" --pid "$PID" --cgroup "$CG" \
  --db "$DB" --progress 60
stop_broker
ls -l "$DB"*; du -ch "$DB"* | tail -1

log "sqlite store: restart with data"
start_broker antares-big-sqlite-2 "${SQLITE_ENV[@]}"
python3 -I bench/big_data.py measure --url "$URL" --total "$ENTITIES" --pid "$PID" --cgroup "$CG" --db "$DB" \
  --out "$OUT/measure.json"

log "sqlite store: kill -9 during writes"
ACKED=$OUT/acked-during-crash.txt; rm -f "$ACKED"
python3 -I bench/big_data.py load --url "$URL" --start "$ENTITIES" --count 1000000 --payload "$PAYLOAD" --acked "$ACKED" \
  --pid "$PID" --cgroup "$CG" --db "$DB" --progress 10 &
LOADER=$!
sleep 45
kill -9 "$PID"; echo "killed $PID"; PID=""
wait $LOADER || true
log "sqlite store: restart after the crash"
start_broker antares-big-sqlite-3 "${SQLITE_ENV[@]}"
python3 -I bench/big_data.py verify --url "$URL" --acked "$ACKED"
stop_broker
log "sqlite quick_check"
python3 -I -c "import sqlite3,sys,time; t=time.time(); db=sqlite3.connect('file:$DB?mode=ro', uri=True); \
print('quick_check', db.execute('PRAGMA quick_check').fetchone()[0], round(time.time()-t), 's')"
du -ch "$DB"* | tail -1
log "done: $OUT"
