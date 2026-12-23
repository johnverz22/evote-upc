# Election App – Software Implementation Plan

Sub-plan of the Portable Election System design specification. It covers only the software: modules, rules, data model, build order and protection of the deployed code. Network, venue and hardware are in the main spec. Where the two disagree, this plan wins. Nothing is built yet.

## 0. Changes decided 2026-12-23

These override the sections below until those are rewritten. Details: `react-migration-plan.md`. The code does not yet do all of this; see `react-migration-tasks.md`.

| Sections | Change |
| --- | --- |
| 1, 10, 11 | React frontend and JSON API replace `htmx` pages. Frontend source may be readable; the Rust backend ships as a binary. Venue server is usually Windows x86-64 |
| 2, 2.1 | Operator signs in with username and password, on the server laptop only by default. First account is created on a first-run screen. Typed reasons only for void, vacate and roll corrections; every action is still audited |
| 8, 9.1 | One server-made ballot key per position session; private key deleted when the count is saved. No signing keys, key import or passphrases |
| 8 | Receipt is the inclusion code only; no participation stamp. The operator verifies on the server laptop that a ballot was counted |
| 12 (M7) | Backups and restore removed for now. Evidence export is unsigned |

## 1. Decisions

| Topic | Decision |
| --- | --- |
| Mode | Local and offline first. No hosted deployment yet |
| Operator | One person does everything: setup, roll, session control, approvals, publishing |
| Stack | Rust workspace: `axum`, `sqlx` (SQLite), server-rendered pages with `htmx`. One binary |
| Event scope | National (all districts), district (all its sections) or section (one section) |
| Position scope | Each position is national, district or section, within the event's scope. Only voters inside the position's scope vote on it |
| Roll | The reception's reference list, loaded from an Excel/CSV template or entered through a form. A voter cannot register a phone without a roll entry |
| Voter fields | First name, middle name (optional), last name, license number, birthdate, sex, district, section, license level (optional) |
| Voter registration | Voters do not self-register. They match against the roll, confirm their record, set a PIN, and receive a phone credential |
| Credential | Bound to one voter and one election event. Valid for all sessions of that event and useless for any other |
| Nominees | A roll voter or an outside person entered by name. A rule override needs a reason; an outside nominee may have an optional note |
| Stage 1 rule | Elected when the top nominee has 2/3 of all registered voters in the position's scope. Abstentions and non-voters stay in the base |
| Vacancy | A vacated position becomes a new position that is voted on again |
| License levels | Managed on a page by the operator |
| Code protection | Release binary is stripped, assets are embedded, no secrets inside (section 11) |

## 2. The operator

One signed-in person holds all duties. The app compensates for the missing separation:

- **Second factor for sensitive actions: deferred.** TOTP and fresh-code step-up are not built. Operators sign in with username and password. Voiding a session, vacating a result, deciding a tie, disqualifying a top-three nominee, overriding nominee eligibility, acknowledging R4 flags, and continuing without backup media require a typed reason and an audit entry. Routine actions such as opening, closing, extending or resuming sessions, corrections, enrollment approval, device revocation and counting are audited with fixed action wording.
- **Everything is audited.** Sensitive decisions retain typed reasons; routine actions retain an audit entry without asking the operator to write a reason.
- **Keys stay off the server.** The tally private key and signing key live on the operator's USB stick and are loaded into memory only to sign or tally.
- **No voter self-service.** Voters cannot revoke or re-enroll a phone. Only the operator can.

### 2.1 Operator account and session

- **First account.** A one-time offline command, `server operator-init`, creates the only operator before the first start. It prompts for a username and password (stored as an Argon2id hash) and writes an audit entry. It creates and shows no TOTP secret while TOTP is deferred. It refuses to run if an `operator` row exists. There is no web route for creating or resetting the operator; a reset is a deliberate offline command run on the host.
- **Session.** A random 256-bit session ID in an HttpOnly, SameSite=Strict cookie; only its hash is stored. Idle timeout 15 minutes, absolute cap 4 hours. The ID is replaced at sign-in. All operator sessions end when the server restarts.
- **Fresh TOTP (deferred).** Not built for now. Design to restore: a code verified within the last 60 seconds, valid for one sensitive action only, the session ID replaced after each step-up, and a time step that was already used rejected, with the last accepted step kept durably so the rule holds across a restart. Migration 0005 made `operator.totp_secret` nullable (an existing secret is left in place, new accounts get none) and removed the `last_totp_step` settings row; restoring TOTP needs a new migration for that row and for creating the secret in `operator-init`. There is no lockout or delay after failed sign-ins.

