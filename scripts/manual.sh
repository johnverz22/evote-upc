#!/bin/sh
# Runs a throwaway manual-testing instance of evote-upc in Docker.
#
# First run creates the data dirs, the operator account and the key set with
# the dummy credentials below, then serves on 127.0.0.1:$PORT. Later runs skip
# setup (a .bootstrapped marker) and just serve. Re-running setup resets the
# operator credentials and never regenerates existing keys. Ctrl-C stops the
# container; delete $EVOTE_MANUAL_DIR for a clean slate.
#
# The script first rebuilds target/release/server and the runtime image —
# both cached, so repeat runs are fast. Set EVOTE_MANUAL_SKIP_BUILD=1 to skip.
#
# Overrides (all optional):
#   EVOTE_MANUAL_DIR    host dir for data/keys/backup   (default /tmp/evote-manual)
#   EVOTE_MANUAL_PORT   host port                       (default 8080)
#   EVOTE_MANUAL_BIND   host bind address               (default 127.0.0.1;
#                       use 0.0.0.0 so phones on Wi-Fi can reach it)
#   EVOTE_E2E_IMAGE     runtime image                   (default evote-e2e-runtime:latest)
#   EVOTE_OPERATOR_USERNAME / EVOTE_OPERATOR_PASSWORD / EVOTE_KEY_PASSPHRASE
#                       bootstrap credentials (invented values only)
set -eu

cd "$(dirname "$0")/.."

IMAGE="${EVOTE_E2E_IMAGE:-evote-e2e-runtime:latest}"
DATA_ROOT="${EVOTE_MANUAL_DIR:-/tmp/evote-manual}"
BIND="${EVOTE_MANUAL_BIND:-127.0.0.1}"
PORT="${EVOTE_MANUAL_PORT:-8080}"

case "$DATA_ROOT" in
  /*) ;;
  *) DATA_ROOT="$PWD/$DATA_ROOT" ;;
esac

# The bind mount needs the host directory to exist; Docker does not always
# create it for -v.
mkdir -p "$DATA_ROOT"

# Keep the release binary and the runtime image current. Both steps are
# cached: cargo reuses its artifacts and the image build is skipped when the
# tag already exists. Set EVOTE_MANUAL_SKIP_BUILD=1 to skip both.
if [ "${EVOTE_MANUAL_SKIP_BUILD:-}" != "1" ]; then
  ./scripts/in-rust-container.sh ./scripts/build-release.sh
  if ! docker image inspect "$IMAGE" >/dev/null 2>&1; then
    docker build --target e2e-runtime -t "$IMAGE" .
  fi
fi

exec docker run --rm \
  -p "${BIND}:${PORT}:8080" \
  -v "$(pwd):/workspace:ro" \
  -v "${DATA_ROOT}:/tmp/evote-manual" \
  -e EVOTE_DATA_DIR=/tmp/evote-manual/data \
  -e EVOTE_KEY_DIR=/tmp/evote-manual/keys \
  -e EVOTE_BACKUP_DIR=/tmp/evote-manual/backup \
  -e EVOTE_OPERATOR_USERNAME="${EVOTE_OPERATOR_USERNAME:-op_test}" \
  -e EVOTE_OPERATOR_PASSWORD="${EVOTE_OPERATOR_PASSWORD:-test-operator-password-123}" \
  -e EVOTE_KEY_PASSPHRASE="${EVOTE_KEY_PASSPHRASE:-test-key-passphrase-1234}" \
  "$IMAGE" \
  sh -c 'set -e; mkdir -p /tmp/evote-manual/data /tmp/evote-manual/keys /tmp/evote-manual/backup; if [ ! -f /tmp/evote-manual/.bootstrapped ]; then /workspace/target/release/server operator-init && { [ -f /tmp/evote-manual/keys/election.pub ] || /workspace/target/release/server keygen /tmp/evote-manual/keys; } && touch /tmp/evote-manual/.bootstrapped || exit 1; fi; socat TCP-LISTEN:8080,bind=0.0.0.0,fork,reuseaddr TCP:127.0.0.1:18080 & EVOTE_ADDR=127.0.0.1:18080 exec /workspace/target/release/server'
