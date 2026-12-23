# Agent instructions

Shared by Claude Code, Gemini CLI and opencode. Edit rules here, not in tool-specific files.

## Project

Portable, offline-first election system for one venue (50 to 1,000 voters on their own phones). One Rust binary (`axum`, `sqlx`/SQLite, server-rendered pages with `htmx`). Only a scaffold exists so far.

## Source of truth

- `docs/software-plan.md`: software rules, data model, build order. **Wins over the spec.**
- `docs/design-specification.md`: wider system, security, network, acceptance tests.

Read the relevant sections before changing behavior. If the documents are unclear or conflict in a way the precedence rule does not settle, ask; do not invent a rule.

## Commands

- Run Rust checks and release builds inside the pinned Rust 1.97.0 Docker toolchain; do not invoke these scripts directly on the host.
- `./scripts/in-rust-container.sh ./scripts/check.sh`: format check, clippy with warnings denied, tests, cargo-deny and cargo-audit. Run before saying work is done.
- `./scripts/in-rust-container.sh ./scripts/build-release.sh`: protected release build.
- `./scripts/gen-css.sh`: regenerate `app.css` after changing `crates/web-assets/styles/`, templates or page markup classes.
- `cargo run -p server`: serves on `127.0.0.1:8080` (override with `EVOTE_ADDR`).

## Architecture boundaries

- `election-core`: pure rules, no I/O, no async. Property-test with `proptest`.
- `evidence-format`: data types only.
- `verifier`: depends only on `evidence-format`.
- `roll`: import, export, validation, preview.
- `store`: the only crate that touches SQLite. All writes go through one writer task.
- `server`: HTTP, auth, sessions. Rules belong in `election-core`, not in handlers or JavaScript.
- `web-assets`: everything is embedded; no CDNs or external fonts. `assets/app.css` is generated from `styles/` by `./scripts/gen-css.sh` (committed; `check.sh` fails if stale).

## Invariants (never break these)

- Never store or log a link between a voter and a ballot. `ballots.db` has no voter ID, timestamp or sequence; participation rows have no timestamp.
- Never log ballot payloads or per-voter submit timing.
- Participation, ballots and the audit log are append-only, enforced by triggers. The audit log is hash-chained.
- Participation is unique per `(voter_id, position_session_id)`. Submit is idempotent by inclusion code.
- Issue a receipt only after the spool entry and participation row are durable.
- Stage 1 win: `3 * N >= 2 * R` in integer arithmetic, with `R` fixed at election opening. `R` counts only roll voters in the position's scope who enrolled an active device; enrollment closes at open, and opening is refused with no enrolled voter or any enrollment pending approval.
- Only one position session is open at a time. Deadlines use the server's monotonic clock.
- Discarding votes, vacating a result, deciding a tie, disqualifying a top-three nominee, overriding nominee eligibility, acknowledging R4 flags, and continuing without backup media need a typed reason and an audit entry. Routine actions are still audited with fixed action wording. Fresh TOTP is deferred (plan section 2).
- The tally private key and signing key never live on the server or in this repository.
- Use established crates for all cryptography. Write none by hand.
- The system must work fully offline.

## Working style

- Follow the milestone order M0 to M8 (plan section 12). A milestone is done only when its checkpoint passes.
- Add tests with every behavior change.
- Add shared dependency versions to `[workspace.dependencies]`. Explain any new dependency.
- `unsafe` is forbidden.
- Never commit secrets, keys, databases or real voter data. Use invented data in tests.
- Do not commit or push unless asked.
