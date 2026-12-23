# UI revision plan

> **Superseded 2026-12-23** by [react-migration-plan.md](react-migration-plan.md). Kept for wording, palette and accessibility notes.

Status: all decisions confirmed 2026-12-07 (section 2); the answers to the earlier open questions are recorded in section 7; phases 1, 2 and 3A done, phase 3B code complete and run, phase 4 batches 1 to 4 done and tested; the common-position presets and license levels are supplied (section 4). Next: phase 4 batch 5.

This plan covers four requested changes and a new color palette:

1. Remove department management. The department becomes part of the position name.
2. Fix the operator UI. It currently reuses the enlarged mobile styles, the menus are plain link rows, and the select chevron sits in the wrong place.
3. Build the operator pages from reusable components so they look and behave the same. Use Tailwind, and decide between React, Vue or no client framework.
4. Replace the color palette, taking only what is needed from the supplied civic design-system note.
5. Replace the scattered setup pages with a guided, stepped setup when an election is first created (section 4): event details, positions, requirements per position, voter roll, voter enrollment through one QR code, then launch with two editable stage names and one stage duration.

Where this plan conflicts with `docs/software-plan.md` or `docs/design-specification.md` (both still describe departments), this plan wins for these changes and those two documents are updated as part of phase 1.

## 1. What is in the code today

| Area | Finding |
| --- | --- |
| Pages | About 80 `web::page(...)` calls. Operator pages are HTML strings written inline in `lib.rs` (2,567 lines), `console.rs`, `actions.rs`, `approve.rs`, `tally_route.rs`, `tie.rs`, `results.rs`, `startup.rs`, `reconcile_route.rs`, `audit_route.rs` and others. Each page builds its own markup, so layouts drift. |
| Styles | One stylesheet, `app.css` (about 150 lines), written for elderly voters on phones: 20px root size, 56px touch targets, full-width buttons, `body { max-width: 40rem }`. Operators on a desktop get the same thing, which is what the screenshot shows (huge inputs, one narrow column, a link row as navigation). |
| Selects | 11 `<select>` elements use the browser default control at the enlarged size. The chevron is drawn by the browser and sits against the right edge, partly clipped. |
| Tables | 12 `<table>` elements, all styled by one rule that makes the table `display: block` and scroll sideways. |
| Navigation | A line of links, for example `Departments | Settings | Start-up checks`. No persistent menu and no election-level sub navigation. |
| Setup flow | Creating an election is one form on `/operator/elections`. Everything else (positions, nominee rules, roll, registration, keys, ready, open) is a separate page reached from a link row, in an order the operator has to know. The real order, taken from `e2e/fixtures/operator.ts`, is: create election, import roll, start registration, import the tally public key, signing key and backup recipient, add positions, add nominees, mark each position ready, open. Nothing tells the operator what is missing. |
| Constraints | The binary is one Rust executable. `AGENTS.md` requires embedded assets only (no CDN, no external fonts), works offline, and the CSP is `default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:`. No inline styles are allowed. Rules stay out of JavaScript. |
| Departments | A `departments` table, `positions.department_id`, `DepartmentId` in `election-core`, store functions (create, rename, remove, reorder, `DepartmentInUse`), five operator routes, a department `<select>` on the positions form, and `department` in the live session JSON, the venue display, the ballot, printed results, results pages and `session-live.js`. The e2e specs in `e2e/specs/operator/setup.spec.ts` and `e2e/fixtures/operator.ts` also create departments. |

## 2. Decisions (all confirmed 2026-12-07)