## 3. Domain model

### 3.1 Reference data

- **Districts** and **sections** (a section belongs to one district). They come from the roll import or are added by hand.
- **License levels**: an ordered list (lowest to highest) kept on a management page. The operator adds, renames, reorders and removes levels. A level in use by a voter or position cannot be removed.

### 3.2 Election event

- Fields: name, date, scope (`national`, `district` plus the district, or `section` plus the section), status.
- Status: `draft` → `registration` → `open` → `closed`.
- During `draft` and `registration` the roll can be changed freely, and in `registration` phones are credentialed. Opening the election freezes the roll and records its hash. After that the roll changes only through approved corrections (section 4.4), and no new phone can enroll: enrollment closes at open, so a phone enrolled later could vote without being counted in `R`. Opening is refused when no voter has an active device or when any enrollment is still waiting for approval.
- When the election opens, each position's **registered voters** are counted once and stored: the roll voters inside the position's scope who have enrolled an active device. Roll voters who never enrolled a phone are not counted. That count is `R` for the position. The roll hash still covers the whole roll.

### 3.3 Position and scope

- Fields: title (the department is part of the title, for example "Youth, President"), scope, order, default duration for each stage, and nominee rules.
- **Scope** is `national`, `district` plus a district, or `section` plus a section. It must lie inside the event's scope. A section position such as "Section 4 Presbyter" is voted on only by roll voters whose section is Section 4, and `R` counts only them. A district position is voted on by that district's voters.
- **Nominee rules** (all optional, advisory): minimum license level (empty means a license is not required), minimum and maximum age as of the election date, and sex (any, female only or male only). A position may be for ladies only, for example.
- One seat. A second seat is a second position.

### 3.4 Nominees

- A nominee is either a **roll voter** or an **outside person** entered by name, for example a non-licensed minister standing for a ministry office. Outside nominees have a name, an optional note and no roll record.
- For a roll voter, the app computes qualification from the rules and shows the reason. For an outside person, the rules are not computed.
- The operator can nominate anyone. If a roll voter does not meet the rules, or the nominee is an outside person, the operator types a reason and the app stores it as an exception in the audit log.
- Nominees do not have to belong to the position's scope.
- Only roll voters inside the position's scope vote. Outside nominees never vote.

### 3.5 Vacancy

During an open election the operator can vacate an elected position.

- The original keeps its result, marked `vacated`, with who held it, the date and the reason.
- The app creates a **new position** linked to the original: same scope and rules, title with a round number ("Youth President, round 2"), status `ready`.
- The previous holder is excluded from the new nominee list by default, and the operator can allow them.
- The new position runs like any other and uses `R` from the frozen roll.
- A position can be vacated more than once. Each round is a new linked position.

## 4. Voter roll (reception reference)

### 4.1 Excel template

The app generates the template. Columns:

| Column | Required | Notes |
| --- | --- | --- |
| first_name | yes | |
| middle_name | no | |
| last_name | yes | |
| license_number | yes | Unique across the roll |
| birth_date | yes | ISO date, `YYYY-MM-DD` |
| sex | yes | `M` or `F` |
| district | yes | Must exist, or is created on import after confirmation |
| section | yes | Must belong to the district |
| license_level | no | Must be in the managed list; empty means unlicensed |

The operator imports Excel workbooks using these columns. Reading uses `calamine`, and the template is written with `rust_xlsxwriter`.

### 4.2 Import flow

1. Upload the file.
2. The app validates every row and shows a preview of new, changed, unchanged and rejected rows, with a reason for each rejection.
3. The operator commits. The import is one atomic transaction, so a failed commit changes nothing.
4. A repeated license number updates the existing voter only if the operator chose "update matches"; otherwise the row is rejected.
5. The roll exports back to the same template.

### 4.3 Reception form

A form with the same fields and the same validation adds or edits one voter. The reception uses it for people missing from the file. It works during `draft` and `registration` only. A voter added here can register a phone immediately.

### 4.4 Voter-reported corrections

- A voter who finds an error in their record can edit it while confirming it during enrollment.
- The edit is saved as a **pending correction** beside the roll value and changes nothing until the operator approves or rejects it. Both decisions are audited. The operator sees a queue with old value, new value and voter.
- Until approved, qualification, scope and counts use the roll value.
- Corrections to license number and birthdate are marked high risk, since they are the identity pair.
- After the election opens, an approved correction to district or section does not change who may vote or any position's `R`. Those were fixed at opening. The queue warns the operator.
- Corrections are kept as an append-only history.

