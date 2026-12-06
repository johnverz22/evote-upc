# evote-upc architecture boundaries

Each crate has a strict role. Do not let responsibilities bleed across boundaries.

## Crate roles

| Crate | Role |
| --- | --- |
| `election-core` | Pure rules; no I/O, no async. Property-test with `proptest`. |
| `evidence-format` | Data types only. |
| `verifier` | Depends only on `evidence-format`. |
| `roll` | Import, export, validation, preview. |
| `store` | The only crate that touches SQLite. All writes go through one writer task. |
| `server` | HTTP, auth, sessions. Rules belong in `election-core`, not in handlers or JavaScript. |
| `web-assets` | Everything is embedded; no CDNs or external fonts. |

## Sources of truth

- `docs/software-plan.md` wins over `docs/design-specification.md` on any conflict.
- Read the relevant sections before changing behavior.
- If the documents leave a material rule unclear, ask instead of inventing one.

## Commands

Run Rust checks inside the pinned Docker toolchain; do not invoke these scripts directly on the host.

- `./scripts/in-rust-container.sh ./scripts/check.sh` — format check, clippy (warnings denied), tests, cargo-deny, cargo-audit.
- `./scripts/in-rust-container.sh ./scripts/build-release.sh` — protected release build.
- `cargo run -p server` — serves on `127.0.0.1:8080`.