| # | Decision | Consequence |
| --- | --- | --- |
| 1 | No React or Vue. Pages stay server-rendered with htmx. | No JSON API, no Node runtime toolchain, existing route tests keep working. A client framework would add about 60 JSON endpoints and a rewrite of the HTML-asserting tests, and would put CSRF, reason prompts and error handling in two places. |
| 2 | Tailwind through the standalone CLI (single binary, no Node), pinned version and SHA-256. The generated `crates/web-assets/assets/app.css` is committed. CI regenerates it and fails on a diff. | `cargo build` needs no non-Rust tool. The CLI scans `crates/server/src/**/*.rs` and `crates/web-assets/templates/*.html`. |
| 3 | Components are Rust functions using the `maud` crate. | New dependency: added to `[workspace.dependencies]` and checked by `cargo-deny`. Output is escaped by default, which replaces the hand-built `format!` HTML. |
| 4 | No existing data. The migration drops departments and does not rewrite titles. | Simpler migration. Operators type the department into the position title. |
| 5 | Keep dark mode, with tokens derived from the new palette and checked by a contrast script. | The script fails the build below AA (3:1 for control outlines). |
| 6 | System font stack. No bundled font. | Nothing to license or vendor. Codes use the system monospace with `tabular-nums slashed-zero`. |
| 7 | The setup wizard is server-rendered, one URL per step, and every step saves when it is submitted. | The election exists as a `draft` from step 1, so a closed tab or a reload loses nothing and the operator resumes where they stopped. No client state, no new JSON endpoints. |
| 8 | Step completion is derived from the data, never stored. | No new "wizard progress" column. A step is done when its data is valid, so editing a position later cannot leave a stale checkmark. |
| 9 | The two stage names are display labels only. Stage numbers 1 and 2 stay the identity everywhere that is signed, stored or counted. Names lock when voting opens. | The rules in section 6 of `docs/software-plan.md` do not change. Names live on the election (migration 0009), default to "Nomination" and "Election", and always appear with the number, for example "Stage 1: Nomination". They can change in `draft` and `registration`, which is before any session can start; every change is audited. |
| 10 | The common positions are a hard-coded list of four in `election-core`: Presbyter, Secretary, Apostolic Men's Department President, Apostolic Men's Secretary. Each carries preset requirements: minimum license level, minimum and maximum age, and sex. The operator edits titles and requirements freely. | No catalog table and no catalog screen. Ticking a position copies its title and its requirements into an ordinary position, so step 3 opens already filled for them. When the event scope is a district or a section, the title box is prefilled with the scope name in front (for example "Section Alpha Presbyter"), as a suggestion the operator can edit. Later changes to the list affect no existing election. |
| 11 | Nominees are not a setup step. They are confirmed on the console just before each position starts. | The pool is the roll voters inside the position's scope, and a new nominee (roll voter or outside person) can be added on the fly. Names can be added before each session and never after it starts. Nominees are not required before voting opens, so the launch checklist does not list them. |
| 12 | Enrollment is its own setup step (step 5), between the roll and launch. The operator shows one universal QR code for the whole event. A voter enrolls with license number and birth date typed without dashes. | The server strips dashes and spaces from both inputs before matching (stored values are unchanged) and accepts the birth date as `YYYYMMDD` or `YYYY-MM-DD`. The PIN and device steps do not change. The step starts registration, so there is no one-button launch that skips phones. |
| 13 | `R` counts only voters from the roll who have enrolled a device: the voters inside a position's scope who hold an active device when voting opens, fixed at that moment. It is not the roll count. (Confirmed again 2026-12-07.) | A roll voter who did not enroll cannot vote and is not in `R`. Opening needs at least one active device and no enrollment waiting for approval. The roll hash is still recorded at opening. This changes `open_election`, the documents (section 4 lists them) and the test fixtures, so it is phase 3B. |
| 14 | One stage duration for both stages of every position, chosen at the launch step. | Stored in the existing per-position `s1_seconds` and `s2_seconds`, both set to the same value, so no schema change. It is prefilled from the settings default and bounded to 10 to 3600 seconds. The Positions page can still edit one position afterwards. |
| 15 | The QR code is drawn server-side as inline SVG with the `qrcode` crate. | New dependency (pure Rust, no image decoder), added to `[workspace.dependencies]` and checked by `cargo-deny` when phase 4 builds step 5. Nothing is fetched at run time, and the CSP is unchanged. |
| 16 | License levels are preloaded too: a hard-coded, ordered list in `election-core` (lowest to highest) is loaded into the managed license-level list when that list is empty. | The managed list stays the single source (the existing page can still rename, reorder and remove). Position presets name a level; at apply time the name is looked up in the managed list, and when it is missing the minimum-level field is left blank instead of failing. |

## 3. Palette

Taken from the supplied note. Not taken: the Google Fonts `@import` (breaks offline and the CSP), Atkinson Hyperlegible toggle, JetBrains Mono, the full type-scale table, and most of the implementation rules that duplicate existing ones.

| Token | Value | Use |
| --- | --- | --- |
| `--primary` | `#0F2C59` | Header bar, primary buttons, active nav item |
| `--secondary` | `#1D5B9E` | Links, selected borders, focus ring |
| `--bg` | `#FFFFFF` | Page |
| `--surface` | `#F4F6F9` | Cards, table header rows, callouts |
| `--text` | `#111827` | Body and names |
| `--muted` | `#4B5563` | Hints, metadata |
| `--border` | `#64748B` | Input and checkbox outlines (see note) |
| `--divider` | `#CBD5E1` | Row dividers and card edges only |
| `--ok` / `--ok-bg` | `#046C4E` / `#DEF7EC` | Verified, published, done |
| `--warn` / `--warn-bg` | `#92400E` / `#FEF3C7` | Undervote, timeout, needs attention |
| `--error` / `--error-bg` | `#9B1C1C` / `#FDE8E8` | Errors, overvote, broken chain |

