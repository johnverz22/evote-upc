//! The guided setup wizard (`docs/ui-revision-plan.md` section 4).
//!
//! One URL per step. Every submit saves, and completion is read from the data,
//! never stored. Rules stay in `election-core` and `store`.

use std::collections::HashMap;

use axum::{
    Form,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
};
use election_core::setup::{
    COMMON_POSITIONS, MissingItem, ScopeLabel, StageNames, suggested_title,
};
use maud::{Markup, html};
use serde::Deserialize;
use store::{ElectionScope, ElectionSummary, LaunchData, PositionInput, PositionRecord};

use crate::ui::{self, ButtonKind, Field, Step, Tone};
use crate::{AppState, ElectionInput, election_scope, store_error_response};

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
        let fail = |error| store_error_response(error, LIST);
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
            status: &self.election.status,
            current: ui::Tab::Setup,
        });
        let body = html! { (ui::stepper(&steps)) (content) };
        ui::operator_shell(shell, body).into_response()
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

fn next_link(id: i64, step: &str, text: &str) -> Markup {
    html! { p { (ui::link_button(text, &step_url(id, step))) } }
}

// Step 1: event.

pub(crate) async fn new_page() -> Response {
    let body = html! {
        form method="post" action="/operator/elections/new" {
            (ui::card(Some("Event details"), html! {
                (ui::field(Field { label: "Name", name: "name", required: true, ..Field::default() }))
                (ui::field(Field {
                    label: "Date",
                    name: "date",
                    kind: "date",
                    required: true,
                    ..Field::default()
                }))
                (ui::select_field(
                    "Scope",
                    "scope",
                    &[("national", "National"), ("district", "District"), ("section", "Section")],
                    "national",
                    None,
                ))
                (ui::field(Field {
                    label: "District",
                    name: "district",
                    hint: Some("For a district or section event"),
                    ..Field::default()
                }))
                (ui::field(Field {
                    label: "Section",
                    name: "section",
                    hint: Some("For a section event"),
                    ..Field::default()
                }))
            }))
            (ui::button("Save and continue", ButtonKind::Primary))
        }
    };
    ui::operator_shell(ui::Shell::new("New election", ui::Section::Elections), body).into_response()
}

pub(crate) async fn new_submit(
    State(state): State<AppState>,
    Form(input): Form<ElectionInput>,
) -> Response {
    let Some(scope) = election_scope(&input.scope, input.district, input.section) else {
        return (StatusCode::BAD_REQUEST, "Invalid event scope").into_response();
    };
    match state
        .store
        .create_election(&input.name, &input.date, scope)
        .await
    {
        Ok(id) => Redirect::to(&step_url(id, "positions")).into_response(),
        Err(error) => store_error_response(error, "/operator/elections/new"),
    }
}

pub(crate) async fn details_page(State(state): State<AppState>, Path(id): Path<i64>) -> Response {
    let setup = match Setup::load(&state, id).await {
        Ok(setup) => setup,
        Err(response) => return response,
    };
    let e = &setup.election;
    let body = html! {
        (ui::card(Some("Event details"), ui::definition_list(&[
            ("Name", html! { (e.name) }),
            ("Date", html! { (e.date) }),
            ("Scope", html! { (e.scope) }),
        ])))
        (next_link(id, "positions", "Continue"))
    };
    setup.render("details", body)
}

// Step 2: positions.

