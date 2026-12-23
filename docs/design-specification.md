# Portable Election System – Design Specification

> **2026-12-23:** UI stack, keys, signing, backups and receipts changed. Where this document differs, [the React migration plan](react-migration-plan.md) wins.

Dec 3, 2026 · @laura

## 1. Purpose and scope

A portable election system for a temporary venue: voters use their own phones over venue Wi-Fi, and one local server runs the application and its database. The internet is never required. The event has no fixed length and draws 50 to 1,000 voters.

The spec covers the voting process, stage rules, data model, and the controls for authentication, duplicate prevention, ballot secrecy, record integrity, backup and reconciliation. It also covers the network and load design.

**Fixed decisions**

| Topic | Decision |
| --- | --- |
| Event length | Open-ended. The server is powered on only while the reception or a voting session is running |
| Voters | 50 to 1,000, on their own phones (BYOD) |
| Data life | Single use. Results are printed after the event; no long-term archive is required |
| Database | SQLite in WAL mode with `synchronous=FULL`, split into two files (section 8) |
| Backend | Rust: `axum` and `sqlx` (section 12) |
| Transport | Plain HTTP by default, with a switch to HTTPS when a domain is available (section 13) |
| Voter login | Device credential plus a 4 digit PIN, after matching the roll with license number and birthdate |
| Registration | The roll comes from the reception's Excel or CSV list or its form and is frozen when the election opens. Voters match against it, confirm their record and set a PIN. Enrollment closes when the election opens, and only enrolled voters count in `R`. After opening, only approved corrections continue |
| Sessions | One position session open at a time; positions run in sequence |
| Load control | Client jitter, push updates and submit back-pressure. No admission queue (section 15) |
| Audit | Receipts and a per-session evidence package. A standalone verifier is an optional add-on |
| Operator | One person does setup, the roll, session control, approvals and result release, with an audit entry on sensitive actions |
| Scope | An event is national, district or section. Each position is also national, district or section, and only voters inside its scope vote on it |
| Stage 1 rule | Elected when the top nominee has 2/3 of all registered voters in the position's scope. Abstentions and non-voters stay in the base |
| Vacancy | A vacated position becomes a new position that is voted on again |

**Out of scope:** remote voting, multi-venue sync, government-grade certification, and a single ballot that carries several positions at once.

## 2. Roles

One person, the Operator, holds every duty: setup, the roll, session control, approvals and result release. This is a recorded exception to the usual separation of duties. Keys stay on the Operator's USB stick, sensitive decisions need reasons and audit entries, and routine actions are audited with fixed wording.

| Role | Count | Can | Cannot |
| --- | --- | --- | --- |
| Operator | 1 | Set up the election, positions and nominees; keep the license levels; load and edit the roll before opening from an Excel workbook or the reception form; approve voter corrections; open the election; start, close, extend and void sessions; approve the top 3; break ties; vacate a position; review and print released results; run the server, network and backups | See choices before the tally (ballots are sealed); edit records after close; change the roll after opening except through approved corrections |
| Voter | Many | Match the roll, confirm or correct their record, set a PIN, vote in open sessions for positions in their scope, get a receipt, check inclusion | See other votes or results before publication; revoke or re-enroll their own phone |
| Observer | 0 or more, usually none | Read-only audit view | Change anything |

## 3. Election model

An election moves through four states: **Draft** (setup), **Registration** (the roll is final and phones are credentialed), **Open** (sessions run), and **Closed**. Opening the election freezes the voter roll and records its hash, closes enrollment, and fixes the registered-voter count of every position. Only roll voters who enrolled a device are counted, and opening is refused while none is enrolled or any enrollment waits for approval.

- **Event scope.** An event is national (all districts), district (all sections of one district) or section (one section).
- **Positions.** An election has many positions. Each has a title (the department is typed into it, for example "Youth, President"), a scope, nominee rules and a duration for each stage. The Operator creates and edits positions before the event and may add them while it runs. Every position has exactly one seat; a second seat means a second position.
- **Position scope.** A position is national, district or section, inside the event's scope. Only roll voters inside the position's scope vote on it: for "Section 4 Presbyter" the voters must come from Section 4. The registered-voter count R of a position is exactly those voters.
- **Nominee rules.** All optional and advisory: a minimum license level from a managed list (empty means a license is not required), a minimum and maximum age as of the election date, and a sex rule (any, female only or male only).
- **Nominees.** A nominee is a roll voter or an outside person entered by name, for example a non-licensed minister standing for a ministry office. The Operator can nominate anyone, and types a reason when a roll voter does not meet the rules or the nominee is an outside person. Outside nominees never vote.
- **Order.** Positions run in any order, one position session at a time.
- **Vacancy.** During an open election the Operator can vacate an elected position. The original result is kept and marked vacated, and a new linked position with the same scope and rules is created for another vote. The previous holder is excluded by default.
- **Unopposed.** If exactly one nominee stands, that nominee wins by default. No session runs, and the audit log records the result with the reason.
- **No nominee.** The position cannot run until a nominee is added.

