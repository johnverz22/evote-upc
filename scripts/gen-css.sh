#!/usr/bin/env sh
# Regenerates crates/web-assets/assets/app.css from the Tailwind sources.
#   scripts/gen-css.sh           write the committed file
#   scripts/gen-css.sh --check   fail if the committed file is out of date
# The committed app.css is what the binary embeds: no CDN, no runtime toolchain.
set -eu
cd "$(dirname "$0")/.."

tailwind=$(./scripts/fetch-tailwind.sh)
root=$(pwd)
out=$root/crates/web-assets/assets/app.css

build() {
    log=$(mktemp)
    if ! "$tailwind" \
        --cwd "$root/crates/web-assets" \
        --input "$root/crates/web-assets/styles/app.src.css" \
        --output "$1" >"$log" 2>&1; then
        cat "$log" >&2
        rm -f "$log"
        echo "Tailwind failed" >&2
        exit 1
    fi
    rm -f "$log"
}

if [ "${1:-}" = "--check" ]; then
    tmp=$(mktemp)
    trap 'rm -f "$tmp"' EXIT
    build "$tmp"
    if ! diff -u "$out" "$tmp"; then
        echo "app.css is out of date: run ./scripts/gen-css.sh and commit the result" >&2
        exit 1
    fi
else
    build "$out"
fi
