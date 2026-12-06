# Implementation tasks

Task breakdown of the [software plan](software-plan.md), section 12. The plan and the [design specification](design-specification.md) remain the source of truth; this file only tracks the work. References: **P** = plan section, **S** = spec section.

Rules: work in milestone order. Tick a task only when its tests pass `./scripts/check.sh`. A milestone is done when its checkpoint passes.

Already in place from the scaffold: Cargo workspace, crate skeletons, CI, release profile, release build script, `/health`.

## M0 Foundation

- [x] M0.1 `store`: open `main.db` and `ballots.db` in WAL mode with `synchronous=FULL` (S12)
- [x] M0.2 Migrations for all tables in P9, including `operator`, `settings` and the audit time column, with keys, constraints and unique participation
- [x] M0.3 Triggers rejecting UPDATE and DELETE on participation, ballots and audit log; add append-only protection for corrections (P8, P9)
- [x] M0.4 Single writer task over a bounded channel
- [x] M0.5 `election-core`: hash chain; `store`: audit append and verify; entries carry a hashed time; no per-voter voting events
- [x] M0.6 Embed assets, templates and migrations in the binary; record the binary hash in the audit log at start (P8, P11)
- [x] M0.7 CI: add `cargo-deny` and `cargo-audit` (S12)

**Done when:** a release build is stripped with embedded assets, and the audit chain verifies.

## M1 Rules (`election-core`, no I/O)

- [x] M1.1 Domain types: scope, position, nominee, voter attributes
- [x] M1.2 Position state machine; illegal transitions unrepresentable (P7.4)
- [x] M1.3 Scope containment and voter eligibility; registered count `R` (P3.3)
- [x] M1.4 Nominee qualification: license rank, age on election date, sex, with reasons
- [x] M1.5 Stage 1 tally and the `3N >= 2R` rule; unopposed and empty positions (P6.1, P6.4)
- [x] M1.6 Top-3 ranking, third-place ties, disqualify and replace, no-vote case (P6.2)
- [x] M1.7 Stage 2 winner, first-place tie, all-abstain case (P6.3)
- [x] M1.8 Vacancy chains and exclusion of the previous holder (P3.5)
- [x] M1.9 Sequential-session rule (P7.3)

**Done when:** property tests pass for the 2/3 boundary with abstainers in `R`, section and district scope, ties and vacancy chains.

## M2 Roll

- [x] M2.1 Districts, sections and license-level management; a level in use cannot be removed
- [x] M2.2 Shared field validation for import and form
- [x] M2.3 Excel template, Excel and CSV reading, export (P4.1)
- [x] M2.4 Preview (new, changed, unchanged, rejected) and atomic commit with "update matches" (P4.2)
- [x] M2.5 Reception form (P4.3)
- [x] M2.6 Roll freeze and roll hash at opening
- [x] M2.7 Fuzz the import parser with `cargo-fuzz`

These screens need basic operator access control. Until M3.1, bind them to localhost only.

**Done when:** a 1,000-row file imports atomically, bad rows show reasons, and a frozen roll rejects edits.

## M3 Setup

Order of work: M3.1 (sign-in, then step-up), M3.4, M3.5, M3.3 with M3.7 together, M3.3b, M3.6, M3.3a. Decisions: no sign-in failure delay; last accepted TOTP step kept in `settings`; high-risk corrections are license number and birthdate (P4.4); keys are X25519 (election) and Ed25519 (signing); the `archived` status stays unreachable.

- [x] M3.1 Operator sign-in (`operator` table): password and TOTP; fresh TOTP, typed reason and audit entry for sensitive actions (P2, S6)
  - [x] `server operator-init` offline command: one-time first account, refuses if an operator exists (P2.1)
  - [x] Sign-in: in-memory session store keyed by hashed 256-bit ID; `/operator/login` and logout; one generic failure message; 15 min idle, 4 h cap, ID rotated at sign-in, sessions cleared on restart; guard middleware on every `/operator/*` route except login; no failure delay (P2.1)
  - [x] Fresh TOTP step-up: 60 s window, one action, used time step rejected via `last_totp_step` in `settings`; typed reason required and audit entry in the same transaction as the change; session ID rotated after each step-up (P2.1)
  - [x] Remove the loopback-only bind in `main.rs` once the guard is in place and a real run has been checked by hand
