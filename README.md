# evote-upc

Portable, offline-first election system: voters use their own phones over venue Wi-Fi, and one local server runs the application and its SQLite databases.

**Status:** React migration cutover in progress. The server exposes the JSON API and serves the embedded React app; remaining work is end-to-end, release and load testing (see the [React migration tasks](docs/react-migration-tasks.md)).

## Documents

- [React migration plan](docs/react-migration-plan.md) (wins over the two below)
- [React migration tasks](docs/react-migration-tasks.md)
- [Design specification](docs/design-specification.md)
- [Software implementation plan](docs/software-plan.md) (wins where the two disagree)

## Develop

Requires [rustup](https://rustup.rs); the toolchain version is pinned in `rust-toolchain.toml`. The React build also requires Node.js 22.

```sh
cd frontend && npm ci && npm run build                   # build the app that the server embeds
cargo run -p server                                      # http://127.0.0.1:8080 (data in ./data, override with EVOTE_DATA_DIR)
./scripts/in-rust-container.sh ./scripts/check.sh         # format, lint, test, audit
./scripts/in-rust-container.sh ./scripts/build-release.sh # stripped release binary
./scripts/fuzz-roll.sh                                    # fuzz CSV and Excel import parsers
```

The JSON API's operator routes (`/api/auth/*` and the rest of `/api/operator/*`) answer only to a browser on the server laptop, at `127.0.0.1` or `localhost`. `EVOTE_OPERATOR_LAN=1` lets other machines sign in; creating the first account always needs the laptop. Under Docker the server does not see the host as loopback, so the operator API needs that setting there.

There are no backups for now (migration plan). A failed laptop or disk loses the election; between positions, stop the server and copy the data folder.

Excel files use `calamine` for reading and `rust_xlsxwriter` for templates and export; the JSON API uses `serde`. Versions are shared through `[workspace.dependencies]`.

## Layout

| Path | Responsibility |
| --- | --- |
| `crates/election-core` | Pure rules, no I/O |
| `crates/evidence-format` | Evidence package types |
| `crates/roll` | Voter roll import and export |
| `crates/store` | SQLite, migrations, writer, spool |
| `crates/server` | Routes, auth, session controller |
| `crates/web-assets` | Embedded React build |
| `crates/verifier` | Optional standalone auditor |

## AI-assisted development

All assistants share the rules in [`AGENTS.md`](AGENTS.md). See [docs/ai/README.md](docs/ai/README.md).
