#!/usr/bin/env sh
# Run a repository command with the pinned Rust toolchain and check tools.
set -eu

if [ "$#" -eq 0 ]; then
    echo "usage: $0 COMMAND [ARG ...]" >&2
    exit 2
fi

repo_root=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
image=evote-rust-tools:1.97.0

docker build --target rust-tools --tag "$image" "$repo_root"
docker run --rm \
    --volume "$repo_root:/workspace" \
    --volume /workspace/frontend/node_modules \
    --workdir /workspace \
    "$image" "$@"
