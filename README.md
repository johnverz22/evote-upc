# evote-upc

Portable, offline-first election system: voters use their own phones over venue Wi-Fi, and one local server runs the application and its SQLite databases.

**Status:** scaffold only. The server exposes `/health`; no election features are built yet.

## Documents

- [Design specification](docs/design-specification.md)
- [Software implementation plan](docs/software-plan.md) (wins where the two disagree)

## Develop

Requires [rustup](https://rustup.rs); the toolchain version is pinned in `rust-toolchain.toml`.

```sh
cargo run -p server          # http://127.0.0.1:8080/health
./scripts/check.sh           # format, lint, test
./scripts/build-release.sh   # stripped release binary
```

## Layout

| Path | Responsibility |
| --- | --- |
| `crates/election-core` | Pure rules, no I/O |
| `crates/evidence-format` | Evidence package types |
| `crates/roll` | Voter roll import and export |
| `crates/store` | SQLite, migrations, writer, spool |
| `crates/server` | Routes, auth, session controller |
| `crates/web-assets` | Embedded assets and templates |
| `crates/verifier` | Optional standalone auditor |

## AI-assisted development

All assistants share the rules in [`AGENTS.md`](AGENTS.md). See [docs/ai/README.md](docs/ai/README.md).
