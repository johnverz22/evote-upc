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

Order of work: M4.0, M4.1, M4.2, M4.3, M4.4, M4.5, M4.6, M4.8, M4.7. Enrollment is one flow over three pages (match, confirm, PIN) held together by a server-side enrollment ticket. Nothing is written until the PIN step; then the device row, the pending corrections and one audit entry commit in a single writer transaction.

Decisions (settled here so none of them blocks work):

1. **Which election.** Voter pages serve the one election in `registration` or `open`. Moving a second election into `registration` is refused while another is live (the spec describes one event moving through its four states). Enrollment works in `registration` and `open`; in `draft` and `closed` the voter sees "Enrollment is not open".
2. **Client address.** The peer socket address (`into_make_service_with_connect_info`). `X-Forwarded-For` and similar headers are ignored until Caddy arrives in M8.6, which then adds one `trusted_proxy` setting. Per-IP limits stay generous because phones may share a NAT address.
3. **Rate limiting.** In-memory counters in `server::limits`, no new dependency. `tower-governor` keys by IP only and cannot key by license number or device, so it is not used. The plan wins over the spec's crate table. Counters reset on restart, which an attacker cannot trigger; PIN lockout is persisted in `devices` and survives restarts.
4. **Thresholds** (one constants block, one documented place):

   | Limiter | Counts | Threshold | Cool-off |
   | --- | --- | --- | --- |
   | Match, per IP | failed matches | 10 in 10 min | 10 min |
   | Match, per license number | failed matches, keyed by a hash of the normalized input whether or not the license exists | 5 in 15 min | 15 min |
   | Match, global | failed matches | 100 in 60 s | 60 s |
   | PIN, per device | consecutive wrong PINs, stored on the device | 5 | until the operator clears it |
   | PIN, per voter | wrong PINs across devices | 10 in 15 min | 15 min |
   | PIN, per IP | wrong PINs | 20 in 10 min | 10 min |
   | PIN, global | wrong PINs | 200 in 60 s | 60 s |

   Only failures count, so a busy but honest reception never trips the global limits. A success clears nothing. A blocked request gets 429 with `Retry-After` and one message that does not say which limit fired. Each limiter holds at most 20,000 keys; at capacity it drops expired keys, and if none are expired it refuses new keys (fails closed).
5. **No existence oracle.** The per-license counter is keyed by the input, so a license that is not on the roll locks exactly like one that is. Match failure, unknown license, bad date and malformed input return the same status and the same body.
6. **Enrollment ticket.** After a successful match the server issues a random 256-bit ticket in an HttpOnly, SameSite=Strict `evote_enroll` cookie (only its hash is held, in memory), bound to one voter and one election, 15 minutes idle, single use, lost on restart. The staged edits and the chosen PIN hash live in the ticket until the PIN step commits.
7. **Corrections.** Edits become `voter_corrections` rows only when enrollment commits, so an abandoned enrollment leaves nothing behind. Editable fields are the names, license number, birthdate, sex, district and section (values for district and section are names, as the M3.6 apply code expects). License level is not editable by a voter. Only changed fields create a row. A field that already has a pending correction is shown read-only as "awaiting approval", enforced by a partial unique index. Until approved, the roll value is used everywhere (P4.4).
8. **PIN policy** (pure rule in `election-core`). Exactly 4 digits. Rejected: all digits equal, ascending or descending runs (0123, 3210), `ABAB` and `AABB` patterns, keypad lines 2580 and 0852, and the voter's own birth year, `MMDD` or `DDMM`. The message is the same for every rule. An exhaustive test over 0000 to 9999 pins the rejected set and requires at least 9,500 PINs to stay valid.
9. **PIN hashing.** Argon2id through the same `Argon2::default()` parameters as the operator password; the PHC string carries its own parameters, so changing the constant later leaves old hashes valid. A 4 digit PIN has 10,000 values, so the hash alone protects nothing offline; the lockout and limits are the real control, and the plan states this. Hashing runs in `spawn_blocking` behind a semaphore (at most `min(cores, 4)` at once); a wait over 3 s returns 503 with `Retry-After`. M8.1 measures verify cost at the 1,000-voter burst and may tune the constant.
10. **Credential.** A 256-bit random secret in an HttpOnly, SameSite=Strict `evote_device` cookie; the database holds its SHA-256 only (a fast hash is right for a high-entropy secret). Valid while its election is `registration` or `open` and for at most 14 days after `enrolled_at`. Checked on every voter request, so revoke, lockout and close take effect at once.
11. **One live device.** `active` and `pending_approval` both count. A second enrollment is refused with "see the operator", at match time and again inside the commit transaction (the writer is serial and a unique index backs it up). A revoked device is terminal.
12. **Lockout.** Five consecutive wrong PINs set `locked_at` and write an audit entry in the same transaction. A locked device never reaches the hasher. One verification runs per device at a time, so parallel guesses cannot beat the counter. A correct PIN resets the count.
13. **Operator device actions** (revoke, approve, clear lockout) need the operator session and CSRF, and an audit entry, but no fresh TOTP, because P2 does not list them as sensitive. Revoke needs a typed reason (the schema requires one). If the operator later wants TOTP on approvals, the existing M3.1 step-up is a one-line change.
14. **Audit.** `device_enrolled`, `device_approved`, `device_revoked`, `device_locked`, `device_lockout_cleared`. Failed matches and wrong PINs below the lockout are not audited one by one (floods); they are counted in memory. Audit details carry ids and the device label only, never a license number, birthdate, PIN, secret or cookie.
15. **Device label.** A coarse label from the User-Agent by simple substring rules ("iPhone, Safari", "Android, Chrome", "Other"), at most 40 characters. The raw User-Agent is never stored.
16. **Voting session.** M4.8 builds the unlocked voter session only (in memory, hashed 256-bit ID, 15 minutes idle). Binding an unlock to one position session and ending it after submit belong to M5.2 and M6.4.

