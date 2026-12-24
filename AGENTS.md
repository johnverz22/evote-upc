# Agent instructions

Shared by Claude Code, Gemini CLI and opencode. Edit rules here, not in tool-specific files.

## Project

Portable, offline-first election system for one venue (50 to 1,000 voters on their own phones). One Rust binary (`axum`, `sqlx`/SQLite). The election features exist with server-rendered `htmx` pages.

**Migration in progress:** the UI is moving to React (`frontend/`), served by the same binary through a JSON API, and the operator flow is being simplified. Read `docs/react-migration-plan.md` and work through `docs/react-migration-tasks.md` in order. Do not add new `htmx` pages. The venue server usually runs Windows; Linux must keep working.

## Source of truth

- `docs/react-migration-plan.md`: decisions of 2026-12-23. **Wins over both documents below.**
- `docs/software-plan.md`: software rules, data model, build order. **Wins over the spec.**
- `docs/design-specification.md`: wider system, security, network, acceptance tests.

Read the relevant sections before changing behavior. If the documents are unclear or conflict in a way the precedence rule does not settle, ask; do not invent a rule.

## Commands

- Run Rust checks and release builds inside the pinned Rust 1.97.0 Docker toolchain; do not invoke these scripts directly on the host.
- `./scripts/in-rust-container.sh ./scripts/check.sh`: format check, clippy with warnings denied, tests, cargo-deny and cargo-audit. Run before saying work is done.
- `./scripts/in-rust-container.sh ./scripts/build-release.sh`: protected release build.
- `./scripts/gen-css.sh`: regenerate `app.css` after changing `crates/web-assets/styles/`, templates or page markup classes.
- `cd frontend && npm ci && npm run build`: type check and build the React app. The server embeds `frontend/dist` and serves it under `/app` until T7; a release build fails without it, a debug build does not. `npm run dev` proxies to the server on port 8080.
- `cargo run -p server`: serves on `127.0.0.1:8080` (override with `EVOTE_ADDR`).

## Architecture boundaries

- `election-core`: pure rules, no I/O, no async. Property-test with `proptest`.
- `evidence-format`: data types only.
- `verifier`: depends only on `evidence-format`.
- `roll`: import, export, validation, preview.
- `store`: the only crate that touches SQLite. All writes go through one writer task.
- `server`: HTTP, auth, sessions. Rules belong in `election-core`, not in handlers or JavaScript.
- `frontend`: React, TypeScript, Vite. No rules in the browser beyond ballot sealing; no CDNs or external fonts; must work over plain HTTP (no `crypto.subtle`, `crypto.randomUUID` or service workers).
- `web-assets`: everything is embedded; no CDNs or external fonts. `assets/app.css` is generated from `styles/` by `./scripts/gen-css.sh` (committed; `check.sh` fails if stale).

## Invariants (never break these)

- Never store or log a link between a voter and a ballot. `ballots.db` has no voter ID, timestamp or sequence; participation rows have no timestamp.
- Never log ballot payloads or per-voter submit timing.
- Participation, ballots and the audit log are append-only, enforced by triggers. The audit log is hash-chained.
- Participation is unique per `(voter_id, position_session_id)`. Submit is idempotent by inclusion code.
- Issue a receipt only after the spool entry and participation row are durable.
- Stage 1 win: `3 * N >= 2 * R` in integer arithmetic, with `R` fixed at election opening. `R` counts only roll voters in the position's scope who enrolled an active device; enrollment closes at open, and opening is refused with no enrolled voter or any enrollment pending approval.
- Only one position session is open at a time. Deadlines use the server's monotonic clock.
- Void, vacate and roll corrections need a typed reason; other actions are a confirm button. All are audited. Fresh TOTP is deferred (plan section 2): operators sign in with username and password only, and `require_reason` is the one place a step-up check would be added back.
- One ballot key per position session, made by the server, its private half deleted in the same transaction that saves the count or voids the round. Never log or export it. Never commit a key.
- Nothing is signed: no signing keys, operator key import or passphrase. The evidence export keeps ballot hashes and the Merkle root.
- The operator's receipt check says only whether a ballot was counted, never the choice, and logs nothing about it.
- Use established crates for all cryptography. Write none by hand.
- The system must work fully offline.

## Working style

- Follow the milestone order M0 to M8 (plan section 12). A milestone is done only when its checkpoint passes.
- Add tests with every behavior change.
- Add shared dependency versions to `[workspace.dependencies]`. Explain any new dependency.
- `unsafe` is forbidden.
- Never commit secrets, keys, databases or real voter data. Use invented data in tests.
- Do not commit or push unless asked.
