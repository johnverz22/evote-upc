# Playwright end-to-end test plan: operator and voter

Repo: `johnverz22/evote-upc`. Written against `main` plus the local branch `ux/mobile-elderly-audit` (new button labels, larger targets). Sources: `docs/software-plan.md` sections 2, 5, 7, 8; the route table in `crates/server/src/lib.rs`; `AGENTS.md` invariants.

Items marked **(confirm)** are things I inferred from the code and have not run; Phase 0 settles them.

---

## 1. Goals

1. Prove each role can finish its real job in a real browser: the **operator** runs an election from setup to published results; the **voter** enrolls, unlocks and casts a ballot on a phone.
2. Prove the two roles work together: operator actions change what voters see, and the reverse.
3. Guard the project invariants from the outside (secrecy, offline, append-only audit, one ballot per voter per session).
4. Guard the mobile and elderly-voter requirements so the UI work does not regress: tap size, text size, contrast, focus, no sideways scroll.

Out of scope: Rust unit and property tests (already in `check.sh`), the cryptography itself, load testing at 1,000 phones (use k6 or similar; see 9.2).

## 2. Ground rules from the project

| Rule (from `AGENTS.md` / plan) | Consequence for the suite |
|---|---|
| Invented data only, never real voters | All fixtures generated with a fixed seed; names and license numbers are obviously fake |
| Works fully offline, no CDNs | Every spec fails if the page requests any non-local host |
| CSP is `style-src 'self'`, no inline script | Every spec fails on a `securitypolicyviolation` event |
| Never log ballot payloads or per-voter submit timing | Server stdout and stderr are captured and searched after voting |
| No link between voter and ballot | Post-run read-only check of the two SQLite files (see 6.4) |
| Do not commit or push unless asked | The suite lives in a new `e2e/` folder; nothing in this plan commits it |
| New dependencies must be explained | Node, Playwright and axe-core are new; kept outside the Cargo workspace so `check.sh` and `cargo-deny` are unaffected |

## 3. Architecture of the suite

```
e2e/
  package.json                  playwright, @axe-core/playwright, better-sqlite3 (read-only checks)
  playwright.config.ts
  global-setup.ts               build or locate binary, create temp dirs, bootstrap (section 4)
  global-teardown.ts            stop server, run secrecy DB checks, archive logs
  fixtures/
    server.ts                   starts one isolated server per worker (port, data dir, key dir, backup dir)
    roll.ts                     deterministic CSV/XLSX roll generator
    operator.ts                 signed-in operator page + helpers
    phone.ts                    new BrowserContext = one voter's phone (own cookie jar)
  pages/                        page objects: OperatorLogin, Console, Roll, Positions, Enrollments, Tally, Results ...
                                VoterEnroll, VoterConfirm, VoterPin, VoterUnlock, VoterBallot, VoterReceipt
  helpers/
    pty.ts                      drives `operator-init` and `keygen` prompts (see 4.2)
    guards.ts                   CSP, external-request, console-error, overflow, tap-size guards
    a11y.ts                     axe wrapper + custom AAA-ish checks
  specs/
    operator/*.spec.ts
    voter/*.spec.ts
    journeys/*.spec.ts          cross-role flows
    quality/*.spec.ts           a11y, mobile, visual, security headers
```

### 3.1 Playwright projects (devices)

| Project | Device | Used for |
|---|---|---|
| `operator-desktop` | Chromium, 1280x800 | all operator specs |
| `voter-phone` | Chromium, Pixel 7 (412 wide) | all voter specs (primary) |
| `voter-small` | Chromium, 320x640 | smallest-screen layout checks |
| `voter-ios` | WebKit, iPhone 14 | voter happy path, PIN keypad, sticky button, cookies (SameSite=Strict) |
| `voter-elderly` | Chromium, 375 wide, text forced to 200% | layout holds with large text (inject `html{font-size:200%}`; confirm against browser text-size emulation) |
| `display-tv` | Chromium, 1920x1080 | `/display` and `/results` venue screens |

Operator specs run only in `operator-desktop`. Voter specs run in `voter-phone`; the quality and happy-path subsets also run in `voter-small`, `voter-ios`, `voter-elderly`.

### 3.2 Multiple actors in one test

Each voter is a separate `BrowserContext` (own cookies, so own "phone"). A journey test holds one operator context plus N voter contexts. Cookies are `HttpOnly, SameSite=Strict`, so a context must be reused for the whole voter journey and never shared between voters.