## 5. Enrollment and credential

### 5.1 Flow

1. The voter opens the voting site on their phone.
2. **Match.** The voter enters license number and birthdate. The server compares them against the roll. Any mismatch gives one generic message.
3. **Confirm.** The app shows the preloaded record (name, district, section). The voter confirms it or edits it, which creates a pending correction.
4. **PIN.** The voter chooses a 4 digit PIN. Obvious PINs are rejected.
5. **Credential.** The server creates a device record and gives the phone its credential. It works for every session of this election.

### 5.2 Protections

- The match step is rate limited per IP (10 failures in 10 min, 10 min cool-off), per normalized license hash (5 in 15 min, 15 min cool-off; keyed by input hash whether or not the license exists, so there is no existence oracle), and globally (100 in 60 s, 60 s cool-off). PIN verification is rate limited per device (5 consecutive wrong PINs lock the device until cleared), per voter (10 in 15 min, 15 min cool-off), per IP (20 in 10 min, 10 min cool-off), and globally (200 in 60 s, 60 s cool-off). Only failures count; successes clear nothing. Limiters are bounded in memory (20,000 keys, failing closed at capacity) and return `429` with `Retry-After` and one generic message.
- After a successful match, the server issues a single-use, 15-minute-idle random 256-bit enrollment ticket in an `HttpOnly`, `SameSite=Strict` cookie (only its hash is held in memory). Staged edits and the chosen PIN hash live in the ticket until the PIN step commits everything in one writer transaction.
- The PIN is hashed with Argon2id (`Argon2::default()`, bounded to `min(cores, 4)` concurrent `spawn_blocking` operations; waits over 3 s return `503` with `Retry-After`). A 4-digit PIN has 10,000 values, so the hash alone protects nothing offline; the lockout and rate limits are the real control. Five consecutive wrong PINs set `locked_at` and write an audit entry in the same transaction; a locked device never reaches the hasher, and only one verification runs per device at a time.
- One live device per voter (`active` and `pending_approval` both count). A second attempt for an enrolled voter is refused with "see the operator" at match time and again inside the commit transaction. The operator can revoke the old device (terminal) so the voter can enroll again.
- The device credential is a 256-bit random secret in an `HttpOnly`, `SameSite=Strict` cookie (SHA-256 stored in `devices`), valid only while its election is `registration` or `open` and for at most 14 days after `enrolled_at`, checked on every voter request.
- **Weak spot, stated:** anyone who knows another voter's license number and birthdate could enroll first. The operator sees an enrollment list (time, device label, status) and can revoke any entry. An optional setting, "approve enrollments", keeps a new credential inactive until the operator approves it. It is off by default.
- Voters unlock with the PIN at every session. The credential alone is never enough.

### 5.3 Credential design

The credential is a record of `(election_id, voter_id, device_key)`.

- **Now (local):** a random 256-bit device secret in a server-set cookie. Only its hash is stored.
- **Abstraction:** a `CredentialStore` trait hides where the secret lives, so another carrier can be added without changing enrollment or voting.
- **Why storage cannot be shared between hosts:** cookies, localStorage and IndexedDB are tied to the site address, so a phone enrolled on an online host would not carry its credential to a local one.
- **Later options (not built now):**
  1. Use one hostname online and at the venue, with the venue DNS pointing the name at the local server. The phone then sees one site and the cookie works in both. This needs a domain and HTTPS.
  2. A portable signed token that any server holding the election public key can verify, which the voter scans or pastes on a new host. It is more work, and the PIN check must then be verifiable anywhere.
- Either way the `election_id` is part of the credential, and the server rejects it for any other event.

## 6. Election rules

### 6.1 Stage 1 (nomination vote)

- A voter in the position's scope chooses one nominee or abstains. Voters outside the scope see "not eligible for this position" and cannot submit.
- `R` is the position's registered voters, meaning enrolled roll voters in its scope, including those who abstain or do not vote.
- A nominee is elected at stage 1 when `3 × N ≥ 2 × R`, with `N` the nominee's votes, in integer arithmetic.
- Abstentions and invalid ballots appear in the result and stay in `R`.
- **Consequence:** a stage 1 win needs high turnout. If turnout is below 2/3, no nominee can reach it, and the position goes to stage 2.

### 6.2 Top-3 review (manual)

