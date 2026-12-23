# evote-upc: UI and UX improvement plan

> **Superseded 2026-12-23** by [react-migration-plan.md](react-migration-plan.md). Kept for wording, palette and accessibility notes.

Status: proposal, 2026-12-18. Based on six operator screenshots (elections list, new election, setup positions, setup voters, positions page, console) and a read of `crates/web-assets/styles/`, `crates/server/src/ui/`, `console.rs`, `positions_route.rs` and `setup_route.rs`.

This plan builds on `docs/ui-revision-plan.md` (palette, maud components, guided setup). That plan delivered the structure. What is left is **visual polish, information hierarchy, and flow clarity**. Nothing here changes election rules, data, or the secrecy invariants.

## Progress

| Item | State |
| --- | --- |
| A1 tokens, A2 top bar, A3 election header, A4 icon / empty state / callout / kpi / disabled-button components, busy state | Done |
| A5 flash toasts | Done (`toast` component, `Shell::with_flash`, `toast.js`, `.toast` CSS) |
| B1 real stepper (numbered circles, connector, check / padlock shapes, hidden state text, "Step 2 of 6" below medium width) | Done, needs visual review |
| B2 to B8 setup steps: intros, sticky actions, scope disclosure, preset-only positions, collapsible requirements, voter tabs/dropzone, enrollment progress, launch checklist | Done |
| C1 to C5 console: setup callout, compact session panel, grouped position rows, shared block reasons, nominee warning, live partial | Done, needs visual review |
| D1 elections list | Done ("Next step" column with setup progress and next wizard step; real empty state) |
| D2/D3 positions management | Partly (compact table, icon reorder, collapsible edit; no htmx reorder, drag, or bulk durations yet) |
| D4 management pages, D5 tables | Partly (operator table hover; Roll/Enrollment/Corrections/Results not reworked yet) |
| E forms and feedback | Partly (busy/disabled states and linked reasons; field ids, choice groups, confirm dialogs, unsaved-changes warning not done) |
| F voter-facing polish | Not started |

---

## 1. Ground rules (constraints that shape every change)

| Constraint | Source | Consequence for this plan |
| --- | --- | --- |
| No CDN, no external fonts, no inline styles. CSP is `default-src 'self'; script-src 'self'; style-src 'self'` | `AGENTS.md`, ui-revision-plan §1 | All styling goes in `styles/app.src.css` as classes. Icons are inline SVG from Rust, never an icon font. No `style=""`. |
| Server-rendered with maud + htmx, no React/Vue | ui-revision-plan decision 1 | Interactivity is htmx partials plus small CSP-safe scripts in `assets/`. |
| `assets/app.css` is generated and committed | `scripts/gen-css.sh` | After every CSS or class change run `./scripts/gen-css.sh`; CI fails on a stale file. |
| Palette contrast is test-enforced | `crates/web-assets/tests/contrast.rs` | Any new color token must be added to `tokens.css` and pass the AA check (4.5:1 text, 3:1 outlines) in light and dark. |
| Post forms must be written `form method="post"` with `method` first | `ui/components.rs` | New form components keep that text so the CSRF middleware injects the token. |
| Rules stay out of JavaScript; offline-only; a11y is tested in `e2e/helpers/a11y.ts` | `AGENTS.md`, e2e plan | Keep status as word + icon, keep focus rings, keep every change keyboard-operable. |

---

## 2. Findings from the screenshots

### 2.1 Visual design

