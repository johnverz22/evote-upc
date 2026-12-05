---
name: evote-project
description: Project-wide workflow, architecture boundaries, milestone order, and safety rules for evote-upc. Use when planning or implementing a milestone, changing cross-crate behavior, adding dependencies, reviewing project structure, or deciding what checks to run. For ballot secrecy, SQLite, or web work, also load the matching focused evote skill.
---

# evote-upc project workflow

This repository is a portable, offline-first election system for one venue, serving 50 to 1,000 voters on their own phones. The project is at scaffold stage; follow the milestone sequence rather than assuming planned behavior already exists.

## Sources of truth

- Read `AGENTS.md` for shared project instructions and invariants.
- Read the relevant sections of `docs/software-plan.md` before changing behavior. It takes precedence over `docs/design-specification.md`.
- Use `docs/design-specification.md` for wider system, security, network, and acceptance-test context.
- If the documents leave a material rule unclear, ask instead of inventing one.

## Architecture boundaries

- `election-core`: pure rules; no I/O or async.
- `evidence-format`: data types only.
- `verifier`: depends only on `evidence-format`.
- `roll`: import, export, validation, and preview.
- `store`: the only crate that accesses SQLite; route every write through its single writer task.
- `server`: HTTP, authentication, and sessions. Keep election rules in `election-core`, not handlers or JavaScript.
- `web-assets`: embed all assets. The system must work offline, with no CDN or external fonts.

## Required workflow

1. Follow milestone order M0 through M8 in section 12 of `docs/software-plan.md`; check prerequisites and the milestone checkpoint before declaring it done.
2. Add tests for behavior changes, using invented voter data only.
3. Add shared dependency versions to `[workspace.dependencies]` and explain each new dependency.
4. Keep `unsafe` forbidden. Use established cryptography crates; do not implement cryptography by hand.
5. Never commit or push unless the user asks. Never commit secrets, keys, databases, or real voter data.
6. Before reporting work complete, run `./scripts/check.sh` as required by `AGENTS.md` and address failures without weakening tests or lint settings.

## Running Rust checks in Docker

Use Docker when the host does not have the repository's pinned Rust toolchain or required Cargo tools. Run from the repository root and mount the checkout into the container so Cargo updates the real lockfile and the required checks cover the current working tree. For example:

```sh
docker run --rm \
  -v "$PWD:/work" \
  -v evote-upc-cargo-cache:/usr/local/cargo \
  -v evote-upc-rustup-cache:/usr/local/rustup \
  -v evote-upc-target:/work/target \
  -w /work rust:1.97-slim sh -c '
  set -eu
  apt-get update && apt-get install -y --no-install-recommends git ca-certificates
  rustup toolchain install 1.97.0 --profile minimal --component rustfmt --component clippy
  cargo +1.97.0 install --locked cargo-deny
  cargo +1.97.0 install --locked cargo-audit
  cargo +1.97.0 update
  ./scripts/check.sh
  ./scripts/build-release.sh
'
```

The named volumes cache downloaded tools and build output between runs without placing generated artifacts in the checkout. Do not weaken checks or silence advisories without a documented, specific reason.

## Focused skills

- Ballots, participation, receipts, spool, audit log, tally, or voting data in logs: load `evote-ballot-secrecy`.
- SQLite, sqlx, migrations, writer task, WAL, spool, or backups: load `evote-sqlite-writer`.
- Axum, htmx, routes, templates, SSE, auth, or embedded assets: load `evote-web-htmx`.
- Rust implementation and tests: use the relevant Rust skills, while following this repository's milestone and check requirements.

The repository instructions and design documents remain authoritative if a skill summary conflicts with them.
