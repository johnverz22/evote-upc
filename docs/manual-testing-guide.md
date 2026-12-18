# Manual Testing Guide (macOS)

This guide walks through building, bootstrapping, and manually testing `evote-upc` end-to-end on a Mac as both the **operator** (one browser profile) and **voters** (other browser profiles or Incognito windows).

> **Why Docker:** `target/release/server` is a Linux `aarch64` ELF binary built by the pinned Rust 1.97.0 container. On macOS it cannot run natively, so every command below runs it inside Docker. The Playwright suite uses the `evote-e2e-runtime:latest` image for the same reason.

> **Rule:** Never use real voter data. Use invented names, license numbers, and birthdates.

---

## 1. Prerequisites

- macOS with **Docker Desktop** or **OrbStack** running.
- Images already built (they are on this machine):
  - `evote-e2e-runtime:latest` — minimal runtime image used by the e2e suite and every `docker run` below.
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

## 3. One-Time Bootstrap

Pick a scratch directory for this test run (it holds the databases, keys, and backups — delete it to start over):

```sh
mkdir -p /tmp/evote-manual/data /tmp/evote-manual/keys /tmp/evote-manual/backup
```

All `docker run` commands below assume your shell is in the repo root.

### 3.1 Create the operator account

`operator-init` prompts for a username and password on a TTY, so the container needs `-it`:

```sh
docker run --rm -it \
  -v "$(pwd):/workspace:ro" \
  -v /tmp/evote-manual:/tmp/evote-manual \
  -e EVOTE_DATA_DIR=/tmp/evote-manual/data \
  evote-e2e-runtime:latest \
  /workspace/target/release/server operator-init
```

Write down the username and password — there is no password reset.

### 3.2 Generate the election and signing keys

`keygen` prompts for a passphrase (minimum 12 characters). It writes `election.pub`, `election.fingerprint`, `signing.pub`, `signing.fingerprint`, and encrypted `.key.age` files into the key directory:

```sh
docker run --rm -it \
  -v "$(pwd):/workspace:ro" \
  -v /tmp/evote-manual:/tmp/evote-manual \
  evote-e2e-runtime:latest \
  /workspace/target/release/server keygen /tmp/evote-manual/keys
```

Write down the passphrase — it is required at `/tally` and is never stored.

---

## 4. Start the Server

Run this in a dedicated terminal and leave it running:

```sh
docker run --rm -i \
  -p 127.0.0.1:8080:8080 \
  -v "$(pwd):/workspace:ro" \
  -v /tmp/evote-manual:/tmp/evote-manual \
  -e EVOTE_DATA_DIR=/tmp/evote-manual/data \
  -e EVOTE_KEY_DIR=/tmp/evote-manual/keys \
  -e EVOTE_BACKUP_DIR=/tmp/evote-manual/backup \
  evote-e2e-runtime:latest sh -c \
  'socat TCP-LISTEN:8080,bind=0.0.0.0,fork,reuseaddr TCP:127.0.0.1:18080 & EVOTE_ADDR=127.0.0.1:18080 exec /workspace/target/release/server'
```

What this does:

- Publishes container port `8080` on **your Mac's loopback only** (`127.0.0.1:8080`), so only this machine can reach it.
- `socat` forwards traffic to the server on `127.0.0.1:18080` inside the container. Because the server always sees a loopback peer, the `/tally` passphrase entry is accepted (the tally route refuses non-loopback peers by design).

Environment variables used:

- `EVOTE_DATA_DIR` — SQLite databases (`main.db`, `ballots.db`).
- `EVOTE_KEY_DIR` — public keys and encrypted private keys; required for `/tally`.
- `EVOTE_BACKUP_DIR` — backup destination. If unset or empty, `/operator/startup` demands a typed override reason.

Verify it is up:

```sh
curl -fsS http://127.0.0.1:8080/health
# -> ok
```

**Phone on the same Wi-Fi?** Change `-p 127.0.0.1:8080:8080` to `-p 8080:8080` (binds all interfaces) and have voters open `http://<your-mac-ip>:8080`. Only do this on a trusted network — traffic is plain HTTP. `/tally` still sees a loopback peer thanks to the `socat` hop.

---

## 5. Operator Walkthrough (Desktop Browser)