| # | Finding | Where | Severity |
| --- | --- | --- | --- |
| V1 | **Flat, undifferentiated pages.** Everything is the same weight: one white page, one pale grey card style, default-looking inputs and buttons. Nothing guides the eye to the primary action. | All | High |
| V2 | **Brand text runs together**: "evoteoperator" with no gap or visual distinction (`.topbar-brand` + `.topbar-sub`). It reads as a typo, not a logo. | Top bar | Medium |
| V3 | **Top bar has no hierarchy.** Five links plus a bordered "Sign out" look like six equal items. Active item is only an underline. | Top bar | Medium |
| V4 | **Stepper is not a stepper.** It renders as one run-on line: `1. Event ✓ done2. Positions ✓ done3. Requirements ✓ done4. Voters5. Enrollment6. Launch`. No spacing between items, no connectors, no state shapes, current step is bold-underline only. | Setup pages | High |
| V5 | **Two stacked navigation rows** (top bar plus election tabs) plus the stepper plus the page title is four layers of chrome before any content. The tab "underline" also overlaps the divider line oddly. | Election pages | Medium |
| V6 | **Empty states are bare text** ("No elections yet.", "No positions yet.", "No session is running.") with no explanation or call to action. | Elections, setup, console | High |
| V7 | **Large dead space inside cards.** "Active session" card is ~170px tall for one sentence; the Positions page cards are ~390px tall for one title. | Console, Positions | Medium |
| V8 | **Buttons are all the same.** Disabled-looking "Start" buttons (outlined, 40px) sit next to the text "election not open" and look identical to live buttons. Page-level and row-level actions share one style. | Console | High |
| V9 | **Type scale is flat.** h1 is 1.75rem, section headings 1.25rem, body 1rem, with very little weight contrast between a card title and its content. | All | Low |
| V10 | **Native file input and checkboxes** are unstyled browser defaults, visually inconsistent with the rest of the form controls. | Voters | Low |

### 2.2 Content and copy

| # | Finding | Where |
| --- | --- | --- |
| C1 | **Duplicated word in generated titles: "Section Section 3 Apostolic Men's Department President".** The scope-name prefix is added to a scope that is already called "Section 3" with the kind word "Section" prepended again. The same duplicate shows in the Console and Positions lists and in the title inputs. Check `election_core::setup::suggested_title` and `event_scope()`/`split_scope()` in `setup_route.rs`. | Setup, Console, Positions |
| C2 | **Column header "R"** in the console positions table is jargon. Operators and observers do not know it means registered voters. | Console |
| C3 | **"not fixed"** under R, and **"0"** nominees, give no hint what to do or why. | Console |
| C4 | **"election not open"** is repeated once per row next to every Start button (the test asserts three occurrences). | Console |
| C5 | **Two checkboxes with no explanation**: "Update license matches" and "Confirm new districts and sections". The operator cannot tell what ticking them does or when it is required. | Voters |
| C6 | **"Only when 'New district…' is selected"** helper text below an always-visible empty input. The field exists even when it does nothing. | New election |
| C7 | **Console intro paragraph** ("A closed position blocks every other start until its result is released. Void it to run the vote again. An elected position can be vacated…") is one dense sentence block; rules are hidden in prose. | Console |
| C8 | Abbreviated or internal vocabulary shown to users ("Stage 1: 60 s", "Scope NWLD / Section 3", "Registration" tab versus "Enrollment" step). "Registration" and "Enrollment" name the same thing in two places. | Positions, tabs, setup |

### 2.3 UX and flow