- The app ranks nominees by stage 1 votes and proposes the top 3.
- A tie for 3rd place is decided by the operator. The operator may disqualify a candidate with a written reason and choose a replacement from the next rank.
- The list is signed and frozen. With fewer than 3 nominees, all advance.
- If no nominee received a vote, the app cannot rank, and the operator voids and re-runs.

### 6.3 Stage 2 (election)

- Voters in scope choose one approved candidate or abstain. The most votes wins. A tie for first is decided by the operator with a recorded reason.
- If every ballot abstains, the operator voids and re-runs.

### 6.4 Unopposed and empty positions

- Exactly one nominee: that person wins by default, no session runs, and the audit log records it.
- No nominee: the position cannot run until one is added.

### 6.5 Pure rules crate

All of section 6, plus nominee qualification and vacancy, lives in `election-core` with no I/O. It is tested with `proptest` (the 2/3 boundary with abstainers in `R`, ties, scope filtering, vacancy chains).

## 7. Session controller

One operator console controls everything.

### 7.1 Position order

The operator orders the positions before the election opens, and may reorder or add positions while it runs. Vacancies add positions automatically. The console shows each position's state, scope and `R`.

### 7.2 Running a session

1. The operator selects the next position and presses **Start**.
2. The start dialog shows the stage and the duration pre-filled from the position's default. The operator sets the system-wide default on the admin settings page (initially 60 seconds); a position may override it. The operator can edit it for this session.
3. The session opens. Phones are notified by push (SSE), with jittered polling as a fallback (section 7.6). A voter who unlocks with the PIN gets the ballot link at once.
4. A countdown runs on the server's monotonic clock, held in memory only. At zero, or on **Close now**, new submits are refused at once and the session drains for at most 10 seconds: submits admitted before the deadline may finish committing, and the session closes when they finish or the grace ends. The operator can add 30 seconds from the console; the action is audited without a typed reason. Extend is refused after the deadline, while draining and while suspended. Durations are 10 to 3,600 seconds.
5. At close, reconciliation runs, then the tally is counted and released automatically. R1-R3 failures block counting; R4 flags require a reasoned acknowledgement before release. A stage-two tie requires a signed reasoned decision. No-vote tallies require voiding and rerunning.
6. A stage 2 session follows the same loop after top-3 review.

### 7.3 Sequential rule, enforced by the server

- Only one session is open at a time.
- **Start** is disabled for a position while another has an unfinished session: open, closed and awaiting a decision, awaiting top-3 review, or awaiting stage 2. A position is finished when it is `elected` or `voided`. Start is also refused unless the election is `open`, the start-up gate allows it (section 7.6) and the position has at least two nominees.
- A `ready` position with exactly one nominee cannot start. The operator elects it by default (section 6.4); the position becomes `elected`, with the nominee and the reason "unopposed" recorded and one audit entry. Between M5 and the result flow of M7, a closed position stays unfinished and the operator moves on by voiding.
- A voided position returns to `ready` and may be started again later.

### 7.4 Position states

`draft` → `ready` → `s1_open` → `s1_closed` → (`elected`, or `top3_review` → `s2_ready` → `s2_open` → `s2_closed` → `elected`). From any state the operator can void (reason), which returns the position to `ready`. From `elected` the operator can vacate (section 3.5). The states are an enum in `election-core`, so illegal transitions do not compile. They are stored as `draft`, `ready`, `s1_open`, `s1_closed`, `top3_review`, `s2_ready`, `s2_open`, `s2_closed`, `elected` and `vacated`.

**Void** is offered from every unfinished state and from a suspended session, not from `elected` (a recorded result changes only by vacating). The session row is marked voided with its reason, the position returns to `ready`, and the spool, participation and ballot records of that session are kept and flagged. Voiding a stage 2 session returns the position to `ready`, so the rerun starts at stage 1.

### 7.5 Interruptions

If the server restarts mid-session, then before it accepts connections it replays the spool (from M6) and marks every open session `suspended`, with one audit entry; a session already suspended is not logged again. A clean stop and a crash take the same path. A suspended session accepts nothing, shows as paused to voters, and still blocks other starts and closing the election. The operator can **resume** it for a chosen duration or void it; both actions are audited, and void still needs a reason. Close now and Extend are refused. Voters unlock again, because unlock sessions are in memory. A receipt is issued only after the data is durable, so no receipted ballot is lost.

### 7.6 Start-up checks and the clock

