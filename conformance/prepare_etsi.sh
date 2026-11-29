#!/usr/bin/env bash
# Prepares one ETSI suite clone and its Python environment for run_etsi.sh, as an explicit step
# before a run. It is the only script that changes the clone.
#
# Usage: conformance/prepare_etsi.sh SUITE        (SUITE: v1.8.1 or develop)
#
# The clone (ETSI_WORK/SUITE, default ~/etsi-ngsi-ld) is cloned when absent, and fetched only when
# the pinned commit is missing. It is checked out at the pin only from a clean state: a clone with
# tracked changes, untracked files or ignored files is refused as it is (exit 3), with its status
# printed. Nothing is reset, cleaned or deleted; deciding what to do with such material is the
# operator's. The Python environment is created outside the clone (ETSI_WORK/venv-SUITE) by the
# pinned image. The requirements install the vendored HttpCtrl library in editable mode, and pip
# writes into an editable project, so the install runs against a disposable staging copy of the
# clone's files (ETSI_WORK/.prepare-SUITE.*, outside the clone) mounted at the same /suite path
# the runs use; the clone itself is never mounted writable. venv_check.py then imports every
# editable package with the clone mounted read-only, as in a run, and the environment is moved to
# its place only if each resolves from the clone. The staging copy is removed on exit. An
# environment directory that exists without robot is refused as it is. The script ends by
# checking that the clone is still clean and at the pin.
set -euo pipefail

SUITE=${1:?suite: v1.8.1 or develop}
HERE=$(cd "$(dirname "$0")" && pwd)
. "$HERE/etsi_pins.sh"
etsi_pin "$SUITE"
WORK=${ETSI_WORK:-$HOME/etsi-ngsi-ld}
DIR="$WORK/$SUITE"
VENV="$WORK/venv-$SUITE"
STATUS=(--no-optional-locks status --porcelain=v1 --untracked-files=all --ignored)

refuse() { echo "prepare_etsi: refused: $1" >&2; exit 3; }
dirty() { [ -n "$(git -C "$DIR" "${STATUS[@]}")" ]; }

mkdir -p "$WORK"
if [ ! -d "$DIR/.git" ]; then
  [ -e "$DIR" ] && refuse "$DIR exists and is not a git clone"
  git clone --quiet --no-checkout "$ETSI_REPO" "$DIR"
  git -C "$DIR" checkout --quiet --detach "$ETSI_COMMIT"
fi
if dirty; then
  git -C "$DIR" "${STATUS[@]}" >&2
  refuse "$DIR has tracked changes, untracked or ignored files (above); nothing was changed"
fi
if [ "$(git -C "$DIR" rev-parse HEAD)" != "$ETSI_COMMIT" ]; then
  git -C "$DIR" cat-file -e "$ETSI_COMMIT^{commit}" 2> /dev/null || git -C "$DIR" fetch --quiet --tags origin
  git -C "$DIR" checkout --quiet --detach "$ETSI_COMMIT"
fi
[ "$(git -C "$DIR" rev-parse HEAD)" = "$ETSI_COMMIT" ] || refuse "$DIR is not at $ETSI_COMMIT"
if [ -n "$ETSI_TAG" ]; then
  [ "$(git -C "$DIR" rev-parse "refs/tags/$ETSI_TAG^{commit}")" = "$ETSI_COMMIT" ] ||
    refuse "tag $ETSI_TAG does not point to $ETSI_COMMIT"
fi
RUN=(docker run --rm --user "$(id -u):$(id -g)" -e HOME=/tmp -e PYTHONDONTWRITEBYTECODE=1)
EDITABLE=$(grep -cE '^[[:space:]]*(-e|--editable)([[:space:]=]|$)' "$DIR/requirements.txt" || true)
CANDIDATE=$VENV
if [ -e "$VENV" ] && [ ! -x "$VENV/bin/robot" ]; then
  refuse "$VENV exists without bin/robot (an incomplete environment); nothing was changed"
fi
if [ ! -e "$VENV" ]; then
  STAGE=$(mktemp -d "$WORK/.prepare-$SUITE.XXXXXX")
  trap 'rm -rf "$STAGE"' EXIT
  mkdir "$STAGE/suite" "$STAGE/venv"
  tar -C "$DIR" --exclude=.git -cf - . | tar -C "$STAGE/suite" -xf -
  "${RUN[@]}" -v "$STAGE/suite:/suite" -v "$STAGE/venv:/venv" -w /suite "$ETSI_IMAGE" sh -c \
    "python -m venv /venv && /venv/bin/pip install --quiet --requirement /suite/requirements.txt"
  CANDIDATE=$STAGE/venv
fi
"${RUN[@]}" -v "$DIR:/suite:ro" -v "$CANDIDATE:/venv:ro" -v "$HERE/venv_check.py:/check/venv_check.py:ro" \
  -w / "$ETSI_IMAGE" sh -c "/venv/bin/python -I /check/venv_check.py $EDITABLE /suite" ||
  refuse "the environment does not resolve its editable packages from $DIR (above); it was not installed"
[ "$CANDIDATE" = "$VENV" ] || mv "$CANDIDATE" "$VENV"
if dirty; then
  git -C "$DIR" "${STATUS[@]}" >&2
  refuse "$DIR is not clean after preparing (above)"
fi
echo "prepared $SUITE: $DIR at $ETSI_COMMIT${ETSI_PIN_OVERRIDE:+ (pin overridden: not for a gate)}, environment $VENV"
echo "tag signature: not verified by this harness"