| # | Finding | Where | Severity |
| --- | --- | --- | --- |
| U1 | **Console banners fire on a draft election.** "Start-up checks incomplete" (amber) and "This election is draft, not open" (blue) both appear, but the first is irrelevant until voting opens and both push the real content below the fold. | Console | High |
| U2 | **Actions offered that cannot be used.** Every row shows a live-looking Start button on a draft election. The operator learns it is blocked only by reading the text after clicking or scanning. | Console | High |
| U3 | **No "what do I do next?"** On a draft election the Console never points back to Setup, the one thing the operator needs. The same is true of the Elections list for a newly created election. | Console, list | High |
| U4 | **Setup progress is invisible to the rest of the app.** The Elections list shows no setup progress, and the Console shows no readiness summary. | List, Console | Medium |
| U5 | **Positions are managed in two places** (setup step 2 and the Positions tab) with two different layouts. The Positions tab uses one 390px card per position with stacked "Move up"/"Move down" buttons; a long list becomes a very tall page. | Positions | High |
| U6 | **Reordering is click-heavy**: each move is a full-page POST with a button per direction, per row, and scrolls the page back to the top. | Positions, setup | Medium |
| U7 | **Setup step 2 shows an empty "Selected positions" section above the checkboxes**, so the first thing a new operator sees is "No positions yet." instead of the choices. Ticking and editing 14 titles in 14 inputs is also noisy (every title is prefilled whether or not ticked). | Setup positions | Medium |
| U8 | **Voters step shows three zero counts (Voters, Districts, Sections) as a table** and puts the Excel import before "Add one voter", with no recommended path, no template-first order, and no indication of file format. | Setup voters | Medium |
| U9 | **Creating an election**: the New district text input is always visible; selecting an existing district should hide it. Date uses the native browser picker only. The page does not say what scope means or what changes if a district or section is chosen. | New election | Medium |
| U10 | **No confirmation or feedback after actions.** Saving a step, moving a position, adding a voter all redirect with no success toast or inline confirmation visible in the screenshots. | Everywhere | Medium |
| U11 | **No loading/progress cue** for the Excel "Preview workbook" and for htmx partials; the buttons have no busy state. | Voters, launch | Low |
| U12 | **Console does not auto-explain disabled Start.** "A closed position blocks every other start…" is a rule the operator must read and apply mentally. The console knows which position blocks which; it should say so on the affected row. | Console | Medium |

---

## 3. Design direction

**Goal:** a calm, trustworthy, desktop-first operator console that makes the next action obvious, and keeps the existing high-contrast, accessible, offline-safe voter pages untouched.

Principles:

1. **One primary action per screen**, visually dominant. Everything else is secondary or tertiary.
2. **Show state, hide impossibility.** Disabled or irrelevant actions are collapsed or clearly disabled with the reason attached once, not repeated.
3. **Always answer "what next?"** Every empty state, draft state and blocked state links to the exact fix.
4. **Density for operators, size for voters.** Keep the two body classes (`.ui-operator`, `.ui-voter`). Improve only the operator density here; voter pages get small fixes (section 8).
5. **Status is never color alone.** Keep word + icon + shape. New shapes use inline SVG.
6. **No new dependencies.** Plain CSS (Tailwind `@apply` as today), maud, inline SVG, htmx.

Visual language (all within the existing palette; only a few new *derived* tokens):

- **Elevation scale** in tokens: `--shadow-1` (cards), `--shadow-2` (menus, sticky bars). Cards get a 1px divider edge plus subtle shadow instead of a flat grey fill; page background becomes `--surface` and cards become `--bg` white so cards read as raised. (Dark mode: inverse, checked by the contrast test.)
- **Type scale:** h1 1.75rem/800, h2 1.15rem/700, new `.eyebrow` (breadcrumb-ish section label, already exists), `.meta` 0.875rem muted, `.kpi` 1.75rem/800 tabular numbers. Keep the system font stack.
- **Spacing rhythm:** a 4px base with 8/12/16/24/32 steps as CSS variables (`--space-1..5`) so card padding, section gaps and form gaps stop being ad hoc.
- **Icons:** a small `ui::icon(Icon::Check | Alert | Info | Lock | Users | List | Clock | ArrowUp | ArrowDown | Plus | Trash | Edit | Upload | Qr)` component returning inline `<svg aria-hidden="true">` using `currentColor`. No dependency, CSP-safe.
- **Buttons:** three real tiers: `primary` (filled navy), `secondary` (outlined), `ghost` (text/icon, for row actions), plus `danger`. Add a **disabled** style that is unmistakably inert (flat surface, muted text, `cursor: not-allowed`, `aria-disabled`) and **icon buttons** with `aria-label`.
- **Focus ring** stays `3px solid var(--secondary)` (already compliant).

---

## 4. Implementation phases

Each phase is shippable on its own, ends with `./scripts/gen-css.sh` and `./scripts/in-rust-container.sh ./scripts/check.sh`, and updates or adds the tests named below.

### Phase A: Foundations (tokens, shell, components) — ~2 days

