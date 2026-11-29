#!/usr/bin/env bash
# Records what a finished gate run used, next to its raw outputs: binary and source identity,
# suite commits and tree hashes (fixtures included), the full status of the suite clones (tracked,
# untracked and ignored; each run's own before and after snapshots are in its provenance.json),
# Docker image digests of both Scorpio stacks and the runner, script hashes, and a SHA-256
# manifest of every raw file. Read-only towards the run itself.
# The suite clones are read from ETSI_WORK (default ~/etsi-ngsi-ld), the work directory the run
# was prepared and run with (prepare_etsi.sh, run_etsi.sh); a run against frozen clones elsewhere
# must name it, or the evidence describes other clones.
# An existing evidence.txt or SHA256SUMS is never overwritten (exit 3).
# Usage: etsi_evidence.sh TAG
set -u
H=$1
WORK=${ETSI_WORK:-$HOME/etsi-ngsi-ld}
R=~/antares-core/results/etsi-$H-final
E=$R/evidence.txt
# Evidence already written for a run is kept as it is.
for F in "$E" "$R/SHA256SUMS"; do
  [ -e "$F" ] && { echo "etsi_evidence: refused: $F exists; nothing was written" >&2; exit 3; }
done
cd ~/antares-core/src
{
  echo "# evidence for etsi-$H-final, written $(date -u +%Y-%m-%dT%H:%M:%SZ) on $(hostname)"
  echo "status=$(cat $R/STATUS 2>/dev/null || echo 'absent (driver before run_lifecycle.sh)')"
  echo "## Antares Core"
  echo "binary_sha256=$(sha256sum target/release/antares-core | cut -d' ' -f1)"
  for S in v1.8.1 develop; do echo "health_$S=$(cat $R/antares-$S-health.json)"; done
  echo "source_archive_sha256=$(sha256sum ${ETSI_SOURCE_ARCHIVE:-/tmp/antares-etsi/h.tar} | cut -d" " -f1) (git archive of the commit, unpacked into ~/antares-core/src before the build)"
  echo "## Scripts"
  sha256sum conformance/etsi_final.sh conformance/run_lifecycle.sh conformance/launch_guard.py conformance/run_etsi.sh compare/docker-compose.scorpio.yml conformance/classify.py conformance/triage.json conformance/etsi_pins.sh conformance/prepare_etsi.sh conformance/suite_provenance.py conformance/venv_check.py
  echo "## Suites"
  echo "work=$WORK"
  for S in v1.8.1 develop; do
    D=$WORK/$S
    echo "suite=$S head=$(git -C $D rev-parse HEAD) tree=$(git -C $D rev-parse 'HEAD^{tree}')"
    echo "  data_tree=$(git -C $D rev-parse HEAD:data) resources_tree=$(git -C $D rev-parse HEAD:resources) TP_tree=$(git -C $D rev-parse HEAD:TP)"
    echo "  status_entries=$(git -C $D --no-optional-locks status --porcelain=v1 --untracked-files=all --ignored | wc -l)"
    echo "  status=$(git -C $D --no-optional-locks status --porcelain=v1 --untracked-files=all --ignored | head -20 | tr '\n' ';')"
    [ "$S" = v1.8.1 ] && echo "  tag_v1.8.1=$(git -C $D rev-parse 'v1.8.1^{commit}') tag_object=$(git -C $D rev-parse refs/tags/v1.8.1) signature=not verified by this harness"
  done
  echo "## Images"
  echo "runner=$(docker image inspect --format '{{.Id}} {{json .RepoDigests}}' python@sha256:5e2bdb1b0d542d5039cffb8181c65930093949194a65c365dfb1b0fe13a4fa5b)"
  for S in v181 develop; do
    P=antares-etsi-$S-$H
    for C in $(docker ps -a --filter "label=com.docker.compose.project=$P" --format '{{.Names}}'); do
      I=$(docker inspect --format '{{.Image}}' $C)
      echo "$P/$C config_image=$(docker inspect --format '{{.Config.Image}}' $C) image_id=$I digests=$(docker image inspect --format '{{json .RepoDigests}}' $I) state=$(docker inspect --format '{{.State.Status}} started={{.State.StartedAt}} created={{.Created}}' $C)"
    done
    echo "$P volumes=$(docker volume ls --filter "label=com.docker.compose.project=$P" --format '{{.Name}}' | tr '\n' ' ')"
  done
  echo "## Raw file manifest (sha256)"
  (cd $R && find . -type f ! -name evidence.txt ! -name SHA256SUMS -print0 | sort -z | xargs -0 sha256sum)
} > $E 2>&1
(cd $R && find . -type f ! -name SHA256SUMS -print0 | sort -z | xargs -0 sha256sum > SHA256SUMS)
echo "evidence written: $E"
