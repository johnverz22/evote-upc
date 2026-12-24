# syntax=docker/dockerfile:1

# Node builds the React app that the server embeds.
FROM node:22-slim AS node

FROM rust:1.97.0-slim AS rust-tools

ENV DEBIAN_FRONTEND=noninteractive

# curl and ca-certificates let scripts/fetch-tailwind.sh download the pinned
# Tailwind CLI; libstdc++6 is needed by that standalone binary.
RUN apt-get update \
    && apt-get install -y --no-install-recommends git curl ca-certificates libstdc++6 \
    && rm -rf /var/lib/apt/lists/*

COPY --from=node /usr/local/bin/node /usr/local/bin/node
COPY --from=node /usr/local/lib/node_modules /usr/local/lib/node_modules
RUN ln -s ../lib/node_modules/npm/bin/npm-cli.js /usr/local/bin/npm

# Keep the repository check tools available in a cached, reproducible container.
RUN cargo install --locked --version 0.22.3 cargo-deny \
    && cargo install --locked --version 0.23.0 cargo-audit

# cargo-fuzz requires nightly, so keep fuzzing separate from the pinned
# Rust 1.97.0 check and release toolchain.
FROM rust:1.97.0-slim AS rust-fuzz-tools

ENV DEBIAN_FRONTEND=noninteractive

RUN apt-get update \
    && apt-get install -y --no-install-recommends build-essential git \
    && rm -rf /var/lib/apt/lists/*

RUN rustup toolchain install nightly-2026-12-05 --profile minimal \
    && rustup component add llvm-tools-preview --toolchain nightly-2026-12-05 \
    && cargo install --locked --version 0.13.2 cargo-fuzz

FROM node AS frontend

WORKDIR /app
COPY frontend ./frontend
COPY crates/web-assets/styles ./crates/web-assets/styles
RUN cd frontend && npm ci && npm run build

FROM rust:1.97.0-slim AS builder

WORKDIR /app

COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY crates ./crates
COPY --from=frontend /app/frontend/dist ./frontend/dist

# Protected release build (docs/software-plan.md section 11.1):
# remap paths so source/build paths are not embedded, and only copy the binary.
RUN RUSTFLAGS="--remap-path-prefix=/app=. --remap-path-prefix=${CARGO_HOME:-/usr/local/cargo}=cargo" \
    cargo build --release --locked -p server

FROM debian:trixie-slim AS runtime

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --create-home --home-dir /nonexistent --shell /usr/sbin/nologin evote \
    && mkdir -p /data \
    && chown evote:evote /data

COPY --from=builder /app/target/release/server /usr/local/bin/server

USER evote
WORKDIR /data

ENV EVOTE_ADDR=127.0.0.1:8080 \
    EVOTE_DATA_DIR=/data \
    RUST_LOG=info

EXPOSE 8080

HEALTHCHECK --interval=10s --timeout=3s --start-period=5s --retries=3 \
    CMD curl -fsS http://127.0.0.1:8080/health || exit 1

CMD ["/usr/local/bin/server"]

# Minimal image for running the release binary on macOS hosts: the e2e suite
# (e2e/helpers/binary.ts) and docs/manual-testing-guide.md mount the Linux
# binary into this image and use socat to publish a loopback port.
FROM debian:trixie-slim AS e2e-runtime

RUN apt-get update \
    && apt-get install -y --no-install-recommends socat \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /workspace