Contrast checked against the note's claims:

- Neutral Mist `#CBD5E1` on white is 1.48:1. The note lists it for input boundaries, but WCAG 1.4.11 needs 3:1 for those. I use `#64748B` (4.76:1 on white, 4.40:1 on the surface color) for control outlines and keep Mist for dividers only.
- Emerald on its tint is 5.71:1, not the 6.1:1 in the note. Still passes AA. The other values in the note check out (navy 13.77, cerulean 6.90, text 17.74, muted 6.98 on the surface, amber 6.37, crimson 6.94).

Rules carried over:

- Status is never color alone: every badge and alert has a word and an icon or shape.
- The selected candidate card gets a 3px secondary border, a check mark and the word "Selected". This replaces the current yellow fill.
- Focus ring: `3px solid #1D5B9E`, offset 2px.
- Receipt codes, inclusion codes and hashes use the system monospace stack with `tabular-nums slashed-zero`. Fonts stay as the system stack (decision 6).
- Dark mode: the note has none. The existing `prefers-color-scheme: dark` support stays, with tokens derived from this palette and checked by a script for the same ratios (decision 5).

## 4. Guided setup flow

A stepper for an election in `draft` and `registration` (so a late change is still possible). It replaces the single create form and links the existing pages in the order they are needed. Those pages stay as the normal management pages after setup.

URLs: `GET /operator/elections/new` (step 1, creates nothing until submitted) and `GET|POST /operator/elections/{id}/setup/{step}` with `step` one of `details`, `positions`, `requirements`, `voters`, `enrollment`, `launch`. A submit saves, then redirects to the next step. Back and the stepper links never discard saved data. A step that is not reachable yet redirects to the first incomplete step. Once the election is `open`, the setup URLs redirect to the console.

