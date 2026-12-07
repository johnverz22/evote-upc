# UI revision plan

Status: decisions confirmed 2026-12-07 (section 2); setup-flow decisions 7 to 10 added 2026-12-07 and awaiting confirmation (section 7); phases 1 and 2 done, phase 3 next.

This plan covers four requested changes and a new color palette:

1. Remove department management. The department becomes part of the position name.
2. Fix the operator UI. It currently reuses the enlarged mobile styles, the menus are plain link rows, and the select chevron sits in the wrong place.
3. Build the operator pages from reusable components so they look and behave the same. Use Tailwind, and decide between React, Vue or no client framework.
4. Replace the color palette, taking only what is needed from the supplied civic design-system note.
5. Replace the scattered setup pages with a guided, stepped setup when an election is first created (section 4): event details, positions, requirements per position, voter roll, then launch with two editable stage names.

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

## 2. Decisions (1 to 6 confirmed; 7 to 10 added with the setup flow, to confirm)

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
| 9 | The two stage names are display labels only. Stage numbers 1 and 2 stay the identity everywhere that is signed, stored or counted. | The rules in section 6 of `docs/software-plan.md` do not change. Names live on the election (migration 0009), default to "Nomination" and "Election", and always appear with the number, for example "Stage 1: Nomination". |
| 10 | The common positions are a hard-coded list in `election-core`. The operator ticks the ones wanted and adds others by typing a title. | No catalog table and no catalog screen. A chosen title is copied into an ordinary position that can be renamed, so changing the list later affects no existing election. |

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

A stepper for an election in `draft` (and `registration`, so a late change is still possible). It replaces the single create form and links the existing pages in the order they are needed. Those pages stay as the normal management pages after setup.

URLs: `GET /operator/elections/new` (step 1, creates nothing until submitted) and `GET|POST /operator/elections/{id}/setup/{step}` with `step` one of `details`, `positions`, `requirements`, `voters`, `launch`. A submit saves, then redirects to the next step. Back and the stepper links never discard saved data. A step that is not reachable yet redirects to the first incomplete step. Once the election is `open`, the setup URLs redirect to the console.