- [x] M3.2 Web base (S16)
  - [x] Strict same-origin CSP and security response headers, with coverage on responses
  - [x] Embedded `base.html` rendered by `web::page`; `htmx` 2.0.4 vendored in `web-assets` (no eval, no inline styles)
  - [x] CSRF protection: double-submit token, same-origin check, hidden field in post forms and `X-CSRF-Token` for `htmx`
  - [x] HttpOnly, SameSite=Strict cookie settings (`Secure` switched on with HTTPS in M8.6)
- [x] M3.3 Election setup, scope and status transitions
  - [x] Create national, district and section draft events with managed-scope validation
  - [x] Draft to registration transition; registration remains editable for roll entry
  - [x] Event status as an `election-core` enum so illegal transitions do not compile; `archived` stays unreachable
  - [x] Open (registration to open): needs a non-empty roll, at least one position and, once M3.3a exists, an imported election public key; one writer transaction freezes the roll, stores `roll_hash`, runs M3.7 and writes one audit entry; step-up and typed reason
  - [x] Close (open to closed): refused while a position session is open; step-up, typed reason and audit entry
  - [x] Tests: roll edits refused after open, open refused without positions, close refused with a session open, illegal transitions rejected
- [x] M3.3a Offline key command: generate election and signing keys, write private keys encrypted to USB; server imports public keys only (P9.1)
  - [x] `server keygen`: X25519 election key pair and Ed25519 signing key pair; private keys written as passphrase (scrypt) `age` files, one documented work-factor constant
  - [x] Plain public key and fingerprint files; server imports public keys only into `elections.public_key`
  - [x] Tests: fixture round trip with invented keys, wrong passphrase refused, no private key written under the data directory
- [x] M3.3b Admin settings page: default stage durations (initially 60 s) and "approve enrollments"
  - [x] Page reading and writing the `settings` rows; durations are whole seconds between 10 and 3600; each change audited; no step-up needed
- [x] M3.4 Departments and positions with scope, rules, durations and order
  - [x] Departments page: create, rename, reorder; a department with positions cannot be removed
  - [x] Positions page: title, department, scope, nominee rules (minimum license level, age range, sex rule), stage durations pre-filled from the admin defaults, order
  - [x] Scope validated inside the event scope with `position_is_in_event_scope`; minimum age above maximum refused
  - [x] Positions start `draft` and become `ready` when nominees are final; while open, positions can be added and reordered but not edited once a session has started
  - [x] Tests: scope validation, bad rules, reordering, a section position inside a national event
- [x] M3.5 Nominees, including outside people and exceptions with reasons
  - [x] Roll voter or outside person (name, optional note); qualification computed with the M1.4 rules on the election date and stored with its reason
  - [x] Nominating someone who does not qualify, or an outside person, needs a typed reason stored on the nominee and in the audit log
  - [x] A position becomes `ready` only with nominees; a single nominee is flagged unopposed
  - [x] Tests: each failed rule shows its reason, outside-person constraint, duplicate nominee refused, correct nominee list for the section-inside-national case
- [x] M3.6 Corrections queue with high-risk marking and post-opening warning (P4.4)
  - [x] Queue page with old value, new value and voter; license number and birthdate marked high risk (P4.4)
  - [x] Approve or reject each with step-up and a reason; a decision adds an append-only row
  - [x] After opening, an approved district or section correction changes the record but not `R`, and the queue shows the warning
  - [x] Tests seed pending rows directly, since voters create them in M4.3
- [x] M3.7 Compute and store `R` at opening
  - [x] Count with `registered_voter_count` once per position inside the opening transaction; `registered_count` is never recomputed
  - [x] Property test against a brute-force count for national, district and section positions; a later approved correction does not change `R`

**Done when:** national, district and section events, and a section position inside a national event, compute the right `R` and nominee list.

