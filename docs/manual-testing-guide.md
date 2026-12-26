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

That is the whole setup — no directories to create, no passwords to invent, no prompts. Before serving, the script rebuilds `target/release/server` and the `evote-e2e-runtime` Docker image; both steps are cached, so repeat runs only pay for what changed. On the **first** run the script creates `data/` under `/tmp/evote-manual`, creates the operator account with throwaway credentials, then serves on `http://127.0.0.1:8080`. Later runs skip setup (a `.bootstrapped` marker) and just serve, so **restarting is the same command**. `Ctrl-C` stops it. To force a fresh bootstrap (which resets the operator credentials to the dummy values), delete `/tmp/evote-manual/.bootstrapped`.

**Dummy credentials** (safe to reuse; they are invented test values, never real ones):

- Operator login: `op_test` / `test-operator-password-123`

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
- `mkdir -p` creates `data/` inside the container. Docker auto-creates the host dir for the `-v` mount — no host-side `mkdir` needed.
- On first run (or after deleting `.bootstrapped`): `operator-init` creates the operator account — **re-running it overwrites the username/password** (audited as `operator_reset`). It reads `EVOTE_OPERATOR_*` instead of prompting; without those variables it prompts interactively.
- `socat` forwards published port `8080` to the server on `127.0.0.1:18080` inside the container. Because the server always sees a loopback peer, operator sign-in and counting are accepted (they refuse other machines by design).

Environment variables used:

- `EVOTE_DATA_DIR` — SQLite databases (`main.db`, `ballots.db`).

Verify it is up:

```sh
curl -fsS http://127.0.0.1:8080/health
# -> ok
```

**Phone on the same Wi-Fi?** Use `EVOTE_MANUAL_BIND=0.0.0.0` and have voters open `http://<your-mac-ip>:8080` (or whatever `EVOTE_MANUAL_PORT` you chose). Only do this on a trusted network — traffic is plain HTTP. Counting still sees a loopback peer thanks to the `socat` hop.

---

## 4. Operator Walkthrough (Desktop Browser)

Use a normal Chrome window at `http://127.0.0.1:8080/operator` and sign in with `op_test` / `test-operator-password-123`. Follow the [operator guide](user-guide-operator.md) through **Prepare**: event, voter list, a position with at least two nominees, **Start phone sign-ups**.

`scripts/manual.sh` runs the server in a container. Its `socat` hop makes the browser look local, so the operator screens work.

## 5. Voter Walkthrough (Separate Browser Profiles)

Each voter needs their own cookie jar: use a different Chrome profile or Incognito session per voter.

1. Open `http://127.0.0.1:8080/` and follow the [voter guide](user-guide-voter.md) to sign up.
2. Check a weak PIN (`1111`, `1234`, your birth year) is refused.
3. After the operator opens voting and starts a position, unlock, vote and keep the code.
4. Reload during the receipt: it stays. Unlock again and send a second ballot: it is refused.

## 6. Run, Publish and Check

1. **Run:** confirm the time, **Start voting**, watch turnout only.
2. **Close voting**, wait for the counts, **Publish**.
3. `/display` and `/results` show the result.
4. **Check receipt** with the code from step 5.3 says **Counted**.
5. **Audit** says **Audit chain verified** and the chain downloads.

Also try: a position with one nominee (**Declare elected unopposed**), the **Print sheet**, and a restart during a round (`Ctrl-C`, run the script again, then **Resume with 1 minute**). Test a real Android phone and iPhone with `EVOTE_MANUAL_BIND=0.0.0.0` (task T4.3).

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
- **First run skipped setup / no operator login works:** `/tmp/evote-manual/.bootstrapped` already exists from an earlier run — the script intentionally skips `operator-init`. For a clean slate, `Ctrl-C` the script, `rm -rf /tmp/evote-manual` (or your `EVOTE_MANUAL_DIR`), and run it again.
- **"Too many attempts" at sign-up:** license/birthdate matching is rate-limited; wait and retry.
- **Voter appears logged out / wrong voter:** each voter needs a separate profile or Incognito window; cookies do not cross profiles.
- **Ballot submit returns 503:** the server is busy; the browser retries automatically after `Retry-After`. Normal under load, not data loss.