## 4. Position stage flow

A position needs at most two stages: a win of 2/3 of all registered voters in the position's scope ends it at stage 1, and otherwise the Operator approves a top 3 and stage 2 decides.

```mermaid
flowchart TD
    D[Draft] -->|nominees finalized| R[Ready]
    D -->|one nominee| E[Elected]
    R -->|start| S1[Stage 1 open]
    S1 -->|close| C1[Stage 1 closed]
    C1 --> Q{"3 x N >= 2 x R?"}
    Q -->|yes| E
    Q -->|no| T[Top-3 review]
    T -->|approve| S2R[Stage 2 ready]
    S2R -->|start| S2[Stage 2 open]
    S2 -->|close| C2[Stage 2 closed]
    C2 --> E
    E -->|vacate| V[New linked position in Ready]
```

From any stage the Operator can void, with a reason, which returns the position to Ready.

A position is created in Draft and becomes Ready when the Operator finalizes its nominees. A position with one nominee skips the flow and is elected by default (section 3). Only one position session is open at a time, and the next position cannot start until the current one is elected or voided.

**Stage 1 (nomination vote).** Voters inside the position's scope choose one nominee or abstain. Voters outside the scope cannot vote on the position. The session is timed.

**Decision rule.** Let R be the number of registered voters in the position's scope (roll voters with an enrolled device), fixed when the election opens, and N the top nominee's votes. A nominee is elected at stage 1 when `3 × N ≥ 2 × R`, calculated with integers. Abstentions, invalid ballots and voters who did not vote all stay in R, so a stage 1 win needs high turnout: below 2/3 turnout no nominee can reach it. If the rule is not met, the position goes to top-3 review. If no nominee received a vote, the Operator voids and re-runs the session.

**Top-3 review (manual).** The system ranks the nominees and proposes the top 3.

- If candidates tie for 3rd place, the Operator chooses who advances.
- The Operator approves the final list. The Operator may disqualify a candidate with a written reason, and then chooses a replacement from the next rank.
- The approved list is signed and frozen, and every decision is audited.
- With fewer than 3 nominees, all advance.

**Stage 2 (election).** Voters in the position's scope choose one of the approved candidates or abstain. The candidate with the most votes wins. A tie for first place is decided by the Operator and recorded with a reason. If every ballot abstains, the Operator voids and re-runs the session.

**Timed sessions.** The Operator starts a session with a duration, pre-filled from the position's default for that stage and editable at the start. The server's monotonic clock is authoritative (the deadline rule is in section 15). The session closes by itself at the deadline, or sooner when the Operator closes it. The Operator may extend a running session, which is logged and visible to voters. A closed session cannot be reopened. A flawed session can only be voided and re-run, and the position returns to Ready; a voided session's records are kept and flagged.

**Vacancy.** During an open election the Operator can vacate an elected position, with a reason and a fresh TOTP code. The original result is kept and marked vacated. A new position linked to it is created in Ready with the same scope and rules, and is voted on like any other. The previous holder is excluded from its nominees unless the Operator allows them. A position can be vacated more than once.

**Results.** Choices stay hidden during voting, and the Operator sees turnout only. When a session closes and passes R1-R3 reconciliation, the tally is counted and released automatically. R4 flags require a reasoned acknowledgement, and a stage-two tie requires a signed reasoned decision. The result then shows on the Operator screen and the venue display page, and is printed after the event.

## 5. Voter journey

A voter confirms their roll record on their own phone, sets a PIN, and then unlocks the phone with that PIN at each session. Nobody registers at a desk: a voter who is not on the roll cannot enroll a phone.

**The roll comes first.** The reception's reference list is loaded by the Operator from an Excel or CSV template, or entered one voter at a time through the reception form. This happens before the election opens.

**Enrolling a phone (once per election)**

1. The voter joins the venue Wi-Fi (a Wi-Fi QR sits at the reception) and opens the voting site with the QR or link.
2. The voter enters their license number and birthdate. The server matches them against the roll.
3. The app shows the preloaded record (name, district, section). The voter confirms it, or edits it. An edit waits for the Operator's approval and changes nothing until then.
4. The voter picks a 4 digit PIN. The phone receives a device credential for this election.
5. The screen confirms "enrolled." Nothing else is needed for the rest of the event.

**At each voting session**

1. The venue display announces the position and who may vote on it, and the voting page shows a live notice.
2. The voter unlocks with the PIN. The ballot link appears as soon as the session is open.
3. A voter inside the position's scope chooses a nominee or abstains, reviews the choice, and submits. Any other voter sees "not eligible for this position."
4. The voter gets a receipt (section 8), the app locks itself, and the phone waits for the next session.
5. After the result is released, the voter can check that the receipt appears in the published ballot list.