- **At process start**, before the server listens: database integrity (`integrity_check` on both files, `foreign_key_check` on `main.db`) and the audit chain. A failure stops the start and names the check.
- **In the app**, three checks gate starting or resuming a session: the server's UTC time is not earlier than the last audit entry (checked live each time); the operator has confirmed the displayed UTC time once since the process started; and backup media is present, meaning the directory in `EVOTE_BACKUP_DIR` exists and accepts a test file. Missing backup media can be overridden with a typed reason and an audit entry until the next restart.
- **While running**, a one-second check compares wall-clock and monotonic advance; a difference over 2 seconds is logged as a clock jump (at most one entry a minute) and shown on the console. It never changes a deadline.

### 7.7 Live state

One public state value with a version number (phase, position title, scope in words, stage, remaining time) drives the voter notice, the venue display and the console. It carries no `R`, turnout, nominee or voter data, so it needs no login. `GET /session/events` streams it over SSE (at most 1,500 streams; beyond that, 503 with `Retry-After`) and `GET /session/state` returns the same body for polling. Phones that lose the stream poll every 5 to 15 seconds at random. A voter can unlock only while a session is open, and the unlock works only for that session: when it closes, is voided or is suspended, the voter unlocks again at the next one.

## 8. Voting and secrecy

- The browser seals each choice to the election public key before it leaves the phone, using a vendored library that works over plain HTTP. The server never sees a choice in the clear.
- Submit is idempotent: the browser sends a random 128-bit inclusion code, and a retry with the same code returns the same receipt.
- `participation` is unique per `(voter_id, position_session_id)`. Eligibility is checked server-side: the voter is a roll voter inside the position's scope, with an active device.
- Participation and ballots live in two separate SQLite files that never reference each other. Ballot rows have a random ID, no timestamp and no voter reference. Participation rows carry no timestamp.
- Writes go through one writer: the sealed ballot is appended to a durable spool, then the participation row and receipt are committed, and a batch writer moves ballots into the ballots file in shuffled order once at least 20 are waiting and always at close.
- At close the ballot list is sorted by hash before decryption. Payloads that do not decrypt to a valid choice are counted as invalid.
- The tally private key is loaded from the operator's USB stick only to tally.
- **No live candidate counts.** During a session the console and the venue display show turnout only. Candidate counts first exist when the operator tallies after close and are released automatically after required checks and decisions. A live count would reveal each voter's choice to anyone who knows who just voted, and early counts could sway voters still in the queue; the shuffled batches of 20 or more exist to prevent the first. Decided 2026-12-06 (live-results issue, option B). An operator-only live view would need the tally key on the server during voting and is not adopted.
- Triggers reject UPDATE and DELETE on participation, ballots and the audit log. The audit log is hash-chained, and every session produces a signed evidence package (sorted ballot hashes, Merkle root, counts, anonymous tally, `R`, the approved list, the audit slice, the signature).
- Reconciliation at every close: participation count equals ballots committed and receipts issued, the spool is empty, the Merkle root and hash chain verify, and every participant is a roll voter inside the position's scope with an active device. R1-R3 failure blocks tallying; R4 flags block release until acknowledged with a reason.
- **Receipt stamp.** The stamp in `participation.receipt_stamp` is `HMAC-SHA256(stamp_key, "evote/stamp/v1" || voter_id || position_session_id)`. `stamp_key` is 32 random bytes made when the election opens and kept in `settings`; it is not the signing key, which never lives on the server (section 9.1). The server alone verifies stamps. The offline Ed25519 key signs the evidence package. This wins over the specification's word "signed".
- The app records its own binary hash in the audit log at start.

## 9. Data model

SQLite, in `main.db` unless noted.