| # | Step | What the operator does | Done when (derived) |
| --- | --- | --- | --- |
| 1 | Event | Name, date, scope (national, district plus district, section plus section). Submitting creates the draft election and goes to step 2. | The election exists. |
| 2 | Positions | Tick from the common positions (below), which brings their preset requirements, or type a title and press Add for one that is not listed. Each selected position shows its title in an editable box, prefilled with the scope name in front when the event is a district or a section. Selected positions appear in an ordered list that can be reordered and removed. Scope defaults to the event's scope. | At least one position. |
| 3 | Requirements | One card per position: scope (inside the event's scope), minimum license level, minimum and maximum age as of the election date, sex (any, female only, male only). All are optional and advisory, exactly the existing nominee rules. A ticked common position arrives with its presets already filled in, and every field can be changed. A "same as above" shortcut copies the previous card, and "no requirements" is the default. | Every position has valid rules (age range not inverted). Always reachable, never blocking on empty rules. |
| 4 | Voters | Fill the roll: the form for one voter (reception form, section 4.3 of the software plan) or an XLSX upload with the existing preview and atomic commit (section 4.2). The template download and a running count of voters, districts and sections sit above both. | At least one voter on the roll. The operator can skip it; step 6 then shows it as missing. |
| 5 | Enrollment | A "Start enrollment" button moves the election from `draft` to `registration` (the existing action). The page then shows one universal QR code and the address it opens, with the instruction "Enter your license number and birth date without dashes". Beside it: a live count of enrolled voters against the roll, the "approve enrollments" setting, and a link to the existing enrollment list (approve, revoke). The roll can still be corrected here with the reception form. | At least one active device. |
| 6 | Launch | See "Launch step" below. | The election is `open`. |

### Common positions and license levels (presets)

Shown as tick boxes in step 2, filtered by the event's scope (supplied 2026-12-08). Each row is a preset: the title and the requirements copied into the new position. "Any license" means no minimum level.

License levels, lowest to highest: **Local, General, Ordained**. They are loaded into the managed list when it is empty.

Departmental positions — offered for national, district and section events, any license level:

| Title | Sex |
| --- | --- |
| Apostolic Men's Department President | male only |
| Apostolic Men's Department Secretary | male only |
| Ladies Ministries Department President | female only |
| Ladies Ministries Department Secretary | female only |
| Youth Ministries Department President | any |
| Youth Ministries Department Secretary | any |
| Sunday School Department Director | any |
| Sunday School Department Secretary | any |
| Home Mission Department Director | any |
| Home Mission Department Secretary | any |

District and section events only — minimum license level Ordained:

| Title |
| --- |
| Presbyter |
| Secretary |

National events only, in addition to the departmental positions — all must be Ordained:

| Title |
| --- |
| General Superintendent |
| General Secretary |
| General Treasurer |
| Region 1 Assistant Superintendent |
| Region 2 Assistant Superintendent |
| Region 3 Assistant Superintendent |

No preset carries an age range; minimum and maximum age stay "no requirement" for the operator to fill in. In code these are `election_core::setup::COMMON_POSITIONS` (title, offered scopes, requirement preset), `COMMON_LICENSE_LEVELS` and `suggested_title`, with tests that titles are unique, trimmed and not empty, that an age preset is not inverted, that every level a preset names is in the level list, and that each preset is offered only in its scopes.

### Voter enrollment

Phones enroll while the election is in `registration`. The roll (step 4) decides who may enroll; the existing match, confirm, PIN and credential flow (section 5 of the software plan) is unchanged except for input handling.

- One QR code for the whole event, shown on the enrollment step and on a printable page. It opens the voter site; there is no per-voter code.
- The match step takes the license number and birth date typed without dashes. Both are normalized the same way for matching and for the rate-limit keys, so "AB-123" and "AB123" are one voter, and `19900115` and `1990-01-15` are one date.
- The number of voters who finish enrollment, not the roll size, is what counts at opening (decision 13).

### Registered voters, `R`

`R` for a position is the number of voters inside its scope with an `active` device at the moment voting opens, fixed then. The stage 1 rule `3 * N >= 2 * R` is unchanged; only the source of `R` changes. Consequences:

- Opening needs at least one active device and no device waiting for approval (the checklist shows both).
- A vacancy round reuses the frozen `R` of its original position's registered set.
- The session plan on the launch step shows the count so far, because it can still grow until the operator opens voting.
- Documents to update with the code in phase 3B: `docs/software-plan.md` (sections 1, 3 and 6.1), `AGENTS.md` (the invariant wording) and `docs/design-specification.md` where it defines the base for the two-thirds rule.

### Launch step

One page, top to bottom:

1. **Stage names.** Two text fields with the defaults "Nomination" and "Election", a live preview ("Stage 1: Nomination, Stage 2: Election"), 1 to 40 characters each, plain text, escaped everywhere. Stage 1 is the nomination vote that can elect a nominee outright (2/3 of registered voters); stage 2 is the election among the top three, run only when stage 1 elects nobody. The page says so in one sentence so the names chosen fit. The names are locked once voting opens.
2. **Session plan.** One duration field (seconds, 10 to 3600) that applies to both stages of every position, prefilled from the settings default. Below it, one row per position in running order: position, scope, registered voters so far, and the duration. Each position is one session at a time, one after the other, as the console already enforces. Up and down buttons reorder.
3. **Readiness checklist**, each line a link to the place that fixes it: at least one position; roll has voters; at least one enrolled voter; no enrollment waiting for approval; tally public key imported; signing key imported; backup recipient set; start-up checks green. Nominees are not listed (decision 11); a note says they are confirmed on the console before each position starts.
4. **Final button.** "Open voting", enabled when the checklist is clear. The action is audited without asking for a typed reason. After opening, the operator lands on the console, where sessions are started one position at a time.

### Nominees at session start

On the console, "Start" for a position first opens a "Confirm nominees" screen: the current nominees, the pool of roll voters inside the position's scope (search by name), and "Add a new nominee" for someone not yet listed (a roll voter, or an outside person with the existing typed exception reason). Confirming marks the position ready (the existing rule: at least one nominee; exactly one wins by default, section 6.4 of the software plan) and starts the session. Names can be added before each session and cannot change once it has started. The Positions page keeps its nominee editing for an operator who prefers to prepare earlier.

### Stage names in the rest of the system

- Migration `0009_stage_names.sql`: two text columns on the election with the defaults above (forward only). Names change in `draft` and `registration` only, and every change writes an audit entry `stage_names_changed` with old and new values. They change presentation only: tally, top-3, sealing, evidence package and the audit chain keep using the stage number.
- Carried to: the public `/session/state` JSON (a `stage_label` field beside `stage`), `session-live.js`, the announcement block on voter pages, the ballot eyebrow, the venue display, the console, results pages and printed results. Always shown as "Stage N: Name".
- `session-live.js` and the live tests in `live.rs` change together, as in phase 1.

### What changes in existing pages

- `/operator/elections`: the list gets a "Continue setup" action for a `draft` or `registration` election and drops the create form (the "New election" button goes to step 1).
- The Positions page keeps full editing and nominees. Steps 2 and 3 call the same store functions; no second code path for creating or editing a position.
- The Roll page keeps import, export, corrections and enrollments. Step 4 reuses its import preview and reception form; step 5 reuses its enrollment list.
- The console gains "Confirm nominees" before a position starts.
- The election sub-navigation (phase 3) shows "Setup" first while the election is `draft` or `registration`.

## 5. Phases

Each phase ends with `./scripts/in-rust-container.sh ./scripts/check.sh` green and the Playwright suite passing.

### Phase 1: remove departments (done)

Done 2026-12-07: migration `0008_drop_departments.sql` (a `-- no-transaction` table rebuild with foreign keys off, because a deferred check fails once rows reference `positions`; covered by a migration test that seeds a position and nominee), department code removed from `election-core`, `store` and `server`, public `/session/state` and results JSON no longer carry `department`, e2e specs and docs updated. `cargo test --workspace` passes (the Playwright suite was not run here).

1. Update `docs/software-plan.md`, `docs/design-specification.md` and `docs/implementation-tasks.md` first (about 30 mentions).
2. New migration `0008_drop_departments.sql`: rebuild `positions` without `department_id` (SQLite cannot drop a column that has a foreign key) and drop `departments`. Titles are not rewritten (decision 4). Forward only, as the migration README requires. Check that no trigger, index or audit payload refers to the column.
3. `election-core`: remove `DepartmentId` and `Position.department_id`; adjust `rules.rs` and its property tests.
4. `store`: remove create, rename, remove, reorder and list department functions, `StoreError::DepartmentInUse`, and the related tests.
5. `server`: remove the five `/operator/departments*` routes and the page; remove the department `<select>` from the positions form and edit form; drop `department` / `department_name` from the controller snapshot, `/session/state` JSON, the venue display, the ballot, printed results and results pages; update `session-live.js`. The positions form gets a hint under Title ("Include the department, for example `Treasurer, Finance`").
6. e2e: remove department steps from `setup.spec.ts`, `operator.ts`, `auth.spec.ts` and the demo.
7. Verify the secrecy tests and the audit hash chain are unaffected (positions are not part of the voter-to-ballot link).

Risk: the public `/session/state` JSON loses a field. Only `session-live.js` reads it, so the change is contained, but the live tests in `live.rs` need updating together.

### Phase 2: design tokens and Tailwind (done)

Done 2026-12-07. Tailwind CLI v4.3.5, `scripts/fetch-tailwind.sh` (pinned version, SHA-256 per platform, binaries in git-ignored `scripts/tailwind/`), `scripts/gen-css.sh [--check]`, which `scripts/check.sh` runs first. Sources are `crates/web-assets/styles/app.src.css` and `tokens.css` plus `tailwind.config.js`; the generated `assets/app.css` is committed. The CSRF middleware sets `ui-voter` or `ui-operator` on `<body>` from the route (`{{ui}}` in `base.html`). `crates/web-assets/tests/contrast.rs` fails below AA for every token pair in light and dark. Notes:

- Tailwind v4 has no config file by default; `tailwind.config.js` is loaded with `@config`. Preflight is not imported (pages rely on browser defaults until phase 3); only theme and utilities are.
- Existing pages are styled by element and class selectors in the base layer, written with `@apply` and the palette utilities. Utility classes in the Rust markup arrive with the components in phase 3. Scanning `*.rs` also emits a few stray utilities (`.hidden`, `.table`, `.fixed` and similar) because those words appear in the source; they are harmless unless an element carries that class.
- The voter tap-area rule for plain links is kept but scoped to `.ui-voter`; the page-level top bar and the unscoped `p > a` rule are gone.
- The selected ballot card now has a 3px secondary border and surface fill; the check mark and the word "Selected" come with phase 5.
- The Playwright suite was not run for this phase.

1. Add the standalone Tailwind CLI (decision 2) to `scripts/` with a pinned version and checksum; `tailwind.config` maps the palette above to theme colors.
2. Two density modes, chosen by a class on `<body>` from the page shell:
   - `ui-voter`: keeps the current accessibility choices (20px base, 56px targets, full-width buttons, one column) with the new palette.
   - `ui-operator`: 16px base, 40px controls, buttons sized to their text, content width up to about 72rem, tables not forced to scroll unless they overflow.
3. Select styling: `appearance: none`, right padding for the arrow, and a `data:` SVG chevron placed 0.75rem from the right edge (allowed by the current `img-src 'self' data:`). The native element stays so keyboard and screen reader behavior is unchanged.
4. Remove the page-level `border-top` bar and the global `p > a` padding hacks that only make sense for voters.

### Phase 3A: setup flow foundations (done)

Done 2026-12-07: the pure rules and the stage-name storage, with tests, built before the wizard so the pages can sit on finished functions. Compile and format fixes were applied after a local `check.sh` run (commit b4f7716); all tests passed.

1. `election-core/src/setup.rs`: `COMMON_POSITIONS` (four titles) with a uniqueness test; `suggested_title` (scope name in front); `validate_stage_name` and `StageNames` (trimmed, 1 to 40 characters, no control characters, default "Nomination" and "Election", label "Stage N: Name"); `plan_sessions` (running order, count of registered voters per position scope, one uniform duration of 10 to 3600 seconds for both stages); `missing_items` over a `ReadinessInput` (position count, roll, enrolled, pending approvals, public key, signing key, backup recipient, start-up checks). The server maps each `MissingItem` to the page that fixes it when the launch step is built.
2. Migration `0009_stage_names.sql`, `Store::stage_names` and `Store::set_stage_names` (validated, allowed in `draft` and `registration`, an unchanged save writes nothing, an audited `stage_names_changed` entry per change), `StoreError::InvalidStageName` and `StoreError::StageNamesLocked`, mapped to 400 and 409 in the server. Store tests cover the defaults, a change with its audit entry, the unchanged case, invalid names, the lock at `open`, `closed` and `archived`, and the audit chain.

### Phase 3B: rules and carry-through (done, run)

1. **`R` from enrolled devices** (decision 13) (done): `open_election` counts only voters with an `active` device, refuses with none or with any waiting for approval, and still records the roll hash. `enroll_device` is allowed only in `registration` and the voter site says enrollment is not open once voting opens. Store, server and e2e fixtures enroll before opening (`enroll_voters`, `enroll_everyone`, `enroll_unenrolled`, `openElectionNow`); the store R4 fixture keeps one roll voter who never enrolls. `docs/software-plan.md`, `AGENTS.md` and `docs/design-specification.md` are updated. Run: the e2e specs and the server test pass.
2. **Dash-free enrollment input** (decision 12) (done): `roll::license_match_key` and `roll::parse_birth_date_input`, used by the match step and the rate-limit key; `Store::find_voter_by_license` compares with dashes, spaces and case removed on both sides, and stored values are unchanged. The enrollment form hints now say to type without dashes. Tests in `roll` and `store`; run and passing.
3. **Stage names through the system** (done, run): `StageNames::label_for(Stage)` and `Default` in `election-core`. `PublicInfo` carries the election's names (read in `load_info`), and the live state JSON has a new `stage_label` key (`"Stage 1: Nomination"`, null while waiting) beside the unchanged numeric `stage`. `session-live.js` sets `stage_label` with `textContent`. The announcement block (voter pages and venue display), the console (active session line and the state column, now "Stage 1: Nomination (open)"), the ballot eyebrow ("Ballot, Stage 1: Nomination"), the start page, the results overview, the public result (`result_html`, `result_json`, and the "top three go to Stage 2: Election" line) and the printed results headings all use it, always escaped. Left as they were on purpose: stored and signed values (`stage1_two_thirds` and the like, the stage number in the evidence package), the audit details, the settings and position forms ("Stage 1 (s)") and the operator wording of the void, top-3, tie and approval pages, which still say "stage 1" and "stage 2". Tests: live JSON, console, printed headings (including an escaped name), results; the store test `evidence_facts_and_the_audit_chain_do_not_depend_on_the_stage_names` changes the names directly in the table and shows the evidence facts and the audit chain are unchanged.
4. **Launch data** (done, run): `Store::launch_data(election_id)` returns a `LaunchData` (status, roll, enrolled and pending counts, key and recipient flags, positions in running order, the active-device voters with their attributes, the geography, and the common duration when all positions share one). `LaunchData::readiness`, `missing_items` and `plan` call the `election-core` functions, so the launch page only renders. `Store::set_all_stage_durations(election_id, seconds)` sets both stages of every position (10 to 3600 seconds, `draft` and `registration` only, one `stage_durations_set` audit entry, nothing written when unchanged). Store tests cover both. The launch page itself is phase 4.
6. **Presets** (decisions 10 and 16) (values supplied 2026-12-08): `COMMON_POSITIONS` is eighteen `PositionPreset` values (title, offered scopes, minimum level name, minimum and maximum age, sex rule) with `sex_rule_code` and `offered_in`; the wizard offers only the presets for the event's scope. Departmental positions are offered everywhere with no license minimum (men's positions male only, ladies ministries female only), presbyter and secretary are district and section events requiring Ordained, and the six national offices are national events requiring Ordained. `COMMON_LICENSE_LEVELS` is Local, General, Ordained, lowest to highest. `Store::seed_common_license_levels` loads it into an empty managed list and `main.rs` calls it at start-up. `Store::create_position_from_preset` resolves the level name (blank when missing) and creates the position through `create_position`, with both durations from the settings defaults.

