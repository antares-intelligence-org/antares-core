# Terminal status and interruption cleanup for the harness drivers (etsi_final.sh,
# run_targeted.sh, compare/run_fresh.sh). Sourced, not run; the driver defines GUARD (the launch
# guard command) before calling lc_begin.
#
# A run writes "running" to its STATUS file when it starts and "complete" only when it finishes
# with every broker stop verified and every stack it created stopped. Anything else leaves a
# status that is not "complete" and a nonzero exit, and nothing that reads the run should count
# it: a stop the guard cannot verify ("failed: ...", exit 3), a refusal or an early exit
# ("failed: ...", the driver's code), SIGINT, SIGTERM or SIGHUP ("interrupted ...", 130, 143, 129).
#
# Cleanup on failure or interruption touches only what this run started: its own background jobs
# (PIDs it recorded that are still among its jobs), the broker whose guard state file it holds
# (stopped by the guard, which checks the PID is still that broker before signalling it), and
# the compose project it created (stopped, not removed). A compose project that already has
# containers, networks or volumes (or whose default network name is taken) is never adopted, and
# one whose resources cannot be listed is refused as well. A container a killed job had started
# (the ETSI runner) is not tracked here and ends on its own (it runs with --rm).

LC_STATUS=""
LC_LOG=/dev/null
LC_STATE=""
LC_PROJECT=""
LC_COMPOSE_FILE=""
LC_STACK_LOG=/dev/null
LC_CHILDREN=()
LC_DONE=0
LC_CLEANUP_NOTE=""

lc_status() { printf '%s\n' "$*" > "$LC_STATUS"; }

# lc_begin STATUS_FILE LOG_FILE
lc_begin() {
  LC_STATUS=$1
  LC_LOG=$2
  lc_status "running started=$(date -u +%Y-%m-%dT%H:%M:%SZ) pid=$$"
  trap 'lc_abort SIGINT 130' INT
  trap 'lc_abort SIGTERM 143' TERM
  trap 'lc_abort SIGHUP 129' HUP
  trap 'lc_on_exit $?' EXIT
}

# lc_project_unused PROJECT: establishes, before anything is marked as this run's, that no
# resource of the compose project exists: no container, network or volume carrying its project
# label, and no network named PROJECT_default (which compose would otherwise reuse). It fails
# closed: a listing that exits nonzero, prints what is not an id or a name, or is empty where
# Docker always has entries (the network names) ends the run as a refusal, with nothing started
# or stopped. Any resource found is a refusal too; an existing project is never adopted.
lc_project_unused() {
  local project=$1 kind out rc line
  local label="label=com.docker.compose.project=$project"
  for kind in container network volume; do
    case $kind in
      container) out=$(docker ps -a --no-trunc --filter "$label" -q 2>> "$LC_LOG") ;;
      network) out=$(docker network ls --no-trunc --filter "$label" -q 2>> "$LC_LOG") ;;
      volume) out=$(docker volume ls --filter "$label" -q 2>> "$LC_LOG") ;;
    esac
    rc=$?
    [ $rc -eq 0 ] || lc_fail "compose project $project: listing its ${kind}s failed (exit $rc), so it is not known to be unused" 2
    [ -z "$out" ] && continue
    while IFS= read -r line; do
      [[ $line =~ ^[A-Za-z0-9][A-Za-z0-9_.-]*$ ]] ||
        lc_fail "compose project $project: listing its ${kind}s printed unrecognised output, so it is not known to be unused" 2
    done <<< "$out"
    lc_fail "compose project $project already has ${kind}s ($(printf '%s' "$out" | tr '\n' ' ' | cut -c1-80)); this run does not adopt it" 2
  done
  out=$(docker network ls --format '{{.Name}}' 2>> "$LC_LOG")
  rc=$?
  [ $rc -eq 0 ] || lc_fail "compose project $project: listing network names failed (exit $rc), so it is not known to be unused" 2
  [ -n "$out" ] || lc_fail "compose project $project: listing network names printed nothing, so it is not known to be unused" 2
  while IFS= read -r line; do
    [[ $line =~ ^[A-Za-z0-9][A-Za-z0-9_.-]*$ ]] ||
      lc_fail "compose project $project: listing network names printed unrecognised output, so it is not known to be unused" 2
    [ "$line" = "${project}_default" ] &&
      lc_fail "compose project $project: a network named ${project}_default already exists; this run does not adopt it" 2
  done <<< "$out"
  return 0
}