**Problems**

- **Not on the roll.** The voter is sent to the reception. After the election opens the roll is frozen, so a voter who is not on it cannot be added and cannot vote.
- **Wrong details on the roll.** The voter edits the record while confirming it, and the Operator approves or rejects the edit. If the license number or birthdate itself is wrong, the voter cannot match, and the Operator corrects the roll before the election opens.
- **Lost, replaced or wiped phone.** The Operator revokes the old device so the voter can enroll again. This works at any time the server is on, including mid-election.
- **Lost connection.** Nothing is recorded until submit, so the voter can reopen the app and continue within the timer.
- **Second attempt.** Once participation is recorded, the voter cannot vote again in that session.

## 6. Authentication

A voter's login is the enrolled phone's device credential plus a PIN. Only the server checks the PIN, so it cannot be guessed offline.

- **Voter roll.** The Operator loads voters from an Excel or CSV template, or adds them through the reception form. The import validates every row, rejects duplicates and previews changes before an atomic commit. Fields: first name, middle name (optional), last name, license number (unique), birthdate, sex, district, section and license level (optional). The roll can be changed until the election opens.
- **Match.** The voter enters license number and birthdate, and the server compares them with the roll rows in the event's scope. Any mismatch gives one generic message. Attempts are rate limited per IP, per license number and globally.
- **Confirm and correct.** The voter sees the preloaded record and may edit it. An edit is saved as a pending correction beside the roll value. The Operator approves or rejects it with a fresh TOTP code. Until approved, qualification, scope and counts use the roll value. After the election opens, an approved correction to district or section does not change who may vote.
- **Device credential.** The server issues a random 256-bit secret in an HttpOnly, SameSite=Strict cookie that it sets (the Secure flag is added when HTTPS is on). The credential is bound to one voter and one election, and the server rejects it for any other event. It lasts until the Operator closes the election, with a hard cap of 14 days. Only its hash is stored. Server-set cookies avoid Safari's purge of script-written storage; this is tested on current iOS (section 19). The secret sits behind a small credential-store interface so another carrier can be added later. Cookies are tied to the site address, so a credential does not move between hosts.
- **PIN.** 4 digits chosen at enrollment and stored as an Argon2id hash on the device record. Obvious PINs (1234, 0000, repeated digits) are rejected. The PIN is required to start each voting session.
- **Lockout.** Five wrong PINs lock the device, and the voter is sent to the Operator. Rate limits apply per device, per IP, per voter and globally.
- **Voting session.** After unlock, a short session (15 minutes idle) is created. It ends on submit, and the app locks a few seconds later, so a handed-around phone never stays logged in.
- **One active device per voter.** A second enrollment for an already enrolled voter is refused. Only the Operator can revoke the old device so the voter can enroll again. Every enrollment, revocation and lockout goes in the audit log.
- **Approve enrollments (optional).** When this setting is on, a new credential stays inactive until the Operator approves it. It is off by default.
- **Weak spot.** Anyone who knows another voter's license number and birthdate could enroll first. The Operator sees an enrollment list (time, device label, status) and can revoke any entry.
- **Cookie loss.** Private browsing, cleared site data or a browser switch loses the credential. The remedy is for the Operator to revoke the old device and let the voter enroll again. Voters are told to use one normal browser.
- **Operator account.** One account with a strong password, usable only from designated devices or the admin network segment. Fresh TOTP is deferred. Typed reasons are required only when votes are discarded, results are vacated, tie or eligibility decisions are overridden, R4 flags are acknowledged, or backup media is bypassed. Routine actions are audited with fixed wording.

## 7. Duplicate prevention

A database unique constraint allows one `participation` record per `(voter_id, position_session_id)`, and submits pass through a single writer, so two submits can never both succeed.

- **Idempotent submit.** The browser generates a random 128-bit inclusion code for the ballot and sends it with the submit. A retry with the same code returns the same receipt and creates no second record.
- **Different code, same voter.** A second submit with a different code gets "already voted." Nothing is spooled.
- **Eligibility.** Checked server-side: the voter is on the roll, inside the position's scope, and has an active device. The roll and each position's scope are frozen when the election opens.
- **Many devices.** Only one device per voter is active, and the unique constraint stops any second ballot even if a revoked phone still holds a page.

## 8. Ballot secrecy and receipts

The system never stores a link between a voter and their ballot, and nothing stored should let someone rebuild one.

