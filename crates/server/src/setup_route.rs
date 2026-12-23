//! The guided setup wizard (`docs/ui-revision-plan.md` section 4).
//!
//! One URL per step. Every submit saves, and completion is read from the data,
//! never stored. Rules stay in `election-core` and `store`.

use std::collections::HashMap;

use axum::{
    Form,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
};
use election_core::setup::{
    COMMON_POSITIONS, MissingItem, PresetScope, ScopeLabel, StageNames, suggested_title,
};
use maud::{Markup, html};
use roll::ReferenceData;
use serde::Deserialize;
use store::{
    ElectionScope, ElectionSummary, LaunchData, PositionInput, PositionRecord, Store, StoreError,
};

use crate::ui::{self, ButtonKind, Field, Step, Tone};
use crate::{
    AppState, ElectionInput, election_scope, operator_error_response, operator_message_response,
    store_error_status,
};

const LIST: &str = "/operator/elections";
const STEPS: [(&str, &str); 6] = [
    ("details", "Event"),
    ("positions", "Positions"),
    ("requirements", "Requirements"),
    ("voters", "Voters"),
    ("enrollment", "Enrollment"),
    ("launch", "Launch"),
];

fn step_url(id: i64, step: &str) -> String {
    format!("/operator/elections/{id}/setup/{step}")
}

/// What every step after the first needs.
struct Setup {
    election: ElectionSummary,
    data: LaunchData,
}

impl Setup {
    /// Redirects to the console once voting has opened.
    async fn load(state: &AppState, id: i64) -> Result<Self, Response> {
        let fail = |error| operator_error_response(error, LIST);
        let election = state
            .store
            .elections()
            .await
            .map_err(fail)?
            .into_iter()
            .find(|e| e.id == id);
        let data = state.store.launch_data(id).await.map_err(fail)?;
        let (Some(election), Some(data)) = (election, data) else {
            return Err((StatusCode::NOT_FOUND, "No such election").into_response());
        };
        if !matches!(election.status.as_str(), "draft" | "registration") {
            return Err(Redirect::to(&format!("/operator/elections/{id}/console")).into_response());
        }
        Ok(Self { election, data })
    }

    fn done(&self, step: &str) -> bool {
        match step {
            "details" => true,
            "positions" | "requirements" => !self.data.positions.is_empty(),
            "voters" => self.data.roll_voters > 0,
            "enrollment" => self.data.enrolled_voters > 0,
            _ => false,
        }
    }

    fn render(&self, current: &str, content: Markup) -> Response {
        let id = self.election.id;
        let steps: Vec<Step> = STEPS
            .iter()
            .map(|(slug, label)| Step {
                label: (*label).to_owned(),
                href: (self.done("positions") || matches!(*slug, "details" | "positions"))
                    .then(|| step_url(id, slug)),
                done: self.done(slug),
                current: *slug == current,
            })
            .collect();
        let title = format!("Set up {}", self.election.name);
        let mut shell = ui::Shell::new(&title, ui::Section::Elections);
        shell.election = Some(ui::ElectionNav {
            id,
            name: &self.election.name,
            date: &self.election.date,
            status: &self.election.status,
            current: ui::Tab::Setup,
        });
        let body = html! {
            (ui::stepper(&steps))
            p.step-intro.meta { (step_intro(current)) }
            (content)
        };
        ui::operator_shell(shell, body).into_response()
    }
}

/// Setup progress for the elections list: how many of the six wizard steps
/// are done and which step is next. Mirrors [`Setup::done`]; the launch step
/// itself is never "done" — opening voting moves the election out of setup.
pub(crate) fn setup_progress(
    progress: &store::SetupProgress,
) -> (usize, &'static str, &'static str) {
    let positions_done = progress.positions > 0;
    let done = 1
        + usize::from(positions_done) * 2
        + usize::from(progress.voters > 0)
        + usize::from(progress.enrolled > 0);
    let next = if !positions_done {
        ("positions", "Positions")
    } else if progress.voters == 0 {
        ("voters", "Voters")
    } else if progress.enrolled == 0 {
        ("enrollment", "Enrollment")
    } else {
        ("launch", "Launch")
    };
    (done, next.0, next.1)
}

fn step_intro(slug: &str) -> &'static str {
    match slug {
        "details" => "Name the event, set its date, and choose who votes in it.",
        "positions" => {
            "Pick the offices on the ballot and put them in the order you will run them."
        }
        "requirements" => {
            "Set who is eligible for each office. Leave defaults if everyone on the roll qualifies."
        }
        "voters" => "Load the voter roll from an Excel workbook or add voters one at a time.",
        "enrollment" => {
            "Have voters scan the QR code on their phones to enroll before voting opens."
        }
        "launch" => "Check that every requirement is met, then open voting when you are ready.",
        _ => "",
    }
}

fn step_actions(back_href: Option<&str>, primary_label: &str) -> Markup {
    html! {
        div.step-actions {
            @if let Some(href) = back_href {
                a.btn.btn-secondary href=(href) { "Back" }
            } @else {
                span {}
            }
            (ui::button(primary_label, ButtonKind::Primary))
        }
    }
}

fn event_scope(summary: &str) -> ElectionScope {
    if let Some(district) = summary.strip_prefix("District: ") {
        return ElectionScope::District(district.to_owned());
    }
    if let Some((district, section)) = summary
        .strip_prefix("Section: ")
        .and_then(|rest| rest.split_once(" / "))
    {
        return ElectionScope::Section {
            district: district.to_owned(),
            section: section.to_owned(),
        };
    }
    ElectionScope::National
}