Use a normal Chrome window (not Incognito) for the operator.

1. **Sign in:** Open `http://127.0.0.1:8080/operator/login` and sign in with the credentials from Section 3.1.
2. **Confirm UTC clock:** Go to `/operator/startup`, verify the displayed UTC time, and click **Time is correct** (required once per server process before any voting session can start).
3. **Settings (optional):** Go to `/operator/settings` to adjust Stage 1/2 default durations (`10–3600` s), `ballot_delay_max_seconds` (`0–20` s), **Voter address** (for the enrollment QR code), or **Require operator approval for enrollments**.
4. **License levels (optional):** `Local`, `General`, and `Ordained` are preloaded when the managed list is empty. Go to `/operator/roll/references` if you want to add or rename levels (e.g., `Student`, `Professional`).
5. **Guided setup wizard (`/operator/elections/new`):**
   - **Step 1 — Event:** On `/operator/elections`, click **New election**, enter **Name**, **Date**, and **Scope** (`National`, `District`, or `Section`), pick an existing district/section or choose **New district…** / **New section…** and type the name (created as managed reference data on save), then click **Save and continue**.
   - **Step 2 — Positions:** Tick any common positions (prefilled with the scope name for district/section events) or type a custom title (include the department in the title, e.g. `Treasurer, Finance`) and click **Add**, then **Continue**.
   - **Step 3 — Requirements:** Review or adjust advisory scope, minimum license level, age range, and sex rules for each position (or use **Same as above**), then click **Save and continue**.
   - **Step 4 — Voters:** Upload an Excel workbook (`.xlsx`) or add voters one by one with the reception form (CSV import is also available on the **Roll** tab). Check **Confirm new districts and sections** if needed, preview, and commit. Click **Continue**.
     - Roll columns: `first_name,middle_name,last_name,license_number,birth_date,sex,district,section,license_level`. `birth_date` must be `YYYY-MM-DD`, `sex` must be `M` or `F`, and license numbers must be unique.
   - **Step 5 — Enrollment:** Click **Start enrollment** to display the universal QR code and voter URL. Voters enroll on their phones now (see Section 6). Only enrolled voters with an active device count toward `R` (the registered-voter base for Stage 1's two-thirds rule). Click **Continue** when ready.
   - **Step 6 — Launch:**
     - Optionally edit **Stage 1 name** (default `Nomination`), **Stage 2 name** (default `Election`), and **Duration of each stage** (`10–3600` s), then click **Save**.
     - Keys import automatically: because `EVOTE_KEY_DIR` points at `/tmp/evote-manual/keys`, the server reads `election.pub`, `signing.pub` and `backup.recipient` itself — no pasting needed. The paste forms remain as a fallback if the directory is not mounted.
     - Verify the **Readiness** checklist is clear (every item links to where it is fixed; nominees are confirmed on the console before each position starts).
     - Enter a **Reason to open** and click **Open voting** (this closes enrollment, freezes `R` and the roll, and opens the **Console**).

---

## 6. Voter Walkthrough (Separate Browser Profiles)

Each voter needs their **own cookie jar** — the voter session cookie is `HttpOnly; SameSite=Strict`. On one Mac, use a different Chrome profile or an Incognito window per voter (right-click the dock icon → **New Incognito Window**, or `Cmd+Shift+N`).

1. **Landing & match (`/enroll`):** Visit `http://127.0.0.1:8080/` (or the QR address) — you are redirected to `/enroll`. Enter a voter's license number and birthdate **without dashes** (for example `TEST100000` and `19850412`; dashes are also accepted) and click **Continue**.
2. **Confirm (`/enroll/confirm`):** Review the preloaded record and click **Save and continue** (or edit a field to test the operator corrections queue at `/operator/elections/{id}/corrections`). If the operator enabled **Require operator approval for enrollments**, the record waits in the pending queue — approve it under **Enrollments** on the election page before the voter can set a PIN.
3. **Set PIN (`/enroll/pin`):** Enter a 4-digit PIN twice. Weak PINs are rejected: all-equal or repeated pairs (`1111`, `1212`, `1122`), ascending/descending sequences (`1234`, `4321`), keypad lines (`2580`, `0852`), the voter's birth year, `MMDD`, or `DDMM`. Click **Complete Enrollment**.
4. **Unlock (`/vote/unlock`):** Once the operator has started a position session, open `/vote/unlock`, enter the PIN, and click **Unlock**. Too many wrong PINs locks the device — the voter sees **Device Locked** and the operator clears it from the election's **Enrollments** page (**Clear lockout**).
5. **Vote (`/vote` → `/vote/ballot`):**
   - On `/vote`, check the live notice (position title, stage name such as `Stage 1: Nomination`, who may vote, and countdown) and click **Open the ballot**.
   - Select a nominee (the card highlights with a 3px border and `✓ Selected`) or **Abstain**, click **Review my choice**, then **Yes, submit my ballot** (or **No, go back and change**).
   - Verify the receipt shows an **Inclusion code**, **Participation stamp**, and QR code. Keep it — you will check it later.
   - Click **I am finished** (or wait for auto-lock) and confirm the receipt clears.
   - Unlock again and revisit `/vote/ballot` to verify double-voting is blocked.

---

## 7. Live Console, Close, Reconcile, Tally & Publish

1. **Start session:** From `/operator/elections/{id}/console`, click **Start** on a position. On **Confirm nominees**, add nominees from the roll pool or add an outside nominee on the fly, confirm the duration, and click **Confirm nominees and start**.
2. **Verify secrecy on console:** `/operator/elections/{id}/console` shows **turnout only** — never candidate counts while voting is open.
3. **Close session:** Click **Close now** (or let the timer expire).
4. **Reconciliation:** Open the session's **Reconciliation** page and click **Run again** — expect `r1=pass; r2=pass; r3=pass; r4=pass`.
5. **Tally:** Open the session's **Tally** page, enter a wrong passphrase first to verify refusal, then enter the `keygen` passphrase and click **Count the ballots**.
6. **Publish:** Enter a typed reason and click **Publish**.
7. **Verify public views & audit:**
   - `/display` (venue projector screen): shows the published winner.
   - `/results`: shows published results.
   - `/results/{session_id}/check`: verify an inclusion code or participation stamp from a voter receipt.
   - `/operator/audit`: verify the banner reads `Audit chain verified` and `chain.json` downloads.

Optional extras worth trying:

- **Single nominee:** a position with only one nominee can be settled without a session via **elect-unopposed** on the position page.
- **Printed tally sheet:** `/operator/elections/{id}/print` produces a paper tally sheet.
- **Restart mid-session:** `Ctrl-C` the server container and start it again (Section 4) — voters see a paused state; the operator resumes or closes from the console.
- **Backup/restore:** `server backup-keygen <dir>` adds a backup key to an existing key set; backups land in `EVOTE_BACKUP_DIR`. Restore usage: `server restore --from <backup.tar.age> --key-dir <dir> --data-dir <dir>` (run offline, not while the server is up).

---

## 8. Automated Watchable Demo (alternative to manual clicking)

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

## 9. Troubleshooting

- **`/health` does not answer / connection refused:** the `docker run` from Section 4 is not running or exited — check its terminal output.
- **`docker: command not found` / image missing:** install Docker Desktop or OrbStack. If `evote-e2e-runtime` is missing, run `docker build --target e2e-runtime -t evote-e2e-runtime:latest .`; `evote-rust-tools` is rebuilt automatically by `./scripts/in-rust-container.sh`.
- **`/tally` rejects the passphrase:** it is the one typed during `keygen` in Section 3.2 (min 12 chars) and is never stored — if lost, re-run `keygen` into a fresh `EVOTE_KEY_DIR`.
- **Startup demands a backup override:** `EVOTE_BACKUP_DIR` was not set or is empty; either set it or type the override reason on `/operator/startup`.
- **"Too many attempts" on `/enroll`:** license/birthdate matching is rate-limited; wait and retry.
- **Voter appears logged out / wrong voter:** each voter needs a separate profile or Incognito window; cookies do not cross profiles.
- **Ballot submit returns 503:** the server is busy; the browser retries automatically after `Retry-After`. Normal under load, not data loss.
- **Want a clean slate:** stop the container (`Ctrl-C`) and `rm -rf /tmp/evote-manual`, then repeat Sections 3–4.
