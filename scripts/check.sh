#!/usr/bin/env sh
# The same gates CI runs.
set -eu
cd "$(dirname "$0")/.."

for tool in cargo-deny cargo-audit; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "missing $tool: install it with 'cargo install --locked $tool'" >&2
        exit 1
    fi
done

# The committed app.css must match its Tailwind sources (downloads the pinned,
# checksum-verified CLI on first use).
./scripts/gen-css.sh --check

cargo fmt --all --check
# Built first so that clippy and the tests see the embedded app.
./scripts/build-frontend.sh
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo deny check
cargo audit