- [x] M4.0 Foundations (new; no voter-visible behavior)
  - [x] Migration `0003_enrollment.sql`: `devices.label TEXT NOT NULL DEFAULT ''`; replace `devices_one_active` with a unique index on `voter_id` where status is `active` or `pending_approval`; trigger on `devices` insert rejecting a voter from another election; trigger making `election_id`, `voter_id`, `token_hash` and `pin_hash` immutable and `revoked` final; partial unique index `voter_corrections_one_pending` on `(voter_id, field)` where status is `pending`
  - [x] `election-core::pin`: `validate_pin(pin, birth_date)` per decision 8, with the exhaustive test and a property test that an accepted PIN is always 4 ASCII digits
  - [x] `Store::voter_election()` resolves the one live election; moving a second election into `registration` is refused with a clear error (add to the M3.3 transition if missing)
  - [x] `ClientIp` extractor from the peer address; `main.rs` serves with connect info; forwarded headers ignored and documented
  - [x] `server::limits`: sliding-window counters with cool-off, an injectable clock, the decision 4 table as constants, bounded memory
  - [x] Voter pages (`/`, `/enroll*`, `/vote*`) send `Cache-Control: no-store`; a test shows voter GET pages receive the CSRF cookie
  - [x] Write decisions 4 to 6 and 9 to 12 into plan section 5.2 so the plan stays the source of truth
  - [x] Tests: migration applies to a copy of a 0002 database; each trigger and index rejects its violation; limiter threshold, window aging, cool-off end, success clears nothing, memory cap fails closed
- [x] M4.1 Match on license number and birthdate with one generic failure message
  - [x] `GET/POST /enroll`; the landing page sends voters here, or to `/vote` when a valid credential is present
  - [x] Normalize the license with `roll::normalize_license`; parse the birthdate as `YYYY-MM-DD` with the shared date parser; compare against the roll of the live election only
  - [x] Failure, unknown license, wrong or malformed birthdate and empty input all give the same status and body
  - [x] Success with a live device already present shows "already enrolled, see the operator"; otherwise issue the ticket (decision 6) and redirect to `/enroll/confirm`
  - [x] Tests: wrong license and wrong birthdate responses are byte-identical apart from the CSRF token; draft and closed elections refuse; a voter of another election never matches; the logs contain no license number or birthdate
- [x] M4.2 Rate limits per IP, license number and globally; cool-off
  - [x] Wire the three match limiters from decision 4; a blocked request gets 429, `Retry-After` and one message
  - [x] Tests with the test clock: the sixth failure on one license is blocked even with the correct birthdate; an unknown license locks the same way as a real one; per-IP and global limits trip and recover; a success does not clear a counter; the cool-off ends on time