| Table | Columns |
| --- | --- |
| `districts` | id, name |
| `sections` | id, district_id, name |
| `license_levels` | id, name, rank |
| `elections` | id, name, date, public_key, status, scope_kind, scope_district_id, scope_section_id, roll_hash |
| `voters` | id, election_id, first_name, middle_name, last_name, license_number (unique per election), birth_date, sex, district_id, section_id, license_level_id (nullable) |
| `voter_corrections` | id, voter_id, field, old_value, new_value, status, decided_at. Append-only |
| `positions` | id, election_id, title, sort_order, scope_kind, scope_district_id, scope_section_id, min_license_rank (nullable), min_age, max_age, sex_rule, s1_seconds, s2_seconds, state, registered_count (R), vacated_from_id, round |
| `vacancies` | id, position_id, holder_nominee_id, reason, created_at |
| `nominees` | id, position_id, voter_id (nullable), display_name, outside_person, qualified, qualification_reason, exception_reason |
| `devices` | id, election_id, voter_id, token_hash, pin_hash, failed_attempts, locked_at, enrolled_at, status (`active`, `pending_approval`, `revoked`), revoked_reason |
| `position_sessions` | id, position_id, stage, opened_at, deadline, closed_at, duration_seconds, extended_seconds, voided_at, void_reason |
| `participation` | voter_id, position_session_id, receipt_stamp. UNIQUE(voter_id, position_session_id). No timestamp |
| `approvals` | position_session_id, approved_list, tie_decisions, reasons, signature |
| `tallies` | position_session_id, counts, invalid_count, merkle_root, signature, published_at |
| `evidence_packages` | position_session_id, package. Write-once, one signed package per session (M7) |
| `audit_log` | id, at, actor, action, detail, prev_hash, hash. `at` is covered by the hash. No per-voter voting events |
| `operator` | id, username, password_hash, totp_secret (nullable; unused while TOTP is deferred) |
| `settings` | key, value. Includes default stage durations and "approve enrollments" |
| `ballots` (in `ballots.db`) | id (random), position_session_id, sealed_payload, inclusion_hash. No timestamp, sequence or voter |

### 9.1 Keys

An offline operator command generates the election key pair and the signing key, writes the private keys encrypted to the operator's USB stick, and the server imports only the public keys.

- **Encryption format.** Private keys are written as `age` files encrypted with a passphrase (scrypt), using an established crate. No format or key derivation is hand-rolled. The scrypt work factor is one documented constant, and a test decrypts a committed fixture made from invented keys.
- **Files.** `election.key.age` and `signing.key.age` on the USB stick; public keys and their fingerprints as plain files that the server imports.
- **Key types.** X25519 for the election key pair and Ed25519 for the signing key.
- **Passphrase entry.** A terminal prompt in the offline command only, never an argument or environment variable.
- **Signing and backup keys.** The server also imports the Ed25519 signing public key and an `age` X25519 backup recipient (public). The backup identity is written like the other private keys, as `backup.key.age` on the USB stick.
- **Use at tally and signing.** The operator types the passphrase on the console (loopback only until HTTPS) when tallying or signing a top-3 approval. Keys are decrypted into zeroized memory, checked against the imported public keys, used, and dropped in the same request. They are never stored, logged or held in application state (M7 decision 3).

### 9.2 Spool recovery

The spool is written before participation commits, so replay after a crash must tell whether the matching participation row was saved without the spool linking a voter to a ballot. It does this with counts and idempotency, never with a stored link.

**Spool.** Segment files `spool/session-<id>/<n>.seg` under `EVOTE_DATA_DIR`, outside both SQLite files. A record is a length, a CRC-32, then `position_session_id` (8 bytes), `inclusion_hash` (32) and the sealed payload (304). No voter id, device id, cookie, IP, timestamp or sequence number is written. Only the single writer task appends. Durable means `write` then `fdatasync`; the directory is synced when a segment is created or deleted. A torn record at the end of a segment (bad length or CRC) is ignored: its submit was never answered, because the receipt follows the fsync.

**Submit.** One group of submits at a time: append every record, one `fdatasync`, then one `main.db` transaction inserting each `participation` row with its `receipt_stamp`, then the replies. A submit whose permit may no longer commit is refused before the group starts and spools nothing.

**Batch.** When at least 20 ballots of a session are waiting, and always at close and at replay, the writer closes the current segment and opens the next. It reads the closed segment, shuffles the records with a CSPRNG, inserts them into `ballots.db` with random 16-byte ids in one transaction, then deletes the segment. `inclusion_hash` is `UNIQUE`, so running a batch twice cannot duplicate a ballot.

**Close.** After a session's permits have drained and it is closed, the writer runs the final batch, writes one audit entry (`session_ballots_committed`) with `P`, `B` and `D`, and checkpoints both write-ahead logs with `TRUNCATE`. If that fails, the ballots stay in the spool: the controller retries on its next tick, and replay covers a crash.

**Replay** (before the listener binds, after sessions are suspended, section 7.5). Every record whose `inclusion_hash` is not in `ballots.db` is moved there by a batch; records already there are dropped. Then, per session, `P` is the number of participation rows and `B` the number of ballots. `D = B - P` is the number of ballots with no receipt. One audit entry (`spool_replayed`) records the counts and nothing else.

