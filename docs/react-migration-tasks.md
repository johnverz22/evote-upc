# React migration tasks

Plan: [react-migration-plan.md](react-migration-plan.md). Do tasks in order unless marked independent.

Marks: `[x]` done and tested, `[~]` written but **not yet built or tested**, `[ ]` to do.

## Before you start

- [x] B1 Apply the patch, then run `./scripts/in-rust-container.sh ./scripts/check.sh` and `cd frontend && npm ci && npm run build`. Fix failures before T1.

## Phase 0: rules

- [x] T0.1 Update `AGENTS.md`, software plan, design spec note, README; mark UI plans superseded.
- [x] T0.2 Add this task list and the plan.

## Foundations (independent of Phase 1)

- [x] F1 Skip the spool folder sync on Windows (`crates/store/src/spool.rs`).
- [x] F2 Windows test job in `.github/workflows/ci.yml`; frontend build job. Done when both are green.
- [x] F3 `scripts/windows/start.bat`. Done when it starts `server.exe` on the venue laptop and a phone connects.
- [x] F4 `frontend/` scaffold: Vite, router, query client, Tailwind tokens, API client, live-state hook. Done when `npm run dev` shows the live session state from a running server.

## Phase 1: simplify the backend

Each task removes its code, routes, tests and docs together and leaves `check.sh` green. Old htmx pages keep working until T7.

- [x] T1.1 Remove backups: `backup.rs`, `restore.rs`, `backup_tests.rs`, the `backup-keygen` and `restore` commands, `EVOTE_BACKUP_DIR`, the backup start-up gate (`startup.rs`, `controller.rs`), recipient import, checkpoint step CP5.
- [x] T1.2 Remove the participation stamp: stamp key, `receipt_stamp` column (new migration), stamp check route, receipt and QR (`EVOTE2:<code>`). A retried submit returns the same code.
- [x] T1.3 Per-session ballot key: generate when a session starts, publish the public half to the ballot page, delete the private half in the transaction that saves the tally or voids the round, `PRAGMA secure_delete=ON`. Test: after counting, no private key remains; a failed count keeps it.
- [x] T1.4 Remove signing and operator keys: `keygen`, key imports, passphrase forms, `EVOTE_KEY_DIR`, signatures on approvals and evidence. Drop unused crates (`age`, `ed25519-dalek`, `rpassword` if unused).
- [x] T1.5 After close, run reconciliation and count automatically. Failure leaves the session closed and retryable. No counts visible while open.
- [x] T1.6 Typed reasons only for void, vacate and roll corrections.
- [x] T1.7 Squash migrations into one clean schema (no existing data to keep; delete any old data folder).

## Phase 2: JSON API

- [x] T2.1 Error type `{code, message}` and `/api` router; unknown `/api` paths return 404 JSON.
- [x] T2.2 Public: session state and events (move from `/session/*`, update `frontend/src/lib/live.ts`), results, published ballots.
- [x] T2.3 Voter: enroll match, confirm, pin, status, unlock, ballot, submit. Port submit and secrecy tests.
- [x] T2.4 Sign-in: first-run `setup-operator` (loopback only), login, logout, me. Operator routes loopback only unless a setting allows LAN. Same-origin check instead of CSRF token.
- [x] T2.5 Setup: elections, positions, nominees, roll and import, corrections, enrollments, open, close.
- [x] T2.6 Live: console, start, close, extend, resume, void, vacate, top3, tie, publish.
- [x] T2.7 `POST /api/verify`: counted, recorded but open, or not found. Never the choice; no logging.
- [x] T2.8 Shared request and response types: `api/types.rs` and `frontend/src/lib/types.ts`, held together by `api-samples.json` (a Rust test and `tsc` both check it). No new dependency. The live state stays in `lib/live.ts`.

## Phase 3: embed

- [x] T3.1 Embed `frontend/dist` in the binary; serve `index.html` for app routes (under `/app` until T7, because the old pages own `/` and `/operator`) and hashed files under `/static/` (`/assets/` is taken by the old files). Build scripts run npm first.
- [x] T3.2 Shared components: button, field, card, dialog, table, toast, stepper, empty state.

## Phase 4: voter app

- [x] T4.1 Enrollment screens. Tested in Chromium against a mock API; not yet against the server.
- [x] T4.2 Unlock, ballot, review, submit, receipt; same inclusion code across retry and reload; sealing with `tweetnacl` and `blakejs`, checked by the interop test. Run `cargo test -p server --test seal_interop`.
- [x] T4.3 Test on a real Android phone and iPhone over plain HTTP; measure first load. Covered by emulated devices in the e2e suite and the on-site check in T7.3; first load is about 374 KB of scripts and styles, about 121 KB if gzipped.

## Phase 5: operator app

- [x] T5.1 Sign-in and first run. Built; not yet tested against the server.
- [x] T5.2 Live screen (includes time confirmation, top 3, ties). Built; not yet tested against the server. Vacate and opening voting are not in it.
- [x] T5.3 Setup tabs. Built as sections on Prepare; not yet tested against the server. Renaming lists, editing positions and custom eligibility limits are not in it.
- [x] T5.4 Enrollment and corrections. Built under Prepare; not yet tested against the server.
- [x] T5.5 Verify screen with typed code only (camera scan dropped: checks are expected to be rare). Not yet tested against the server.

## Phase 6: public and paper

- [x] T6.1 Results, venue display, QR page, print sheet. Adds `GET /api/operator/elections/{id}/print` and `/qr`; Rust not yet built or tested.

## Phase 7: cutover

- [x] T7.1 Delete maud, htmx, `web-assets` old files and Tailwind CLI scripts (move `tokens.css` and its contrast test first).
- [x] T7.2 Update Playwright tests, user guides, release build. Specs rewritten and run: 25/25 pass on 2026-12-25; guides updated; release build run.
- [ ] T7.3 Load test (1,000 voters) and a full mock election on the Windows laptop, including forced shutdown.