- [x] M4.3 Confirm record; edits become pending corrections
  - [x] `GET/POST /enroll/confirm`: show name, license number, birthdate, sex, district and section from the roll; "Confirm" or "Save changes and continue"
  - [x] Validate edits with the shared M2.2 rules on a candidate record, check district and section against the reference lists, and refuse a license number already used in the election
  - [x] Stage only changed fields as `(field, old, new)` in the ticket; fields with a pending correction are read-only with the "awaiting approval" note; the roll value stays in use everywhere
  - [x] Tests: unchanged confirm stages nothing; each field edit stages one row; invalid edits show reasons; a duplicate license is refused; a pending field cannot be edited again; nothing is written to `voter_corrections` before the PIN step
- [x] M4.4 4 digit PIN, obvious PINs rejected, Argon2id hashing
  - [x] `GET/POST /enroll/pin`: PIN twice; refuse a mismatch, non-digits and any `validate_pin` rejection with one message
  - [x] `PinHasher` with the semaphore and 503 rule from decision 9; the hash is held in the ticket and handed to M4.5
  - [x] Tests: a PIN verifies against its own hash and not another; a malformed stored hash never matches; the stored string is Argon2id PHC; load shedding returns 503 with `Retry-After`
- [x] M4.5 `CredentialStore` trait and cookie implementation; hash only; bound to election; 14-day cap (P5.3, S6)
  - [x] `CredentialStore` trait (`read`, `issue`, `clear`) and `CookieCredentialStore` for `evote_device`, with the project's cookie settings
  - [x] `Store::enroll_device`, one writer transaction: re-check election state and voter, refuse a live device, insert the staged corrections, insert the device (`pending_approval` when the `approve_enrollments` setting is on, otherwise `active`) with its label, write the `device_enrolled` audit entry
  - [x] `authenticate_device` returns a sealed outcome (valid, pending approval, locked, revoked, expired, wrong election, unknown); the 14-day cap uses an injected clock
  - [x] Confirmation page `/enroll/done` says enrolled or waiting for approval, and tells the voter to keep one normal browser and not clear site data (the spec's cookie-loss remedy)
  - [x] Tests: only the SHA-256 of the secret is in the database; cookie is HttpOnly and SameSite=Strict; a credential from another election is refused and its cookie cleared; the 14-day cap and closed election refuse; a forced failure while inserting corrections leaves no device; the ticket cannot be reused
- [x] M4.6 One active device; lockout after five wrong PINs; per-device, IP, voter and global limits
  - [x] Service function `unlock_attempt(device, pin)`: refuses locked and non-active devices before hashing, takes the per-device single-flight lock, then records the result through `Store::record_pin_attempt`
  - [x] Five wrong PINs lock the device and write `device_locked`; a correct PIN resets the count; the PIN limiters from decision 4 are applied
  - [x] Tests: the fifth wrong PIN locks and the sixth correct one is still refused; parallel attempts cannot exceed five; a second enrollment for an enrolled voter is refused at match and inside the commit; the lockout survives a store reopen
- [x] M4.7 Enrollment list: revoke, approve (optional setting), clear lockout
  - [x] `GET /operator/elections/{id}/enrollments`: time, device label, voter name and section, status (active, pending, locked, revoked), failed attempts; count of enrolled against the roll
  - [x] Revoke (typed reason), approve and clear lockout, each one writer transaction with its audit entry; revoked is final; actions refused on a closed election
  - [x] A revoked voter can enroll again; a live voter session for a revoked device stops on its next request
  - [x] Tests: each action changes only its row and writes one audit entry; revoke without a reason is refused; approve activates a pending device and respects the one-live index; the page needs the operator session
- [x] M4.8 PIN unlock and voting session with 15-minute idle expiry
  - [x] `VoterSessionStore` (in memory, hashed 256-bit ID, 15 minutes idle, rotated at unlock, cleared on restart) and the `evote_voter` cookie
  - [x] `GET/POST /vote/unlock`: needs a valid device credential, shows pending, locked and revoked states, calls `unlock_attempt`; `/vote` shows "No position is open" until M5 and M6
  - [x] Guard on `/vote/*` that re-reads the device on every request, so revoke, lockout and close act at once
  - [x] Tests: idle expiry with the test clock; session ID changes at unlock; a session never works with another device; a revoked device loses its session immediately; a restart clears sessions

**Done when:** a voter with a stale record enrolls, the correction waits for approval, and another election's credential is refused.

Checkpoint test (`enrollment_checkpoint`, end to end through the router): a voter edits last name and section, enrolls, and a pending correction appears in the M3.6 queue with old value, new value and voter while the roll still shows the old values; approving it updates the record; a credential issued for a closed election is refused in the live one. Variants: the `approve_enrollments` setting on, and revoke followed by re-enrollment.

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