5. **Nominee confirmation rule** (already in place, no change): `ensure_position_editable_for_nominees` allows adding or removing nominees until a position's first session starts, in `draft`, `registration` and `open`.


### Phase 3: component layer and operator shell

Built; compiles and passes clippy, tests now run green: `maud` added, `crates/server/src/ui/` (`shell.rs`, `components.rs`), the top bar and election tab row, and `app.css` regenerated. `stepper`, `option_list`, `checklist` and `qr_code` move to phase 4 batch 2 with the wizard. The module allows dead code until phase 4 uses every component; no page shows the election tab row yet, and its "Setup" link needs the wizard route. Phase 4 batch 1 is partly done with it: sign-in, settings and start-up checks use the components (there is no separate step-up page).

New module `crates/server/src/ui/` using `maud` (decision 3) (or a small `web-ui` crate if the module grows). Components, each one function with one set of classes:

| Component | Replaces |
| --- | --- |
| `operator_shell` (top bar, section nav, election sub-nav, page title, breadcrumbs, action area) | The link row at the top of each page |
| `card`, `section` | Ad hoc `<h2>` plus `<form>` stacks |
| `field`, `select_field`, `textarea_field`, `checkbox` (label, hint, error, required mark) | Raw `<label>` markup |
| `button` (primary, secondary, danger), `link_button` | Raw `<button>` |
| `data_table` (columns, rows, row actions, empty state, optional sort and paging) | The 12 hand-written tables |
| `status_badge` (text plus icon plus tone) | Plain text states |
| `alert` (info, warn, error, success) | `role=alert` paragraphs and `.notice` |
| `reason_form` | Typed reasons for actions that discard votes, override a rule or record an irreversible decision |
| `definition_list` | Key-value blocks on the console and results pages |
| `pager` | The audit log `before=` links |
| `stepper` (ordered steps, done, current, locked; `aria-current="step"`, text plus icon, not colour alone) | New: the setup wizard header |
| `option_list` (tick boxes in a card grid with a selected count) | New: the common-positions picker |
| `checklist` (item, state, "fix it" link) | New: the launch readiness list |
| `form_grid` (labels above, two columns from md, one on sm) | Long forms such as the requirements cards |
| `qr_code` (inline SVG drawn from a URL, with the address as text beside it) | New: the enrollment step and its printable page |