### 3.3 Locators

Use `getByRole` / `getByLabel` / `getByText`. The pages are server-rendered with real labels, so this doubles as an accessibility check. Add `data-testid` only where text is ambiguous (for example the per-row Approve/Revoke buttons in the enrollments table). Expected button text after the UI branch: "Review my choice", "Yes, submit my ballot", "No, go back and change", "Save and continue", "I am finished". If the branch is not merged, the page objects hold the old labels in one place.

## 4. Environment and bootstrap

### 4.1 Per-worker server

For each worker (or each spec file that mutates the election): temp directory, then start the release binary with

- `EVOTE_ADDR=127.0.0.1:<free port>`
- `EVOTE_DATA_DIR=<tmp>/data`
- `EVOTE_KEY_DIR=<tmp>/keys` (where the encrypted private keys live; the tally and publish pages read from here **(confirm)**)
- `EVOTE_BACKUP_DIR=<tmp>/backup` (needed so session start is not blocked; one dedicated spec covers the missing-backup override)

Wait on `GET /health` returning `ok`. Use the **release** build: argon2 and scrypt are slow unoptimised and the PIN hashing has a 3 s busy limit.

Isolation rule: the election flow is stateful and ordered, so specs inside one journey run serially (`test.describe.configure({ mode: 'serial' })`); independent suites get their own server and run in parallel.

### 4.2 The two offline commands prompt on the terminal

`server operator-init` (username, password, repeat) and `server keygen <dir>` (passphrase, repeat) use `rpassword`, which reads from a terminal **(confirm: expected to fail without a tty)**. Options, in order of preference:

1. **Drive a pseudo-terminal** from `helpers/pty.ts` (`node-pty`, or Python `pty`/`expect` as a child). No product change.
2. Add a small offline-only flag to those commands for test use (for example read the secret from a file descriptor). This is a code change in `main.rs`, must keep "no web route for creating or resetting the operator", and needs your approval.

Test credentials are fixed, invented, and meet the 12-character rule (passphrase) and the password-length rule.

### 4.3 Seed data

`fixtures/roll.ts` generates a roll with a fixed seed, for example 60 voters across 2 districts and 3 sections, with mixed license levels, ages and sex so nominee rules and scopes are exercised. Also generates:

- a CSV with deliberate bad rows (bad date, duplicate license, unknown district) for import preview
- an `.xlsx` workbook generated by `rollToXlsx()` in `fixtures/roll.ts`
- the `keygen` output imported on the election page (public key, signing key, backup recipient)

A fast path `seedElection()` walks the guided setup wizard routes (`/operator/elections/new`, `/setup/positions`, `/roll/import-commit`, `/setup/enrollment`, `/setup/launch`) through direct authenticated HTTP calls (with the CSRF token) so journeys do not click through every setup screen. The setup wizard itself is covered end-to-end in `specs/journeys/j05-wizard-setup.spec.ts` (steps 1–6, mid-step reloads, locked-step redirects, XLSX upload, QR dash-free enrollment, `R` = enrolled count, checklist link resolution, nominee confirmation on the fly, and stage names on voter notice and `/display`) and `specs/operator/ui-quality.spec.ts` (axe checks, `ui-operator` density checks, and 1280px/390px screenshots for every operator page).

### 4.4 Time

Sessions run on the server's monotonic clock, minimum 10 s. Do not fake time in the browser for server deadlines. Set durations to 10 s where the deadline matters; otherwise end sessions with **Close now**. Set `ballot_delay_max_seconds` to 0 in settings for speed, with one dedicated spec at the default to prove the delay never exceeds its max and never moves the deadline.

## 5. Shared guards (applied to every spec through a fixture)

| Guard | Fails the test when |
|---|---|
| External requests | any request leaves `127.0.0.1` / the test host |
| CSP | a `securitypolicyviolation` fires, or any element has an inline `style` attribute |
| Console | `console.error` or an uncaught page error (allow-list for the SSE reconnect case) |
| Overflow | `document.scrollWidth > innerWidth` at 320 px and at the project's width |
| Tap size | any visible `button`, text input, nominee card or link-button is under 44 px in height (WCAG 2.2 is 24 px; the project aims higher) |
| Text size | any rendered text under 16 px (excluding the QR canvas) |
| Headers | HTML responses carry the CSP, `nosniff`, `no-referrer`, `no-store` (already unit-tested; one e2e smoke) |