- **Sealed in the browser.** The browser seals the choice to the election public key (a sealed box) before it leaves the phone, using a vendored JavaScript library that does not need WebCrypto, so it works over plain HTTP. The server never sees a choice in the clear. The sealed payload holds the session ID, the choice and random padding to a fixed size. The ephemeral key is discarded, so the voter cannot later prove their choice.
- **Validation at tally.** The server checks only size and format on submit. Payloads that decrypt to an unknown session or nominee are reported as invalid ballots and excluded from the valid count.
- **Keys.** An offline operator command generates the keys, writes the private keys encrypted to USB, and the server imports only public keys. The tally private key is never on the server. The Operator holds it in an encrypted file on a USB stick, with the Ed25519 signing key, and loads it into memory only to tally at close.
- **Separate stores.** Participation lives in `main.db` and ballots in `ballots.db`, two files that never reference each other. A ballot row has a random ID (primary key of a table without rowid), the session ID, the sealed payload and the inclusion hash. It has no timestamp, no sequence number and no voter ID. Participation rows carry no timestamp either.
- **Decoupled writes.** The writer first appends the sealed ballot to a durable (fsync) spool, then commits the participation row and receipt stamp. A batch writer then moves spooled ballots into `ballots.db` in shuffled order, once at least 20 are waiting and always at close. The spool is deleted after commit, and the write-ahead logs are checkpointed at close.
- **Mixing at close.** The ballot list is sorted by ballot hash, which removes insertion order before decryption, hashing and publication.
- **No content in logs.** Application, web and database logs never include payloads or per-voter submit timing.
- **Receipt.** After submit the voter gets an inclusion code (the random 128-bit value the browser generated; its hash is stored with the ballot) and a signed participation stamp (voter and session, no time). Together they prove the ballot was included and the voter took part. They do not reveal or prove the choice, which prevents vote selling and coercion. The receipt is shown as text and can be saved or screenshotted.
- **Residual risk.** A person with root on the server during the event could serve altered pages or study write order on disk. This is reduced by the second factor and audit trail on operator actions, the absence of timestamps, shuffled batches and the offline tally key. It is not eliminated.

## 9. Record integrity and evidence

Every session ends with a signed evidence package, and the audit log is hash-chained, so a changed or missing record shows up at the next check.

- **Append-only.** SQLite has no per-table roles, so triggers reject UPDATE and DELETE on participation, ballots and the audit log, and the application never issues them. Voiding a session is a new record, not an edit.
- **Hash-chained audit log.** Every administrative and system event (sign-in, role action, session open and close, approval, tie decision, backup, restore, tally) is stored with the hash of the previous entry. The Operator signs checkpoints.
- **Evidence package per session**, generated at close:
  - sorted ballot hashes and their Merkle root,
  - participation, ballot, spool and receipt counts,
  - the decrypted anonymous tally, with the invalid-ballot count,
  - the roll hash, the position's registered-voter count (R) and the approved candidate list,
  - the audit log slice with its chain hash,
  - the Operator's Ed25519 signature over all of the above.
- **Printed results.** After the event the Operator prints, per position, the tally of each stage, the winner, the Merkle root, the audit chain head hash and the Operator key fingerprint. The evidence packages stay on encrypted removable media until the organization is satisfied, then the Operator destroys the data.
- **Independent verifier (optional add-on).** A small standalone program that recomputes the Merkle root, checks the hash chain and signatures, and recounts the tally on a separate computer with no network. It shares only the evidence file format with the server and should be written separately from it. The first release does not depend on it.
- **Time.** Session deadlines run on the server's monotonic clock, so a wall-clock change cannot shorten or extend a session. At each start the Operator confirms the wall-clock time. It must not be earlier than the last audit entry, or no session can open. A clock jump while running is logged.

## 10. Backups, recovery and reconciliation

The server keeps one copy of the data, backs it up at every session close, and checks its own counts before any tally is released.

**Backups and the cold spare**

- **Backup.** At every session close the system writes an encrypted snapshot of both database files and the audit log to removable media, encrypted to the Operator's backup key. Restore is tested before the event.
- **Cold spare.** A second identical machine holds the application and OS image but runs no replication. If the server fails, the Operator restores the latest backup on the spare, starts it, passes checks R1 to R3 below, and the event continues.
- **Interrupted session.** If the server stops while a session is open, it replays the spool on restart and marks the session suspended. The Operator resumes it with a new deadline (logged) or voids and re-runs it. A receipt is issued only after the spool entry and participation row are durable, so no receipted ballot is lost.
- **Power.** The server runs only while the reception or a session is active, so re-enrollment is available only while it is on. A small UPS carries the server, router and hub AP, and the Operator follows a safe start and stop procedure. Each start checks database integrity, verifies the audit chain, confirms the clock and confirms that backup media is present. Device credentials survive restarts.

**Reconciliation (automatic at every close, blocking)**

| Check | Rule | If it fails |
| --- | --- | --- |
| R1 | Participation count = ballots committed = receipts issued | The tally cannot run. The Operator investigates, or voids and re-runs |
| R2 | Spool is empty and every spooled ballot is committed | Re-run the batch writer |
| R3 | Merkle root and hash chain verify | Stop, snapshot, escalate |
| R4 | Every participant is a roll voter inside the position's scope and had an active enrolled device | Flag for Operator review |
| R5 (manual, after event) | Paper attendance list against the participation list | Recorded in the printed report |

