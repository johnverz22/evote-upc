# Manual Testing Guide (macOS)

This guide walks through building, bootstrapping, and manually testing `evote-upc` end-to-end on a Mac as both the **operator** (one browser profile) and **voters** (other browser profiles or Incognito windows).

> **Why Docker:** `target/release/server` is a Linux `aarch64` ELF binary built by the pinned Rust 1.97.0 container. On macOS it cannot run natively, so every command below runs it inside Docker. The Playwright suite uses the `evote-e2e-runtime:latest` image for the same reason.

> **Rule:** Never use real voter data. Use invented names, license numbers, and birthdates.

---

## 1. Prerequisites

- macOS with **Docker Desktop** or **OrbStack** running.
- Images already built (they are on this machine):
  - `evote-e2e-runtime:latest` — minimal runtime image used by the e2e suite and `scripts/manual.sh`.
  - `evote-rust-tools:1.97.0` — toolchain image, also fine for running the binary.

If `evote-e2e-runtime:latest` is missing (`docker images` does not list it), build it once from the repo root:

```sh
docker build --target e2e-runtime -t evote-e2e-runtime:latest .
```

- Repo checked out at `~/Develop/evote-upc` (adjust paths if yours differs).
- Google Chrome or Chromium for the operator and voter windows.

---

## 2. Build the Release Binary

From the repo root:

```sh
./scripts/in-rust-container.sh ./scripts/build-release.sh
```

This produces `target/release/server`. The build takes a few minutes the first time; later runs reuse the Cargo cache.

---

## 3. Run the Server (one command)

From the repo root, run:

```sh
./scripts/manual.sh
```

That is the whole setup — no directories to create, no passwords to invent, no prompts. Before serving, the script rebuilds `target/release/server` and the `evote-e2e-runtime` Docker image; both steps are cached, so repeat runs only pay for what changed. On the **first** run the script creates `data/`, `keys/` and `backup/` under `/tmp/evote-manual`, creates the operator account and key set with throwaway credentials, then serves on `http://127.0.0.1:8080`. Later runs skip setup (a `.bootstrapped` marker) and just serve, so **restarting is the same command**. `Ctrl-C` stops it. To force a fresh bootstrap (which resets the operator credentials to the dummy values), delete `/tmp/evote-manual/.bootstrapped`.

**Dummy credentials** (safe to reuse; they are invented test values, never real ones):

- Operator login: `op_test` / `test-operator-password-123`
- Key passphrase for `/tally`: `test-key-passphrase-1234` (never stored)

Optional overrides:

```sh
EVOTE_MANUAL_PORT=18080 ./scripts/manual.sh      # different port (8080 may be taken)
EVOTE_MANUAL_BIND=0.0.0.0 ./scripts/manual.sh    # phones on the same Wi-Fi can reach it
EVOTE_MANUAL_DIR=/tmp/evote-other ./scripts/manual.sh   # separate data dir = separate test run
EVOTE_OPERATOR_PASSWORD=... ./scripts/manual.sh  # different dummy credentials
EVOTE_MANUAL_SKIP_BUILD=1 ./scripts/manual.sh    # skip release build + image check
```

What the script does:

- Rebuilds the release binary (`build-release.sh` via the Rust container) and builds the `evote-e2e-runtime` image only if the tag is missing — both cached.
- `mkdir -p` creates `data/`, `keys/` and `backup/` inside the container. Docker auto-creates the host dir for the `-v` mount — no host-side `mkdir` needed.
- On first run (or after deleting `.bootstrapped`): `operator-init` creates the operator account — **re-running it overwrites the username/password** (audited as `operator_reset`) — and `keygen` writes `election.pub`, `election.fingerprint`, `signing.pub`, `signing.fingerprint`, and encrypted `.key.age` files into `keys/`, but refuses to overwrite existing key files. Both read `EVOTE_OPERATOR_*` / `EVOTE_KEY_PASSPHRASE` instead of prompting; without those variables they still prompt interactively.
- `socat` forwards published port `8080` to the server on `127.0.0.1:18080` inside the container. Because the server always sees a loopback peer, the `/tally` passphrase entry is accepted (the tally route refuses non-loopback peers by design).

Environment variables used:

- `EVOTE_DATA_DIR` — SQLite databases (`main.db`, `ballots.db`).
- `EVOTE_KEY_DIR` — public keys and encrypted private keys; required for `/tally`.
- `EVOTE_BACKUP_DIR` — backup destination; must exist and be writable or `/operator/startup` demands a typed override reason.

Verify it is up:

```sh
curl -fsS http://127.0.0.1:8080/health
# -> ok
```

**Phone on the same Wi-Fi?** Use `EVOTE_MANUAL_BIND=0.0.0.0` and have voters open `http://<your-mac-ip>:8080` (or whatever `EVOTE_MANUAL_PORT` you chose). Only do this on a trusted network — traffic is plain HTTP. `/tally` still sees a loopback peer thanks to the `socat` hop.

---

## 4. Operator Walkthrough (Desktop Browser)

Use a normal Chrome window (not Incognito) for the operator.