## 6. Test catalogue

Priority: **P0** blocks release, **P1** important, **P2** nice to have.

### 6.1 Operator role

| ID | Pri | Scenario | Key assertions |
|---|---|---|---|
| OP-01 | P0 | Sign in and sign out | correct credentials reach the elections page; logout ends the session; back button does not restore it |
| OP-02 | P0 | Wrong username or wrong password | one identical generic message for both; no hint which field was wrong |
| OP-03 | P0 | Unauthenticated access to every `/operator/*` page and to `roll.csv`, `chain.json`, `evidence.json` | redirected to login; no data in the response |
| OP-04 | P1 | Session expiry | after idle past 15 min (simulate by restarting the server, which clears sessions) the next action returns to login; form content is not silently lost |
| OP-05 | P0 | CSRF | a POST without the token is rejected; with the token succeeds |
| OP-06 | P1 | Start-up gate: confirm displayed UTC time | Start is blocked until confirmed; confirmed once per process |
| OP-07 | P1 | Backup media missing | Start blocked; override needs a typed reason; audit entry appears; override ends on restart |
| OP-08 | P1 | Admin settings | durations accept 10-3600 and reject outside; `ballot_delay_max_seconds` 0-20; "approve enrollments" toggle persists; each change appears in audit |
| OP-09 | n/a | Retired | Departments no longer exist; the department is typed into the position title |
| OP-10 | P0 | Create election (national, district, section) | scope validation; draft to registration |
| OP-11 | P0 | Roll import by CSV: preview then commit | counts of new/changed/unchanged/rejected correct; rejected rows show reasons; commit is atomic |
| OP-12 | P1 | Roll import by Excel (`.xlsx` from the template) | same assertions as OP-11 |
| OP-13 | P1 | Reception form: add and edit one voter | shared validation messages match the import's |
| OP-14 | P1 | Roll export (`roll.csv`, `roll.xlsx`) | download content matches the roll, round-trips through import preview as "unchanged" |
| OP-15 | P0 | Positions and nominees | create position with scope and nominee rules; add roll nominee and outside nominee; ineligible nominee refused with a reason; mark Ready |
| OP-16 | P0 | Import election public key and signing key | invalid file rejected; valid accepted; fingerprint shown |
| OP-17 | P0 | Open election | refused with an empty roll, no position or no public key; when allowed, roll is frozen and a later roll edit is refused |
| OP-18 | P0 | Enrollments page: approve (when setting on), revoke with reason, clear lockout | state changes show; revoke and approve write audit entries; revoke requires a reason |
| OP-19 | P1 | Voter corrections: approve and reject | approved change updates the roll record; rejected does not; both audited |
| OP-20 | P0 | Start session | refused with fewer than 2 nominees, with another unfinished session, or before the election is open; allowed otherwise with stage and duration shown |
| OP-21 | P0 | Live console during a session | shows **turnout only**; no candidate counts anywhere in the DOM, SSE payload or `/console/live` response |
| OP-22 | P1 | Close now | submits refused immediately; session drains and closes |
| OP-23 | P1 | Extend, pause/suspend, resume | each needs a typed reason; extend 10-600 s; refused after the deadline; resume needs reason and new duration |
| OP-24 | P1 | Void a session | needs a reason; position returns to Ready; records kept and flagged |
| OP-25 | P0 | Reconciliation | passes on a clean run; a failure blocks publish (use a crafted state or skip if not reachable from the UI) |
| OP-26 | P0 | Tally | wrong passphrase refused and nothing leaks; correct passphrase produces counts; counts match the votes cast by the test |
| OP-27 | P0 | Stage 1 outcome rules | with `3N >= 2R` the winner is elected directly; otherwise top-3 review appears |
| OP-28 | P1 | Top-3 review, disqualify and tie decision | tie needs a reason and passphrase; stage 2 becomes ready |
| OP-29 | P1 | Stage 2 session and winner | winner recorded; all-abstain case handled |
| OP-30 | P0 | Publish results | needs a reason; before publish, `/results` shows nothing; after publish, `/results`, `/display` and the printed page show the result |
| OP-31 | P1 | Unopposed and empty positions | "Elect unopposed" works with exactly one nominee; reason "unopposed" recorded |
| OP-32 | P1 | Vacate an elected position | new position appears; previous holder excluded |
| OP-33 | P0 | Audit page and chain export | banner says the chain is intact; `chain.json` downloads; after every major action the entry count rises |
| OP-34 | P2 | Printed results page | prints black on white, one position per page, tables intact |
| OP-35 | P2 | Backup recipient, backup and restore | restore into a fresh data dir verifies the chain |
| OP-36 | P1 | Close election | refused while a session is open or suspended; allowed with a reason otherwise |