## 11. Data model

Eighteen tables live in `main.db` and one in `ballots.db`. A durable spool file holds sealed ballots between submit and commit.

| Table | File | Columns |
| --- | --- | --- |
| `districts` | main | id, name |
| `sections` | main | id, district\_id, name |
| `license_levels` | main | id, name, rank |
| `elections` | main | id, name, date, public\_key, status, scope\_kind, scope\_district\_id, scope\_section\_id, roll\_hash |
| `voters` | main | id, election\_id, first\_name, middle\_name, last\_name, license\_number (unique per election), birth\_date, sex, district\_id, section\_id, license\_level\_id (nullable) |
| `voter_corrections` | main | id, voter\_id, field, old\_value, new\_value, status, decided\_at. Append-only |
| `positions` | main | id, election\_id, title, sort\_order, scope\_kind, scope\_district\_id, scope\_section\_id, min\_license\_rank (nullable), min\_age, max\_age, sex\_rule, s1\_seconds, s2\_seconds, state, registered\_count (R), vacated\_from\_id, round |
| `vacancies` | main | id, position\_id, holder\_nominee\_id, reason, created\_at |
| `nominees` | main | id, position\_id, voter\_id (nullable), display\_name, outside\_person, qualified, qualification\_reason, exception\_reason |
| `devices` | main | id, election\_id, voter\_id, token\_hash, pin\_hash, failed\_attempts, locked\_at, enrolled\_at, status (active, pending\_approval, revoked), revoked\_reason |
| `position_sessions` | main | id, position\_id, stage, opened\_at, deadline, closed\_at, duration\_seconds, extended\_seconds, voided\_at, void\_reason |
| `participation` | main | voter\_id, position\_session\_id, receipt\_stamp. UNIQUE(voter\_id, position\_session\_id). No timestamp |
| `approvals` | main | position\_session\_id, approved\_list, tie\_decisions, reasons, signature |
| `tallies` | main | position\_session\_id, counts, invalid\_count, merkle\_root, signature, published\_at |
| `audit_log` | main | id, at, actor, action, detail, prev\_hash, hash. No per-voter voting events |
| `operator` | main | id, username, password\_hash, totp\_secret |
| `settings` | main | key, value |
| `ballots` | ballots | id (random), position\_session\_id, sealed\_payload, inclusion\_hash. No timestamp, sequence or voter |

## 12. Architecture and stack

The stack is one Rust binary over SQLite on a small server, serving server-rendered pages to phones.

| Layer | Choice |
| --- | --- |
| Server | Small x86 box, Ubuntu Server LTS, NVMe SSD, UPS. A second identical box is the cold spare |
| Database | SQLite in WAL mode with `synchronous=FULL`, in two files (`main.db`, `ballots.db`). All writes go through one writer task; reads run concurrently |
| Backend | Rust: `axum` on `tokio`, `sqlx` with SQLite |
| Voter UI | Server-rendered (`askama` or `maud`) with `htmx`, mobile-first, tiny JavaScript. A vendored sealing library. All assets are local, with no CDNs or external fonts. Works on older phones |
| Caching | Long-lived HTTP cache headers on static assets. A service worker is added when HTTPS is on (section 13) |
| Live updates | Server-Sent Events from `axum` announce sessions. Phones that drop the connection fall back to short polling with jitter |
| Web server | `axum` serves directly over HTTP. Caddy goes in front only when HTTPS is enabled |
| Network | Wireless-first single hall (section 14) |
| Verifier | Optional standalone program for independent audit (section 9) |

**Decision: plain `axum` + `sqlx`, not Loco.** Loco is the closest Rust equivalent to Laravel (built on `axum` and SeaORM, with generators, jobs, mailers and auth), but this design fits it poorly:

- The database work is hand-written: append-only triggers, a split into two files, and a durable spool.
- The batteries do not apply. There is no email, the login is a custom device-plus-PIN flow, and the ballot path is custom. Loco's job queue is not the durable spool this design needs.
- Learning `axum` first transfers to Loco later and keeps one less layer of magic between the developer and the compiler.
- Revisit Loco only if scaffolding speed for the admin screens matters more than control.

| Piece | Crate |
| --- | --- |
| HTTP server | `axum` on `tokio`, `axum-extra` (cookies) |
| Database | `sqlx` with SQLite. Compile-time checked queries need the database at build time, or saved query data from `cargo sqlx prepare` |
| Pages | `askama` or `maud` templates with `htmx` |
| Opening sealed ballots at tally | `crypto_box` (RustCrypto) |
| Signatures | `ed25519-dalek` |
| Hashes | `sha2` or `blake3` |
| PIN hashing | `argon2` |
| Backup encryption | `age` |
| Rate limiting, timeouts, compression | `tower-http`, `tower-governor` |
| Tests | `proptest` for rules (2/3 boundaries, ties), `cargo-fuzz` for parsers |
| Supply chain | `cargo-deny`, `cargo-audit` |
| Excel import and export | calamine (reading), rust\_xlsxwriter (template and export) |