/// The scope a common-position preset is matched against.
fn preset_scope(scope: &ElectionScope) -> PresetScope {
    match scope {
        ElectionScope::National => PresetScope::National,
        ElectionScope::District(_) => PresetScope::District,
        ElectionScope::Section { .. } => PresetScope::Section,
    }
}

/// How the event's scope is named when a common title is built.
fn scope_label(scope: &ElectionScope) -> ScopeLabel<'_> {
    match scope {
        ElectionScope::National => ScopeLabel::National,
        ElectionScope::District(district) => ScopeLabel::District(district),
        ElectionScope::Section { section, .. } => ScopeLabel::Section(section),
    }
}

fn next_link(id: i64, step: &str, text: &str) -> Markup {
    html! { p { (ui::link_button(text, &step_url(id, step))) } }
}

// Step 1: event.

/// Select value meaning "the operator will type a new name below".
pub(crate) const NEW: &str = "__new__";

/// The scope kind, district and section of an election's current scope.
fn split_scope(scope: &ElectionScope) -> (&'static str, Option<&str>, Option<&str>) {
    match scope {
        ElectionScope::National => ("national", None, None),
        ElectionScope::District(district) => ("district", Some(district), None),
        ElectionScope::Section { district, section } => ("section", Some(district), Some(section)),
    }
}

/// The district the form's district select should show: the election's own
/// district when it is managed, otherwise the first managed district, and
/// `NEW` when none exist yet.
fn initial_district(refs: &ReferenceData, current: Option<&str>) -> String {
    if current.is_some_and(|name| refs.districts.iter().any(|d| d == name)) {
        return current.unwrap().to_owned();
    }
    refs.districts
        .first()
        .cloned()
        .unwrap_or_else(|| NEW.to_owned())
}

/// The district field: a select of managed districts plus `NEW`, followed by
/// the free-text name used with `NEW`. The select reloads the section field.
fn district_field(refs: &ReferenceData, selected: &str) -> Markup {
    html! {
        label {
            "District"
            select name="district"
                hx-get="/operator/references/sections"
                hx-trigger="change"
                hx-include="this"
                hx-target="#section-field"
                hx-swap="innerHTML" {
                @for district in &refs.districts {
                    option value=(district) selected[*district == selected] { (district) }
                }
                option value=(NEW) selected[NEW == selected] { "New district…" }
            }
            span.hint { "Needed for district and section events" }
        }
        div data-new-district-wrap {
            (ui::field(Field {
                label: "New district",
                name: "new_district",
                hint: Some("Enter the new district name"),
                ..Field::default()
            }))
        }
    }
}

/// The section field: a select of the chosen district's managed sections plus
/// `NEW`, followed by the free-text name used with `NEW`. Swapped in whole by
/// the district select and the fragment route.
fn section_field(refs: &ReferenceData, district: &str, selected: Option<&str>) -> Markup {
    let sections: Vec<&str> = if district == NEW {
        Vec::new()
    } else {
        refs.sections
            .iter()
            .filter(|(d, _)| d == district)
            .map(|(_, s)| s.as_str())
            .collect()
    };
    let current = selected
        .filter(|name| sections.contains(name))
        .or_else(|| sections.first().copied())
        .map(str::to_owned)
        .unwrap_or_else(|| NEW.to_owned());
    let hint = if district == NEW {
        "The district is new; enter its first section"
    } else {
        "Enter the new section name"
    };
    html! {
        label {
            "Section"
            select name="section" {
                @for section in &sections {
                    option value=(section) selected[*section == current] { (section) }
                }
                option value=(NEW) selected[NEW == current] { "New section…" }
            }
            span.hint { "Needed for a section event" }
        }
        div data-new-section-wrap {
            (ui::field(Field {
                label: "New section",
                name: "new_section",
                hint: Some(hint),
                ..Field::default()
            }))
        }
    }
}

/// The event-details form, shared by step 1's new and edit pages. Existing
/// districts and sections are selects; the operator can also name new ones,
/// which are created as managed references when the form is saved.
fn details_form(
    action: &str,
    name: &str,
    date: &str,
    scope: &ElectionScope,
    refs: &ReferenceData,
) -> Markup {
    let (kind, district, section) = split_scope(scope);
    let selected_district = initial_district(refs, district);
    let body = html! {
        (ui::card(Some("Event details"), html! {
            (ui::field(Field {
                label: "Name",
                name: "name",
                value: Some(name),
                required: true,
                ..Field::default()
            }))
            (ui::field(Field {
                label: "Date",
                name: "date",
                kind: "date",
                value: Some(date),
                hint: Some("Voting happens on this date"),
                required: true,
                ..Field::default()
            }))
            (ui::select_field(
                "Scope",
                "scope",
                &[("national", "National"), ("district", "District"), ("section", "Section")],
                kind,
                Some("National: whole church · District: one district · Section: one local section's election"),
            ))
            div data-district-wrap {
                (district_field(refs, &selected_district))
            }
            div #section-field data-section-wrap {
                (section_field(refs, &selected_district, section))
            }
            @if scope != &ElectionScope::National {
                p.hint { "The scope can change only while the event has no positions." }
            }
        }))
        (step_actions(None, "Save and continue"))
        script src="/assets/setup-scope.js" defer {}
    };
    html! { form method="post" action=(action) { (body) } }
}