Navigation: a top bar with Elections, Settings, Start-up checks and Audit log. On narrow screens it collapses into a disclosure menu (`<details>`, or a small script served from `/assets`). Inside an election, a tab row: Setup (only while the election is `draft` or `registration`, and first), Console, Positions, Roll, Registration, Corrections, Results, Print. The current page is marked with `aria-current`.

### Phase 4: migrate operator pages in batches

Batch 4 (roll and enrollment pages) built, not compiled or tested: `crates/server/src/roll_route.rs` renders the Roll tab (counts, reception form, workbook and CSV import, exports), the import preview and result, the reference data page, the corrections queue and the enrollments list, all inside the operator shell with the election tab row. The wizard's voters step now shares `workbook_card` and `reception_card` with the Roll tab. Operator error pages (`operator_error_response`, `operator_message_response` in `lib.rs`) replace the bare `<p>...Back</a>` fragment for every operator module and for the key-import result pages; voter routes keep `store_error_response`. Form actions, field names and button labels that the e2e specs use are unchanged. No new CSS classes were used, so `app.css` does not need regenerating. Differences: the XLSX commit still asks for the same workbook again (the server keeps no upload); the commit form is hidden when the preview has no new or changed rows; the corrections page keeps the old wording of the post-opening warning.

Batch 3 (positions and nominees) built, not tested: `crates/server/src/positions_route.rs`. Reordering is by Move up and Move down buttons instead of the typed ID list, and the edit form picks the license level by name.