Goal: fix the global feel and unblock every later phase.

**A1. Tokens and base styles** (`styles/tokens.css`, `styles/app.src.css`)
- Add `--space-*`, `--shadow-1/2`, `--radius-sm/md/lg`, and `--page-bg`. Add to `contrast.rs` any new text/background pairs.
- Operator pages: `body.ui-operator { background: var(--surface) }`, `.card { background: var(--bg); border: 1px solid var(--divider); box-shadow: var(--shadow-1); }`.
- Raise heading contrast: h2 weight 700, tighter margins (`margin: 1.75rem 0 0.5rem`), card h2 `margin-top: 0`.
- Replace the old per-component margins on buttons/forms with the spacing variables to remove stray gaps (V7).

**A2. Top bar** (`ui/shell.rs`, CSS)
- Fix the brand: `evote` bold, `operator` on a lighter weight with a small separator or pill (V2). Add `gap: 0.5rem`.
- Active link gets a filled pill (`background: color-mix(...)`) in addition to the underline, so the current section is obvious (V3).
- Put "Sign out" in a quiet ghost style at the right; the bordered button competes with navigation.
- Group the narrow-screen menu as a proper dropdown with `aria-expanded` and Esc to close (small CSP-safe script `assets/menu.js`, or keep `<details>` and add `summary` styling and a caret icon).

**A3. Election header** (`ui/shell.rs`)
- Merge the title row and the election tabs into one **election header**: election name (h1), status badge, date, and scope on the left; tabs directly underneath; primary page action on the right. Remove the extra whitespace between tabs and title (V5).
- Tab labels: rename **Registration → Enrollment** everywhere (tab, page title, copy) to match the setup step name (C8). Keep the URL `/enrollments`.
- Add a small count badge on tabs where it helps (e.g. Corrections count, Enrollment pending count). Data already exists on the launch/console data.

**A4. New components** (`ui/components.rs`; one function each, with unit tests like the existing ones)
- `icon(Icon)`; `empty_state(icon, title, body, Option<action>)` (V6); `page_section(heading, description, content)`; `kpi(label, value, hint)`; `stat_row(&[Kpi])`; `callout(Tone, title, body, Option<action>)` (richer than `alert`, with an action link); `toast`/flash region (see A5); `icon_button(label, icon, kind)`; `disabled_button(text, reason_id)` + `reason_text(id, text)` (see C1 below); `copy_button`. Keep `alert` and `status_badge` as they are.
- Add `button_busy` behaviour: htmx adds `.htmx-request`; style it with a spinner and `aria-busy` (U11). `includeIndicatorStyles` is already off, so the styling lives in our CSS.

**A5. Flash messages** (`web.rs`, `ui/shell.rs`)
- After a successful POST + redirect, show a dismissable success toast ("Positions saved", "Voter added") driven by a short-lived signed cookie or query flag that the shell reads once (U10). Announce with `role="status"`. No JS required to show it; a tiny script can auto-dismiss.

**Tests:** extend `ui/shell.rs` and `ui/components.rs` tests; `contrast.rs` for new tokens; run the e2e a11y suite.

**Acceptance:** top bar brand is legible; every operator page has one header block; new components render and escape correctly; contrast test green in light and dark.

---

### Phase B: Setup wizard (first-run experience) — ~2 days

Goal: the stepper looks like a stepper, and each step explains itself.

**B1. Real stepper** (`ui::stepper` and CSS) (V4)
- Horizontal numbered stepper with a connector line. Each step shows: a numbered circle (or check icon when done), label, and state (`done`, `current`, `available`, `locked`). Spacing fixed so "done" never touches the next label.
- Keep it an `<ol>` with `aria-current="step"`; add visually hidden state text ("completed", "locked") for screen readers. On narrow screens collapse to "Step 2 of 6: Positions" with a `<details>` list.
- Locked steps render as muted, non-link items with a tooltip-free explanation in text ("Finish Positions first").