pub(crate) async fn positions_page(State(state): State<AppState>, Path(id): Path<i64>) -> Response {
    let setup = match Setup::load(&state, id).await {
        Ok(setup) => setup,
        Err(response) => return response,
    };
    let positions = match state.store.positions(id).await {
        Ok(rows) => rows,
        Err(error) => return store_error_response(error, LIST),
    };
    let scope = event_scope(&setup.election.scope);
    let label = match &scope {
        ElectionScope::National => ScopeLabel::National,
        ElectionScope::District(district) => ScopeLabel::District(district),
        ElectionScope::Section { section, .. } => ScopeLabel::Section(section),
    };
    let options: Vec<ui::PickOption> = COMMON_POSITIONS
        .iter()
        .enumerate()
        .map(|(index, preset)| ui::PickOption {
            name: format!("preset{index}"),
            label: preset.title.to_owned(),
            text_name: format!("title{index}"),
            text: suggested_title(label, preset.title),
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
        (ui::section("Selected positions", ui::data_table(
            &["Order", "Title", "Scope", "Actions"],
            &rows,
            "No positions yet.",
        )))
        form method="post" action=(action) {
            (ui::card(Some("Common positions"), ui::option_list(&options)))
            (ui::card(Some("Another position"), ui::field(Field {
                label: "Position title",
                name: "custom",
                hint: Some("Include the department, for example Treasurer, Finance."),
                ..Field::default()
            })))
            (ui::button("Add", ButtonKind::Secondary))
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
        Err(error) => return store_error_response(error, &back),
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
        Err(error) => store_error_response(error, &back),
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
    for (index, preset) in COMMON_POSITIONS.iter().enumerate() {
        if !form.contains_key(&format!("preset{index}")) {
            continue;
        }
        let title = form
            .get(&format!("title{index}"))
            .map_or("", String::as_str);
        if let Err(error) = state
            .store
            .create_position_from_preset(id, preset, title, scope.clone())
            .await
        {
            return store_error_response(error, &back);
        }
    }
    let custom = form.get("custom").map_or("", |title| title.trim());
    if !custom.is_empty() {
        let (s1_seconds, s2_seconds) = match state.store.default_stage_durations().await {
            Ok(durations) => durations,
            Err(error) => return store_error_response(error, &back),
        };
        let input = PositionInput {
            title: custom.to_owned(),
            scope,
            min_license_rank: None,
            min_age: None,
            max_age: None,
            sex_rule: "any".to_owned(),
            s1_seconds,
            s2_seconds,
        };
        if let Err(error) = state.store.create_position(id, input).await {
            return store_error_response(error, &back);
        }
    }
    Redirect::to(&back).into_response()
}

// Step 3: requirements.

fn number(value: Option<i64>) -> String {
    value.map_or_else(String::new, |v| v.to_string())
}

fn requirements_card(id: i64, p: &PositionRecord, levels: &[String], first: bool) -> Markup {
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
    let age = |label, name, value| {
        ui::field(Field {
            label,
            name,
            kind: "number",
            value: Some(value),
            min: Some(0),
            ..Field::default()
        })
    };
    let content = html! {
        form method="post" action=(step_url(id, "requirements")) {
            input type="hidden" name="position_id" value=(p.id);
            (ui::form_grid(html! {
                (ui::select_field(
                    "Scope",
                    "scope",
                    &[("national", "National"), ("district", "District"), ("section", "Section")],
                    &p.scope_kind,
                    None,
                ))
                (ui::field(Field {
                    label: "District",
                    name: "district",
                    value: p.scope_district.as_deref(),
                    ..Field::default()
                }))
                (ui::field(Field {
                    label: "Section",
                    name: "section",
                    value: p.scope_section.as_deref(),
                    ..Field::default()
                }))
                (ui::select_field(
                    "Minimum license level",
                    "min_license_rank",
                    &level_options,
                    &number(p.min_license_rank),
                    None,
                ))
                (age("Minimum age", "min_age", &min_age))
                (age("Maximum age", "max_age", &max_age))
                (ui::select_field(
                    "Sex",
                    "sex_rule",
                    &[("any", "Any"), ("F", "Female only"), ("M", "Male only")],
                    &p.sex_rule,
                    None,
                ))
            }))
            (ui::button("Save", ButtonKind::Primary))
            @if !first {
                button class="secondary" name="copy_previous" value="true" { "Same as above" }
            }
        }
    };
    ui::card(Some(&p.title), content)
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
        Err(error) => return store_error_response(error, LIST),
    };
    let refs = match state.store.roll_reference_data().await {
        Ok(refs) => refs,
        Err(error) => return store_error_response(error, LIST),
    };
    let body = html! {
        p { "All requirements are optional and advisory. Save each position you change." }
        @for (index, p) in positions.iter().enumerate() {
            (requirements_card(id, p, &refs.license_levels, index == 0))
        }
        (next_link(id, "voters", "Continue"))
    };
    setup.render("requirements", body)
}

#[derive(Deserialize)]
pub(crate) struct RequirementsForm {
    position_id: i64,
    scope: String,
    district: Option<String>,
    section: Option<String>,
    min_license_rank: String,
    min_age: String,
    max_age: String,
    sex_rule: String,
    copy_previous: Option<String>,
}

fn optional_number(raw: &str) -> Result<Option<i64>, Response> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    raw.parse()
        .map(Some)
        .map_err(|_| (StatusCode::BAD_REQUEST, "Enter a whole number").into_response())
}

fn requirements_input(
    form: RequirementsForm,
    positions: &[PositionRecord],
) -> Result<PositionInput, Response> {
    let not_found = || (StatusCode::NOT_FOUND, "No such position").into_response();
    let at = positions
        .iter()
        .position(|p| p.id == form.position_id)
        .ok_or_else(not_found)?;
    let target = &positions[at];
    let mut input = PositionInput {
        title: target.title.clone(),
        scope: ElectionScope::National,
        min_license_rank: None,
        min_age: None,
        max_age: None,
        sex_rule: "any".to_owned(),
        s1_seconds: target.s1_seconds,
        s2_seconds: target.s2_seconds,
    };
    let (kind, district, section) = if form.copy_previous.is_some() {
        let above = at
            .checked_sub(1)
            .and_then(|i| positions.get(i))
            .ok_or_else(not_found)?;
        input.min_license_rank = above.min_license_rank;
        input.min_age = above.min_age;
        input.max_age = above.max_age;
        input.sex_rule.clone_from(&above.sex_rule);
        (
            above.scope_kind.clone(),
            above.scope_district.clone(),
            above.scope_section.clone(),
        )
    } else {
        input.min_license_rank = optional_number(&form.min_license_rank)?;
        input.min_age = optional_number(&form.min_age)?;
        input.max_age = optional_number(&form.max_age)?;
        input.sex_rule = form.sex_rule;
        (form.scope, form.district, form.section)
    };
    input.scope = election_scope(&kind, district, section)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "Invalid position scope").into_response())?;
    Ok(input)
}