### 6.2 Voter role

| ID | Pri | Scenario | Key assertions |
|---|---|---|---|
| VO-01 | P0 | Landing `/` with no cookie | redirects to `/enroll`; if enrollment is not open, a clear "not open" page, not an error |
| VO-02 | P0 | Match: correct license and birthdate | reaches the confirm page showing the preloaded record |
| VO-03 | P0 | Match: wrong license, wrong birthdate, unknown license | identical generic message in all three (no oracle); same status code |
| VO-04 | P1 | Match input tolerance | license in lowercase or with spaces still matches (normalisation); birthdate `1950-3-27` currently fails: **record as a known issue** tied to the audit recommendation |
| VO-05 | P0 | Match rate limits | 5 bad attempts on one license then the cool-off page with wait guidance; a different license from the same client still works until the per-IP limit (10) |
| VO-06 | P0 | Confirm: accept unchanged | continues to PIN |
| VO-07 | P1 | Confirm: edit a field | creates a pending correction visible to the operator (cross-role with OP-19); field then shows "waiting for approval" and is read-only |
| VO-08 | P0 | PIN: rejected PINs | `1111`, `1212`, `1122`, `1234`, `4321`, `2580`, `0852`, the voter's birth year, `MMDD`, `DDMM` each refused with the PIN rules message |
| VO-09 | P0 | PIN: mismatch, too short, letters | refused; error is announced (role alert) and the form keeps its state |
| VO-10 | P0 | PIN: valid | enrolled page; cookie set `HttpOnly`, `SameSite=Strict` |
| VO-11 | P1 | PIN field layout | both PIN inputs span the full form width; numeric keypad hint present (`inputmode=numeric`); digits masked |
| VO-12 | P0 | Second enrollment for the same voter | refused with "see the operator" at match and at commit |
| VO-13 | P1 | Approval required | with the setting on, voter sees "waiting for approval"; unlock refused until the operator approves (cross-role) |
| VO-14 | P0 | Unlock with correct PIN while a session is open | reaches `/vote`; live notice shows position, stage, scope and a countdown |
| VO-15 | P0 | Unlock with wrong PIN | generic error; 5 consecutive wrong PINs lock the device; locked page says to see the operator; the right PIN no longer works |
| VO-16 | P1 | Operator clears lockout | the voter can unlock again (cross-role) |
| VO-17 | P1 | Operator revokes device | the voter's next request clears the cookie and goes to `/enroll`; can enroll again |
| VO-18 | P0 | No session open | "No position is open" message; the page changes by itself when the operator starts one (SSE) |
| VO-19 | P0 | Ballot appears after the random delay | link hidden, then shown within 0-`max` seconds; countdown never reset by the delay |
| VO-20 | P0 | Ballot: pick, review, submit | nominee cards and Abstain listed; review shows the choice and the "cannot change" notice; submit returns a receipt with an inclusion code, participation stamp and QR |
| VO-21 | P0 | Ballot: go back and change | returns to the choices with the previous selection kept; focus returns to it |
| VO-22 | P0 | Ballot: nothing selected | review blocked with a clear message |
| VO-23 | P0 | Double submit and refresh | double-tap sends one request (button disables); a retry with the same inclusion code returns the same receipt; the operator's turnout rises by exactly 1 |
| VO-24 | P0 | One ballot per voter per session | after voting, `/vote/ballot` and a forged resubmit give a clear "already recorded" outcome (409), not a second ballot |
| VO-25 | P0 | Ineligible voter (outside scope) | "Not eligible for this position"; no ballot rendered; a forged submit returns 403 |
| VO-26 | P0 | Session closes while the ballot is open | submit returns the "voting has closed, not recorded" message (410); choice never recorded |
| VO-27 | P1 | Server busy (503 with Retry-After) | simulate with `page.route`; message shows the wait; one automatic retry; no double ballot |
| VO-28 | P1 | Connection lost during submit | `context.setOffline`; message says it is safe to retry; retry gives the same receipt |
| VO-29 | P1 | Receipt screen | "I am finished" returns to unlock immediately; with no action it locks after 60 s (use `page.clock` for the browser timer only); code, stamp and QR cleared from the DOM afterwards |
| VO-30 | P1 | Paused session | voter sees the paused page; the ballot cannot be submitted; resumes after the operator resumes |
| VO-31 | P1 | SSE fallback | block `/session/events` with `page.route`; state still updates through `/session/state` polling within 15 s |
| VO-32 | P1 | Second position | after the first closes, the voter unlocks again (PIN required again) and votes; sealed ballots differ per session |
| VO-33 | P1 | Receipt check | `/results/{id}/check`: valid inclusion code accepted, wrong code rejected, valid stamp accepted, and the two checks stay separate |
| VO-34 | P1 | Public results | `/results` shows only published positions; no per-voter data; the published ballot list does not identify voters |
| VO-35 | P2 | Cleared cookies | voter is told to see the operator (cannot self re-enroll) |