**B2. Step layout** (`setup_route.rs` `Wizard::render`)
- Each step page gets: a short intro sentence, the form card, and a **sticky footer action bar** with `Back` (secondary) and `Save and continue` (primary), so the primary action is never below the fold on a long step (U7, U10). Use `position: sticky; bottom: 0` with `--shadow-2`.
- A "Why this step" hint line under the h1.

**B3. Step 1 — Event details / New election** (`details_form`, `new_page`) (U9, C6)
- Progressive disclosure: show **New district** and **New section** inputs only when "New district…" / "New section…" is selected, using a CSP-safe script (`assets/setup-scope.js`) with a no-JS fallback (fields remain visible, hint text kept). Sections list continues to refresh via the existing htmx partial.
- Scope select gets option descriptions beneath it ("Section: one local section's election"). Date field gets help text ("Voting happens on this date") and a min of today.
- Replace the helper text "Only when 'New district…' is selected" with real labels.

**B4. Step 2 — Positions** (`positions_page`, `option_list`) (U7, C1)
- **Fix the duplicate prefix** (C1): `suggested_title` must not prepend "Section" when the scope name already includes it, or must use the bare scope name consistently. Add a unit test in `election-core::setup` for "Section 3" → "Section 3 Apostolic Men's Department President".
- Reorder the page: common positions first (as a grid of selectable cards: checkbox, bold name, one-line meta like "Male only · Any license"), then the selected list **only once at least one exists**, with the empty state replaced by a helper line.
- Title inputs appear only for ticked options (small script `assets/option-list.js`, progressive enhancement; without JS they stay visible).
- Add "Select all departmental positions" and "Clear" links.
- Selected list becomes a compact reorderable table: drag handle or up/down icon buttons (see Phase D3).

**B5. Step 3 — Requirements** (`requirements_card`)
- Summary line per card ("President · Section 3"), advisory badge, and a one-click "Same as previous" ghost button. Collapse cards with no changes behind `<details>` so a 12-position election is scannable.

**B6. Step 4 — Voters** (`voters_page`, `reception_card`) (U8, C5)
- Replace the zero-count table with a **stat row** (`Voters`, `Districts`, `Sections`) using the `kpi` component, and an empty-state callout "No voters yet. Start with the Excel template."
- Reorder into numbered options: **1. Download the template**, **2. Upload your workbook**, then "or add voters one at a time". A segmented control (tabs) toggles "Excel import" and "Add one voter" so only one is shown at a time.
- Explain the two checkboxes with plain-language help directly under each: "Update license matches: replace the stored details of voters whose license number is already on the roll." and "Confirm new districts and sections: required when the workbook contains districts or sections the system does not know yet." Disable "Preview workbook" until a file is chosen (small script) and show the chosen filename and size.
- Style the file input as a proper drop zone label (`<label class="dropzone">` wrapping the input; no JS needed for basic use).
- After preview, show a clear diff summary (new / updated / rejected rows) with counts as badges before the commit button.

**B7. Step 5 — Enrollment** (`enrollment_page`)
- QR code in a large framed card with "Print this page" and "Copy address" actions; live enrolled count as a progress bar (`enrolled / roll`) using the existing htmx counts partial, with `role="progressbar"` and text values (not color alone).

**B8. Step 6 — Launch** (`launch_page`)
- The readiness checklist becomes the hero: each item shows done/to-do with the fix link; the **Open voting** button is disabled (with the reason) until all are done. Stage-name preview stays live.

**Tests:** update `setup_route.rs` tests and the e2e setup spec selectors if markup changes; add unit tests for `suggested_title`, the stepper states, and the disabled preview button; a11y e2e for the stepper (keyboard order, `aria-current`).

**Acceptance:** a new operator can complete setup without reading docs; the stepper is readable at 360px and 1440px; no "Section Section"; sticky action bar never hides content.

---

### Phase C: Console (the live-event screen) — ~3 days

Goal: during an event the operator sees state at a glance and cannot take a blocked action by accident.