/// Resolves the submitted scope, creating the district or section the operator
/// named as new. A name that already exists is success, not an error, so a
/// stale form cannot fail the save.
pub(crate) async fn scope_from_form(
    store: &Store,
    input: &ElectionInput,
    back: &str,
) -> Result<ElectionScope, Response> {
    let refuse = |message: &str| operator_message_response(StatusCode::BAD_REQUEST, message, back);
    let new_district = input
        .new_district
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty());
    let new_section = input
        .new_section
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty());
    let selected_district = input.district.as_deref().unwrap_or_default().trim();
    let selected_section = input.section.as_deref().unwrap_or_default().trim();

    match input.scope.as_str() {
        "national" => Ok(ElectionScope::National),
        "district" | "section" => {
            let district = if let Some(name) = new_district {
                if let Err(error) = store.create_district(name).await
                    && !matches!(error, StoreError::ReferenceExists)
                {
                    return Err(refuse(&error.to_string()));
                }
                name.to_owned()
            } else if !selected_district.is_empty() && selected_district != NEW {
                selected_district.to_owned()
            } else {
                return Err(refuse("select a district or name the new one"));
            };
            if input.scope == "district" {
                return Ok(ElectionScope::District(district));
            }
            let section = if let Some(name) = new_section {
                if let Err(error) = store.create_section(&district, name).await
                    && !matches!(error, StoreError::ReferenceExists)
                {
                    return Err(refuse(&error.to_string()));
                }
                name.to_owned()
            } else if !selected_section.is_empty() && selected_section != NEW {
                if new_district.is_some() {
                    return Err(refuse(
                        "a new district has no sections yet; also enter the new section",
                    ));
                }
                selected_section.to_owned()
            } else {
                return Err(refuse("select a section or name the new one"));
            };
            Ok(ElectionScope::Section { district, section })
        }
        _ => Err(refuse("Invalid event scope")),
    }
}

/// `GET /operator/references/sections?district=…`: the section field for the
/// district the form just switched to.
pub(crate) async fn sections_partial(
    State(state): State<AppState>,
    Query(query): Query<SectionsQuery>,
) -> Response {
    let refs = match state.store.roll_reference_data().await {
        Ok(refs) => refs,
        Err(error) => return operator_error_response(error, LIST),
    };
    let district = query.district.trim();
    let known = district != NEW && refs.districts.iter().any(|d| d == district);
    Html(section_field(&refs, if known { district } else { NEW }, None).into_string())
        .into_response()
}

#[derive(Deserialize)]
pub(crate) struct SectionsQuery {
    district: String,
}

pub(crate) async fn new_page(State(state): State<AppState>) -> Response {
    let refs = match state.store.roll_reference_data().await {
        Ok(refs) => refs,
        Err(error) => return operator_error_response(error, LIST),
    };
    let body = details_form(
        "/operator/elections/new",
        "",
        "",
        &ElectionScope::National,
        &refs,
    );
    ui::operator_shell(ui::Shell::new("New election", ui::Section::Elections), body).into_response()
}

pub(crate) async fn new_submit(
    State(state): State<AppState>,
    Form(input): Form<ElectionInput>,
) -> Response {
    const NEW_PAGE: &str = "/operator/elections/new";
    let scope = match scope_from_form(&state.store, &input, NEW_PAGE).await {
        Ok(scope) => scope,
        Err(response) => return response,
    };
    match state
        .store
        .create_election(&input.name, &input.date, scope)
        .await
    {
        Ok(id) => Redirect::to(&step_url(id, "positions")).into_response(),
        Err(error) => operator_error_response(error, NEW_PAGE),
    }
}

pub(crate) async fn details_page(State(state): State<AppState>, Path(id): Path<i64>) -> Response {
    let setup = match Setup::load(&state, id).await {
        Ok(setup) => setup,
        Err(response) => return response,
    };
    let refs = match state.store.roll_reference_data().await {
        Ok(refs) => refs,
        Err(error) => return operator_error_response(error, LIST),
    };
    let e = &setup.election;
    let scope = event_scope(&e.scope);
    let body = details_form(&step_url(id, "details"), &e.name, &e.date, &scope, &refs);
    setup.render("details", body)
}

pub(crate) async fn details_submit(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Form(input): Form<ElectionInput>,
) -> Response {
    let back = step_url(id, "details");
    if let Err(response) = Setup::load(&state, id).await {
        return response;
    }
    let scope = match scope_from_form(&state.store, &input, &back).await {
        Ok(scope) => scope,
        Err(response) => return response,
    };
    match state
        .store
        .update_election_details(id, &input.name, &input.date, scope)
        .await
    {
        Ok(()) => Redirect::to(&step_url(id, "positions")).into_response(),
        Err(error) => operator_error_response(error, &back),
    }
}

// Step 2: positions.