### 6.3 Cross-role journeys (golden paths)

| ID | Pri | Journey |
|---|---|---|
| J-01 | P0 | **Full small election.** Operator sets up, imports 60 voters, adds 1 position with 3 nominees, imports keys, opens. 25 voters (above the 20-ballot batch threshold) enroll and vote across several contexts. Operator closes, reconciles, tallies with the passphrase, publishes. Assert the published counts equal the votes the test cast, and `/display` shows the winner. |
| J-02 | P0 | **Two-stage election with top-3 and tie.** Votes arranged so no one reaches `3N >= 2R`, top-3 review, a third-place tie broken by the operator with a reason, stage 2, winner. |
| J-03 | P1 | **Unopposed and vacancy.** One position with one nominee elected unopposed; later vacated; replacement vote excludes the previous holder. |
| J-04 | P0 | **Restart mid-session.** Kill and restart the server with a session open: the session is suspended, voters see the paused page, the operator resumes with a reason and new duration, voting continues, and no voter can vote twice. Spool recovery loses no accepted ballot. |
| J-05 | P1 | **Void and rerun.** Void a session after some ballots; voters can vote again in the rerun; the voided records are flagged in the audit. |
| J-06 | P1 | **Operator revokes mid-election.** Revoked voter is blocked at the next unlock; re-enrolls (with approval if enabled) and votes. |
| J-07 | P2 | **Backup and restore** mid-election into a fresh directory, then continue. |

### 6.4 Secrecy and integrity checks (run after J-01 and J-02)

These are black-box assertions on the artefacts, not on the UI.

- **Ballots file** (`ballots.db`, opened read-only): no column references a voter, no timestamp, no sequence number; row IDs are random.
- **Participation table**: no timestamp column; unique per `(voter_id, position_session_id)`.
- **Append-only**: attempting an `UPDATE` or `DELETE` on participation, ballots or audit through a raw connection fails (triggers).
- **Audit chain**: `chain.json` verifies end to end; the number of entries only grows.
- **Logs**: captured server stdout and stderr contain none of: any sealed payload, any inclusion code before the receipt page, any plaintext choice, per-voter timing lines.
- **No live counts**: during every open session, the console HTML, `/console/live` JSON, `/session/state` and the SSE stream contain no nominee names with numbers.
- **Keys**: the data directory contains no private key file.

### 6.5 Quality suites (run across the voter projects)

| ID | Pri | Check |
|---|---|---|
| Q-01 | P0 | `@axe-core/playwright` on every voter page state (enroll, error, confirm, PIN, unlock, waiting, open, ballot, review, receipt, paused, closed, not eligible) and every operator page: zero serious or critical violations |
| Q-02 | P0 | Keyboard-only voter path: Tab/Enter/Space completes enroll and a vote; skip link works; focus ring visible; focus lands on the review heading and on the receipt heading |
| Q-03 | P0 | Layout: no sideways scroll at 320, 360, 412 px, and with 200% text; sticky "Review my choice" never covers the focused option |
| Q-04 | P1 | Contrast: computed text/background pairs on each state meet 7:1 in light and dark (`colorScheme` emulation), borders 3:1 |
| Q-05 | P1 | Screen-reader semantics: labelled inputs, `fieldset`/`legend` on the ballot, `role=alert` on errors (and none when empty), `aria-live=polite` on the session notice, countdown excluded |
| Q-06 | P1 | Reduced motion and forced colors emulation: no transitions run; selected card still distinguishable |
| Q-07 | P1 | Visual regression screenshots at 375 px (light and dark) for the 8 key voter screens and the venue display; mask countdown, codes and stamps |
| Q-08 | P2 | Old-phone smoke: WebKit and a Chromium with `javaScriptEnabled=false` on `/vote` (noscript refresh link works) |
| Q-09 | P1 | Offline: after load, drop the network; local pages and assets still render (no CDN dependence) |