**C1. State-aware layout** (`console.rs` `page`) (U1, U2, U3)
- **Draft/registration election:** do not render the position table's Start column or the start-up warning. Show one large callout: "This election is still in setup." with a primary button "Continue setup" (to the first incomplete step) and a readiness summary ("4 of 6 steps done"). The "Start-up checks incomplete" notice appears **only when the election is open** (or next to the Open voting action), since that is when it blocks anything.
- **Open election:** keep the start-up notice but make it a compact, dismissible-by-fixing callout with the action link, above the session panel.

**C2. Active session panel** (`session_panel`) (V7)
- When idle: compact empty state ("No session running. Start a position below.") of ~80px, not 170px.
- When live: a prominent panel with a large countdown (`.timer`), stage name and number ("Stage 1: Nomination"), participation `N of R` as a progress bar with text, and the primary actions (Close early, Pause if supported) as clearly separated buttons. Keep `aria-live` handling already in `session-live.js`.

**C3. Positions table → status list** (`console.rs` start_block/state_label) (C2, C3, C4, U2, U12)
- Replace the table with a list of position rows, each: order number, title (no duplicated prefix), scope badge, **state badge**, a compact meta line ("Registered voters: 214 · Nominees: 4"), and one action area.
- Rename column **R → "Registered voters"** (and show "Fixed when voting opens" instead of "not fixed") (C2, C3). Add a tooltip-free `<abbr>`-less plain explanation in a footnote.
- **Disable, don't repeat.** When Start is blocked, render one `disabled_button` per row with `aria-describedby` pointing at a single reason line **per distinct reason**, shown once above the list ("Start is unavailable until the election is open.") (C4). Where the reason is a specific blocking position ("Region 1 President's result must be released first"), render that reason on the row and link to it (U12).
- Group rows: *Ready to start*, *Needs nominees*, *In progress / closed*, *Published*. Collapse the groups that are empty.
- Convert the two-paragraph rules text (C7) into a short "How starting works" disclosure with three bullets (closed position blocks others; void to rerun; vacate to open a new round).

**C4. Nominee confirmation prompt**
- On Start, if there are 0 nominees show an inline warning on the row ("Add at least one nominee") with a link to Nominees, rather than failing after the click.

**C5. Live updates**
- Keep the existing htmx/`session-live.js` polling, but swap the whole positions block via a partial so row states update without page reload; preserve focus and `aria-live="polite"` announcements for state changes.

**Tests:** update `console.rs` tests (`an_election_that_is_not_open_says_so…` asserts three "election not open" strings; replace with: exactly one reason line, N disabled buttons with `aria-describedby`). Add tests for the draft view (no Start buttons, "Continue setup" present), grouped rows, and renamed headings.

**Acceptance:** on a draft election the console shows one clear next step and no start controls; on an open election every blocked row explains why exactly once; a session can be understood from three feet away (large timer and state).

---

### Phase D: Management pages (Positions, Roll, Enrollment, Corrections, Elections list) — ~3 days

**D1. Elections list** (`operator.rs`/elections handler) (V6, U4)
- Card per election (or a table at wide widths): name, date, scope, **status badge**, and a **progress/next-step column** ("Setup 4/6 · Continue", "Open · Go to console", "Published · View results"). Primary button "New election" stays top-right.
- Real empty state: icon, "No elections yet", one sentence on what happens next, and the "Create your first election" button.

**D2. Positions tab** (`positions_route.rs`) (U5, U6, V7)
- Replace tall cards with a **compact table**: drag/handle column (or up/down icon buttons), title, scope, stage durations ("60 s / 60 s"), nominee count (link), state badge, row actions (Edit, Remove) as icon buttons with labels. The existing `<details>` Edit becomes an inline expandable row or a side panel, not 390px of blank card.
- Reorder via the **htmx partial** so the page does not reload or scroll to the top; keep the POST fallback for no-JS (U6). Preserve scroll and focus on the moved row; announce "Moved to position 2" via `aria-live`.
- Disable up on the first row and down on the last (currently shown/hidden by position; make this consistent and explicit).
- Add bulk "Set stage durations for all" (the setup step already has one duration; expose it here too).