- **First rule:** use established crates for all cryptography and write none by hand.
- **Workspace:** `election-core` (pure rules: stage state machine, tally, eligibility, hash chain), `server` (`axum`), `evidence-format` (data types only) and, if built, `verifier`. The verifier depends only on `evidence-format`.
- **Why Rust helps:** the stage flow becomes an enum, so illegal states cannot compile, and the server ships as one static binary that is easy to carry and run offline. Speed is not the reason: the peak load is about 50 requests per second.

## 13. Transport: HTTP now, HTTPS-ready

The system runs on plain HTTP by default and switches to HTTPS with one setting (`tls = on`) once a domain is available. HTTP is the testing and rehearsal configuration; a real event should enable HTTPS.

**HTTP mode (default)**

- `axum` listens on port 80. The voting URL is a name served by the venue DNS, or the server's IP, and the QR codes carry an `http://` link that a phone camera opens.
- The cookie has no Secure flag, and there is no service worker because service workers need a secure context. Static assets rely on HTTP cache headers.
- Ballots stay encrypted on the air because the browser seals them (section 8).
- The PIN and device cookie are protected only by Wi-Fi encryption. Anyone who can decrypt another phone's traffic could capture both and vote as that voter. WPA3-SAE (per-session keys) with client isolation removes most of this, but a phone that forces WPA2 reopens it.

**HTTPS mode (switch on later)**

- Get a domain or a free subdomain, then obtain a certificate once with DNS-01 over the internet before the event and copy the certificate and key to the server. A certificate lasts 90 days, so get it inside that window before the event.
- The venue DNS resolves that name to the server's private IP. Phones trust the certificate with nothing to install, and it works fully offline on the day.
- Turning it on adds Caddy in front of `axum`, the Secure cookie flag, and a service worker that caches the app shell.
- A local certificate authority is not used, because it needs a profile install on iOS and gives warnings on Android.

**Both modes**

- **No captive portal.** A portal's pop-up mini-browser keeps its cookies apart from Safari or Chrome, so the device credential would not be found.
- **Connectivity checks.** The server answers the phones' "is there internet" probes locally so they stay on the Wi-Fi. This is tested on iOS and Android in rehearsal.
- **Normal browser.** The Wi-Fi QR and voting URL open in the phone's normal browser.

## 14. Network design and sizing

The hall is covered by one wired hub AP at the control table and wireless nodes, each plugged into a wall outlet with its own power adapter and linked to the hub over a dedicated wireless backhaul radio.

```mermaid
flowchart TD
    subgraph Control table on UPS
        P[Primary server] --- SW[Switch]
        C[Cold spare] --- SW
        RT[Router: DHCP and DNS] --- SW
        H[Hub AP] --- SW
    end
    H -. wireless backhaul .- N1[Node AP 1]
    H -. wireless backhaul .- N2[Node AP 2]
    H -. wireless backhaul .- N3[Node AP n]
    V0[Voter phones] -.- H
    V1[Voter phones] -.- N1
    V2[Voter phones] -.- N2
    V3[Voter phones] -.- N3
```

Nodes link only to the hub, never to each other, so there are no daisy chains.

**What limits the design.** The data volume is small: one voter's session is about 50 KB, so 1,000 voters move about 50 MB in total. The limits are how many phones are associated to each AP and how many transmit at the same instant. Radio airtime, not bandwidth, is the resource to protect.

**Topology**

- **Control table.** The primary server, cold spare, router and hub AP join one small switch with short patch cables. The router, switch, hub AP and primary server sit on the UPS.
- **Nodes.** A node needs only power, so place nodes near wall outlets or on powered stands. Nodes are not on the UPS, and a power loss at a node drops its phones, which reconnect to the nearest AP. Use separate circuits where possible.
- **Backhaul.** Each node reaches the hub in one hop over a radio that phones never use. A backhaul that shares the phones' radio would halve airtime on every hop.
- **AP selection.** Tri-band (or 6 GHz) with a dedicated backhaul radio, Wi-Fi 6 or newer, and a real associated-client limit confirmed in rehearsal, not the vendor's maximum. Check the maximum node count before buying, since many consumer mesh systems limit it and 1,000 voters may exceed one system. Enterprise APs with a wireless uplink and a power-only injector at the outlet are the alternative.
- **Fallback.** If the venue survey or rehearsal shows the wireless backhaul is unreliable, nodes move to wired uplinks. An optional pre-labeled PoE cable kit makes that quick.

**Sizing (planning numbers, confirmed by a venue survey and a rehearsal)**

