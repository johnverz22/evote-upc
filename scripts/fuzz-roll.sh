#!/usr/bin/env sh
# Fuzz both untrusted roll file parsers using the isolated cargo-fuzz image.
set -eu

repo_root=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
image=evote-rust-fuzz-tools:nightly-2026-12-05
duration=${FUZZ_SECONDS:-30}
case "$duration" in
    ''|*[!0-9]*) echo "FUZZ_SECONDS must be a positive integer" >&2; exit 2 ;;
esac

docker build --target rust-fuzz-tools --tag "$image" "$repo_root"
docker run --rm \
    --volume "$repo_root:/workspace" \
    --workdir /workspace \
    "$image" sh -eu -c \
    'cargo +nightly-2026-12-05 fuzz run --fuzz-dir fuzz read_csv -- -max_total_time="$1" && cargo +nightly-2026-12-05 fuzz run --fuzz-dir fuzz read_excel -- -max_total_time="$1"' \
    sh "$duration"