**Retry rules.** The browser keeps its inclusion code and retries a submit it did not get a receipt for. (1) The hash is unknown: a normal submit. (2) The hash exists and this voter already has a participation row: return the same receipt (the stamp is a function of voter and session). (3) The hash exists, this voter has no participation row, and `D > 0` for the session: insert the participation row, return the receipt, create no ballot; `D` falls by one. (4) The hash exists, the voter has no row and `D = 0`: refuse; the code belongs to someone else's counted ballot. (5) A different code from a voter with a row: "already voted", nothing spooled. Rule 3 means a stranger who guessed a code could claim an orphan's slot; a code is 128 random bits and is never shown except on the voter's own receipt, so this is not a practical attack, and it is bounded by `D`.

**`D > 0` at close** fails reconciliation R1 and blocks publication; the operator voids and re-runs.

| Crash point | State on disk | Voter | Operator |
| --- | --- | --- | --- |
| Before the spool fsync | Nothing durable | No reply; retries; normal submit | Nothing |
| After the spool fsync, before participation commit | Ballot in spool, no row | No receipt; retries after resume; rule 3 | Replay reports `D > 0`; clears as voters retry |
| After participation commit, before the reply arrives | Row and spool record | Retries; rule 2 returns the same receipt | Nothing |
| After the receipt | Complete | Receipt | Nothing |
| Mid-batch | `ballots.db` transaction rolled back, segment intact | Unaffected | Replay re-runs the batch |
| After the batch commit, before the segment is deleted | Ballots and segment both present | Unaffected | Replay drops the records already present |
| Mid-delete | Segment gone or intact; never half-readable | Unaffected | Nothing |

**Secrecy review.** *Content:* the spool holds a hash, a sealed payload and a session id; `participation` holds voter, session and a stamp; `ballots` holds a random id, session, payload and hash. No table or file holds both a voter and anything of a ballot. The stamp is a MAC of voter and session; the inclusion code appears only on the voter's receipt. A receipt that shows both is the voter's own, and the inclusion check (M7.5) looks them up separately. *Order:* `participation` and `ballots` are `WITHOUT ROWID` with no time, so neither has an insertion order; `ballots` ids are random and batches are shuffled. Inside a live spool segment records are in submit order. Pairing them with voters needs a record of when each voter submitted, and none exists in the databases or the logs (logs carry no per-voter timing, section 8). *File position and WAL:* SQLite WAL frames and the spool are written in submit order, so a person with disk access during the event could correlate the write order of `main.db` pages with the spool. This is the residual risk in section 8 (root on the server during the event) and is reduced, not removed, by group commit (many submits per fsync and per transaction), the 20-ballot batch and the deletion of the segment after the batch. *Backups* are taken at session close (M7.7), after the batch and the WAL checkpoint, so they hold no live segment. **Decided (2026-12-06).** Segment record order is accepted as it is: a live segment keeps submit order, nothing is added to hide it, and the residual risk above stands (pairing needs a timing record that does not exist, and the batch shuffle and segment deletion remove the order from `ballots.db`). One `fdatasync` per submit group is accepted as designed; M8.1 measures submit p95 and the group size under the 1,000-voter load, and only a failed budget reopens this. Sign-off: 2026-12-06, project owner.

## 10. Architecture

### 10.1 Workspace

| Crate | Responsibility |
| --- | --- |
| `election-core` | Pure rules: stage machine, tally, qualification, scope filtering, top-3, vacancy, hash chain |
| `evidence-format` | Evidence package types, shared with the optional verifier |
| `roll` | Excel/CSV import and export, validation, preview |
| `store` | SQLite access, migrations, the single writer task, spool |
| `server` | `axum` routes, templates, SSE, auth, session controller |
| `web-assets` | Embedded CSS, JS, sealing library, templates |
| `verifier` | Optional standalone auditor |

### 10.2 Main routes

- **Operator** (password sign-in): election setup, districts and sections, license levels page, positions (scope and rules), nominees (roll voters and outside people), roll (import, reception form, export), corrections queue, enrollments list, console (start, close, extend, void, vacate), top-3 review, results and printing, audit log.
- **Voter**: match and confirm, PIN, session unlock, ballot, submit and receipt, published results and receipt check.
- **System**: SSE stream, connectivity probes, health.

### 10.3 Operator console

One page: the position list on the left with states, the active session in the middle (stage, countdown, turnout count, Close now, Extend), and the last audit events. Turnout is a count only, never choices.