pub(crate) async fn positions_page(State(state): State<AppState>, Path(id): Path<i64>) -> Response {
    let setup = match Setup::load(&state, id).await {
        Ok(setup) => setup,
        Err(response) => return response,
    };
    let positions = match state.store.positions(id).await {
        Ok(rows) => rows,
        Err(error) => return operator_error_response(error, LIST),
    };
    let scope = event_scope(&setup.election.scope);
    let label = scope_label(&scope);
    let offered = preset_scope(&scope);
    let existing_titles: std::collections::HashSet<&str> =
        positions.iter().map(|p| p.title.as_str()).collect();
    let options: Vec<ui::PickOption> = COMMON_POSITIONS
        .iter()
        .enumerate()
        .filter(|(_, preset)| preset.offered_in(offered))
        .filter_map(|(index, preset)| {
            let title = suggested_title(label, preset.title);
            (!existing_titles.contains(title.as_str())).then(|| ui::PickOption {
                name: format!("preset{index}"),
                label: title,
            })
        })
        .collect();
    let action = step_url(id, "positions");
    let rows: Vec<Vec<Markup>> = positions
        .iter()
        .enumerate()
        .map(|(index, p)| {
            vec![
                html! { (index + 1) },
                html! { (p.title) },
                html! { (p.scope_label) },
                row_actions(id, p.id, "positions"),
            ]
        })
        .collect();
    let body = html! {
        @if positions.is_empty() {
            p.meta { "No positions yet. Pick the offices on the ballot below." }
        } @else {
            (ui::section("Selected positions", ui::data_table(
                &["Order", "Title", "Scope", "Actions"],
                &rows,
                "No positions yet.",
            )))
        }
        @if options.is_empty() {
            (ui::card(Some("Common positions"), html! {
                p.meta { "Every common position for this event is already added." }
            }))
        } @else {
            form method="post" action=(action) {
                (ui::card(Some("Common positions"), ui::option_list(&options)))
                (step_actions(Some(&step_url(id, "details")), "Add positions"))
            }
        }
        @if !positions.is_empty() {
            (next_link(id, "requirements", "Continue"))
        }
    };
    setup.render("positions", body)
}