1. **Sign in:** Open `http://127.0.0.1:8080/operator/login` and sign in with `op_test` / `test-operator-password-123` (or your `EVOTE_OPERATOR_*` overrides).
2. **Confirm UTC clock:** Go to `/operator/startup`, verify the displayed UTC time, and click **Time is correct** (required once per server process before any voting session can start).
3. **Settings (optional):** Go to `/operator/settings` to adjust Stage 1/2 default durations (`10–3600` s), **Voter address** (for the enrollment QR code), or **Require operator approval for enrollments**.
4. **License levels (optional):** `Local`, `General`, and `Ordained` are preloaded when the managed list is empty. Go to `/operator/roll/references` if you want to add or rename levels (e.g., `Student`, `Professional`).
5. **Guided setup wizard (`/operator/elections/new`):**
   Each step shows a one-line intro under the stepper; the Positions, Requirements, and Voters steps also offer a **Back** link to the previous step.
   - **Step 1 — Event:** On `/operator/elections`, click **New election**, enter **Name** and **Date**, and pick **Scope** (`National`, `District`, or `Section` — the select explains each). Pick an existing district/section, or choose **New district…** / **New section…** — the name field appears only then — and type the name (created as managed reference data on save). Click **Save and continue**.
   - **Step 2 — Positions:** Tick the preset offices under **Common positions** (titles are prefilled with the scope name for district/section events; presets already added disappear from the list) and click **Add positions**. The **Selected positions** table lists positions in order with **Up** / **Down** / **Remove** buttons, then click **Continue**.
   - **Step 3 — Requirements:** Each position is a collapsible card headed by its title, scope, and an **Advisory** badge — expand it to review or adjust scope, minimum license level, age range, and sex rules (or use **Same as previous**). The first position and any customized card start expanded. Click **Back** or **Save and continue**.
   - **Step 4 — Voters:** KPI counts show Voters / Districts / Sections loaded so far. Use the **Excel import** or **Add one voter** tab. For Excel: download the template, choose the `.xlsx` in the drop zone (both checkboxes now explain themselves — tick **Confirm new districts and sections** when the workbook has unknown districts/sections), click **Preview workbook**, then commit. CSV import is also available on the **Roll** tab. Click **Back**, **Skip for now**, or **Continue**.
     - Roll columns: `first_name,middle_name,last_name,license_number,birth_date,sex,district,section,license_level`. `birth_date` must be `YYYY-MM-DD`, `sex` must be `M` or `F`, and license numbers must be unique.
   - **Step 5 — Enrollment:** Click **Start enrollment** to display the universal QR code and voter URL. Voters enroll on their phones now (see Section 5). Only enrolled voters with an active device count toward `R` (the registered-voter base for Stage 1's two-thirds rule). Click **Continue** when ready.
   - **Step 6 — Launch:**
     - Optionally edit **Stage 1 name** (default `Nomination`), **Stage 2 name** (default `Election`), and **Duration of each stage** (`10–3600` s), then click **Save**.
     - Keys import automatically: because `EVOTE_KEY_DIR` points at `/tmp/evote-manual/keys`, the server reads `election.pub`, `signing.pub` and `backup.recipient` itself — no pasting needed. The paste forms remain as a fallback if the directory is not mounted.
     - Verify the **Readiness** checklist is clear (every item links to where it is fixed; nominees are confirmed on the console before each position starts). While any item is missing, **Open voting** stays disabled and the page says "Complete every readiness item above before opening voting."
     - Click **Open voting** once the checklist is clear (this closes enrollment, freezes `R` and the roll, and opens the **Console**).

---

## 5. Voter Walkthrough (Separate Browser Profiles)

Each voter needs their **own cookie jar** — the voter session cookie is `HttpOnly; SameSite=Strict`. On one Mac, use a different Chrome profile or an Incognito window per voter (right-click the dock icon → **New Incognito Window**, or `Cmd+Shift+N`).

1. **Landing & match (`/enroll`):** Visit `http://127.0.0.1:8080/` (or the QR address) — you are redirected to `/enroll`. Enter a voter's license number and birthdate **without dashes** (for example `TEST100000` and `19850412`; dashes are also accepted) and click **Continue**.
2. **Confirm (`/enroll/confirm`):** Review the preloaded record and click **Save and continue** (or edit a field to test the operator corrections queue at `/operator/elections/{id}/corrections`). If the operator enabled **Require operator approval for enrollments**, the record waits in the pending queue — approve it under **Enrollments** on the election page before the voter can set a PIN.
3. **Set PIN (`/enroll/pin`):** Enter a 4-digit PIN twice. Weak PINs are rejected: all-equal or repeated pairs (`1111`, `1212`, `1122`), ascending/descending sequences (`1234`, `4321`), keypad lines (`2580`, `0852`), the voter's birth year, `MMDD`, or `DDMM`. Click **Complete Enrollment**.
4. **Unlock (`/vote/unlock`):** Once the operator has started a position session, open `/vote/unlock`, enter the PIN, and click **Unlock**. Too many wrong PINs locks the device — the voter sees **Device Locked** and the operator clears it from the election's **Enrollments** page (**Clear lockout**).
5. **Vote (`/vote` → `/vote/ballot`):**
   - On `/vote`, check the live notice (position title, stage name such as `Stage 1: Nomination`, who may vote, and countdown) and click **Open the ballot**.
   - Select a nominee (the card highlights with a 3px border and `✓ Selected`) or **Abstain**, click **Review my choice**, then **Yes, submit my ballot** (or **No, go back and change**).
   - Verify the receipt shows an **Inclusion code** and **Participation stamp**. Keep it — you will check it later.
   - Click **I am finished** (or wait for auto-lock) and confirm the receipt clears.
   - Unlock again and revisit `/vote/ballot` to verify double-voting is blocked.

---

## 6. Live Console, Close, Reconcile, Tally & Publish

1. **Console before opening:** While the election is still `draft`/`registration`, `/operator/elections/{id}/console` shows a **Continue setup** callout pointing at the first incomplete step. There are no Start buttons and no start-up warning yet — both appear only once voting opens.
2. **Start session:** From the console, click **Start** on a position in the **Ready to start** group (blocked rows show a disabled Start plus one shared reason line, e.g. "Start is unavailable: start-up checks incomplete."). Positions are grouped as **Ready to start**, **Needs nominees**, **In progress / closed**, and **Published**; each row shows its state badge, `Registered voters: N · Nominees: M`, and a warning link to Nominees when the count is 0. On **Confirm nominees**, add nominees from the roll pool or add an outside nominee on the fly, confirm the duration, and click **Confirm nominees and start**.
3. **Verify secrecy on console:** while a session runs, the console shows **turnout only** — never candidate counts while voting is open. The session panel shows the position title, stage, a live countdown, and "N of R registered voters have taken part" with a progress bar.
4. **Close session:** Click **Close now** (or let the timer expire).
5. **Reconciliation:** Open the session's **Reconciliation** page and click **Run again** — expect `r1=pass; r2=pass; r3=pass; r4=pass`.
6. **Tally:** Open the session's **Tally** page, enter a wrong passphrase first to verify refusal, then enter the `keygen` passphrase and click **Count the ballots**.
7. **Publish:** Enter a typed reason and click **Publish**.
8. **Verify public views & audit:**
   - `/display` (venue projector screen): shows the published winner.
   - `/results`: shows published results.
   - `/results/{session_id}/check`: verify an inclusion code or participation stamp from a voter receipt.
   - `/operator/audit`: verify the banner reads `Audit chain verified` and `chain.json` downloads.

Optional extras worth trying:

- **Single nominee:** a position with only one nominee can be settled without a session via **elect-unopposed** on the position page.
- **Printed tally sheet:** `/operator/elections/{id}/print` produces a paper tally sheet.
- **Restart mid-session:** `Ctrl-C` the script and run `./scripts/manual.sh` again — voters see a paused state; the operator resumes or closes from the console.
- **Backup/restore:** `server backup-keygen <dir>` adds a backup key to an existing key set; backups land in `EVOTE_BACKUP_DIR`. Restore usage: `server restore --from <backup.tar.age> --key-dir <dir> --data-dir <dir>` (run offline, not while the server is up).

---

## 7. Automated Watchable Demo (alternative to manual clicking)

To watch the whole flow automatically in your local Chrome:

```sh
cd e2e
npm run demo
```

Optional environment variables:

- `DEMO_SLOW_MO=700`: delay in ms between browser actions (default `700`).
- `DEMO_VOTERS=4`: number of voters to enroll and cast ballots (default `4`).
- `DEMO_PAUSE_MS=1500`: pause in ms on key screens (receipt, tally, `/display`, `/results`).

---

## 8. Troubleshooting

- **`/health` does not answer / connection refused:** `./scripts/manual.sh` is not running or exited — check its terminal output.
- **`docker: command not found` / image missing:** install Docker Desktop or OrbStack. If `evote-e2e-runtime` is missing, run `docker build --target e2e-runtime -t evote-e2e-runtime:latest .`; `evote-rust-tools` is rebuilt automatically by `./scripts/in-rust-container.sh`.
- **First run skipped setup / no operator login works:** `/tmp/evote-manual/.bootstrapped` already exists from an earlier run — the script intentionally skips `operator-init` and `keygen`. For a clean slate, `Ctrl-C` the script, `rm -rf /tmp/evote-manual` (or your `EVOTE_MANUAL_DIR`), and run it again.
- **`/tally` rejects the passphrase:** it is the `EVOTE_KEY_PASSPHRASE` value (default `test-key-passphrase-1234`) used by `keygen` on the first run and is never stored — if lost or changed, start over with a clean slate.
- **Startup demands a backup override:** `EVOTE_BACKUP_DIR` was not set or the directory is missing/empty; the script creates it via `mkdir -p` — only an older manual run could hit this.
- **"Too many attempts" on `/enroll`:** license/birthdate matching is rate-limited; wait and retry.
- **Voter appears logged out / wrong voter:** each voter needs a separate profile or Incognito window; cookies do not cross profiles.
- **Ballot submit returns 503:** the server is busy; the browser retries automatically after `Retry-After`. Normal under load, not data loss.
