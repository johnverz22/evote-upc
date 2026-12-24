#!/usr/bin/env sh
# Protected release build (docs/software-plan.md section 11.1).
set -eu
cd "$(dirname "$0")/.."
./scripts/build-frontend.sh
export RUSTFLAGS="--remap-path-prefix=$(pwd)=. --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=cargo --remap-path-prefix=$HOME=home"
cargo build --release --locked -p server

binary=target/release/server
echo "binary: $binary"
sha256sum "$binary"