Plan one AP for every 80 voters, plus a spare: APs = ceil(voters ÷ 80) + 1, with the hub counted among them. About 80 phones are associated to each AP, and about 25 or fewer transmit at once, because each session is tiny and most phones are idle.

| Voters | APs (including hub and spare) |
| --- | --- |
| 50 | 2 |
| 500 | 8 |
| 1,000 | 14 |

If the rehearsal disagrees, add APs.

**Radio settings**

- Phones on 5 GHz (and 6 GHz where supported) only, 20 MHz channels, a fixed channel plan, low transmit power and automatic radio tuning off. 2.4 GHz stays off unless the rehearsal finds phones that need it.
- Prefer non-DFS channels, since a radar event can force a channel change mid-session.
- Disable the slowest legacy data rates. Client isolation and broadcast and multicast filtering are on.
- A hall is a noisy RF space. Survey it and agree channels with whoever runs any exhibitor or event Wi-Fi.

**BYOD network points**

- **Addressing.** A /22 or larger subnet, with DHCP and DNS (including the voting name) on the router or server.
- **Wi-Fi security.** WPA3-SAE where phones support it, with a shared passphrase.
- **Isolation.** Phones reach only the server, not each other.

## 15. Load handling without an admission queue

Load is controlled by making each session cheap, pushing updates, spreading the start and protecting the submit path. There is no admission queue: phones are already on the Wi-Fi when a session opens, so a queue would not reduce radio load, and the server handles a peak of about 50 requests per second easily. The radio plan (section 14) is the real limit.

1. **Cheap sessions.** The ballot is small JSON under 5 KB and the submit is under 2 KB. There are no images. HTTP/2 and Brotli apply when HTTPS is on. The target is under 50 KB of traffic per voter per session.
2. **Push, don't poll.** Server-Sent Events announce a session opening. Phones that background the tab fall back to polling with jitter.
3. **Spread the start.** After unlock, the client waits a random 0 to 20 seconds before requesting the ballot.
4. **Submit back-pressure.** Submits go through a bounded channel into the single writer, which group-commits with one fsync per small batch. The receipt is issued only after the spool entry and participation row are durable. Under overload the server answers 503 with Retry-After, and the client retries with the same inclusion code, which section 7 makes safe.

**Deadline rule.** The server's monotonic clock is authoritative. A submit that reached the server before the deadline may finish committing within 10 seconds. Nothing that arrives after the deadline is accepted. The Operator can extend a running session, which is logged and visible to voters.

**Session length.** The default is 60 seconds and is configured on the admin settings page. For large events, plan at least 5 minutes up to 500 voters and 8 minutes at 1,000, then adjust after the rehearsal.

**What this cannot fix:** too many phones on one AP, non-voting devices flooding the radio, and AP or backhaul failure. If the rehearsal shows a burst problem that these four steps do not solve, a waiting room is the first thing to add (section 21).

**Operator dashboard:** associated devices per AP, active ballots, submit p95, spool lag and backhaul link quality, as the hardware reports them.

## 16. Security summary

The main controls are sealed ballots, a device-plus-PIN login, append-only records, and a second factor plus an audit entry on every sensitive Operator action.

- **Transport.** Plain HTTP with WPA3-SAE and client isolation during testing; HTTPS for a real event (section 13).
- **Access.** The database files are readable only by the application's OS user. Management is reachable only from admin devices.
- **Web.** Strict CSP, CSRF protection, and HttpOnly, SameSite=Strict cookies (Secure when HTTPS is on). No third-party scripts; the sealing library is vendored.
- **Login.** Trivial PINs are rejected, five wrong tries lock the device, and the voting session ends after submit.
- **Hygiene.** Secrets and keys stay out of the repository. Backups are encrypted. Unused services and default accounts are disabled.
- **Threat model.** A written threat model is kept with the spec and covers a rogue voter, code sharing, an insider, device loss, power loss and Wi-Fi eavesdropping.
- **Code protection.** The release binary is stripped, built with source paths removed, and carries its templates and assets inside. No key or secret is stored in it. The app records its own binary hash in the audit log at start. A native binary can still be disassembled, so this raises effort rather than preventing it.

## 17. Operator functions

- **Election control:** move the election from Draft to Registration to Open to Closed. The roll and each position's registered-voter count freeze at Open, and enrollment closes.
- **Reference data:** districts, sections, license levels, each with its own management page.
- **Position manager:** create, edit and order positions, and set scope and nominee rules.
- **Nominee manager:** roll voters with qualification details, outside people with an optional note, and rule exceptions with a typed reason.
- **Voter roll:** Excel or CSV import with validation, duplicate rejection and a preview, the reception form, and export.
- **Corrections queue:** approve or reject voter-reported edits.
- **Enrollments:** list devices, revoke a device, approve a new one (when that setting is on) and clear a lockout.
- **Session console:** start a session with a duration, close, extend, void and vacate.
- **Top-3 review and tie decisions:** with required reasons.
- **Results:** publication, the venue display page and printing.
- **Receipts and verification list:** the published ballot list for inclusion checks.
- **Audit log viewer and evidence export.**
- **Dashboard:** network and load figures, and backup status.