## M4 Enrollment

- [ ] M4.1 Match on license number and birthdate with one generic failure message
- [ ] M4.2 Rate limits per IP, license number and globally; cool-off
- [ ] M4.3 Confirm record; edits become pending corrections
- [ ] M4.4 4 digit PIN, obvious PINs rejected, Argon2id hashing
- [ ] M4.5 `CredentialStore` trait and cookie implementation; hash only; bound to election; 14-day cap (P5.3, S6)
- [ ] M4.6 One active device; lockout after five wrong PINs; per-device, IP, voter and global limits
- [ ] M4.7 Enrollment list: revoke, approve (optional setting), clear lockout
- [ ] M4.8 PIN unlock and voting session with 15-minute idle expiry

**Done when:** a voter with a stale record enrolls, the correction waits for approval, and another election's credential is refused.

## M5 Sessions

- [ ] M5.1 Operator console: positions, active session, turnout count, recent audit events
- [ ] M5.2 Start, close, extend, void, with monotonic deadline and 10-second commit grace (S15); duration pre-filled from position or admin default (60 s)
- [ ] M5.3 SSE push with jittered polling fallback; 0 to 20 s ballot delay
- [ ] M5.4 Suspend on restart; resume or void
- [ ] M5.5 Start-up checks: database integrity, audit chain, clock confirmation, backup media (S9, S10); clock must not be earlier than the last audit time
- [ ] M5.6 Venue display page announcing the position and who may vote

**Done when:** two positions cannot be open at once, a session closes itself at zero, and a killed server resumes cleanly.

## M6 Voting

- [ ] M6.1 Write the spool, commit and replay protocol into P9.2 and pass a secrecy review; blocks M6.4 to M6.6
- [ ] M6.2 Vendored sealing library; fixed-size padded payload; interop test with `crypto_box`
- [ ] M6.3 Ballot page: choose or abstain, review, submit
- [ ] M6.4 Eligibility check, spool with fsync, participation and signed receipt stamp, group commit
- [ ] M6.5 Idempotent submit; "already voted"; 503 with Retry-After
- [ ] M6.6 Batch writer: shuffled, at 20 or more and at close; WAL checkpoint
- [ ] M6.7 Receipt as text and QR; auto-lock
- [ ] M6.8 Secrecy and fault tests: files, WALs, spool, logs; kill mid-submit; full disk

**Done when:** out-of-scope voters are refused, repeated submits yield one ballot, and no voter-to-ballot link is found.

## M7 Results

- [ ] M7.1 Tally with the key loaded from USB into memory only; invalid ballots counted
- [ ] M7.2 Reconciliation R1 to R4, blocking publication (S10); R5 recorded on the printed report
- [ ] M7.3 `evidence-format`: package, Merkle root, audit slice, signature
- [ ] M7.4 Top-3 review, stage 2, tie decisions, vacancy flow
- [ ] M7.5 Publish, results pages, receipt inclusion check, printed results with binary hash and key fingerprint
- [ ] M7.6 Audit log viewer and evidence export
- [ ] M7.7 Encrypted backup at every session close, and restore (S10)

**Done when:** a full mock election with a vacancy and a section position produces a printable result and passes reconciliation.

## M8 Hardening

- [ ] M8.1 Load test with 50 and 1,000 simulated voters; submit p95 under 1 s; under 50 KB per voter per session
- [ ] M8.2 Fault tests: kill writer, clock jump, power cut; tampering must fail R3
- [ ] M8.3 Secrecy review and written threat model (S16)
- [ ] M8.4 Dashboard: load figures and backup status; network figures where hardware reports them
- [ ] M8.5 Connectivity probe responses; mixed-device tests
- [ ] M8.6 HTTPS switch: Caddy, Secure cookie, service worker (S13)
- [ ] M8.7 Protected release build, cold-spare restore, rehearsal on real phones, pre-event checklist (S21)

**Done when:** the spec's test plan (S19) passes on real phones.

## Later (optional)

- [ ] Independent `verifier` (depends only on `evidence-format`)
- Other deferred items: S21
