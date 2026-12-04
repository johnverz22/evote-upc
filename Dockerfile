# syntax=docker/dockerfile:1

FROM rust:1.97-slim AS builder

WORKDIR /app

COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY crates ./crates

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

ENV EVOTE_ADDR=0.0.0.0:8080 \
    EVOTE_DATA_DIR=/data \
    RUST_LOG=info

EXPOSE 8080

HEALTHCHECK --interval=10s --timeout=3s --start-period=5s --retries=3 \
    CMD curl -fsS http://127.0.0.1:8080/health || exit 1

CMD ["/usr/local/bin/server"]