**D3. Reordering control** (shared by setup and positions)
- Single `reorder_controls(...)` component: icon-only up/down buttons with `aria-label="Move {title} up"`, sized to the 40px target. Optional progressive drag-and-drop (`assets/sortable.js`, small, no dependency, keyboard alternative always present).

**D4. Roll, Enrollment, Corrections, Results, Print**
- Roll: search box + filters (district, section, enrolled yes/no) with htmx table refresh; sticky table header; row count; pagination via the existing `pager`. Show "Enrolled" as a badge with icon.
- Enrollment: pending approvals as a priority queue at the top (Approve / Reject buttons, audited without a typed reason), then the rest.
- Corrections: each correction type becomes a card with a one-line description and the reason form inline.
- Results/Print: one result card with the winner first, zero-vote nominees folded together, and a print-preview link. A tally releases automatically after required checks and decisions.

**D5. Tables everywhere** (`data_table`, CSS)
- Zebra or hover row highlight, sticky header inside `.table-wrap`, right-aligned numeric columns with `tabular-nums`, truncated long text with title on hover/focus, and an `empty` row with an action.
- Keep `display: table` for the operator density; keep `overflow-x: auto` wrapper.

**Tests:** route tests for the new markup; e2e specs for reorder (keyboard and mouse), roll search, approve/reject. Keep reason + audit behaviour untouched.

**Acceptance:** the Positions page for 14 positions fits roughly one screen; reordering does not lose scroll position; every list page has an actionable empty state.

---

### Phase E: Forms and feedback (cross-cutting) — ~2 days

- **Field component:** add description text (`hint`) placement, `aria-describedby` wiring for hint and error, error summary at the top of a failed form (`role="alert"` listing links to fields), and inline validation on blur using native constraint validation (no JS needed beyond `novalidate` off). `field`/`select_field` get an `id` so label `for` and `aria-describedby` are explicit instead of wrapping.
- **Checkbox/radio groups:** a `choice_group` component with a `fieldset` + `legend` and card-style options for choices with descriptions (scope, sex requirement, approval mode).
- **Destructive actions:** a consistent confirm pattern. Reason forms already exist; add a `<dialog>`-based confirm (native element, CSP-safe) showing what will change, with the reason field and a danger button. Keep non-JS fallback (inline form).
- **Busy and disabled states:** spinner on `.htmx-request`, `aria-busy`, and double-submit protection on POST forms (disable the button after the first submit, server idempotency already exists).
- **Unsaved changes:** warn on leaving a dirty setup form (`beforeunload`) only for forms with free text.
- **Microcopy pass:** a single review of all operator strings for plain language, consistent nouns (Enrollment, not Registration; Registered voters, not R), sentence case, and action-first button labels ("Add position", not "Submit").

---

### Phase F: Voter-facing polish (small, low risk) — ~1 day

Voter pages (`voter_web.rs`, `.ui-voter`) are already large-target and high-contrast; only light touch:

- Stage progress indicator on the ballot ("Stage 1 of 2: Nomination") and a visible countdown with text, not just color.
- Clearer "Selected" state on candidate cards is already present; add a review-before-submit confirmation summary and make Abstain visually distinct (already dashed) with an explanatory line.
- Receipt screen: bigger "Save your receipt" heading, copy button, QR sized for scanning, and a plain-language "what this proves" line.
- Venue display (`display.css`): confirm type sizes at distance and add a high-contrast mode check in the e2e a11y run.

---

## 5. Accessibility checklist (applies to every phase)

- Every new control keyboard-operable with visible focus; no focus traps in dialogs (native `<dialog>` handles this).
- Status = text + icon + color. Progress bars have numeric text and `role="progressbar"` with `aria-valuenow/min/max`.
- Reorder and toast updates announced through `aria-live`.
- Respect `prefers-reduced-motion` (already global) and `forced-colors` (keep the existing `Highlight` outlines, add for steppers and selected cards).
- Target size: 40px minimum on operator pages, 56px on voter pages.
- Contrast: all new color pairs added to `contrast.rs`; run in light and dark.
- Screen-reader text for icon-only buttons and the stepper states.