# lc_new_stack PROJECT COMPOSE_FILE UP_LOG [ENV=VALUE...]: creates and starts a compose project of
# this run's own, once lc_project_unused has established that none of its resources exist. Only
# then is the project recorded as this run's, to be stopped on failure or interruption.
lc_new_stack() {
  local project=$1 file=$2 log=$3
  shift 3
  lc_project_unused "$project"
  LC_PROJECT=$project
  LC_COMPOSE_FILE=$file
  LC_STACK_LOG=$log
  env "$@" docker compose -p "$project" -f "$file" up -d --quiet-pull > "$log" 2>&1
}

# lc_stop_stack: stops this run's compose project (not removed; volumes and logs stay), logging
# to the project's up log.
lc_stop_stack() {
  [ -n "$LC_PROJECT" ] || return 0
  docker compose -p "$LC_PROJECT" -f "$LC_COMPOSE_FILE" stop >> "$LC_STACK_LOG" 2>&1
  local rc=$?
  [ $rc -eq 0 ] && LC_PROJECT=""
  return $rc
}

# lc_broker STATE_FILE: records the broker the guard started for this run.
lc_broker() { LC_STATE=$1; }

# lc_stop_broker: verified stop through the guard; the state is forgotten only when it succeeds.
lc_stop_broker() {
  [ -n "$LC_STATE" ] || return 0
  "${GUARD[@]}" stop "$LC_STATE" >> "$LC_LOG" 2>&1
  local rc=$?
  [ $rc -eq 0 ] && LC_STATE=""
  return $rc
}

# lc_child PID...: background jobs of this run, signalled on interruption.
lc_child() { LC_CHILDREN+=("$@"); }

lc_kill_children() {
  local jobs_now pid
  jobs_now=" $(jobs -p | tr '\n' ' ') "
  for pid in "${LC_CHILDREN[@]+"${LC_CHILDREN[@]}"}"; do
    case "$jobs_now" in *" $pid "*) kill -TERM "$pid" 2> /dev/null ;; esac
  done
  wait 2> /dev/null
  LC_CHILDREN=()
}

# Stops the broker, then the stack; notes what could not be verified.
lc_cleanup() {
  LC_CLEANUP_NOTE=""
  if [ -n "$LC_STATE" ] && ! lc_stop_broker; then
    LC_CLEANUP_NOTE+="; broker stop not verified ($LC_STATE)"
  fi
  if [ -n "$LC_PROJECT" ] && ! lc_stop_stack; then
    LC_CLEANUP_NOTE+="; compose stop of $LC_PROJECT failed"
  fi
}

# lc_fail MESSAGE CODE: cleanup, terminal "failed" status, exit CODE.
lc_fail() {
  trap '' INT TERM HUP
  lc_cleanup
  lc_status "failed: $1$LC_CLEANUP_NOTE"
  LC_DONE=1
  echo "run failed: $1$LC_CLEANUP_NOTE" >> "$LC_LOG"
  exit "$2"
}

lc_abort() {
  trap '' INT TERM HUP
  [ "$LC_DONE" = 1 ] && exit "$2"
  lc_kill_children
  lc_cleanup
  lc_status "interrupted by $1$LC_CLEANUP_NOTE"
  LC_DONE=1
  echo "run interrupted by $1$LC_CLEANUP_NOTE" >> "$LC_LOG"
  exit "$2"
}

# lc_complete: the only way to a "complete" status; refuses while a broker or stack is still up.
lc_complete() {
  if [ -n "$LC_STATE" ] || [ -n "$LC_PROJECT" ]; then
    lc_fail "completion with a broker or stack still recorded" 3
  fi
  lc_status "complete finished=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
  LC_DONE=1
}

lc_on_exit() {
  local rc=$1
  [ "$LC_DONE" = 1 ] && return
  trap '' INT TERM HUP
  lc_kill_children
  lc_cleanup
  lc_status "failed: exited before completion (code $rc)$LC_CLEANUP_NOTE"
  LC_DONE=1
  [ "$rc" -eq 0 ] && exit 1
  exit "$rc"
}