/// Move up, move down and remove, returning to `step`.
fn row_actions(id: i64, position_id: i64, step: &str) -> Markup {
    let action = format!("/operator/elections/{id}/setup/move");
    html! {
        form method="post" action=(action) {
            input type="hidden" name="position_id" value=(position_id);
            input type="hidden" name="step" value=(step);
            button class="secondary" name="change" value="up" { "Up" }
            button class="secondary" name="change" value="down" { "Down" }
            @if step == "positions" {
                button class="danger" name="change" value="remove" { "Remove" }
            }
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct MoveForm {
    position_id: i64,
    step: String,
    change: String,
}

pub(crate) async fn move_submit(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Form(form): Form<MoveForm>,
) -> Response {
    let step = if form.step == "launch" {
        "launch"
    } else {
        "positions"
    };
    let back = step_url(id, step);
    if let Err(response) = Setup::load(&state, id).await {
        return response;
    }
    let positions = match state.store.positions(id).await {
        Ok(rows) => rows,
        Err(error) => return operator_error_response(error, &back),
    };
    let mut ids: Vec<i64> = positions.iter().map(|p| p.id).collect();
    let Some(at) = ids.iter().position(|p| *p == form.position_id) else {
        return (StatusCode::NOT_FOUND, "No such position").into_response();
    };
    let result = match form.change.as_str() {
        "remove" => state.store.remove_position(form.position_id).await,
        "up" if at > 0 => {
            ids.swap(at, at - 1);
            state.store.reorder_positions(id, ids).await
        }
        "down" if at + 1 < ids.len() => {
            ids.swap(at, at + 1);
            state.store.reorder_positions(id, ids).await
        }
        _ => Ok(()),
    };
    match result {
        Ok(()) => Redirect::to(&back).into_response(),
        Err(error) => operator_error_response(error, &back),
    }
}

pub(crate) async fn positions_submit(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let setup = match Setup::load(&state, id).await {
        Ok(setup) => setup,
        Err(response) => return response,
    };
    let back = step_url(id, "positions");
    let scope = event_scope(&setup.election.scope);
    let label = scope_label(&scope);
    let offered = preset_scope(&scope);
    for (index, preset) in COMMON_POSITIONS.iter().enumerate() {
        if !preset.offered_in(offered) || !form.contains_key(&format!("preset{index}")) {
            continue;
        }
        let title = suggested_title(label, preset.title);
        if let Err(error) = state
            .store
            .create_position_from_preset(id, preset, &title, scope.clone())
            .await
        {
            return operator_error_response(error, &back);
        }
    }
    Redirect::to(&back).into_response()
}

// Step 3: requirements.

fn number(value: Option<i64>) -> String {
    value.map_or_else(String::new, |v| v.to_string())
}

fn requirements_card(p: &PositionRecord, levels: &[String], first: bool) -> Markup {
    let ranks: Vec<String> = (1..=levels.len()).map(|rank| rank.to_string()).collect();
    let mut level_options = vec![("", "No requirement")];
    level_options.extend(
        ranks
            .iter()
            .map(String::as_str)
            .zip(levels.iter().map(String::as_str)),
    );
    let min_age = number(p.min_age);
    let max_age = number(p.max_age);
    let pid = p.id;
    let scope_name = format!("scope_{pid}");
    let district_name = format!("district_{pid}");
    let section_name = format!("section_{pid}");
    let license_name = format!("min_license_rank_{pid}");
    let min_age_name = format!("min_age_{pid}");
    let max_age_name = format!("max_age_{pid}");
    let sex_name = format!("sex_rule_{pid}");
    let age = |label, name: &str, value| {
        ui::field(Field {
            label,
            name,
            kind: "number",
            value: Some(value),
            min: Some(0),
            ..Field::default()
        })
    };
    let has_custom = p.min_license_rank.is_some()
        || p.min_age.is_some()
        || p.max_age.is_some()
        || p.sex_rule != "any";
    let scope_summary = match p.scope_kind.as_str() {
        "district" => p.scope_district.as_deref().unwrap_or("District"),
        "section" => p.scope_section.as_deref().unwrap_or("Section"),
        _ => "National",
    };
    let content = html! {
        (ui::form_grid(html! {
            (ui::select_field(
                "Scope",
                &scope_name,
                &[("national", "National"), ("district", "District"), ("section", "Section")],
                &p.scope_kind,
                None,
            ))
            (ui::field(Field {
                label: "District",
                name: &district_name,
                value: p.scope_district.as_deref(),
                ..Field::default()
            }))
            (ui::field(Field {
                label: "Section",
                name: &section_name,
                value: p.scope_section.as_deref(),
                ..Field::default()
            }))
            (ui::select_field(
                "Minimum license level",
                &license_name,
                &level_options,
                &number(p.min_license_rank),
                None,
            ))
            (age("Minimum age", &min_age_name, &min_age))
            (age("Maximum age", &max_age_name, &max_age))
            (ui::select_field(
                "Sex",
                &sex_name,
                &[("any", "Any"), ("F", "Female only"), ("M", "Male only")],
                &p.sex_rule,
                None,
            ))
        }))
        @if !first {
            button class="btn btn-ghost" type="submit" name="copy_previous" value=(pid) { "Same as previous" }
        }
    };
    html! {
        details.card.req-card open[first || has_custom] {
            summary.req-summary {
                span.req-title {
                    strong { (p.title) }
                    span.meta { " · " (scope_summary) }
                }
                (ui::status_badge("Advisory", Tone::Info))
            }
            div.req-body { (content) }
        }
    }
}

pub(crate) async fn requirements_page(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Response {
    let setup = match Setup::load(&state, id).await {
        Ok(setup) => setup,
        Err(response) => return response,
    };
    if !setup.done("positions") {
        return Redirect::to(&step_url(id, "positions")).into_response();
    }
    let positions = match state.store.positions(id).await {
        Ok(rows) => rows,
        Err(error) => return operator_error_response(error, LIST),
    };
    let refs = match state.store.roll_reference_data().await {
        Ok(refs) => refs,
        Err(error) => return operator_error_response(error, LIST),
    };
    let body = html! {
        p { "All requirements are optional and advisory." }
        form method="post" action=(step_url(id, "requirements")) {
            @for (index, p) in positions.iter().enumerate() {
                (requirements_card(p, &refs.license_levels, index == 0))
            }
            (step_actions(Some(&step_url(id, "positions")), "Save and continue"))
        }
    };
    setup.render("requirements", body)
}

fn optional_number(raw: &str) -> Result<Option<i64>, &'static str> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    raw.parse().map(Some).map_err(|_| "Enter a whole number")
}

fn position_input_from_form(
    p: &PositionRecord,
    form: &HashMap<String, String>,
) -> Result<PositionInput, &'static str> {
    let pid = p.id;
    let get = |key: &str| form.get(&format!("{key}_{pid}")).map_or("", String::as_str);
    let opt = |key: &str| form.get(&format!("{key}_{pid}")).cloned();
    let scope_kind = get("scope");
    let scope = election_scope(scope_kind, opt("district"), opt("section"))
        .ok_or("Invalid position scope")?;
    let min_license_rank = optional_number(get("min_license_rank"))?;
    let min_age = optional_number(get("min_age"))?;
    let max_age = optional_number(get("max_age"))?;
    let sex_rule = match get("sex_rule") {
        "" => p.sex_rule.clone(),
        other => other.to_owned(),
    };
    Ok(PositionInput {
        title: p.title.clone(),
        scope,
        min_license_rank,
        min_age,
        max_age,
        sex_rule,
        s1_seconds: p.s1_seconds,
        s2_seconds: p.s2_seconds,
    })
}

pub(crate) async fn requirements_submit(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let back = step_url(id, "requirements");
    if let Err(response) = Setup::load(&state, id).await {
        return response;
    }
    let positions = match state.store.positions(id).await {
        Ok(rows) => rows,
        Err(error) => return operator_error_response(error, &back),
    };
    let copy_target: Option<i64> = form
        .get("copy_previous")
        .and_then(|raw| raw.trim().parse().ok());
    let mut inputs: Vec<(i64, &str, PositionInput)> = Vec::with_capacity(positions.len());
    for p in &positions {
        match position_input_from_form(p, &form) {
            Ok(input) => inputs.push((p.id, &p.title, input)),
            Err(msg) => {
                return operator_message_response(
                    StatusCode::BAD_REQUEST,
                    &format!("{}: {msg}", p.title),
                    &back,
                );
            }
        }
    }
    if let Some(target_id) = copy_target {
        let Some(at) = inputs.iter().position(|(pid, _, _)| *pid == target_id) else {
            return (StatusCode::NOT_FOUND, "No such position").into_response();
        };
        if at > 0 {
            let above = inputs[at - 1].2.clone();
            let target = &mut inputs[at].2;
            target.scope = above.scope;
            target.min_license_rank = above.min_license_rank;
            target.min_age = above.min_age;
            target.max_age = above.max_age;
            target.sex_rule = above.sex_rule;
        }
    }
    for (position_id, title, input) in inputs {
        if let Err(error) = state.store.update_position(position_id, input).await {
            return operator_message_response(
                store_error_status(&error),
                &format!("{title}: {error}"),
                &back,
            );
        }
    }
    let next = if copy_target.is_some() {
        back
    } else {
        step_url(id, "voters")
    };
    Redirect::to(&next).into_response()
}

// Step 4: voters.

pub(crate) fn reception_card(id: i64, step: &str) -> Markup {
    let text = |label, name, required| {
        ui::field(Field {
            label,
            name,
            required,
            ..Field::default()
        })
    };
    ui::card(
        Some("Add one voter"),
        html! {
            form method="post" action={ "/operator/elections/" (id) "/roll" } {
                input type="hidden" name="setup" value=(step);
                (ui::form_grid(html! {
                    (text("First name", "first_name", true))
                    (text("Middle name", "middle_name", false))
                    (text("Last name", "last_name", true))
                    (text("License number", "license_number", true))
                    (ui::field(Field {
                        label: "Birth date",
                        name: "birth_date",
                        kind: "date",
                        required: true,
                        ..Field::default()
                    }))
                    (ui::select_field("Sex", "sex", &[("M", "M"), ("F", "F")], "M", None))
                    (text("District", "district", true))
                    (text("Section", "section", true))
                    (text("License level", "license_level", false))
                }))
                (ui::button("Add voter", ButtonKind::Primary))
            }
        },
    )
}

pub(crate) async fn voters_page(State(state): State<AppState>, Path(id): Path<i64>) -> Response {
    let setup = match Setup::load(&state, id).await {
        Ok(setup) => setup,
        Err(response) => return response,
    };
    if !setup.done("positions") {
        return Redirect::to(&step_url(id, "positions")).into_response();
    }
    let voters = match state.store.roll_voters(id).await {
        Ok(rows) => rows,
        Err(error) => return operator_error_response(error, LIST),
    };
    let districts: std::collections::BTreeSet<&str> =
        voters.iter().map(|v| v.district.as_str()).collect();
    let sections: std::collections::BTreeSet<(&str, &str)> = voters
        .iter()
        .map(|v| (v.district.as_str(), v.section.as_str()))
        .collect();
    let voters_count = voters.len().to_string();
    let districts_count = districts.len().to_string();
    let sections_count = sections.len().to_string();
    let body = html! {
        div.kpi-row {
            (ui::kpi("Voters", &voters_count, None))
            (ui::kpi("Districts", &districts_count, None))
            (ui::kpi("Sections", &sections_count, None))
        }
        @if voters.is_empty() {
            (ui::callout(
                Tone::Info,
                "No voters yet",
                "Start with the Excel template, or add voters one at a time.",
                None,
            ))
        }
        div.segmented role="tablist" aria-label="Add voters" {
            button.segmented-btn type="button" role="tab" aria-selected="true" data-voter-tab="excel" { "Excel import" }
            button.segmented-btn type="button" role="tab" aria-selected="false" data-voter-tab="single" { "Add one voter" }
        }
        div data-voter-panel="excel" {
            (crate::roll_route::workbook_card(id))
        }
        div data-voter-panel="single" {
            (reception_card(id, "voters"))
        }
        div.step-actions {
            a.btn.btn-secondary href=(step_url(id, "requirements")) { "Back" }
            a.btn.btn-primary href=(step_url(id, "enrollment")) {
                @if voters.is_empty() { "Skip for now" } @else { "Continue" }
            }
        }
        script src="/assets/voters-upload.js" defer {}
    };
    setup.render("voters", body)
}

// Step 5: enrollment.

/// The address phones open: the operator-confirmed setting when set, or the
/// address the operator is using.
async fn voter_url(store: &Store, headers: &HeaderMap) -> Result<String, StoreError> {
    if let Some(configured) = store.voter_address().await? {
        let trimmed = configured.trim_end_matches('/');
        return Ok(format!("{trimmed}/"));
    }
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("localhost:8080");
    Ok(format!("http://{host}/"))
}

fn qr_block(url: &str) -> Markup {
    let local = url.starts_with("http://localhost")
        || url.starts_with("http://127.")
        || url.starts_with("https://localhost")
        || url.starts_with("https://127.");
    html! {
        @if local {
            (ui::alert(
                Tone::Warn,
                "Phones cannot open this address. Open this page using the server's network address or set the voter address in Settings.",
            ))
        }
        (ui::qr_code(url))
        p { "Enter your license number and birth date without dashes." }
    }
}

fn enrollment_counts(data: &LaunchData, approval: &str) -> Markup {
    let total = data.roll_voters.max(1);
    html! {
        div.enrollment-progress {
            div.enrollment-progress-head {
                strong { (data.enrolled_voters) " of " (data.roll_voters) " enrolled" }
                span.meta { (data.pending_approvals) " waiting for approval" }
            }
            progress.progress value=(data.enrolled_voters) max=(total) aria-label="Enrolled voters" {
                (data.enrolled_voters) " of " (data.roll_voters)
            }
        }
        (ui::definition_list(&[
            (
                "Enrolled",
                html! { (data.enrolled_voters) " of " (data.roll_voters) },
            ),
            ("Waiting for approval", html! { (data.pending_approvals) }),
            (
                "Operator approval",
                html! {
                    (approval) " (" a href="/operator/settings" { "change" } ")"
                },
            ),
        ]))
    }
}

pub(crate) async fn enrollment_page(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    headers: HeaderMap,
) -> Response {
    let setup = match Setup::load(&state, id).await {
        Ok(setup) => setup,
        Err(response) => return response,
    };
    if !setup.done("positions") {
        return Redirect::to(&step_url(id, "positions")).into_response();
    }
    let settings = match state.store.admin_settings().await {
        Ok(settings) => settings,
        Err(error) => return operator_error_response(error, LIST),
    };
    let url = match voter_url(&state.store, &headers).await {
        Ok(url) => url,
        Err(error) => return operator_error_response(error, LIST),
    };
    let data = &setup.data;
    let approval = if settings.approve_enrollments {
        "Required"
    } else {
        "Not required"
    };
    let body = html! {
        @if setup.election.status == "draft" {
            p { "Starting enrollment lets phones on the roll register." }
            form method="post" action=(step_url(id, "enrollment")) {
                (ui::button("Start enrollment", ButtonKind::Primary))
            }
        } @else {
            (ui::card(Some("Scan to enroll"), qr_block(&url)))
            p {
                a href=(step_url(id, "qr")) { "Printable QR page" }
                " | "
                a href="/operator/settings" { "Voter address settings" }
            }
            div id="enrollment-counts"
                hx-get=(step_url(id, "enrollment/counts"))
                hx-trigger="every 5s"
                hx-swap="innerHTML" {
                (enrollment_counts(data, approval))
            }
            p {
                a href=(step_url(id, "enrollment")) { "Refresh counts" }
                " | "
                a href={ "/operator/elections/" (id) "/enrollments" } { "Enrollment list" }
            }
            (reception_card(id, "enrollment"))
        }
        (next_link(id, "launch", "Continue"))
    };
    setup.render("enrollment", body)
}

pub(crate) async fn enrollment_counts_partial(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Response {
    let setup = match Setup::load(&state, id).await {
        Ok(setup) => setup,
        Err(response) => return response,
    };
    let settings = match state.store.admin_settings().await {
        Ok(settings) => settings,
        Err(error) => return operator_error_response(error, LIST),
    };
    let approval = if settings.approve_enrollments {
        "Required"
    } else {
        "Not required"
    };
    Html(enrollment_counts(&setup.data, approval).into_string()).into_response()
}

pub(crate) async fn enrollment_submit(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Response {
    let back = step_url(id, "enrollment");
    match state.store.start_registration(id).await {
        Ok(()) => Redirect::to(&back).into_response(),
        Err(error) => operator_error_response(error, &back),
    }
}

pub(crate) async fn qr_page(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    headers: HeaderMap,
) -> Response {
    let url = match voter_url(&state.store, &headers).await {
        Ok(url) => url,
        Err(error) => return operator_error_response(error, LIST),
    };
    let mut shell = ui::Shell::new("Enroll to vote", ui::Section::Elections);
    let back = step_url(id, "enrollment");
    let crumbs = [("Enrollment", back.as_str())];
    shell.breadcrumbs = &crumbs;
    ui::operator_shell(shell, qr_block(&url)).into_response()
}

// Step 6: launch.

/// Where each missing item is fixed.
fn fix_url(id: i64, item: MissingItem) -> String {
    match item {
        MissingItem::NoPositions => step_url(id, "positions"),
        MissingItem::EmptyRoll => step_url(id, "voters"),
        MissingItem::NoEnrolledVoters => step_url(id, "enrollment"),
        MissingItem::PendingApprovals => format!("/operator/elections/{id}/enrollments"),
        MissingItem::NoPublicKey | MissingItem::NoSigningKey | MissingItem::NoBackupRecipient => {
            "#keys".to_owned()
        }
        MissingItem::StartupChecksFailing => "/operator/startup".to_owned(),
    }
}

fn key_form(id: i64, route: &str, label: &str, name: &str, submit: &str) -> Markup {
    html! {
        form method="post" action={ "/operator/elections/" (id) "/" (route) } {
            input type="hidden" name="setup" value="launch";
            (ui::field(Field { label, name, required: true, ..Field::default() }))
            @if route == "public-key" {
                (ui::field(Field {
                    label: "Fingerprint (optional)",
                    name: "expected_fingerprint",
                    ..Field::default()
                }))
            }
            (ui::button(submit, ButtonKind::Secondary))
        }
    }
}

fn keys_card(id: i64, data: &LaunchData) -> Markup {
    html! {
        div id="keys" {
            (ui::card(Some("Keys"), html! {
                @if data.has_public_key {
                    p { (ui::status_badge("Tally public key imported", Tone::Success)) }
                } @else {
                    (key_form(id, "public-key", "Election public key (64 hex)", "public_key_hex", "Import public key"))
                }
                @if data.has_signing_key {
                    p { (ui::status_badge("Signing key imported", Tone::Success)) }
                } @else {
                    (key_form(id, "signing-key", "Signing public key, signing.pub (64 hex)", "value", "Import signing key"))
                }
                @if data.has_backup_recipient {
                    p { (ui::status_badge("Backup recipient set", Tone::Success)) }
                } @else {
                    (key_form(id, "backup-recipient", "Backup recipient, backup.recipient (age1...)", "value", "Import backup recipient"))
                }
            }))
        }
    }
}

fn session_plan_table(id: i64, data: &LaunchData, default_seconds: u32) -> Markup {
    let seconds = data.common_stage_seconds.unwrap_or(default_seconds);
    let plan = data.plan(seconds).unwrap_or_default();
    let rows: Vec<Vec<Markup>> = plan
        .iter()
        .map(|session| {
            let position_id = i64::try_from(session.position_id.0).unwrap_or_default();
            vec![
                html! { (session.title) },
                html! { (session.registered) },
                html! {
                    @if data.common_stage_seconds.is_some() { (seconds) " s" }
                    @else { "Not set to one value" }
                },
                row_actions(id, position_id, "launch"),
            ]
        })
        .collect();
    ui::data_table(
        &["Position", "Registered so far", "Duration", "Order"],
        &rows,
        "No positions.",
    )
}

pub(crate) async fn launch_plan_partial(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Response {
    let setup = match Setup::load(&state, id).await {
        Ok(setup) => setup,
        Err(response) => return response,
    };
    let default_seconds = match state.store.default_stage_durations().await {
        Ok((s1, _)) => u32::try_from(s1).unwrap_or(60),
        Err(error) => return operator_error_response(error, LIST),
    };
    Html(session_plan_table(id, &setup.data, default_seconds).into_string()).into_response()
}

pub(crate) async fn launch_page(State(state): State<AppState>, Path(id): Path<i64>) -> Response {
    crate::keys::auto_import_public_keys(&state.store, id, state.tally.key_dir.as_deref()).await;
    let setup = match Setup::load(&state, id).await {
        Ok(setup) => setup,
        Err(response) => return response,
    };
    if !setup.done("positions") {
        return Redirect::to(&step_url(id, "positions")).into_response();
    }
    let names = match state.store.stage_names(id).await {
        Ok(names) => names.unwrap_or_else(StageNames::defaults),
        Err(error) => return operator_error_response(error, LIST),
    };
    let default_seconds = match state.store.default_stage_durations().await {
        Ok((s1, _)) => u32::try_from(s1).unwrap_or(60),
        Err(error) => return operator_error_response(error, LIST),
    };
    let startup_ok = match state.controller.startup_status().await {
        Ok(status) => status.blocker().is_none(),
        Err(error) => return operator_error_response(error, LIST),
    };
    let data = &setup.data;
    let seconds = data.common_stage_seconds.unwrap_or(default_seconds);
    let missing = data.missing_items(startup_ok);
    let items: Vec<ui::CheckItem> = missing
        .iter()
        .map(|item| ui::CheckItem {
            text: item.description(),
            href: fix_url(id, *item),
        })
        .collect();
    let seconds_text = seconds.to_string();
    let body = html! {
        (ui::section("Readiness", html! {
            (ui::checklist(&items))
            p { "Nominees are confirmed on the console before each position starts." }
        }))
        @if missing.is_empty() {
            form method="post" action={ "/operator/elections/" (id) "/open" } {
                input type="hidden" name="setup" value="launch";
                (ui::button("Open voting", ButtonKind::Primary))
            }
        } @else {
            div.step-actions {
                p #open-blocked-reason.meta { "Complete every readiness item above before opening voting." }
                (ui::disabled_button("Open voting", "open-blocked-reason"))
            }
        }
        form method="post" action=(step_url(id, "launch")) {
            (ui::card(Some("Stage names and duration"), html! {
                p {
                    "Stage 1 can elect a nominee outright with two thirds of registered voters. "
                    "Stage 2 is the election among the top three, run only when stage 1 elects nobody."
                }
                (ui::form_grid(html! {
                    (ui::field(Field {
                        label: "Stage 1 name",
                        name: "stage1_name",
                        value: Some(names.stage1()),
                        required: true,
                        ..Field::default()
                    }))
                    (ui::field(Field {
                        label: "Stage 2 name",
                        name: "stage2_name",
                        value: Some(names.stage2()),
                        required: true,
                        ..Field::default()
                    }))
                    (ui::field(Field {
                        label: "Duration of each stage (seconds)",
                        name: "seconds",
                        kind: "number",
                        value: Some(&seconds_text),
                        min: Some(10),
                        max: Some(3600),
                        required: true,
                        ..Field::default()
                    }))
                }))
                p.hint #stage-name-preview { "Saved: Stage 1: " (names.stage1()) ", Stage 2: " (names.stage2()) }
                (ui::button("Save", ButtonKind::Secondary))
            }))
        }
        (ui::section("Session plan", html! {
            div id="launch-plan"
                hx-get=(step_url(id, "launch/plan"))
                hx-trigger="every 5s"
                hx-swap="innerHTML" {
                (session_plan_table(id, data, default_seconds))
            }
        }))
        (keys_card(id, data))
        script src="/assets/stage-preview.js" defer {}
    };
    setup.render("launch", body)
}

#[derive(Deserialize)]
pub(crate) struct LaunchForm {
    stage1_name: String,
    stage2_name: String,
    seconds: u32,
}

pub(crate) async fn launch_submit(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Form(form): Form<LaunchForm>,
) -> Response {
    let back = step_url(id, "launch");
    if let Err(error) = state
        .store
        .set_stage_names(id, &form.stage1_name, &form.stage2_name)
        .await
    {
        return operator_error_response(error, &back);
    }
    match state.store.set_all_stage_durations(id, form.seconds).await {
        Ok(()) => Redirect::to(&back).into_response(),
        Err(error) => operator_error_response(error, &back),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_event_scope_is_read_back_from_its_summary() {
        assert_eq!(event_scope("National"), ElectionScope::National);
        assert_eq!(
            event_scope("District: North"),
            ElectionScope::District("North".to_owned())
        );
        assert_eq!(
            event_scope("Section: North / Alpha"),
            ElectionScope::Section {
                district: "North".to_owned(),
                section: "Alpha".to_owned()
            }
        );
    }

    #[test]
    fn the_qr_page_warns_about_an_address_phones_cannot_reach() {
        assert!(
            qr_block("http://localhost:8080/")
                .into_string()
                .contains("cannot open")
        );
        let reachable = qr_block("http://192.168.1.10:8080/").into_string();
        assert!(!reachable.contains("cannot open") && reachable.contains("<svg"));
    }
}