---

## 6. Testing and rollout

| Layer | What changes |
| --- | --- |
| Unit (maud components) | New component tests next to the existing ones (escaping, `method="post"` first, `aria-*` present, disabled reason linked). |
| Route tests | Update string assertions in `console.rs`, `setup_route.rs`, `positions_route.rs`. Prefer asserting roles/ids/classes over copy where practical. |
| Contrast | `crates/web-assets/tests/contrast.rs` covers new tokens. |
| e2e (Playwright) | Update page objects in `e2e/pages/`; add specs: stepper navigation by keyboard, setup happy path, console draft state, blocked-start reason, reorder with and without JS, voters import preview. Run `e2e/helpers/a11y.ts` on every new page. |
| Visual review | Screenshot sweep at 360, 768, 1280, 1600px, light and dark, before merging each phase (before/after PNGs in the PR). |
| Build | `./scripts/gen-css.sh` then `./scripts/in-rust-container.sh ./scripts/check.sh` at the end of each phase; the committed `app.css` must match. |

Ship order: **A → B → C → D → E → F.** A and B give the biggest first-impression gain; C fixes the screen operators stare at during the event. Each phase merges independently behind no feature flag, since all changes are presentation-only.

---

## 7. Prioritised quick wins (can be done in under a day, before the phases)

1. Fix "Section Section 3" duplicate title prefix (C1) and add the test.
2. Fix the stepper spacing and add state shapes (V4) with a minimal CSS-only change.
3. Hide the console start-up banner and the Start buttons for non-open elections; show "Continue setup" instead (U1, U2, U3).
4. Rename column "R" to "Registered voters" and "Registration" tab to "Enrollment" (C2, C8).
5. Add an empty-state component and use it on Elections, Positions and Console (V6).
6. Show New district/New section inputs only when the "New…" option is selected (U9).
7. Fix the brand spacing ("evote operator") (V2).
8. Collapse the Positions page cards into a table (U5).

---

## 8. Risks and decisions needed

| Item | Risk | Suggested handling |
| --- | --- | --- |
| Small scripts for disclosure, reorder, dropzone | CSP forbids inline script; scripts must be embedded assets and stay tiny. | Each is progressive enhancement with a working no-JS fallback; add to `web-assets` and list in `README.md` there. |
| Renaming Registration → Enrollment | Docs, e2e and URL naming differ (`/enrollments`, user guides). | Rename labels only; keep URLs; update `docs/user-guide-*.md` and `e2e/pages`. |
| Dark-mode tokens for new elevation and surfaces | Contrast regressions. | Add pairs to `contrast.rs` first; derive from existing tokens. |
| Changing the Console markup | Many route tests and e2e selectors assert exact copy. | Update tests in the same commit; keep stable `id`s on the session panel (`#session-live`) and the Start forms. |
| Scope creep into rules | UI work touches `election-core`/`store` only for `suggested_title`. | Keep rule changes out; per `AGENTS.md`, do not commit or push without being asked. |

**Open questions for the maintainer**

1. Do you want a **light-first operator theme with a navy header** (current) or a **darker sidebar layout** for the operator console? This plan keeps the top bar; a left sidebar would be a separate, larger change.
2. Is drag-and-drop reordering wanted, or are keyboard-friendly up/down icon buttons enough?
3. Should the Elections list show setup progress for every election (needs one extra query per list), or only the first incomplete step?
4. Is the term **Enrollment** (voters registering a phone) the preferred name over **Registration** in all operator copy?

---

## 9. Definition of done

- Operator can create an election, complete setup, open voting, and run a session using only on-screen guidance.
- No page shows a blocked action without the reason, and no reason is repeated per row.
- Every empty state names the next action.
- Stepper, header, tables, forms and buttons look consistent across all operator pages.
- `check.sh`, contrast, and the Playwright a11y suite pass; `app.css` is regenerated and committed.