## 18. Non-functional targets

The targets below are accepted only after a load test and a rehearsal with real phones, never from vendor claims.

- 50 to 1,000 voters, with the session-start burst spread over the 0 to 20 second jitter window and ballot submit p95 under 1 second on venue Wi-Fi.
- Under 50 KB of traffic per voter per session.
- Fully offline for the whole event.
- Power-loss tolerance: UPS, safe shutdown, and recovery with no vote lost once a receipt was issued.
- Device credentials survive server restarts and last until the election closes (14 days at most).

## 19. Test and acceptance plan

Acceptance rests on rule tests, fault and secrecy tests, and a rehearsal with real phones on the real network.

- **Stage rules.** Unit tests for the 2/3 boundary with abstainers and non-voters in the base, scope filtering, zero votes, ties, fewer than 3 nominees, unopposed nominees, void and re-run, and vacancy chains.
- **Duplicates.** Concurrent submits from the same voter, retries with the same code, and a second submit with a different code.
- **Faults.** Kill the server mid-submit, kill the batch writer, fill the disk, jump the clock, and cut power during a write.
- **Secrecy.** Inspect both database files, the write-ahead logs, the spool, the logs and the backups for any voter-to-ballot link.
- **Tampering.** A changed ballot, a removed ballot and an edited audit log must each fail check R3.
- **Connectivity.** Mixed devices (iOS, Android, older browsers) stay on the Wi-Fi with no captive portal, and the camera QR opens the voting URL in the normal browser, over HTTP and over HTTPS.
- **Enrollment.** Roll match failures and rate limits, a stale record whose correction waits for approval, PIN lockout, re-enrollment refused while a live device exists until the operator revokes it, a credential from another election being refused, and cookie lifetime on iOS (a real device or a clock-shifted test).
- **Load.** A burst of 1,000 simulated clients with jitter, SSE reconnects, 503 and Retry-After handling, and voters dropping out mid-ballot.
- **Radio.** A venue RF survey, wireless backhaul stability over a full voting day, and a rehearsal with 30 to 50 real phones alongside the server load test. Repeat at a smaller real event first.
- **Restart.** Power-cycle the server between sessions and confirm the start checks pass.
- **Rehearsal election.** A mock position, a restore from backup on the cold spare, and a printed result sheet.
- **Roll import.** A 1,000-row Excel file imports atomically, bad rows show their reasons, and a frozen roll rejects edits.

## 20. Build plan

The software build order, with a test checkpoint per milestone, is in the separate software implementation plan. The high-level order is:

1. Cargo workspace, SQLite schema in two files, roles, audit log and hash chain (`election-core` and `evidence-format` first).
2. Roll (Excel import and reception form), match-and-confirm enrollment, devices, PIN and lockout.
3. Position and stage state machine with timed sessions and the deadline rule.
4. Voter ballot flow: in-browser sealing, spool with group commit, receipts.
5. Cheap-session work: cached assets, SSE updates and jitter.
6. Tally, reconciliation, evidence package and printed results.
7. Operator screens, the venue display and the operator dashboard.
8. Network build (hub AP and wireless nodes), cold spare, backups, load tests and rehearsals.
9. HTTPS switch (Caddy, Secure cookie flag, service worker) once a domain is available.
10. Optional: the independent verifier.

## 21. Pre-event checklist and deferred items

**Before the event**

- [ ] Venue survey: outlet locations against planned AP positions, other Wi-Fi in the hall and who coordinates channels.
- [ ] Choose the AP model: confirm its maximum node count, its dedicated backhaul radio, and its real client limit in rehearsal.
- [ ] Rehearsal with real phones, including the iOS cookie test and the connectivity probes.
- [ ] Restore a backup on the cold spare and print a sample result sheet.
- [ ] Prepare the reception: the roll file or form entries, and the people who help voters enroll phones at the busiest time.
- [ ] Decide the server-on hours, since the reception and re-enrollment run only while the server is on.
- [ ] If HTTPS is wanted: get a domain or free subdomain and a certificate inside the 90-day window.
- [ ] Set up license levels, districts and sections, and load the roll.

**Deferred beyond this release**

- Passkey login (fingerprint or face unlock) in place of the PIN, after offline testing on current iOS and Android.
- A second active device per voter.
- An admission queue (waiting room), built only if the load test or rehearsal shows a burst problem the four steps in section 15 do not solve.
- The independent verifier program.
- Multi-seat positions beyond repeated runs, and one ballot carrying several positions at once.
- Remote voting.
- A hosted online deployment, and a credential that works both online and locally (the same hostname, or a portable signed token).
- Integration with the main event registration.