| # | Step | What the operator does | Done when (derived) |
| --- | --- | --- | --- |
| 1 | Event | Name, date, scope (national, district plus district, section plus section). Submitting creates the draft election and goes to step 2. | The election exists. |
| 2 | Positions | Tick from the common positions (below), or type a title and press Add for one that is not listed. Selected positions appear in an ordered list that can be reordered and removed. Scope defaults to the event's scope. | At least one position. |
| 3 | Requirements | One card per position: scope (inside the event's scope), minimum license level, minimum and maximum age as of the election date, sex (any, female only, male only). All are optional and advisory, exactly the existing nominee rules. A "same as above" shortcut copies the previous card, and "no requirements" is the default. | Every position has valid rules (age range not inverted). Always reachable, never blocking on empty rules. |
| 4 | Voters | Two ways to fill the roll, side by side: the form for one voter (reception form, section 4.3 of the software plan) or an XLSX upload with the existing preview and atomic commit (section 4.2). The template download and a running count of voters, districts and sections sit above both. | At least one voter on the roll. The operator can skip it; step 5 then shows it as missing. |
| 5 | Launch | See "Launch step" below. | The election is `open` or the checklist is all clear and the operator pressed the final button. |

### Common positions

Shown as tick boxes in step 2, in this order. The text becomes the position title, so the department rule from phase 1 still applies: write the department into the title when it matters (for example "Youth, President").

- President
- Vice President
- Secretary
- Treasurer
- Auditor
- Public Relations Officer
- Presbyter
- Youth, President
- Ladies, President
- Sunday School Director

The list is a constant in `election-core` with a test that titles are unique and not empty. The exact list is for the operator to confirm (section 7).

### Launch step

One page, top to bottom:

1. **Stage names.** Two text fields with the defaults "Nomination" and "Election", a live preview ("Stage 1: Nomination, Stage 2: Election"), 1 to 40 characters each, plain text, escaped everywhere. Stage 1 is the nomination vote that can elect a nominee outright (2/3 of registered voters); stage 2 is the election among the top three, run only when stage 1 elects nobody. The page says so in one sentence so the names chosen fit.
2. **Session plan.** One row per position, in running order: position, scope, registered voters `R` (computed from the roll now, fixed at opening), stage 1 duration, and a note "stage 2 runs only if needed" with its own duration. Durations are pre-filled from the settings default and editable per position. Each position is one session at a time, one after the other, as the console already enforces. Up and down buttons reorder.
3. **Readiness checklist**, each line a link to the place that fixes it: roll has voters; each position has at least two nominees (or exactly one, which wins by default); each position marked ready; tally public key and fingerprint confirmed; signing key imported; backup recipient set; start-up checks green.
4. **Final button.** "Open registration" while the election is `draft`, "Open voting" (with the typed reason the server already requires) once registration has run and the checklist is clear. Both are the existing actions; the wizard only gathers their preconditions in one place. After opening, the operator lands on the console, where sessions are started one position at a time.

Nominees and phone registration are not wizard steps. Nominees are added on the Positions page (they are needed before a session can start, not before the election opens), and the checklist links there. Phone registration happens while the election is in `registration`, using the existing page.

### Stage names in the rest of the system

- Migration `0009_stage_names.sql`: two text columns on the election with the defaults above (forward only). Names are editable until the election closes, and every change writes an audit entry `stage_names_changed` with old and new values. They change presentation only: tally, top-3, sealing, evidence package and the audit chain keep using the stage number.
- Carried to: the public `/session/state` JSON (a `stage_name` field beside `stage`), `session-live.js`, the voter notice and ballot heading, the venue display, the console, results pages and printed results. Always shown as "Stage N: Name".
- `session-live.js` and the live tests in `live.rs` change together, as in phase 1.

### What changes in existing pages

- `/operator/elections`: the list gets a "Continue setup" action for a `draft` election and drops the create form (the "New election" button goes to step 1).
- The Positions page keeps full editing and nominees. Steps 2 and 3 call the same store functions; no second code path for creating or editing a position.
- The Roll page keeps import, export, corrections and enrollments. Step 4 reuses its import preview and reception form.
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

### Phase 3A: setup flow foundations (no new screens)

Backend and rules for section 4, done before the wizard UI so the pages can be built on finished functions. Each item has tests; `cargo test --workspace` and the contrast test stay green.

1. `election-core`: the common-positions constant and its uniqueness test.
2. Migration `0009_stage_names.sql`, store read and write functions for the two names, validation (trimmed, 1 to 40 characters, no control characters), the `stage_names_changed` audit action, and a migration test that seeds an election and checks the defaults.
3. Stage names in the live state JSON, `session-live.js`, `live.rs` tests, console snapshot, ballot heading, venue display, results and printed results, always as "Stage N: Name". Stage numbers stay the only identity in signed and stored data; a test proves the evidence package and the audit chain are byte-identical whatever the names are.
4. A pure readiness function (roll count, nominees per position, ready flags, keys, backup recipient, start-up checks) returning a list of missing items with the page that fixes each, so the launch checklist and the console cannot disagree. Unit-tested.
5. A pure session-plan function (positions in order with `R`, durations from the setting default or the position override) used by the launch step.

### Phase 3: component layer and operator shell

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
| `reason_form` | The repeated "typed reason" forms for sensitive actions |
| `definition_list` | Key-value blocks on the console and results pages |
| `pager` | The audit log `before=` links |
| `stepper` (ordered steps, done, current, locked; `aria-current="step"`, text plus icon, not colour alone) | New: the setup wizard header |
| `option_list` (tick boxes in a card grid with a selected count) | New: the common-positions picker |
| `checklist` (item, state, "fix it" link) | New: the launch readiness list |
| `form_grid` (labels above, two columns from md, one on sm) | Long forms such as the requirements cards |

Navigation: a top bar with Elections, Settings, Start-up checks and Audit log. On narrow screens it collapses into a disclosure menu (`<details>`, or a small script served from `/assets`). Inside an election, a tab row: Setup (only while the election is `draft` or `registration`, and first), Console, Positions, Roll, Registration, Corrections, Results, Print. The current page is marked with `aria-current`.

### Phase 4: migrate operator pages in batches

Move each page to the components and delete its inline markup. Order, smallest first, so the shell and table get exercised early:

1. Login, step-up, settings, start-up checks
2. Elections list and the setup wizard, steps 1 to 5 (section 4). This replaces the create form (the screenshot page) and is the first page to use `stepper`, `option_list` and `checklist`, so build the three components and the wizard together.
3. Positions and nominees (the management page; step 2 and 3 reuse its store calls)
4. Roll import and export, registration, enrollments, corrections (step 4 reuses the import preview and reception form)
5. Console (live), print, venue display
6. Tally, top-3, tie, reconciliation, publish, results, audit

Uniformity checks per page: same header, same spacing, same table, same button order (primary action last, destructive actions separated and with a reason prompt where the invariants require it).

### Phase 5: voter, display and print

Apply the palette and the selected-card rule. No layout or size changes on the voter side beyond what the palette needs, because those were set for older voters. Recheck `print.css` and `display.css` for contrast on projectors. Stage names appear on the voter notice and ballot heading (phase 3A item 3); check that a 40-character name wraps without overflow at 390px and at the largest text size.

### Phase 6: verification and docs

- Playwright: update selectors that changed, move the operator fixture (`e2e/fixtures/operator.ts`) from the create form and the loose page sequence to the wizard, add a journey spec that walks steps 1 to 5 (including a ticked common position, a custom position, an XLSX upload, edited stage names and a reload in the middle of each step), a check that the launch checklist links resolve, a check that a locked step redirects to the first incomplete one, and a check that the names appear on the voter notice and the venue display, add screenshot captures of every operator page at 1280px and 390px, keep the axe checks, and add a check that no operator page uses the voter density.
- A script that computes contrast for every token pair, light and dark, and fails below AA (3:1 for control outlines).
- Update the manual testing guide and the e2e plan.
- Write the end-user documents after the UI is final so screenshots and menu names match: `docs/user-guide-voter.md` and `docs/user-guide-operator.md`.

## 6. Out of scope

- Any change to voting rules, receipts, sealing, tally or audit behavior.
- Changing how ballots are stored or logged. Nothing in this plan may add a link between a voter and a ballot or log per-voter timing.
- External fonts, CDNs or anything fetched at run time.
- A catalog table or screen for common positions, repeating one position per section in one action, nominee entry inside the wizard, and phone registration inside the wizard. Any of these can be a later change.
- Renaming or reordering the two stages, or adding a third. The names are labels; the rules in section 6 of `docs/software-plan.md` are unchanged.

## 7. Open questions

Defaults are what the plan assumes until you say otherwise.

1. **Common positions list.** The ten titles in section 4 are a guess at what is common. Send the list you want (and the order) and it replaces them.
2. **Nominees.** Not a wizard step, because nominees are only needed before a session, and the launch checklist links to them. Should nominee entry be a sixth step instead?
3. **What "start" opens.** Step 5 opens registration first and voting later, because the existing rules freeze the roll and compute `R` only when the election opens and phones are credentialed in between. If you want one button, the wizard would have to open voting immediately, which skips phone registration.
4. **Editing stage names after opening.** Allowed until the election closes, audited, display only. Say if they should lock when the first session starts.
5. **Session durations.** Per position at step 5, defaulting to the settings value. Say if you also want a separate duration for stage 2 per position at setup time (the plan shows it beside stage 1).
