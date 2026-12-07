# Manual Testing Guide (macOS)

This guide walks through building, bootstrapping, and manually testing `evote-upc` end-to-end on a Mac as both the **operator** (one browser profile) and **voters** (other browser profiles or Incognito windows).

> **Why Docker:** `target/release/server` is a Linux `aarch64` ELF binary built by the pinned Rust 1.97.0 container. On macOS it cannot run natively, so every command below runs it inside Docker. The Playwright suite uses the `evote-e2e-runtime:latest` image for the same reason.

> **Rule:** Never use real voter data. Use invented names, license numbers, and birthdates.

---

## 1. Prerequisites

- macOS with **Docker Desktop** or **OrbStack** running.
- Images already built (they are on this machine):
  - `evote-e2e-runtime:latest` — minimal runtime image used by the e2e suite.
  - `evote-rust-tools:1.97.0` — toolchain image, also fine for running the binary.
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
3. **Settings (optional):** Go to `/operator/settings` to adjust Stage 1/2 default durations (`10–3600` s), `ballot_delay_max_seconds` (`0–20` s), or **Require operator approval for enrollments**.
4. **Departments:** Go to `/operator/departments` and create at least one department (e.g., `Board`).
5. **License levels (if your roll uses them):** Go to `/operator/roll/references` and add levels (e.g., `Student`, `Professional`).
6. **Create election:** Go to `/operator/elections`, fill in **Name**, **Date**, **Scope** (`National`, `District`, or `Section`), and click **Create draft event**.
7. **Import voter roll:** Open `/operator/elections/{id}/roll` and paste a CSV with the 9-column header:

   ```csv
   first_name,middle_name,last_name,license_number,birth_date,sex,district,section,license_level
   Avery,A,Abad,TEST-100000,1985-04-12,M,North,Alpha,Professional
   Blake,B,Bautista,TEST-100001,1987-07-19,F,North,Alpha,Professional
   Casey,C,Castro,TEST-100002,1990-11-03,M,South,Beta,Professional
   ```

   Check **Confirm new districts and sections** if `North`/`South`/`Alpha`/`Beta` do not exist yet, click **Preview import**, then **Commit valid rows atomically**.

   Roll rules enforced at preview: `first_name`, `last_name`, `license_number` are required; `birth_date` must be `YYYY-MM-DD`; `sex` must be exactly `M` or `F`; `middle_name` may be blank; `license_level` may be blank but must match a managed level if present; `district`/`section` must exist (or be confirmed as new) and the section must belong to its district; license numbers must be unique.

8. **Positions & nominees:** Open `/operator/elections/{id}/positions`, create a position (set Stage 1 / Stage 2 durations, e.g., `60` s), then open **Nominees**, add at least 2 nominees, and click **Mark position ready**.
9. **Registration, keys & open:** Return to `/operator/elections`:
   - Click **Start registration**.
   - Paste the contents of `/tmp/evote-manual/keys/election.pub` (and optionally `election.fingerprint`) and click **Import public key**.
   - Paste `signing.pub` and click **Import signing key**, then click **Back**.
   - Enter a reason and click **Open election** (this freezes the roll).

---

## 6. Voter Walkthrough (Separate Browser Profiles)

Each voter needs their **own cookie jar** — the voter session cookie is `HttpOnly; SameSite=Strict`. On one Mac, use a different Chrome profile or an Incognito window per voter (right-click the dock icon → **New Incognito Window**, or `Cmd+Shift+N`).

1. **Landing & match (`/enroll`):** Visit `http://127.0.0.1:8080/` — you are redirected to `/enroll`. Enter a voter's `license_number` and `birth_date` (`YYYY-MM-DD`) and click **Continue**.
2. **Confirm (`/enroll/confirm`):** Review the preloaded record and click **Save and continue** (or edit a field to test the operator corrections queue at `/operator/elections/{id}/corrections`). If the operator enabled **Require operator approval for enrollments**, the record waits in the pending queue — approve it under **Enrollments** on the election page before the voter can set a PIN.
3. **Set PIN (`/enroll/pin`):** Enter a 4-digit PIN twice. Weak PINs are rejected: all-equal or repeated pairs (`1111`, `1212`, `1122`), ascending/descending sequences (`1234`, `4321`), keypad lines (`2580`, `0852`), the voter's birth year, `MMDD`, or `DDMM`. Click **Complete Enrollment**.
4. **Unlock (`/vote/unlock`):** Once the operator has started a position session, open `/vote/unlock`, enter the PIN, and click **Unlock**. Too many wrong PINs locks the device — the voter sees **Device Locked** and the operator clears it from the election's **Enrollments** page (**Clear lockout**).
5. **Vote (`/vote` → `/vote/ballot`):**
   - On `/vote`, click the ballot link to open `/vote/ballot`.
   - Select a nominee (or **Abstain**), click **Review my choice**, then **Yes, submit my ballot** (or **No, go back and change**).
   - Verify the receipt shows an **Inclusion code**, **Participation stamp**, and QR code. Keep it — you will check it later.
   - Click **I am finished** (or wait for auto-lock) and confirm the receipt clears.
   - Unlock again and revisit `/vote/ballot` to verify double-voting is blocked.

---

## 7. Live Console, Close, Reconcile, Tally & Publish

1. **Start session:** From `/operator/elections/{id}/console`, start the Ready position (e.g., `60` seconds).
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
- **`docker: command not found` / image missing:** install Docker Desktop or OrbStack, then build images per `docs/` or rerun `./scripts/in-rust-container.sh ./scripts/build-release.sh` (it builds `evote-rust-tools`; `evote-e2e-runtime` is built by the e2e setup).
- **`/tally` rejects the passphrase:** it is the one typed during `keygen` in Section 3.2 (min 12 chars) and is never stored — if lost, re-run `keygen` into a fresh `EVOTE_KEY_DIR`.
- **Startup demands a backup override:** `EVOTE_BACKUP_DIR` was not set or is empty; either set it or type the override reason on `/operator/startup`.
- **"Too many attempts" on `/enroll`:** license/birthdate matching is rate-limited; wait and retry.
- **Voter appears logged out / wrong voter:** each voter needs a separate profile or Incognito window; cookies do not cross profiles.
- **Ballot submit returns 503:** the server is busy; the browser retries automatically after `Retry-After`. Normal under load, not data loss.
- **Want a clean slate:** stop the container (`Ctrl-C`) and `rm -rf /tmp/evote-manual`, then repeat Sections 3–4.