Batch 2 (elections list and wizard) built, compiled and linted, not tested: `crates/server/src/setup_route.rs`, the `stepper`, `option_list`, `checklist` and `qr_code` components, `qrcode`, and `Store::remove_position` (audited, `draft` and `registration` only). `e2e/specs/operator/setup.spec.ts` follows the new flow. Differences from section 4, still open: step 1 cannot be edited after creation (the store has no election update); step 3 saves one card at a time; steps 5 and 6 have no live counts or live name preview (refresh or save); the XLSX preview and the key fingerprint pages are the old unstyled ones; the QR address is taken from the address the operator is using, as `http`.

Move each page to the components and delete its inline markup. Order, smallest first, so the shell and table get exercised early:

1. Login, step-up, settings, start-up checks
2. Elections list and the setup wizard, steps 1 to 6 (section 4). This replaces the create form (the screenshot page) and is the first page to use `stepper`, `option_list`, `qr_code` and `checklist`, so build the four components and the wizard together. Add the `qrcode` dependency here (decision 15).
3. Positions and nominees (the management page; step 2 and 3 reuse its store calls)
4. Roll import and export, registration, enrollments, corrections (step 4 reuses the import preview and reception form)
5. Console (live) with "Confirm nominees" before a position starts, print, venue display
6. Tally, top-3, tie, reconciliation, results, audit

