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

- [x] M3.1 Operator sign-in (`operator` table): password and TOTP; fresh TOTP, typed reason and audit entry for sensitive actions (P2, S6). *TOTP and step-up deferred in M5 (decision 19): password only, typed reason and audit entry remain.*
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
  - [x] Close (open to closed): refused while a position session is open; typed reason and audit entry (step-up deferred, decision 19)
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
  - [x] Approve or reject each with a reason (step-up deferred, decision 19); a decision adds an append-only row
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
13. **Operator device actions** (revoke, approve, clear lockout) need the operator session and CSRF, and an audit entry, but no fresh TOTP, because P2 does not list them as sensitive. Revoke needs a typed reason (the schema requires one). TOTP is deferred for every action (M5 decision 19); if it returns, a step-up check goes into `require_reason`.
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

Order of work: M5.0, M5.5, M5.1, M5.2, M5.4, M5.3, M5.6. Start-up checks come early because Start depends on the clock and backup gates. The console is read-only first, then gets its actions. Sessions are driven by one in-process `SessionController` that owns the monotonic deadline; the database holds what must survive a restart, and nothing monotonic is ever persisted.

Decisions (settled here so none of them blocks work):

1. **Stored position states.** `election-core::PositionState` gets `as_str` and `parse` with the stored names `draft`, `ready`, `s1_open`, `s1_closed`, `top3_review`, `s2_ready`, `s2_open`, `s2_closed`, `elected`, `vacated` (plan 7.4), pinned by a round-trip test. A trigger on `positions` rejects any other value. Until M7.4 the only writers of these states are the M5 actions.
2. **What is persisted and what is not.** `position_sessions` keeps wall-clock `opened_at`, `deadline` (informational, for display and audit only), `duration_seconds`, `extended_seconds`, and one new column `suspended_at`. The authoritative deadline is a monotonic millisecond value in the controller's memory only. Because a restart always suspends an open session (decision 9), a lost monotonic deadline is never needed.
3. **Timer rules are pure.** A new `election-core::session` module takes monotonic time as a plain number of milliseconds from the caller (no `Instant`, no I/O). It holds the constants (below), the phase function `Open` → `Draining` → `Closed`, `extend`, `validate_duration` and `admit_submit`. Constants: duration 10 to 3,600 s (the same bounds as the admin settings); extension 10 to 600 s per action with no limit on the number of extensions; commit grace 10 s (S15).
4. **Closing sequence.** At zero (or on **Close now**) new submits are refused at once and the session enters `Draining` for at most 10 s. Submits admitted before the deadline hold a permit and may finish committing. The session row gets `closed_at` and the position moves to `s1_closed` or `s2_closed` when the permits are released or the grace ends, whichever is first, in one writer transaction with one audit entry. The controller exposes `admit_submit` and `SubmitPermit` now (M6.4 uses them); a permit that starts its commit after the grace has ended is refused. A closed session is never reopened; extend is refused once the deadline has passed or while draining or suspended.
5. **Start rules** (one writer transaction, re-checked inside it). The election is `open`; the position is `ready` (stage 1) or `s2_ready` (stage 2); no position of the election is in an unfinished state (`s1_open`, `s1_closed`, `top3_review`, `s2_ready`, `s2_open`, `s2_closed`, other than the one being started), through a new `election-core::session::can_start` that also covers stage 2 (the existing `can_start_session` accepts only `Ready`); the start-up gate allows it (decision 10); the position has at least two nominees (a single nominee is unopposed, decision 8). The existing partial unique index `position_sessions_one_open` stays as the backstop. Duration is pre-filled from the position's `s1_seconds` or `s2_seconds` and may be edited, within the bounds in decision 3.
6. **Who needs a typed reason.** Plan section 2 names void and extend; resume reopens voting, so it counts as an extension. Typed reason and an audit entry only, with step-up (TOTP) deferred (decision 19): extend, void, resume. Audit entry only, no reason form: start, close now, elect unopposed, confirm clock, backup override. A start dialog warns when the duration is under the ballot delay plus 30 s.
7. **Void.** Allowed from `s1_open`, `s1_closed`, `top3_review`, `s2_ready`, `s2_open`, `s2_closed` and from a suspended session. In one transaction: every session row of the position that is not yet voided (the open one and any closed ones of the round) gets `voided_at` and `void_reason`, the position returns to `ready`, one audit entry that names how many rows were flagged. Spool, participation and ballot rows of the voided session are kept and flagged by the session id (S4). Voiding a stage 2 session returns the position to `ready`, so the rerun starts at stage 1, exactly as plan 7.4 says; the confirm page states this. Voiding an `elected` position is not offered (it would erase a recorded result; vacate is the path), so `CanVoid for Elected` stays unreachable from the UI, like `archived`. Draft and ready positions have nothing to void.
8. **Unopposed positions.** A `ready` position with exactly one nominee cannot be started. The console offers **Elect unopposed** instead (plan 6.4): the position moves to `elected`, one audit entry with reason "unopposed". The schema had nowhere to record a winner, so migration 0004 adds `positions.elected_nominee_id` and `elected_reason` (write-once); M7.4 reuses them for stage 1 and stage 2 winners.
9. **Suspend and resume** (plan 7.5, S10). Before the listener binds, every session with `closed_at`, `voided_at` and `suspended_at` all empty gets `suspended_at` set and one audit entry (`session_suspended`, reason `restart`); an already suspended session is not logged again. A suspended session accepts nothing, shows as paused to voters, and still blocks other starts and the election close. Allowed actions: resume (reason, new duration in seconds within decision 3, pre-filled with the session's configured duration) or void. **Close now** and extend are refused while suspended. Resume clears `suspended_at`, sets a new wall deadline and a new monotonic deadline, and writes `session_resumed` with the seconds given; `extended_seconds` counts extensions only. Voter unlock sessions are in memory, so every voter must unlock again after a restart. There is no special shutdown path: a clean stop and a crash take the same recovery. Spool replay (M6.6) will run in this same step; until then it is an empty function so the order is fixed now.
10. **Start-up checks and the clock** (S9, S10). Run once at process start, before the listener binds: `PRAGMA integrity_check` on both files and `foreign_key_check` on `main.db`, and the existing audit chain verification. Any failure aborts the start with a message naming the check (the operator then uses the cold spare). The checks that need a person run inside the app on `/operator/startup` and gate session starts: (a) **clock check**, live every time: the server's UTC time is not earlier than the last audit entry's time; (b) **clock confirmation**: the operator confirms the displayed UTC time once per process start (spec S9 says "at each start": this plan reads it as each server start, not each session; every Start and Resume also re-runs the live clock check); (c) **backup media**. A session can start or resume only when (a) and (b) pass and (c) is present or overridden. The page shows UTC only; converting to local time is left to the operator.
11. **Backup media check.** `EVOTE_BACKUP_DIR` names the directory (on the removable media). Present means the directory exists and a probe file can be written and removed there. Not set or not writable is "missing". An override needs a typed reason, writes `backup_override`, and lasts until restart, so rehearsals without the stick are possible but visible. M7.7 writes backups to the same directory.
12. **Clock jump watchdog** (S9). A one-second task compares the wall-clock advance with the monotonic advance; a difference over 2 s writes one `clock_jump` audit entry (at most one per minute, so a flapping clock cannot flood the log) and shows a banner on the console. It never changes a deadline. The Linux monotonic clock stops while the machine sleeps, which the same check would flag; the pre-event checklist (M8.7) must say to disable sleep.
13. **Push and fallback** (S15). One public session state value with a version number is held in memory and rebuilt on every change. `GET /session/events` (SSE) sends the current state on connect and then every change, with a keep-alive. `GET /session/state` returns the same JSON for polling. At most 1,500 SSE streams at once; beyond that, 503 with `Retry-After`. The state carries only what the venue display shows: phase, position title, department, scope text, stage, remaining milliseconds at send time, and the ballot delay maximum. It never carries `R`, turnout, nominees or any voter data, so it needs no login. The browser script reconnects with backoff and, while SSE is down or the tab is hidden, polls every 10 s with a random spread of 5 to 15 s.
14. **Ballot delay.** A new setting `ballot_delay_max_seconds` (default 20, whole seconds from 0 to 20) on the admin settings page. The browser waits a random time in that range, using `crypto.getRandomValues`, before it requests the ballot (S15). It does not extend the deadline. The server cannot tell who has waited, so the delay is a load measure, not a rule.
15. **Unlock binding** (decision 16 of M4). A voter can unlock only while a session is open; unlock binds the voter session to that `position_session_id`. A voter session bound to a session that is closed, voided or suspended stops working on its next request and the voter unlocks again at the next session (S5, plan 5.2). This moves the Argon2 cost of the first unlock into the session-start burst; M8.1 measures it. Ending the unlock after submit stays in M6.4.
16. **Console privacy.** The console and display show counts and states only. Turnout is `count(*)` over `participation` for the open session; it is read through the read pool and never combined with any voter id. Recent audit events show time, actor and action, never detail text beyond ids. Per-voter data never appears on the venue display.
17. **Migration `0004_sessions.sql`.** `position_sessions.suspended_at`; `positions.elected_nominee_id` and `elected_reason`; settings row `ballot_delay_max_seconds`; trigger `positions_state_valid`; trigger making `position_sessions` rows final once closed or voided, except that a closed row may gain `voided_at` and `void_reason` once (decision 7), and keeping `id`, `position_id`, `stage`, `opened_at` and `duration_seconds` immutable; trigger refusing `closed_at` on a suspended session.
18. **Between M5 and M7.** Close lands in `s1_closed` or `s2_closed`. Recording a winner, top-3 review and stage 2 arrive in M7.4, and until then a closed position blocks every other start (decision 5). In M5 rehearsals the operator moves on by voiding. This is expected and is stated on the console next to the blocked Start buttons.
19. **TOTP and step-up are deferred.** Operators sign in with username and password only. Every sensitive action (extend, void, resume, open and close election, correction decisions) still needs a typed reason and writes one audit entry; only the fresh-TOTP code and the step-up step are gone. Plan section 2 says so and wins over the spec. `require_reason(reason) -> Result<&str, Response>` in `crates/server/src/lib.rs` is the one seam where a step-up check returns. Migration `0005_drop_totp.sql` rebuilds `operator` with `totp_secret` nullable (an existing secret is kept, new accounts get none) and deletes the `last_totp_step` settings row; `0002` and its checksum are untouched. The login still rotates the session cookie. Passwords stay Argon2id, CSRF and the login rate limits stay, and the audit chain stays. `docs/design-specification.md` still describes TOTP; it is not edited because the plan wins.

- [x] M5.0 Foundations (new; no operator-visible behavior)
  - [x] Migration `0004_sessions.sql` per decision 17
  - [x] `election-core`: `PositionState::as_str` and `parse`; `session` module (decisions 3 to 5): constants, phase function, `extend`, `validate_duration`, `admit_submit`, `can_start`; property tests: the deadline never moves earlier, extend after the deadline is refused, the phase only moves forward, `admit_submit` refuses exactly from the deadline on, `can_start` agrees with `can_start_session` for stage 1
  - [x] `store`: reads for the open or suspended session, turnout count, last audit time and the last N audit rows; one writer command per transition (start, close, extend, void, resume, suspend-all, elect unopposed), each in one transaction with its audit entry
  - [x] `server`: `MonotonicClock` trait with a system implementation and a manual one for tests; `SessionController` holding the monotonic deadline, the permit counter and the public state; `tick(now)` does every time-driven transition; `main.rs` calls `tick` every 250 ms and the watchdog every second; `app_with_store` takes the clock so tests can drive time
  - [x] Tests: migration applies to a copy of a 0003 database; each trigger rejects its violation; a state string round trip; the writer commands leave one audit entry each
- [x] M5.1 Operator console: positions, active session, turnout count, recent audit events
  - [x] `GET /operator/elections/{id}/console`: position list with state, scope, `R` and nominee count on the left; the active or suspended session in the middle (stage, countdown, turnout count, buttons that apply); the last 10 audit events; a banner for a clock jump or a failed start-up gate
  - [x] `GET .../console/live`: the live fragment, refreshed by `htmx` every 2 s; the countdown is shown from the server's remaining time and is display only
  - [x] Start buttons are disabled with the reason ("another position is unfinished", "start-up checks incomplete", "unopposed", "election not open") and the decision 18 note
  - [x] Tests: needs the operator session; shows states and `R`; the turnout count follows seeded participation rows; no field of a voter or a ballot appears in the page; with the election not open the console says so
- [x] M5.2 Start, close, extend, void, with monotonic deadline and 10-second commit grace (S15); duration pre-filled from position or admin default (60 s)
  - [x] **Start**: dialog with stage and editable duration (decision 5); `POST .../positions/{id}/start`; the controller arms the monotonic deadline after the commit and before the first state push; a refused start gives one clear reason
  - [x] **Close now** and automatic close at zero through `tick`; the Draining phase and permit rules of decision 4
  - [x] **Extend** with a reason (no step-up, decision 19); adds seconds to the deadline and to `extended_seconds`; refused after the deadline, while draining or suspended
  - [x] **Void** with a reason (decision 7; no step-up, decision 19), from any unfinished state; a confirm page that names the effect
  - [x] **Elect unopposed** (decision 8)
  - [x] Bind the unlock to the open session (decision 15) and make the voter guard re-check it on every request
  - [x] Tests (manual clock): two parallel Start requests yield exactly one open session; a second position cannot start while the first is open, closed or awaiting review, and can after a void; at zero the session closes without any request, and a submit permit taken before zero finishes inside the grace while one taken after is refused; extend moves the deadline and is audited; extend at or after zero is refused; void from each state returns the position to `ready` and keeps the session row flagged; void of an elected position is refused; a single-nominee position cannot start and can be elected; a typed reason is required exactly for extend, void and resume, and none needs a step-up; a voter session bound to a closed session stops working
- [x] M5.3 SSE push with jittered polling fallback; 0 to 20 s ballot delay
  - [x] `GET /session/events` and `GET /session/state` (decision 13); the version number increases on every change; `Cache-Control: no-store`
  - [x] Embedded script `session-live.js` (no inline script, strict CSP): SSE with backoff, polling fallback with jitter, a local countdown from `performance.now()`, the random ballot delay of decision 14; a `<noscript>` refresh link
  - [x] Admin settings page field and validation for `ballot_delay_max_seconds`, audited like the other settings
  - [x] `/vote` shows "No position is open", the live announcement, or "paused"; after unlock it reveals the ballot link once the delay has passed (the ballot page itself is M6.3, so the link points at a placeholder until then); the unlock page shows the same announcement without the link
  - [x] Tests: the first SSE event is the current state; start, extend, close and void each push one event; the polling body equals the SSE body; the payload keys are an exact allow-list (no `R`, turnout or voter data); the 1,501st stream gets 503 with `Retry-After`; 1,000 in-memory subscribers all receive a change; the delay stays inside 0 to the setting
- [x] M5.4 Suspend on restart; resume or void
  - [x] Recovery step at start-up (decision 9), run before the listener binds, with the empty spool-replay hook in the same place
  - [x] **Resume** with a reason and seconds (no step-up, decision 19); void from suspended; the console shows the suspended session with exactly those two actions
  - [x] Tests: drop the store and controller while a session is open and reopen the same files; the session is suspended with one audit entry, and a second restart adds none; seeded participation rows survive; start, close now and extend are refused while suspended; the election cannot be closed; resume reopens with the new deadline and the session then closes by itself; void from suspended works; the audit chain verifies after each step
- [x] M5.5 Start-up checks: database integrity, audit chain, clock confirmation, backup media (S9, S10); clock must not be earlier than the last audit time
  - [x] Process-start checks and abort messages (decision 10); the results are recorded in one `startup_checks` audit entry
  - [x] `GET /operator/startup`: the four results, the UTC time to confirm, **Time is correct** (operator session and CSRF, no step-up, audit entry), and the backup override form (decision 11)
  - [x] `StartupGate` shared by Start and Resume; reset at every process start
  - [x] Tests: a seeded audit entry in the future fails the clock check even after confirmation; confirmation is refused while the check fails; the gate is closed after a restart until confirmed again; a missing or read-only backup directory blocks Start and the override opens it with a reason and an audit entry; a corrupted database file makes the integrity check fail; a tampered audit chain still aborts the start
- [x] M5.6 Venue display page announcing the position and who may vote
  - [x] `GET /display`, public and read-only, driven by the same SSE state: election name, position title, department, the voting group in words ("All registered voters", "Voters of District X", "Voters of Section Y, District X"), stage label, countdown and phase (waiting, open, paused, closing, closed); no `R`, turnout, nominees or results (results come in M7.5)
  - [x] Large type, no scrolling, high contrast, readable from the back of the hall; `Cache-Control: no-store`
  - [x] Tests: the scope text for national, district and section positions; the page changes with start, pause and close; nothing beyond the allow-list appears
- [x] M5.7 Defer TOTP and step-up (decision 19)
  - [x] Plan, AGENTS.md and this file amended; login takes username and password only; `require_reason` replaces `require_step_up_and_reason`; `totp-rs` removed
  - [x] Migration `0005_drop_totp.sql` applies to a copy of a 0004 database (test)
  - [x] Tests: password-only login, the generic failure, and extend and void with a reason, no step-up, one audit entry each, and 400 on an empty reason

**Done when:** two positions cannot be open at once, a session closes itself at zero, and a killed server resumes cleanly.

Checkpoint test (`session_checkpoint`, end to end through the router with the manual clock): the operator signs in, confirms the clock and sets a backup override; position A starts and a start of position B is refused; the clock advances 60 s and A closes by itself and still blocks B; A is voided with a reason and B starts; the store and controller are dropped and reopened, B is suspended and the public state says paused; B resumes with a new deadline and is closed now; the audit chain verifies and lists every step in order. Variants: extend before zero, an unopposed position elected by default, a start refused with the clock check failing, and a stage 2 session (position seeded in `s2_ready`) voided back to `ready`.

## M6 Voting

Order of work: M6.1, M6.2, M6.0, M6.3, M6.4, M6.5, M6.6, M6.7, M6.8. M6.1 is a written protocol and a review, not code, and it blocks M6.4 to M6.6 (plan 9.2); M6.2 and M6.3 do not depend on it and can proceed while it is reviewed. The submit path is one pipeline: the browser seals, the server admits (M5 permit), checks eligibility, appends to the spool, commits participation, and only then returns the receipt. Everything that must survive a crash is on disk before the receipt exists; nothing in the spool, the logs or either database may let a reader pair a voter with a ballot.

Decisions (settled here so none of them blocks work; the two that were put to the M6.1 secrecy review are settled too, see decisions 6 and 10):

1. **Sealing format.** A libsodium-compatible sealed box (ephemeral X25519, XSalsa20-Poly1305, BLAKE2b nonce), so `crypto_box` (RustCrypto, `seal` feature) opens it at tally in M7.1. The election public key comes from the election row (M3.3a). The browser library is vendored under `crates/web-assets/assets/` (a plain-JS NaCl implementation plus its BLAKE2b helper, no WebCrypto, so it runs over HTTP), pinned by version and SHA-256 recorded in `assets/README.md`, with licence text kept. No CDN, no inline script (strict CSP).
2. **Fixed-size payload.** Plaintext is exactly 256 bytes: format version (1), `position_session_id` (8, big endian), choice (4: nominee id, or 0 for abstain), then random padding from `crypto.getRandomValues`. The sealing library draws its ephemeral key from the same source; if the browser has none, the page refuses to vote and says so (fail closed, no weaker fallback). `getRandomValues` works over plain HTTP; only `crypto.subtle` needs a secure context, and it is not used. The sealed payload is therefore always 304 bytes (plaintext plus the 32-byte ephemeral key plus the 16-byte tag). The server checks length only (plan 8: size and format). Abstain and every nominee look identical on the wire and in storage. The pure encode and decode of the plaintext lives in `election-core` (`ballot` module) with a property test (round trip, fixed length); M7.1 reuses the decoder.
3. **Inclusion code.** 128 random bits generated in the browser at the moment the ballot page loads and kept in page memory (and `sessionStorage` for the same tab) so a reload or retry reuses it. Sent as 32 hex characters. `inclusion_hash = SHA-256("evote/inclusion/v1" || code)`. The server never stores the code itself. It is shown to the voter only on the receipt page, built in the browser.
4. **Submit request.** `POST /vote/submit` with the voter session cookie, the CSRF token, the inclusion code and the sealed payload (hex). The voter session must be bound to the running `position_session_id` (M5 decision 15); the payload's own session id is inside the sealed box, so the server cannot and does not check it (a wrong one is an invalid ballot at tally, plan 8). Body limit 1 KiB. Responses: 200 receipt, 409 already voted, 403 not eligible, 410 closed (the closed-session message; the permit was refused or its grace ended), 503 with `Retry-After`, 400 malformed, 413 over the body limit. A retry refused by decision 8(c) (`D = 0`) also answers 400, with a generic message. Request logs carry no body, no code and no timing per voter.
5. **Eligibility order** (all server-side, plan 8 and spec 7): permit from `SessionController::admit_submit` first (cheap refusal at close); then voter session valid and bound; then the voter is on the frozen roll, inside the position's scope (`election-core` scope containment, the same rule as `R`), with an `active` device; then the idempotency check; then the pipeline. A refusal names its reason to the voter; none of them is logged with the voter id except the existing audit categories.
6. **Spool file.** One append-only file per running session in a `spool/` directory beside the databases (`EVOTE_DATA_DIR`), outside both SQLite files. A record is length-prefixed and checksummed: `position_session_id`, `inclusion_hash`, sealed payload. **No voter id, device id, cookie, IP, timestamp or sequence number is ever written to it**, and records are written by the single writer only. Durable means `write` then `fdatasync` on the file (and the directory once, on creation). The spool is a set of segment files, `spool/session-<id>/<n>.seg`. The writer appends to the current segment; a batch closes it, opens the next, and deletes the closed one after its ballots commit (decision 10). Record order inside a live segment is submit order, a timing signal; decision 10 removes it at the batch. **Settled:** accepted as is, no extra hiding (plan 9.2, 2026-12-06).
7. **Commit order and the receipt** (plan 8, spec 8). Group commit: the writer drains the bounded channel, appends all spool records of the group, one `fdatasync`, then one SQLite transaction inserting every `participation` row of the group with its `receipt_stamp`, then replies to each request. The receipt is issued only after both are durable. A reply is never sent for a submit whose `SubmitPermit::may_commit()` was false at the moment the group started; such a submit gets the closed-session message and nothing is spooled.
8. **Spool recovery protocol (P9.2); settled, written into the plan by M6.1.** The spool does not say who voted, so replay cannot ask "does this ballot have a participation row". It works by counts and idempotency instead. (a) On replay every spool record whose `inclusion_hash` is not yet in `ballots.db` is moved there; a record already there is dropped (the hash is `UNIQUE`). Order is shuffled (decision 10). (b) Per session, `P` = participation rows, `B` = ballots after replay. A crash between the spool fsync and the participation commit leaves `B > P`; the difference `D = B - P` is the number of unreceipted ballots, written to one audit entry (`spool_replayed`, counts only). (c) Such a voter never got a receipt, so the browser retries with the same code. A retry whose `inclusion_hash` already exists, from a voter with **no** participation row, is accepted only while `D > 0` for that session: the writer inserts the participation row and returns the receipt without a second ballot, and `D` falls by one. A retry from a voter who already has a participation row returns the same receipt (decision 9). A retry with a different code from a voter with a participation row is "already voted" and spools nothing. (d) At close, `D > 0` fails reconciliation R1 and blocks publication (M7.2); the operator voids and re-runs, which is the existing remedy. This keeps the rule that a receipted ballot is never lost, and an unreceipted one is either completed by its owner or flagged; it never needs a voter-to-ballot link.
9. **Idempotent submit and the stamp.** `participation.receipt_stamp` is deterministic per `(voter_id, position_session_id)`, so a retry returns the identical stamp and the code the browser already holds. The stamp carries no time. **Settled:** the tasks and spec say "signed", but the Ed25519 signing key never lives on the server (plan 9.1, AGENTS.md invariants), so the stamp is a MAC: `receipt_stamp = hex(HMAC-SHA256(stamp_key, "evote/stamp/v1" || voter_id || position_session_id))`, with `stamp_key` 32 random bytes generated by the M3.3 open transaction and kept in `settings`. Only the server verifies stamps (M7.5 inclusion check); the offline Ed25519 key signs the evidence package (M7.3). Plan section 8 says so and wins over the spec's word "signed". A publicly verifiable stamp would need an offline signing step after close and is not part of M6.
10. **Batch writer** (plan 8, spec 8). Moves spooled ballots into `ballots.db` when at least 20 are waiting for the session, and always at close and at replay. A batch closes the current segment and opens the next one first, so submits keep landing in the new segment. The closed segment is read, shuffled with a CSPRNG (`getrandom`), inserted with random 16-byte ids in one `ballots.db` transaction, and only then deleted (unlink, then fsync of the directory). With fewer than 20 voters in total the ballots stay in the spool until close, which is intended. The WALs of both databases are checkpointed with `TRUNCATE` at close. **Settled:** one `fdatasync` per submit group plus `synchronous=FULL` on both databases, as designed; M8.1 measures it and only a failed budget reopens it.
11. **Ballot page content.** Stage 1: the position title, department, the nominee list and an explicit **Abstain** choice; one choice; a review step showing the choice in words; **Submit**. Nominees are listed in the order of `nominees.id` as stored, the same for everyone, with the ballot delay already applied (M5.3). The page carries no voter name, no turnout and no count. Stage 2 uses the approved list (M7.4), so M6.3 reads the candidate list through one store call that returns nominees for stage 1 and approved candidates for stage 2 once M7.4 exists. A voter outside the scope sees "not eligible for this position" and no form (plan 6.1).
12. **Receipt page.** Shows the inclusion code and the stamp as text and as a QR (a small vendored QR encoder, local, no network), a Save/Print hint and a note that the receipt proves inclusion, not the choice. The page and its script drop the code and the sealed bytes from memory and `sessionStorage` after display. Nothing about the choice is rendered.
13. **Auto-lock.** After the receipt is shown the voter session ends on the server (M4 decision 16, M5 decision 15 left this for M6.4): the device credential cookie stays, the voter session is destroyed in the same request that returns the receipt, and the page locks itself a few seconds later and redirects to `/vote/unlock`. A reload after submit cannot reach `/vote`; the voter unlocks again at the next session. The receipt is therefore shown once on the page that submitted; a retry with the same code (decision 9) re-renders it.
14. **Back-pressure.** The submit channel to the writer is bounded. When it is full, or the group wait exceeds 1 s, the handler answers 503 with `Retry-After` (1 to 3 s, jittered) and the browser retries with the same code. The unlock hashing semaphore from M4 decision 9 is separate. The load figures belong to M8.1; M6 only has to be correct under pressure.
15. **Void and replay.** A voided session keeps its spool, participation and ballot records flagged (M5 decision 7); a suspended session accepts no submit, and at the next start the replay step (decision 8) runs in the slot M5.4 reserved (after suspend, before the listener binds). Submits that were durable before the crash are completed there; none is lost.
16. **Secrecy rules for tests.** Tests insert only invented voters and keys. A shared helper `assert_no_voter_ballot_link` scans the spool bytes, both databases (including `-wal` and `-shm`), the audit log and the captured log output for voter ids, license numbers, inclusion codes and plaintext choices; M6.8 uses it, and so do the earlier tasks as they land.

- [x] M6.0 Foundations (new; no voter-visible behavior)
  - [x] The M3.3 open transaction generates `stamp_key` (decision 9) with `getrandom`, stores it in `settings` as `stamp_key_<election id>` and never logs it; the stamp function already exists in `election-core::ballot` (written in M6.2) next to the inclusion hash
  - [x] Migration `0006_voting.sql`: index `participation_by_session` only. `receipt_stamp` stays `NOT NULL` text, validated in code (SQLite cannot add a `CHECK` to an existing table without rebuilding an append-only one); the table keeps no timestamp, no sequence and no rowid
  - [x] `store`: `ParticipationEntry` and `ParticipationOutcome`; `Store::record_participation` (one writer command, one transaction per group, idempotent, a retry returns the same stamp and `newly_recorded = false`); `participation_count(session)`, `ballot_count(session)` through a read-only `ballots.db` pool; every command returns typed errors and none logs a payload
  - [x] Tests (`session_tests.rs`): one stamp key per election and not in the audit log; participation recorded once and a retry returns the same stamp; an unknown session rolls the whole group back; the table keeps exactly three columns, is `WITHOUT ROWID` and has the new index
  - [x] Run `./scripts/in-rust-container.sh ./scripts/check.sh`
- [x] M6.1 Write the spool, commit and replay protocol into P9.2 and pass a secrecy review; blocks M6.4 to M6.6
  - [x] Write decisions 6 to 10 into plan section 9.2 (record format, fsync points, replay by counts, the `D` rule, shuffle and delete), with a table of every crash point and what the voter and the operator see; plan section 8 gains the stamp bullet (decision 9)
  - [x] Written review in plan 9.2 answering: can a reader of the spool, the two databases, the WALs, the logs or the backups pair a voter with a ballot, by content, by order or by file position; what a root user on the machine during the event learns (plan 8, residual risk)
  - [x] Sign-off of that review, recorded in plan 9.2 (2026-12-06): segment order accepted as is, per-group `fdatasync` accepted and left to the M8.1 measurement
- [x] M6.2 Vendored sealing library; fixed-size padded payload; interop test with `crypto_box`
  - [x] Vendor the library per decision 1 under `crates/web-assets/assets/` (`nacl-fast.min.js` unmodified, `blake2b.js` built from the unmodified `blakejs` sources by `crates/web-assets/vendor/build-blake2b.sh`); versions, SHA-256 and licences in `assets/README.md` and `vendor/licenses/`; embedded through `web-assets`
  - [x] `assets/seal.js`: build the 256-byte plaintext (decision 2), seal to the election key, hex encode; no inline script; fails closed without `getRandomValues`
  - [x] `election-core::ballot`: plaintext encode and decode, the choice type, the inclusion hash (decision 3); property tests for the round trip, the fixed length and rejection of a wrong version or length
  - [x] Interop test `crates/server/tests/seal_interop.rs`: opens a committed fixture sealed by the vendored JS (invented keys, made by `crates/web-assets/vendor/make-seal-fixture.js`) with `crypto_box`, and decodes it with `election-core::ballot`; also a Rust-seal and Rust-open round trip; every payload is 304 bytes
  - [x] `crypto_box` (feature `seal`) added to `[workspace.dependencies]`, as a dev-dependency of `server` only until the tally arrives in M7.1; `hmac` 0.12 added for the receipt stamp (no hand-written crypto)
  - [x] Refresh `Cargo.lock` once (`cargo build -p server --tests` without `--locked`; `crypto_box` and `hmac` are new direct dependencies, and CI uses `--locked`), then run `./scripts/in-rust-container.sh ./scripts/check.sh` including `cargo deny`
- [ ] M6.3 Ballot page: choose or abstain, review, submit
  - [x] `GET /vote/ballot`: behind the unlock guard and the ballot delay; shows the page of decision 11 for the voter's bound session; "not eligible" for an out-of-scope voter; "No position is open" and the paused state as M5.3 does
  - [x] Script `ballot.js`: choose, review, generate and keep the inclusion code (decision 3), seal (M6.2), `POST /vote/submit`, handle 200, 409, 403, 503 (retry with `Retry-After` and the same code); the countdown shown from the public state; works with no inline script and a strict CSP
  - [x] The M5.3 placeholder link on `/vote` points here
  - [x] Tests: needs the unlock; the nominee list matches the position; an out-of-scope voter gets no form; the page contains no voter data and no count; `Cache-Control: no-store`
- [x] M6.4 Eligibility check, spool with fsync, participation and MAC receipt stamp, group commit
  - [x] `POST /vote/submit` per decisions 4 and 5; `SubmitPermit` held until the group commit finishes; the response for a refused permit is the closed-session message
  - [x] Spool writer and the group commit of decision 7, inside the one `store` writer task; participation insert and stamp (decision 9); the receipt is returned only after both are durable
  - [x] Voter session ends and locks after the receipt (decision 13)
  - [x] Tests: in-scope voter gets a receipt and a participation row; out-of-scope, revoked or locked device, closed, voided and suspended sessions are refused and write nothing; a submit admitted before zero finishes inside the 10 s grace and one after is refused; the spool holds no voter data (decision 16); a failed `fdatasync` returns 503 and issues no receipt
- [x] M6.5 Idempotent submit; "already voted"; 503 with Retry-After
  - [x] Same code twice returns the same receipt and creates one spool record and one participation row; a different code from a voter with participation gets "already voted" and nothing is spooled
  - [x] Recovered retry rule of decision 8(c): only complete an unreceipted ballot when `D > 0`; refuse it when `D = 0` (M6.6 replay/counts)
  - [x] Bounded channel and the 503 of decision 14; the browser retry reuses the code
  - [x] Tests: repeated and concurrent submits yield one ballot and one participation; 200 parallel submits from distinct voters all succeed or get 503, never both a refusal and a row; a retry after a simulated crash (decision 8) completes with `D` falling by one; a retry from a voter without participation when `D = 0` is refused
- [ ] M6.6 Batch writer: shuffled, at 20 or more and at close; WAL checkpoint
  - [ ] The batch writer of decision 10 and the spool replay (decision 15) in the slot M5.4 reserved, replacing the empty `replay_spool`
  - [ ] Close sequence: after the permits drain, the final batch runs, both WALs are checkpointed with `TRUNCATE`, one audit entry with the ballot and participation counts (no per-voter detail)
  - [ ] Tests: no insert below 20 until close; at 20 or more the batch is shuffled (a fixed seed in the test hook shows order differs from submit order); the spool is truncated only after the ballot commit; a kill between spool and participation leaves `D > 0` and the audit entry says so; a kill mid-batch loses nothing and creates no duplicate (`inclusion_hash` is unique)
- [ ] M6.7 Receipt as text and QR; auto-lock
  - [ ] Receipt page of decision 12 with the vendored QR encoder (local, no network); Save and Print hints; the page clears the code and payload from memory and `sessionStorage`
  - [ ] Lock timer: a few seconds after display the page redirects to `/vote/unlock`; reload after submit cannot show `/vote` (decision 13)
  - [ ] Tests: the receipt text and QR carry the code and stamp and nothing about the choice; the unlock is required again after submit; the QR decodes to the same text
- [ ] M6.8 Secrecy and fault tests: files, WALs, spool, logs; kill mid-submit; full disk
  - [ ] `assert_no_voter_ballot_link` over a full session of invented voters: spool bytes, `main.db`, `ballots.db` and their `-wal` and `-shm`, the audit log and the captured logs hold no voter id, license number, inclusion code or plaintext choice next to a ballot; participation and ballot rows carry no time or sequence; ballot row order is not submit order
  - [ ] Kill mid-submit at every crash point of the M6.1 table and restart: receipted ballots all present, no duplicates, `D` correct
  - [ ] Full disk (small tmpfs) on the spool and on `ballots.db`: a clean 503, no receipt, no half record, recovery after space is freed
  - [ ] Checkpoint test (`voting_checkpoint`, end to end through the router with the manual clock): section and national positions, a mix of eligible and out-of-scope voters, repeated submits, a crash and restart, close and drain; counts reconcile (participation = ballots + 0 unreceipted, spool empty) and the secrecy scan is clean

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