pub(crate) async fn requirements_submit(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Form(form): Form<RequirementsForm>,
) -> Response {
    let back = step_url(id, "requirements");
    if let Err(response) = Setup::load(&state, id).await {
        return response;
    }
    let positions = match state.store.positions(id).await {
        Ok(rows) => rows,
        Err(error) => return store_error_response(error, &back),
    };
    let position_id = form.position_id;
    let input = match requirements_input(form, &positions) {
        Ok(input) => input,
        Err(response) => return response,
    };
    match state.store.update_position(position_id, input).await {
        Ok(()) => Redirect::to(&back).into_response(),
        Err(error) => store_error_response(error, &back),
    }
}

// Step 4: voters.

fn reception_card(id: i64, step: &str) -> Markup {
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
        Err(error) => return store_error_response(error, LIST),
    };
    let districts: std::collections::BTreeSet<&str> =
        voters.iter().map(|v| v.district.as_str()).collect();
    let sections: std::collections::BTreeSet<(&str, &str)> = voters
        .iter()
        .map(|v| (v.district.as_str(), v.section.as_str()))
        .collect();
    let body = html! {
        (ui::definition_list(&[
            ("Voters", html! { (voters.len()) }),
            ("Districts", html! { (districts.len()) }),
            ("Sections", html! { (sections.len()) }),
        ]))
        p { a href="/operator/roll/template.xlsx" { "Download the Excel template" } }
        (ui::card(Some("Upload a workbook"), html! {
            form method="post" enctype="multipart/form-data"
                action={ "/operator/elections/" (id) "/roll/import-xlsx/preview" } {
                label { "Workbook" input type="file" name="file" accept=".xlsx" required; }
                (ui::checkbox("Update license matches", "update_matches", false))
                (ui::checkbox("Confirm new districts and sections", "confirm_new_references", false))
                (ui::button("Preview workbook", ButtonKind::Primary))
            }
        }))
        (reception_card(id, "voters"))
        (next_link(id, "enrollment", if voters.is_empty() { "Skip for now" } else { "Continue" }))
    };
    setup.render("voters", body)
}