## 7. Delivery phases

| Phase | Work | Exit check |
|---|---|---|
| 0. Harness | `e2e/` scaffold, config, server fixture, pty bootstrap, roll generator, guards, page-object skeletons. Settle every **(confirm)** | `GET /health` test and OP-01 pass locally |
| 1. Operator setup | OP-01 to OP-17 | An election can be opened by script and by UI |
| 2. Voter enrollment and unlock | VO-01 to VO-18 | A voter reaches the waiting screen against a live operator |
| 3. Voting | VO-19 to VO-29, then J-01 | J-01 passes with 25 voters and correct counts |
| 4. Results and audit | OP-25 to OP-36, J-02, J-03, secrecy checks 6.4 | Published results and audit chain verified |
| 5. Resilience | J-04 to J-07, VO-27, VO-28, VO-30, VO-31 | Restart and busy-server paths pass |
| 6. Quality | Q-01 to Q-09 on all projects | Axe clean, visual baselines stored |
| 7. CI | workflow, artifacts, sharding | Green on a pull request, under the time budget |

## 8. CI

Add a job to `.github/workflows/ci.yml`, after the existing build step:

1. Reuse the release binary from `build-release.sh`.
2. `npm ci` in `e2e/`, then `npx playwright install --with-deps chromium webkit`.
3. Run `npx playwright test`. Journeys serial, other specs parallel (workers = 2 on a standard runner, each with its own server).
4. On failure upload the HTML report, traces (`trace: 'retain-on-failure'`), videos for journeys, and the captured server logs.
5. Retries: 0 for journeys (stateful, a retry would hide real faults), 1 for single-page UI specs.
6. Budget: smoke set (P0 only) under 10 minutes on pull requests; full set nightly.

## 9. Risks and open questions

1. **Terminal prompts (4.2).** Confirm `rpassword` needs a tty. If a pty is unreliable in CI, choose between a flag in `main.rs` and a prebuilt seeded data directory fixture.
2. **Where the tally reads the private key (4.1).** Confirm it comes from `EVOTE_KEY_DIR` and the encrypted file, not an upload field.
3. **Load.** A 1,000-phone venue cannot be reproduced with browser contexts. Cover it with a separate HTTP load script (SSE streams, submit bursts, the 20-ballot batch and the 503 path), outside this suite.
4. **Time.** Server timers are real time, so session specs cost 10 s or more. Keep them few and use Close now elsewhere.
5. **Known gaps to test as "expected to fail" until fixed:** strict birthdate format (VO-04), bare dead-end pages ("Not eligible"), no 1-minute warning announcement.
6. **Locator stability.** Copy changed on the UI branch. Merge it first or keep labels in page objects only.
7. **New tooling.** Node and Playwright are a new toolchain for a Rust-only repo. Decide whether `e2e/` lives in this repo or alongside it, and note it in `AGENTS.md`.
8. **Operator pages not yet audited** for markup. Phase 1 will record real locators and may need a handful of `data-testid` attributes.

## 10. Minimal config sketch (for Phase 0)

```ts
// playwright.config.ts
import { defineConfig, devices } from '@playwright/test';
export default defineConfig({
  testDir: './specs',
  fullyParallel: false,
  workers: process.env.CI ? 2 : 1,
  reporter: [['html'], ['list']],
  use: { trace: 'retain-on-failure', video: 'retain-on-failure' },
  projects: [
    { name: 'operator-desktop', testMatch: /operator\/.*\.spec\.ts/, use: { ...devices['Desktop Chrome'] } },
    { name: 'voter-phone',      testMatch: /(voter|journeys)\/.*\.spec\.ts/, use: { ...devices['Pixel 7'] } },
    { name: 'voter-small',      testMatch: /quality\/.*\.spec\.ts/, use: { ...devices['Pixel 7'], viewport: { width: 320, height: 640 } } },
    { name: 'voter-ios',        testMatch: /voter\/(happy|pin).*\.spec\.ts/, use: { ...devices['iPhone 14'] } },
    { name: 'display-tv',       testMatch: /quality\/display\.spec\.ts/, use: { viewport: { width: 1920, height: 1080 } } },
  ],
});
```
