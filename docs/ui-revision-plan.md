# UI revision plan

Status: decisions confirmed 2026-12-07 (section 2); phases 1 and 2 done, phase 3 next.

This plan covers three requested changes and a new color palette:

1. Remove department management. The department becomes part of the position name.
2. Fix the operator UI. It currently reuses the enlarged mobile styles, the menus are plain link rows, and the select chevron sits in the wrong place.
3. Build the operator pages from reusable components so they look and behave the same. Use Tailwind, and decide between React, Vue or no client framework.
4. Replace the color palette, taking only what is needed from the supplied civic design-system note.

Where this plan conflicts with `docs/software-plan.md` or `docs/design-specification.md` (both still describe departments), this plan wins for these changes and those two documents are updated as part of phase 1.

## 1. What is in the code today

| Area | Finding |
| --- | --- |
| Pages | About 80 `web::page(...)` calls. Operator pages are HTML strings written inline in `lib.rs` (2,567 lines), `console.rs`, `actions.rs`, `approve.rs`, `tally_route.rs`, `tie.rs`, `results.rs`, `startup.rs`, `reconcile_route.rs`, `audit_route.rs` and others. Each page builds its own markup, so layouts drift. |
| Styles | One stylesheet, `app.css` (about 150 lines), written for elderly voters on phones: 20px root size, 56px touch targets, full-width buttons, `body { max-width: 40rem }`. Operators on a desktop get the same thing, which is what the screenshot shows (huge inputs, one narrow column, a link row as navigation). |
| Selects | 11 `<select>` elements use the browser default control at the enlarged size. The chevron is drawn by the browser and sits against the right edge, partly clipped. |
| Tables | 12 `<table>` elements, all styled by one rule that makes the table `display: block` and scroll sideways. |
| Navigation | A line of links, for example `Departments | Settings | Start-up checks`. No persistent menu and no election-level sub navigation. |
| Constraints | The binary is one Rust executable. `AGENTS.md` requires embedded assets only (no CDN, no external fonts), works offline, and the CSP is `default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:`. No inline styles are allowed. Rules stay out of JavaScript. |
| Departments | A `departments` table, `positions.department_id`, `DepartmentId` in `election-core`, store functions (create, rename, remove, reorder, `DepartmentInUse`), five operator routes, a department `<select>` on the positions form, and `department` in the live session JSON, the venue display, the ballot, printed results, results pages and `session-live.js`. The e2e specs in `e2e/specs/operator/setup.spec.ts` and `e2e/fixtures/operator.ts` also create departments. |

## 2. Decisions (confirmed)

| # | Decision | Consequence |
| --- | --- | --- |
| 1 | No React or Vue. Pages stay server-rendered with htmx. | No JSON API, no Node runtime toolchain, existing route tests keep working. A client framework would add about 60 JSON endpoints and a rewrite of the HTML-asserting tests, and would put CSRF, reason prompts and error handling in two places. |
| 2 | Tailwind through the standalone CLI (single binary, no Node), pinned version and SHA-256. The generated `crates/web-assets/assets/app.css` is committed. CI regenerates it and fails on a diff. | `cargo build` needs no non-Rust tool. The CLI scans `crates/server/src/**/*.rs` and `crates/web-assets/templates/*.html`. |
| 3 | Components are Rust functions using the `maud` crate. | New dependency: added to `[workspace.dependencies]` and checked by `cargo-deny`. Output is escaped by default, which replaces the hand-built `format!` HTML. |
| 4 | No existing data. The migration drops departments and does not rewrite titles. | Simpler migration. Operators type the department into the position title. |
| 5 | Keep dark mode, with tokens derived from the new palette and checked by a contrast script. | The script fails the build below AA (3:1 for control outlines). |
| 6 | System font stack. No bundled font. | Nothing to license or vendor. Codes use the system monospace with `tabular-nums slashed-zero`. |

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

## 4. Phases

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

Navigation: a top bar with Elections, Settings, Start-up checks and Audit log. On narrow screens it collapses into a disclosure menu (`<details>`, or a small script served from `/assets`). Inside an election, a tab row: Console, Positions, Roll, Registration, Corrections, Results, Print. The current page is marked with `aria-current`.

### Phase 4: migrate operator pages in batches

Move each page to the components and delete its inline markup. Order, smallest first, so the shell and table get exercised early:

1. Login, step-up, settings, start-up checks
2. Elections list and create form (the screenshot page)
3. Positions and nominees
4. Roll import and export, registration, enrollments, corrections
5. Console (live), print, venue display
6. Tally, top-3, tie, reconciliation, publish, results, audit

Uniformity checks per page: same header, same spacing, same table, same button order (primary action last, destructive actions separated and with a reason prompt where the invariants require it).

### Phase 5: voter, display and print

Apply the palette and the selected-card rule. No layout or size changes on the voter side beyond what the palette needs, because those were set for older voters. Recheck `print.css` and `display.css` for contrast on projectors.

### Phase 6: verification and docs

- Playwright: update selectors that changed, add screenshot captures of every operator page at 1280px and 390px, keep the axe checks, and add a check that no operator page uses the voter density.
- A script that computes contrast for every token pair, light and dark, and fails below AA (3:1 for control outlines).
- Update the manual testing guide and the e2e plan.
- Write the end-user documents after the UI is final so screenshots and menu names match: `docs/user-guide-voter.md` and `docs/user-guide-operator.md`.

## 5. Out of scope

- Any change to voting rules, receipts, sealing, tally or audit behavior.
- Changing how ballots are stored or logged. Nothing in this plan may add a link between a voter and a ballot or log per-voter timing.
- External fonts, CDNs or anything fetched at run time.

## 6. Open questions

None at the moment.
