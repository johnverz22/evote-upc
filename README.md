# evote-upc

Portable, offline-first election system: voters use their own phones over venue Wi-Fi, and one local server runs the application and its SQLite databases.

**Status:** milestone M0 (foundation). The server verifies the audit hash chain, records its binary hash at start and serves embedded assets; no election features are built yet.

## Documents

- [React migration plan](docs/react-migration-plan.md) (wins over the two below)
- [React migration tasks](docs/react-migration-tasks.md)
- [Design specification](docs/design-specification.md)
- [Software implementation plan](docs/software-plan.md) (wins where the two disagree)

## Develop

Requires [rustup](https://rustup.rs); the toolchain version is pinned in `rust-toolchain.toml`.

```sh
cargo run -p server          # http://127.0.0.1:8080/health (data in ./data, override with EVOTE_DATA_DIR)
./scripts/in-rust-container.sh ./scripts/check.sh         # format, lint, test, audit
./scripts/in-rust-container.sh ./scripts/build-release.sh # stripped release binary
./scripts/fuzz-roll.sh                                    # fuzz CSV and Excel import parsers
```

Set `EVOTE_BACKUP_DIR` to a directory on the backup media. Without it, sessions stay blocked until the operator records an override on `/operator/startup`.

Excel files use `calamine` for reading and `rust_xlsxwriter` for templates and export; the Axum reception forms use `serde` form decoding. Versions are shared through `[workspace.dependencies]`.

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
