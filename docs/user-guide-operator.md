# Operator Guide

This guide covers setting up an election, enrolling voters, running live voting sessions, tallying, and publishing results from the desktop operator console.

## 1. Sign In and Start-Up Checks

1. Open `/operator/login` and sign in with your operator username and password.
2. Go to **Start-up checks** (`/operator/startup`) in the top bar:
   - Verify the displayed UTC time and click **Time is correct** (required once after every server start).
   - Confirm backup media is ready (or enter a typed override reason if running without `EVOTE_BACKUP_DIR`).
3. Optional global configuration:
   - **Settings** (`/operator/settings`): set default Stage 1 and Stage 2 durations (`10–3600` seconds), random ballot delay (`0–20` seconds), **Voter address** (the URL encoded in the enrollment QR code), and **Require operator approval for enrollments**.
   - **Audit log** (`/operator/audit`): inspect the hash-chained audit trail and download `chain.json`.
   - **Districts, sections and license levels** (`/operator/roll/references`, linked from **Roll**): `Local`, `General`, and `Ordained` license levels are preloaded automatically when the list is empty; add, rename, or reorder levels as needed.

## 2. Guided Setup Wizard

Click **Elections** in the top bar, then **New election** (`/operator/elections/new`) to walk through the 6-step setup wizard. Every step saves on submit, so you can reload or return later using **Continue setup** on the Elections list.

### Step 1: Event
Enter the election **Name**, **Date**, and **Scope** (`National`, `District`, or `Section`, plus District/Section names as needed), then click **Save and continue**.

### Step 2: Positions
- Tick any **Common positions** offered for the event's scope. For district and section events, titles are prefilled with the scope name (editable).
- To add another position, type its **Position title** (include any department in the title, e.g., `Treasurer, Finance`) and click **Add**.
- Use **Up**, **Down**, and **Remove** to adjust the running order, then click **Continue**.

### Step 3: Requirements
Review or edit the optional, advisory nominee requirements for each position: **Scope**, **Minimum license level**, **Minimum age**, **Maximum age**, and **Sex**. Use **Same as above** to copy the previous card's rules, then click **Save and continue**.

### Step 4: Voters
- Upload an Excel workbook (`.xlsx`) via **Preview workbook** → **Commit valid rows atomically** (a template is linked on the card), or add individual voters with **Add one voter**.
- Full CSV import and export are also available anytime on the **Roll** tab.
- Click **Continue** (or **Skip for now** to return later).

### Step 5: Enrollment
1. Click **Start enrollment** to move the election from `draft` to `registration`.
2. Show the **Scan to enroll** QR code (or open **Printable QR page**) so voters can enroll on their phones using their license number and birthdate without dashes.
3. Monitor **Enrolled** vs. **Waiting for approval**. If approval is required or a voter locks their PIN, open **Enrollment list** (`/operator/elections/{id}/enrollments`) to **Approve**, **Revoke**, or **Clear lockout**.
4. Review any voter-submitted profile edits on the **Corrections** tab.
5. Click **Continue** when enrollment is ready.

### Step 6: Launch
1. **Stage names and duration:** Customize **Stage 1 name** (default `Nomination`) and **Stage 2 name** (default `Election`, `1–40` characters) and set **Duration of each stage (seconds)** (`10–3600`). Click **Save**. Stage names lock once voting opens.
2. **Session plan:** Review the running order and **Registered so far** (`R`) per position. `R` counts only voters in the position's scope who have an active enrolled device when voting opens.
3. **Keys:** Import `election.pub` (with optional `election.fingerprint`), `signing.pub`, and `backup.recipient`.
4. **Readiness:** Confirm the checklist is empty (each remaining item links directly to where it is fixed). Note that nominees are confirmed on the console before each position starts.
5. Enter a **Reason to open** and click **Open voting**. This closes enrollment, freezes `R` and the roll, and takes you to the **Console**.

## 3. Running Voting on the Console

Inside an open election, the election tab bar gives access to **Console**, **Positions**, **Roll**, **Registration**, **Corrections**, **Results**, and **Print**.

1. **Start a position:** On **Console**, click **Start** next to a position.
2. **Confirm nominees:** Add nominees from the eligible roll pool or add an outside person with a typed reason, confirm the session duration, and click **Confirm nominees and start**.
3. **Monitor live turnout:** While a session is open, the console displays turnout counts and remaining time only — candidate tallies are never shown during voting.
4. **End or adjust a session:** Let the timer expire or click **Close now**. You can also **Extend** an open session or **Resume** a session that was paused by a server restart.
5. **Special actions (require a typed reason):** **Void** a session, **Elect unopposed** when only one nominee exists, or **Vacate** a position to run a vacancy round using the frozen `R`.

## 4. Reconciliation, Tally, and Publishing

1. **Reconciliation:** After closing a session, open **Reconciliation** and click **Run again** to verify checks `r1` through `r4` pass.
2. **Tally:** Open **Tally**, enter the key passphrase (wrong passphrases lock the form after 5 failed attempts), and click **Count the ballots**.
   - Stage 1 elects a nominee outright when integer `3 * N >= 2 * R`.
   - If Stage 1 elects nobody, open **Top 3** to select the Stage 2 finalists (or **Tie** if tied) and start Stage 2 from the console.
3. **Publish:** On the tally page, enter a **Reason** and click **Publish**. Published results appear immediately on `/results` and the projector screen `/display`.
4. **Print & Audit:** Open the **Print** tab for a paper tally sheet with fingerprints, Merkle roots, and the audit head hash. Visit **Audit log** to confirm `Audit chain verified`.