// Step 5: enrollment.

/// The address phones open, taken from the one the operator is using.
fn voter_url(headers: &HeaderMap) -> String {
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("localhost:8080");
    format!("http://{host}/")
}

fn qr_block(url: &str) -> Markup {
    let local = url.starts_with("http://localhost") || url.starts_with("http://127.");
    html! {
        @if local {
            (ui::alert(
                Tone::Warn,
                "Phones cannot open this address. Open this page using the server's network address.",
            ))
        }
        (ui::qr_code(url))
        p { "Enter your license number and birth date without dashes." }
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
        Err(error) => return store_error_response(error, LIST),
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
            (ui::card(Some("Scan to enroll"), qr_block(&voter_url(&headers))))
            p { a href=(step_url(id, "qr")) { "Printable QR page" } }
            (ui::definition_list(&[
                ("Enrolled", html! { (data.enrolled_voters) " of " (data.roll_voters) }),
                ("Waiting for approval", html! { (data.pending_approvals) }),
                ("Operator approval", html! {
                    (approval) " (" a href="/operator/settings" { "change" } ")"
                }),
            ]))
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

pub(crate) async fn enrollment_submit(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Response {
    let back = step_url(id, "enrollment");
    match state.store.start_registration(id).await {
        Ok(()) => Redirect::to(&back).into_response(),
        Err(error) => store_error_response(error, &back),
    }
}

pub(crate) async fn qr_page(Path(id): Path<i64>, headers: HeaderMap) -> Response {
    let mut shell = ui::Shell::new("Enroll to vote", ui::Section::Elections);
    let back = step_url(id, "enrollment");
    let crumbs = [("Enrollment", back.as_str())];
    shell.breadcrumbs = &crumbs;
    ui::operator_shell(shell, qr_block(&voter_url(&headers))).into_response()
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

pub(crate) async fn launch_page(State(state): State<AppState>, Path(id): Path<i64>) -> Response {
    let setup = match Setup::load(&state, id).await {
        Ok(setup) => setup,
        Err(response) => return response,
    };
    if !setup.done("positions") {
        return Redirect::to(&step_url(id, "positions")).into_response();
    }
    let names = match state.store.stage_names(id).await {
        Ok(names) => names.unwrap_or_else(StageNames::defaults),
        Err(error) => return store_error_response(error, LIST),
    };
    let default_seconds = match state.store.default_stage_durations().await {
        Ok((s1, _)) => u32::try_from(s1).unwrap_or(60),
        Err(error) => return store_error_response(error, LIST),
    };
    let startup_ok = match state.controller.startup_status().await {
        Ok(status) => status.blocker().is_none(),
        Err(error) => return store_error_response(error, LIST),
    };
    let data = &setup.data;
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
                p.hint { "Saved: Stage 1: " (names.stage1()) ", Stage 2: " (names.stage2()) }
                (ui::button("Save", ButtonKind::Secondary))
            }))
        }
        (ui::section("Session plan", ui::data_table(
            &["Position", "Registered so far", "Duration", "Order"],
            &rows,
            "No positions.",
        )))
        (keys_card(id, data))
        (ui::section("Readiness", html! {
            (ui::checklist(&items))
            p { "Nominees are confirmed on the console before each position starts." }
        }))
        @if missing.is_empty() {
            form method="post" action={ "/operator/elections/" (id) "/open" } {
                input type="hidden" name="setup" value="launch";
                (ui::field(Field {
                    label: "Reason to open",
                    name: "reason",
                    required: true,
                    ..Field::default()
                }))
                (ui::button("Open voting", ButtonKind::Primary))
            }
        } @else {
            button disabled { "Open voting" }
        }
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
        return store_error_response(error, &back);
    }
    match state.store.set_all_stage_durations(id, form.seconds).await {
        Ok(()) => Redirect::to(&back).into_response(),
        Err(error) => store_error_response(error, &back),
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