Uniformity checks per page: same header, same spacing, same table, same button order (primary action last, destructive actions separated and with a reason prompt where the invariants require it).

### Phase 5: voter, display and print

Apply the palette and the selected-card rule. The voter pages are now responsive: below 48em they keep the phone layout (one column, full-width buttons, large type); at 48em and up the page widens to 56rem, ballot choices flow into a multi-column grid, the confirm-record fields go two-up, results list as a grid of cards, and PIN fields stay narrow. Recheck `print.css` and `display.css` for contrast on projectors. Stage names appear on the voter notice and ballot heading (phase 3B item 3); check that a 40-character name wraps without overflow at 390px and at the largest text size.

### Phase 6: verification and docs

- Playwright: update selectors that changed, move the operator fixture (`e2e/fixtures/operator.ts`) from the create form and the loose page sequence to the wizard, add a journey spec that walks steps 1 to 6 (including a ticked common position with the scope prefill, a custom position, an XLSX upload, a phone enrolling through the QR address with dash-free license number and birth date, one stage duration, edited stage names, a nominee added on the fly at session start, and a reload in the middle of each step), a check that `R` equals the enrolled count, a check that the launch checklist links resolve, a check that a locked step redirects to the first incomplete one, and a check that the names appear on the voter notice and the venue display, add screenshot captures of every operator page at 1280px and 390px, keep the axe checks, and add a check that no operator page uses the voter density.
- A script that computes contrast for every token pair, light and dark, and fails below AA (3:1 for control outlines).
- Update the manual testing guide and the e2e plan.
- Write the end-user documents after the UI is final so screenshots and menu names match: `docs/user-guide-voter.md` and `docs/user-guide-operator.md`.

## 6. Out of scope

- Any change to voting rules, receipts, sealing, tally or audit behavior, apart from the source of `R` (decision 13).
- Changing how ballots are stored or logged. Nothing in this plan may add a link between a voter and a ballot or log per-voter timing.
- External fonts, CDNs or anything fetched at run time.
- A catalog table or screen for common positions, repeating one position per section in one action, and nominee entry inside the wizard. Any of these can be a later change.
- Renaming or reordering the two stages, or adding a third. The names are labels; the rules in section 6 of `docs/software-plan.md` are unchanged.
- A per-voter or per-device QR code. One code serves the whole event.

## 7. Answers recorded, and what is still assumed

The five earlier questions were answered on 2026-12-07 and are now decisions 9 to 14:

1. Positions: four titles, edited by the operator, with the scope name prefilled for district and section events (decision 10).
2. Nominees: confirmed before each position starts, from the roll or added on the fly (decision 11).
3. Starting: the roll is step 4, enrollment through one QR code is step 5, and the enrolled devices decide `R` (decisions 12 and 13).
4. Stage names: locked before any session starts (decision 9).
5. Durations: one value for both stages and all positions (decision 14).

Still needed from you:

- Minimum and maximum ages for the common positions, if any should be preset (currently all "no requirement").

Assumed, and easy to change if wrong:

- "Locked before any session starts" is read as locked when voting opens, since no session can start before that. If you meant they should stay editable until the first session starts, change `set_stage_names` to count sessions instead of reading the status.
- The scope-name prefill is a suggestion in an editable box, not a forced prefix.
- Only `active` devices count toward `R`; a device waiting for approval does not, so the operator resolves them before opening.
- "Remove dash in input" is read as: the voter types the license number and birth date without dashes, and the server also accepts dashes by stripping them. Stored values keep their dashes.