## 11. Code protection

The deployed app should not ship readable source.

### 11.1 What the build does

- Rust compiles to a native binary. Release builds use:

```toml
[profile.release]
opt-level = 3
lto = "fat"
codegen-units = 1
panic = "abort"
strip = "symbols"
debug = false
```

- Builds use `--remap-path-prefix` so source paths and the build machine's user name are not embedded.
- Templates, CSS, JS and migrations are embedded in the binary (`rust-embed` or `include_str!`). Nothing readable sits beside it on disk.
- Only the binary and the data files are deployed: no source tree, no `Cargo.lock`, no build cache.
- JavaScript sent to phones is minified and holds presentation code and the sealing library only. All rules run on the server.

### 11.2 Limits

- A native binary can still be disassembled. Stripping and LTO raise the effort; they do not prevent it. Nothing secret goes in the binary: no keys, passwords or tokens. Keys stay on the operator's USB stick and in the database.
- Page HTML and JavaScript are always visible to the browser, so no private logic is placed there.
- Packers and encryption wrappers often trigger antivirus warnings, so they are not in the default plan.

### 11.3 Trust trade-off

A closed binary is harder for others to audit. To keep the election checkable:

- The app prints its binary hash at start and records it in the audit log and on the printed result.
- Evidence packages use an open, documented format, and the optional verifier recomputes the tally independently.
- An auditor who needs more can review the source under an agreement.

## 12. Build order and checkpoints

| Milestone | Work | Done when |
| --- | --- | --- |
| M0 Foundation | Workspace, migrations, CI, release profile, audit log and hash chain | A release build produces a stripped binary with embedded assets, and the audit chain verifies |
| M1 Rules | `election-core`: stage machine, decision rule with `R`, scope filtering, qualification, top-3, ties, vacancy | Property tests pass for the 2/3 boundary with abstainers in `R`, section and district scope, ties and vacancy chains |
| M2 Roll | Districts, sections, license-level page, Excel template, import preview and commit, reception form, export, freeze at open | A 1,000-row file imports atomically, bad rows show clear reasons, and a frozen roll rejects edits |
| M3 Setup | Event scope, positions with scope and rules, nominees including outside people, corrections queue, operator sign-in | National, district and section events, and a section position inside a national event, each compute the right `R` and nominee list |
| M4 Enrollment | Match, confirm, edit-as-correction, PIN, device record, credential, lockouts, revoke and re-enroll | A voter with a stale record enrolls, the correction waits for approval, and a credential from another election is refused |
| M5 Sessions | Console, timer, push, sequential rule, void, extend, suspend and resume, start-up checks, venue display | Two positions cannot be open at once, a session closes by itself at zero, and a killed server resumes cleanly |
| M6 Voting | Browser sealing, spool, participation, receipts, idempotent submit, scope check | Out-of-scope voters are refused, repeated submits yield one ballot, and no voter-to-ballot link is found in files or logs |
| M7 Results | Tally, top-3 review, stage 2, vacancy flow, reconciliation, evidence package, printed results, encrypted backup and restore | A full mock election with a vacancy and a section position produces a printable result and passes reconciliation |
| M8 Hardening | Load test (50 and 1,000 simulated voters), fault tests, secrecy review, dashboard, HTTPS switch, protected release build, rehearsal | The main spec's test plan passes on real phones |

## 13. Risks

| Risk | Handling |
| --- | --- |
| License number and birthdate are guessable | Rate limits, PIN, enrollment list with revoke, optional approval mode |
| 2/3 of all registered voters is hard to reach | Stated in 6.1. Positions with low turnout go to stage 2 |
| Voter corrections could change scope or qualification | Corrections apply only when approved, and scope and `R` are fixed at opening |
| Open nominations (outside people, rule exceptions) | Optional outside-person note; typed reason for a rule override; audit log |
| Single operator can act alone | Reasons for destructive decisions and rule overrides, audit log, keys on USB (TOTP deferred) |
| Closed binary reduces auditability | Binary hash recorded, open evidence format, verifier |
| Storage cannot be shared between hosts | Credential trait now, same-hostname plan later |

## 14. Assumptions

- Every roll voter has a license number, since it is half of the matching pair. The reception form requires one.
- Voters who never register a phone stay in `R` and simply cannot vote.
- The previous holder of a vacated position is excluded from the new round unless the operator allows them.
- Stage durations default to 60 seconds, configurable on the admin settings page, per position, and at start.
