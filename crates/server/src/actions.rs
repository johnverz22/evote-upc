//! Operator actions on positions and sessions: start, close now, extend, void,
//! elect unopposed (`docs/implementation-tasks.md` M5.2, decisions 5 to 8) and
//! vacate (M7.4, decision 12).
//!
//! Rules live in `election-core` and the store; these handlers only check the
//! operator's typed reason, call the controller and show one clear reason when it
//! refuses. There is no step-up while TOTP is deferred (M5 decision 19).

use axum::{
    Extension, Form,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Redirect, Response},
};
use election_core::rules::PositionState;
use election_core::session::{self, Stage};
use maud::{Markup, html};
use serde::Deserialize;
use store::{ElectionSummary, PositionRecord};

use crate::controller::ControllerError;
use crate::session::AuthenticatedOperator;
use crate::ui::{self, ButtonKind, Field, Tone};
use crate::{AppState, operator_error_response, operator_message_response, require_reason};

fn console_href(election_id: i64) -> String {
    format!("/operator/elections/{election_id}/console")
}

/// One clear reason for a refused action, with a way back to the console.
fn refusal(error: ControllerError, election_id: i64) -> Response {
    let back = console_href(election_id);
    match error {
        ControllerError::Store(error) => operator_error_response(error, &back),
        other => operator_message_response(StatusCode::CONFLICT, &other.to_string(), &back),
    }
}

fn not_found() -> Response {
    StatusCode::NOT_FOUND.into_response()
}

async fn election_of(
    state: &AppState,
    election_id: i64,
) -> Result<Option<ElectionSummary>, Response> {
    match state.store.elections().await {
        Ok(rows) => Ok(rows.into_iter().find(|e| e.id == election_id)),
        Err(error) => Err(operator_error_response(error, &console_href(election_id))),
    }
}

fn action_shell<'a>(
    title: &'a str,
    election: &'a ElectionSummary,
    crumbs: &'a [(&'a str, &'a str)],
) -> ui::Shell<'a> {
    let mut shell = ui::Shell::for_election(title, election, ui::Tab::Console);
    shell.breadcrumbs = crumbs;
    shell
}

async fn position_of(
    state: &AppState,
    election_id: i64,
    position_id: i64,
) -> Result<Option<PositionRecord>, Response> {
    match state.store.positions(election_id).await {
        Ok(rows) => Ok(rows.into_iter().find(|p| p.id == position_id)),
        Err(error) => Err(operator_error_response(error, &console_href(election_id))),
    }
}

fn stage_of(position: &PositionRecord) -> Option<Stage> {
    match PositionState::parse(&position.state)? {
        PositionState::Draft | PositionState::Ready => Some(Stage::One),
        PositionState::Stage2Ready => Some(Stage::Two),
        _ => None,
    }
}

#[derive(Deserialize)]
pub(crate) struct StartQuery {
    q: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct StartForm {
    seconds: i64,
}

pub(crate) async fn start_page(
    State(state): State<AppState>,
    Path((election_id, position_id)): Path<(i64, i64)>,
    Query(query): Query<StartQuery>,
) -> Response {
    let Some(election) = (match election_of(&state, election_id).await {
        Ok(e) => e,
        Err(r) => return r,
    }) else {
        return not_found();
    };
    let position = match position_of(&state, election_id, position_id).await {
        Ok(Some(position)) => position,
        Ok(None) => return not_found(),
        Err(response) => return response,
    };
    let Some(stage) = stage_of(&position) else {
        return refusal(
            ControllerError::Store(store::StoreError::PositionState),
            election_id,
        );
    };
    let seconds = if stage == Stage::One {
        position.s1_seconds
    } else {
        position.s2_seconds
    };
    let delay = state.store.ballot_delay_max_seconds().await.unwrap_or(20);
    let stage_label = match state.store.stage_names(election_id).await {
        Ok(Some(names)) => names.label_for(stage),
        Ok(None) => return not_found(),
        Err(error) => return operator_error_response(error, &console_href(election_id)),
    };
    let back = console_href(election_id);
    let here = format!("/operator/elections/{election_id}/positions/{position_id}/start");
    let pos_base = format!("/operator/elections/{election_id}/positions/{position_id}");

    let confirm_nominees = if stage == Stage::One {
        let nominees = match state.store.nominees(position_id).await {
            Ok(rows) => rows,
            Err(error) => return operator_error_response(error, &back),
        };
        let voters = match state
            .store
            .eligible_roll_voters_for_position(position_id)
            .await
        {
            Ok(rows) => rows,
            Err(error) => return operator_error_response(error, &back),
        };
        let search = query.q.as_deref().map(str::trim).unwrap_or("");
        let search_lower = search.to_lowercase();
        let filtered_voters: Vec<_> = voters
            .iter()
            .filter(|v| {
                search_lower.is_empty() || v.display_name.to_lowercase().contains(&search_lower)
            })
            .collect();

        let nominee_rows: Vec<Vec<Markup>> = nominees
            .iter()
            .map(|n| {
                let (status, tone) = if n.outside_person {
                    ("Outside person", Tone::Info)
                } else if n.qualified {
                    ("Qualified", Tone::Success)
                } else {
                    ("Exception", Tone::Warn)
                };
                vec![
                    html! { (n.display_name) },
                    ui::status_badge(status, tone),
                    html! {
                        @if let Some(reason) = &n.qualification_reason {
                            (reason) " "
                        }
                        @if let Some(reason) = &n.exception_reason {
                            "Reason: " (reason)
                        }
                    },
                    html! {
                        form method="post" action={ (pos_base) "/nominees/" (n.id) "/remove" } {
                            input type="hidden" name="next" value="start";
                            (ui::button("Remove", ButtonKind::Danger))
                        }
                    },
                ]
            })
            .collect();

        let pool_rows: Vec<Vec<Markup>> = filtered_voters
            .iter()
            .map(|v| {
                let already = nominees.iter().any(|n| n.voter_id == Some(v.id));
                let eligibility = if v.qualified {
                    ui::status_badge("Qualified", Tone::Success)
                } else {
                    ui::status_badge(
                        v.qualification_reason.as_deref().unwrap_or("Not qualified"),
                        Tone::Warn,
                    )
                };
                let action = if already {
                    ui::status_badge("Nominated", Tone::Info)
                } else if v.qualified {
                    html! {
                        form method="post" action={ (pos_base) "/nominees/roll" } {
                            input type="hidden" name="voter_id" value=(v.id);
                            input type="hidden" name="next" value="start";
                            (ui::button("Add", ButtonKind::Secondary))
                        }
                    }
                } else {
                    html! {
                        form method="post" action={ (pos_base) "/nominees/roll" } {
                            input type="hidden" name="voter_id" value=(v.id);
                            input type="hidden" name="next" value="start";
                            input type="text" name="exception_reason" placeholder="Exception reason" required;
                            " "
                            (ui::button("Add with exception", ButtonKind::Secondary))
                        }
                    }
                };
                vec![
                    html! { (v.display_name) },
                    html! { (v.license_number) },
                    eligibility,
                    action,
                ]
            })
            .collect();

        Some(html! {
            (ui::card(Some("Confirm nominees"), html! {
                @if nominees.is_empty() {
                    (ui::alert(Tone::Warn, "No nominees yet. Add at least one nominee before starting."))
                } @else if nominees.len() == 1 {
                    (ui::alert(Tone::Info, "Unopposed (single nominee). Confirming will mark the position ready so it can be elected unopposed."))
                }
                (ui::data_table(
                    &["Name", "Status", "Notes", "Actions"],
                    &nominee_rows,
                    "No nominees yet.",
                ))
            }))
            (ui::card(Some("Roll voters in scope"), html! {
                form method="get" action=(here) {
                    (ui::field(Field {
                        label: "Search by name",
                        name: "q",
                        value: (!search.is_empty()).then_some(search),
                        ..Field::default()
                    }))
                    div.actions {
                        (ui::button("Search", ButtonKind::Secondary))
                        @if !search.is_empty() {
                            " "
                            (ui::link_button("Clear", &here))
                        }
                    }
                }
                (ui::data_table(
                    &["Name", "License", "Eligibility", "Actions"],
                    &pool_rows,
                    "No matching roll voters in scope.",
                ))
            }))
            (ui::card(Some("Add outside person"), html! {
                form method="post" action={ (pos_base) "/nominees/outside" } {
                    input type="hidden" name="next" value="start";
                    (ui::field(Field { label: "Name", name: "name", required: true, ..Field::default() }))
                    (ui::field(Field { label: "Note (optional)", name: "note", ..Field::default() }))
                    (ui::field(Field {
                        label: "Reason",
                        name: "exception_reason",
                        required: true,
                        ..Field::default()
                    }))
                    (ui::button("Add outside nominee", ButtonKind::Secondary))
                }
            }))
        })
    } else {
        None
    };

    let heading = format!("Start {}", position.title);
    let seconds_str = seconds.to_string();
    let duration_label = format!(
        "Duration in seconds ({} to {})",
        session::MIN_DURATION_SECONDS,
        session::MAX_DURATION_SECONDS
    );
    let start_label = if position.state == "draft" {
        "Confirm nominees and start"
    } else {
        "Start"
    };
    let crumbs = [("Console", back.as_str())];
    let body = html! {
        p { (stage_label) ". Voting opens at once for every unlocked voter." }
        @if let Some(nominees_block) = confirm_nominees {
            (nominees_block)
        }
        (ui::card(Some("Start session"), html! {
            @if seconds < delay + 30 {
                (ui::alert(
                    Tone::Warn,
                    &format!(
                        "This is short: the ballot delay can be up to {delay} seconds, \
                         which leaves voters little time. Consider at least {} seconds.",
                        delay + 30
                    ),
                ))
            }
            form method="post" action=(here) {
                (ui::field(Field {
                    label: &duration_label,
                    name: "seconds",
                    kind: "number",
                    value: Some(&seconds_str),
                    min: Some(i64::from(session::MIN_DURATION_SECONDS)),
                    max: Some(i64::from(session::MAX_DURATION_SECONDS)),
                    required: true,
                    ..Field::default()
                }))
                div.actions {
                    (ui::link_button("Cancel", &back))
                    " "
                    (ui::button(start_label, ButtonKind::Primary))
                }
            }
        }))
    };
    ui::operator_shell(action_shell(&heading, &election, &crumbs), body).into_response()
}

pub(crate) async fn start_submit(
    State(state): State<AppState>,
    Extension(operator): Extension<AuthenticatedOperator>,
    Path((election_id, position_id)): Path<(i64, i64)>,
    Form(form): Form<StartForm>,
) -> Response {
    let position = match position_of(&state, election_id, position_id).await {
        Ok(Some(position)) => position,
        Ok(None) => return not_found(),
        Err(response) => return response,
    };
    let Some(stage) = stage_of(&position) else {
        return refusal(
            ControllerError::Store(store::StoreError::PositionState),
            election_id,
        );
    };
    if position.state == "draft" {
        let start_url = format!("/operator/elections/{election_id}/positions/{position_id}/start");
        if let Err(error) = state.store.mark_position_ready(position_id).await {
            return operator_error_response(error, &start_url);
        }
        if position.nominee_count == 1 {
            return Redirect::to(&console_href(election_id)).into_response();
        }
    }
    match state
        .controller
        .start(position_id, stage, form.seconds)
        .await
    {
        Ok(started) => {
            tracing::info!(operator = %operator.username, session = started.session_id, "session started");
            Redirect::to(&console_href(election_id)).into_response()
        }
        Err(error) => refusal(error, election_id),
    }
}

pub(crate) async fn close_now(
    State(state): State<AppState>,
    Path((election_id, session_id)): Path<(i64, i64)>,
) -> Response {
    match state.controller.close_now(session_id).await {
        Ok(()) => Redirect::to(&console_href(election_id)).into_response(),
        Err(error) => refusal(error, election_id),
    }
}

#[derive(Deserialize)]
pub(crate) struct ExtendForm {
    seconds: i64,
    reason: String,
}

pub(crate) async fn extend_page(
    State(state): State<AppState>,
    Path((election_id, session_id)): Path<(i64, i64)>,
) -> Response {
    let Some(election) = (match election_of(&state, election_id).await {
        Ok(e) => e,
        Err(r) => return r,
    }) else {
        return not_found();
    };
    let back = console_href(election_id);
    let here = format!("/operator/elections/{election_id}/sessions/{session_id}/extend");
    let label = format!(
        "Seconds to add ({} to {})",
        session::MIN_EXTEND_SECONDS,
        session::MAX_EXTEND_SECONDS
    );
    let crumbs = [("Console", back.as_str())];
    let body = ui::card(
        None,
        html! {
            p { "Adds time to the deadline. This needs a reason and is recorded." }
            form method="post" action=(here) {
                (ui::field(Field {
                    label: &label,
                    name: "seconds",
                    kind: "number",
                    value: Some("30"),
                    min: Some(i64::from(session::MIN_EXTEND_SECONDS)),
                    max: Some(i64::from(session::MAX_EXTEND_SECONDS)),
                    required: true,
                    ..Field::default()
                }))
                (ui::field(Field { label: "Reason", name: "reason", required: true, ..Field::default() }))
                div.actions {
                    (ui::link_button("Cancel", &back))
                    " "
                    (ui::button("Extend", ButtonKind::Primary))
                }
            }
        },
    );
    ui::operator_shell(action_shell("Extend the session", &election, &crumbs), body).into_response()
}

pub(crate) async fn extend_submit(
    State(state): State<AppState>,
    Path((election_id, session_id)): Path<(i64, i64)>,
    Form(form): Form<ExtendForm>,
) -> Response {
    let reason = match require_reason(&form.reason) {
        Ok(reason) => reason,
        Err(response) => return response,
    };
    match state
        .controller
        .extend(session_id, form.seconds, reason)
        .await
    {
        Ok(()) => Redirect::to(&console_href(election_id)).into_response(),
        Err(error) => refusal(error, election_id),
    }
}

#[derive(Deserialize)]
pub(crate) struct ResumeForm {
    seconds: i64,
    reason: String,
}

/// The suspended session of this election with this id, if there is one.
async fn suspended_session(
    state: &AppState,
    election_id: i64,
    session_id: i64,
) -> Result<Option<store::SessionRecord>, Response> {
    match state.store.unfinished_session().await {
        Ok(found) => Ok(found.filter(|s| {
            s.id == session_id && s.election_id == election_id && s.suspended_at.is_some()
        })),
        Err(error) => Err(operator_error_response(error, &console_href(election_id))),
    }
}

pub(crate) async fn resume_page(
    State(state): State<AppState>,
    Path((election_id, session_id)): Path<(i64, i64)>,
) -> Response {
    let Some(election) = (match election_of(&state, election_id).await {
        Ok(e) => e,
        Err(r) => return r,
    }) else {
        return not_found();
    };
    let session = match suspended_session(&state, election_id, session_id).await {
        Ok(Some(session)) => session,
        Ok(None) => return not_found(),
        Err(response) => return response,
    };
    let back = console_href(election_id);
    let here = format!("/operator/elections/{election_id}/sessions/{session_id}/resume");
    let seconds = session.duration_seconds.clamp(
        i64::from(session::MIN_DURATION_SECONDS),
        i64::from(session::MAX_DURATION_SECONDS),
    );
    let seconds_str = seconds.to_string();
    let label = format!(
        "Seconds of voting ({} to {})",
        session::MIN_DURATION_SECONDS,
        session::MAX_DURATION_SECONDS
    );
    let crumbs = [("Console", back.as_str())];
    let body = ui::card(
        None,
        html! {
            p {
                "The server restarted, so this session is paused. Resuming reopens voting for \
                 the time below, counted from now. Voters unlock again first. This needs a reason \
                 and is recorded."
            }
            form method="post" action=(here) {
                (ui::field(Field {
                    label: &label,
                    name: "seconds",
                    kind: "number",
                    value: Some(&seconds_str),
                    min: Some(i64::from(session::MIN_DURATION_SECONDS)),
                    max: Some(i64::from(session::MAX_DURATION_SECONDS)),
                    required: true,
                    ..Field::default()
                }))
                (ui::field(Field { label: "Reason", name: "reason", required: true, ..Field::default() }))
                div.actions {
                    (ui::link_button("Cancel", &back))
                    " "
                    (ui::button("Resume", ButtonKind::Primary))
                }
            }
        },
    );
    ui::operator_shell(action_shell("Resume the session", &election, &crumbs), body).into_response()
}

pub(crate) async fn resume_submit(
    State(state): State<AppState>,
    Path((election_id, session_id)): Path<(i64, i64)>,
    Form(form): Form<ResumeForm>,
) -> Response {
    let reason = match require_reason(&form.reason) {
        Ok(reason) => reason,
        Err(response) => return response,
    };
    match suspended_session(&state, election_id, session_id).await {
        Ok(Some(_)) => {}
        Ok(None) => return not_found(),
        Err(response) => return response,
    }
    match state
        .controller
        .resume(session_id, form.seconds, reason)
        .await
    {
        Ok(()) => Redirect::to(&console_href(election_id)).into_response(),
        Err(error) => refusal(error, election_id),
    }
}

#[derive(Deserialize)]
pub(crate) struct ReasonOnly {
    reason: String,
}

pub(crate) async fn void_page(
    State(state): State<AppState>,
    Path((election_id, position_id)): Path<(i64, i64)>,
) -> Response {
    let Some(election) = (match election_of(&state, election_id).await {
        Ok(e) => e,
        Err(r) => return r,
    }) else {
        return not_found();
    };
    let position = match position_of(&state, election_id, position_id).await {
        Ok(Some(position)) => position,
        Ok(None) => return not_found(),
        Err(response) => return response,
    };
    let back = console_href(election_id);
    let here = format!("/operator/elections/{election_id}/positions/{position_id}/void");
    let effect = if PositionState::parse(&position.state).is_some_and(session::is_unfinished) {
        "Every session of this position is marked void and its votes are kept but not counted. \
         The position returns to ready, so the vote starts again at stage 1."
    } else {
        "This position has nothing to void."
    };
    let heading = format!("Void {}", position.title);
    let crumbs = [("Console", back.as_str())];
    let body = ui::card(
        None,
        html! {
            p { (effect) }
            p { "This needs a reason and is recorded." }
            (ui::reason_form(&here, "Reason", "Void", ButtonKind::Danger))
            p { (ui::link_button("Cancel", &back)) }
        },
    );
    ui::operator_shell(action_shell(&heading, &election, &crumbs), body).into_response()
}

pub(crate) async fn void_submit(
    State(state): State<AppState>,
    Path((election_id, position_id)): Path<(i64, i64)>,
    Form(form): Form<ReasonOnly>,
) -> Response {
    let reason = match require_reason(&form.reason) {
        Ok(reason) => reason,
        Err(response) => return response,
    };
    match state.controller.void(position_id, reason).await {
        Ok(()) => Redirect::to(&console_href(election_id)).into_response(),
        Err(error) => refusal(error, election_id),
    }
}

pub(crate) async fn elect_unopposed(
    State(state): State<AppState>,
    Path((election_id, position_id)): Path<(i64, i64)>,
) -> Response {
    match state.controller.elect_unopposed(position_id).await {
        Ok(_) => Redirect::to(&console_href(election_id)).into_response(),
        Err(error) => refusal(error, election_id),
    }
}

#[derive(Deserialize)]
pub(crate) struct VacateForm {
    reason: String,
    /// A checked box arrives as a value; an unchecked one is absent.
    allow_previous_holder: Option<String>,
}

pub(crate) async fn vacate_page(
    State(state): State<AppState>,
    Path((election_id, position_id)): Path<(i64, i64)>,
) -> Response {
    let Some(election) = (match election_of(&state, election_id).await {
        Ok(e) => e,
        Err(r) => return r,
    }) else {
        return not_found();
    };
    let position = match position_of(&state, election_id, position_id).await {
        Ok(Some(position)) => position,
        Ok(None) => return not_found(),
        Err(response) => return response,
    };
    let back = console_href(election_id);
    let here = format!("/operator/elections/{election_id}/positions/{position_id}/vacate");
    let heading = format!("Vacate {}", position.title);
    let crumbs = [("Console", back.as_str())];
    if position.state != "elected" {
        let body = ui::card(
            None,
            html! {
                (ui::alert(Tone::Info, "Only an elected position can be vacated."))
                p { (ui::link_button("Back to the console", &back)) }
            },
        );
        return ui::operator_shell(action_shell(&heading, &election, &crumbs), body)
            .into_response();
    }
    let body = ui::card(
        None,
        html! {
            p {
                "The seat is declared empty. This position keeps its result and is marked \
                 vacated. A new round of the same position is created for stage 1, \
                 with the same title, scope, rules and number of registered voters. The \
                 nominees are copied, except the previous holder."
            }
            p { "This needs a reason and is recorded." }
            form method="post" action=(here) {
                (ui::field(Field { label: "Reason", name: "reason", required: true, ..Field::default() }))
                label.check {
                    input type="checkbox" name="allow_previous_holder" value="yes";
                    span { "Allow the previous holder to stand again" }
                }
                div.actions {
                    (ui::link_button("Cancel", &back))
                    " "
                    (ui::button("Vacate", ButtonKind::Danger))
                }
            }
        },
    );
    ui::operator_shell(action_shell(&heading, &election, &crumbs), body).into_response()
}

pub(crate) async fn vacate_submit(
    State(state): State<AppState>,
    Path((election_id, position_id)): Path<(i64, i64)>,
    Form(form): Form<VacateForm>,
) -> Response {
    let reason = match require_reason(&form.reason) {
        Ok(reason) => reason,
        Err(response) => return response,
    };
    // Another election's position is not this election's to vacate.
    match position_of(&state, election_id, position_id).await {
        Ok(Some(_)) => {}
        Ok(None) => return not_found(),
        Err(response) => return response,
    }
    match state
        .controller
        .vacate(position_id, reason, form.allow_previous_holder.is_some())
        .await
    {
        Ok(_) => {
            // The vacancy changes what a restore must reproduce: one more
            // backup of the session that elected the vacated winner (M7.7-D).
            if let Ok(Some(session_id)) = state.store.latest_closed_session(position_id).await {
                state.controller.backup_now(session_id).await;
            }
            Redirect::to(&console_href(election_id)).into_response()
        }
        Err(error) => refusal(error, election_id),
    }
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;
    use election_core::session::Stage;

    use crate::console::tests::{Fixture, fetch, fixture};

    fn base(f: &Fixture, position: i64) -> String {
        format!("/operator/elections/{}/positions/{position}", f.election)
    }

    async fn state_of(f: &Fixture, position: i64) -> String {
        f.store
            .positions(f.election)
            .await
            .unwrap()
            .into_iter()
            .find(|p| p.id == position)
            .unwrap()
            .state
    }

    /// The detail text of every audit entry with this action, newest first.
    async fn audit_details(f: &Fixture, action: &str) -> Vec<String> {
        f.store
            .recent_audit(50)
            .await
            .unwrap()
            .into_iter()
            .filter(|e| e.action == action)
            .map(|e| e.detail)
            .collect()
    }

    async fn audit_actions(f: &Fixture) -> Vec<String> {
        f.store
            .recent_audit(50)
            .await
            .unwrap()
            .into_iter()
            .map(|e| e.action)
            .collect()
    }

    #[tokio::test]
    async fn parallel_starts_open_one_session_and_a_second_position_waits() {
        let f = fixture(true).await;
        let [first, second, _] = f.positions;
        let uri = format!("{}/start", base(&f, first));

        // The dialog is pre-filled from the position; the gate refuses a start at first.
        let (status, dialog) = fetch(&f, &uri).await;
        assert_eq!(status, StatusCode::OK);
        assert!(dialog.contains("value=\"60\""));
        let (status, _, body) = f.post(&uri, "seconds=60").await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(body.contains("clock"));
        assert_eq!(state_of(&f, first).await, "ready");

        f.pass_gate().await;
        let (one, two) = tokio::join!(f.post(&uri, "seconds=60"), f.post(&uri, "seconds=60"));
        let mut statuses = [one.0, two.0];
        statuses.sort();
        assert_eq!(statuses, [StatusCode::SEE_OTHER, StatusCode::CONFLICT]);
        assert_eq!(state_of(&f, first).await, "s1_open");

        // Another position cannot start while the first is open.
        let (status, _, body) = f
            .post(&format!("{}/start", base(&f, second)), "seconds=60")
            .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(!body.is_empty());
        assert_eq!(state_of(&f, second).await, "ready");
        // Bad durations are refused.
        let (status, ..) = f
            .post(&format!("{}/start", base(&f, second)), "seconds=5")
            .await;
        assert_ne!(status, StatusCode::SEE_OTHER);
    }

    #[tokio::test]
    async fn a_session_closes_at_zero_and_a_closed_position_blocks_until_voided() {
        let f = fixture(true).await;
        let [first, second, _] = f.positions;
        f.pass_gate().await;
        f.post(&format!("{}/start", base(&f, first)), "seconds=60")
            .await;

        // A submit admitted before zero finishes inside the grace; one after is refused.
        let permit = f.controller.admit_submit().expect("open");
        f.clock.advance_ms(60_000);
        f.controller.tick().await.unwrap();
        assert!(f.controller.admit_submit().is_none());
        assert_eq!(state_of(&f, first).await, "s1_open", "still draining");
        assert!(permit.may_commit());
        drop(permit);
        f.controller.tick().await.unwrap();
        assert_eq!(state_of(&f, first).await, "s1_closed");

        // Closed positions block every other start until voided.
        let start_second = format!("{}/start", base(&f, second));
        assert_eq!(
            f.post(&start_second, "seconds=60").await.0,
            StatusCode::CONFLICT
        );
        let (status, ..) = f
            .post(&format!("{}/void", base(&f, first)), "reason=rerun")
            .await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert_eq!(state_of(&f, first).await, "ready");
        assert_eq!(
            f.post(&start_second, "seconds=60").await.0,
            StatusCode::SEE_OTHER
        );
    }

    #[tokio::test]
    async fn close_now_needs_no_reason_and_stops_submits_at_once() {
        let f = fixture(true).await;
        f.pass_gate().await;
        let started = f
            .controller
            .start(f.positions[0], Stage::One, 60)
            .await
            .unwrap();
        let uri = format!(
            "/operator/elections/{}/sessions/{}/close",
            f.election, started.session_id
        );
        let (status, ..) = f.post(&uri, "").await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert!(f.controller.admit_submit().is_none());
        assert!(!f.controller.is_running(started.session_id));
        assert_eq!(state_of(&f, f.positions[0]).await, "s1_closed");
        assert!(audit_actions(&f).await.iter().any(|a| a.contains("close")));
        // Closing again is refused with a reason.
        assert_eq!(f.post(&uri, "").await.0, StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn extend_needs_a_reason_but_no_step_up_and_moves_the_deadline() {
        let f = fixture(true).await;
        f.pass_gate().await;
        let started = f
            .controller
            .start(f.positions[0], Stage::One, 60)
            .await
            .unwrap();
        let uri = format!(
            "/operator/elections/{}/sessions/{}/extend",
            f.election, started.session_id
        );
        assert_eq!(f.controller.public_state().remaining_ms, 60_000);

        // The page asks for a reason and says nothing of TOTP.
        let (status, page) = fetch(&f, &uri).await;
        assert_eq!(status, StatusCode::OK);
        assert!(page.contains("name=\"reason\""));
        assert!(!page.contains("TOTP") && !page.contains("step-up"));

        // An empty reason is refused and changes nothing.
        let (status, ..) = f.post(&uri, "seconds=30&reason=+").await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "no reason");
        assert_eq!(f.controller.public_state().remaining_ms, 60_000);
        assert!(audit_details(&f, "session_extended").await.is_empty());

        // A reason alone is enough, and the audit entry carries it.
        let (status, ..) = f.post(&uri, "seconds=30&reason=slow+wifi").await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert_eq!(f.controller.public_state().remaining_ms, 90_000);
        let entries = audit_details(&f, "session_extended").await;
        assert_eq!(entries.len(), 1, "one audit entry");
        assert!(entries[0].contains("reason=slow wifi"), "{}", entries[0]);
        let extended = f.store.unfinished_session().await.unwrap().unwrap();
        assert_eq!(extended.extended_seconds, 30);

        // Out-of-range lengths are refused, and so is an extension at zero.
        assert_ne!(
            f.post(&uri, "seconds=5&reason=x").await.0,
            StatusCode::SEE_OTHER
        );
        f.clock.advance_ms(90_000);
        let (status, ..) = f.post(&uri, "seconds=30&reason=late").await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(f.controller.public_state().remaining_ms, 0);
        assert_eq!(audit_details(&f, "session_extended").await.len(), 1);
    }

    #[tokio::test]
    async fn void_needs_a_reason_but_no_step_up() {
        let f = fixture(true).await;
        f.pass_gate().await;
        f.controller
            .start(f.positions[0], Stage::One, 60)
            .await
            .unwrap();
        let uri = format!("{}/void", base(&f, f.positions[0]));
        let (status, page) = fetch(&f, &uri).await;
        assert_eq!(status, StatusCode::OK);
        assert!(page.contains("stage 1"));
        assert!(page.contains("name=\"reason\""));
        assert!(!page.contains("TOTP") && !page.contains("step-up"));

        // An empty or blank reason is refused and nothing changes.
        for form in ["reason=", "reason=+++"] {
            assert_eq!(
                f.post(&uri, form).await.0,
                StatusCode::BAD_REQUEST,
                "no reason"
            );
        }
        assert_eq!(state_of(&f, f.positions[0]).await, "s1_open");
        assert!(audit_details(&f, "session_voided").await.is_empty());

        // A reason alone is enough, and the audit entry carries it.
        let (status, ..) = f.post(&uri, "reason=oops").await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert_eq!(state_of(&f, f.positions[0]).await, "ready");
        assert!(f.controller.admit_submit().is_none());
        assert!(f.store.unfinished_session().await.unwrap().is_none());
        let entries = audit_details(&f, "session_voided").await;
        assert_eq!(entries.len(), 1, "one audit entry");
        assert!(entries[0].contains("reason=oops"), "{}", entries[0]);
    }

    #[tokio::test]
    async fn an_unopposed_position_cannot_start_and_can_be_elected() {
        let f = fixture(true).await;
        let unopposed = f.positions[2];
        f.pass_gate().await;
        let (status, ..) = f
            .post(&format!("{}/start", base(&f, unopposed)), "seconds=60")
            .await;
        assert_eq!(status, StatusCode::CONFLICT);

        let (_, console) = fetch(&f, &crate::console::tests::console(&f)).await;
        assert!(console.contains("Elect unopposed"));
        let (status, ..) = f
            .post(&format!("{}/elect-unopposed", base(&f, unopposed)), "")
            .await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert_eq!(state_of(&f, unopposed).await, "elected");
        // A contested position cannot be elected this way.
        assert_eq!(
            f.post(&format!("{}/elect-unopposed", base(&f, f.positions[0])), "")
                .await
                .0,
            StatusCode::CONFLICT
        );
        // An elected position cannot be voided.
        let (status, ..) = f
            .post(&format!("{}/void", base(&f, unopposed)), "reason=undo")
            .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(state_of(&f, unopposed).await, "elected");
    }

    #[tokio::test]
    async fn a_suspended_session_offers_exactly_resume_and_void() {
        let f = fixture(true).await;
        let [first, ..] = f.positions;
        f.pass_gate().await;
        let started = f.controller.start(first, Stage::One, 60).await.unwrap();
        f.controller.recover().await.unwrap();

        let live = format!("{}/live", crate::console::tests::console(&f));
        let (_, body) = fetch(&f, &live).await;
        assert!(body.contains("paused (suspended by a restart)"));
        assert!(body.contains(&format!(
            "sessions/{}/resume\">Resume</a>",
            started.session_id
        )));
        assert!(body.contains("/void\">Void</a>"));
        assert!(!body.contains("Close now") && !body.contains(">Extend</a>"));

        let uri = format!(
            "/operator/elections/{}/sessions/{}/resume",
            f.election, started.session_id
        );
        let (status, page) = fetch(&f, &uri).await;
        assert_eq!(status, StatusCode::OK);
        assert!(page.contains("value=\"60\""));
        // Close and extend are refused while suspended.
        let (status, ..) = f
            .post(
                &format!(
                    "/operator/elections/{}/sessions/{}/close",
                    f.election, started.session_id
                ),
                "",
            )
            .await;
        assert_eq!(status, StatusCode::CONFLICT);
        let (status, ..) = f
            .post(
                &format!(
                    "/operator/elections/{}/sessions/{}/extend",
                    f.election, started.session_id
                ),
                "seconds=30&reason=slow",
            )
            .await;
        assert_eq!(status, StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn resume_needs_a_reason_and_one_audit_entry() {
        let f = fixture(true).await;
        let [first, ..] = f.positions;
        f.pass_gate().await;
        let started = f.controller.start(first, Stage::One, 60).await.unwrap();
        f.controller.recover().await.unwrap();
        let uri = format!(
            "/operator/elections/{}/sessions/{}/resume",
            f.election, started.session_id
        );

        let (status, ..) = f.post(&uri, "seconds=45&reason=+++").await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(audit_details(&f, "session_resumed").await.is_empty());

        let (status, location, _) = f.post(&uri, "seconds=45&reason=power+cut").await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert_eq!(location, crate::console::tests::console(&f));
        let resumed = audit_details(&f, "session_resumed").await;
        assert_eq!(resumed.len(), 1);
        assert!(resumed[0].contains("45") && resumed[0].contains("power cut"));
        assert_eq!(state_of(&f, first).await, "s1_open");

        // It is running now, so there is nothing left to resume.
        let (status, ..) = f.post(&uri, "seconds=45&reason=again").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(fetch(&f, &uri).await.0, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn void_from_a_suspended_session_returns_the_position_to_ready() {
        let f = fixture(true).await;
        let [first, ..] = f.positions;
        f.pass_gate().await;
        f.controller.start(first, Stage::One, 60).await.unwrap();
        f.controller.recover().await.unwrap();
        let (status, ..) = f
            .post(&format!("{}/void", base(&f, first)), "reason=rerun")
            .await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert_eq!(state_of(&f, first).await, "ready");
        assert!(
            audit_actions(&f)
                .await
                .contains(&"session_voided".to_owned())
        );
    }

    #[tokio::test]
    async fn vacating_needs_a_reason_and_opens_a_linked_round() {
        let f = fixture(true).await;
        let unopposed = f.positions[2];
        let console_uri = crate::console::tests::console(&f);
        f.pass_gate().await;
        // Nothing can be vacated before a winner is recorded, and the old
        // "until milestone 7" note is gone.
        let (_, console) = fetch(&f, &console_uri).await;
        assert!(!console.contains("/vacate"));
        assert!(!console.contains("milestone 7"));
        f.post(&format!("{}/elect-unopposed", base(&f, unopposed)), "")
            .await;
        assert_eq!(state_of(&f, unopposed).await, "elected");
        let (_, console) = fetch(&f, &console_uri).await;
        assert!(console.contains(&format!("{}/vacate\">Vacate</a>", base(&f, unopposed))));

        let uri = format!("{}/vacate", base(&f, unopposed));
        let (status, page) = fetch(&f, &uri).await;
        assert_eq!(status, StatusCode::OK);
        assert!(page.contains("name=\"reason\""));
        assert!(page.contains("name=\"allow_previous_holder\""));

        // A blank reason is refused and changes nothing.
        let (status, ..) = f.post(&uri, "reason=%20%20").await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(state_of(&f, unopposed).await, "elected");
        assert!(audit_details(&f, "position_vacated").await.is_empty());

        let (status, location, _) = f.post(&uri, "reason=resigned").await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert_eq!(location, console_uri);
        assert_eq!(state_of(&f, unopposed).await, "vacated");
        let details = audit_details(&f, "position_vacated").await;
        assert_eq!(details.len(), 1);
        assert!(details[0].contains("round=2"));
        assert!(details[0].contains("previous_holder_excluded=true"));
        assert!(details[0].ends_with("reason=resigned"));

        // The new round is listed with its round number. Its only nominee was
        // the previous holder, so it waits as a draft for new nominees.
        let (_, console) = fetch(&f, &console_uri).await;
        assert!(console.contains("Position 2, round 2"));
        let positions = f.store.positions(f.election).await.unwrap();
        let next = positions
            .iter()
            .find(|p| p.title == "Position 2, round 2")
            .unwrap();
        assert_eq!(next.state, "draft");
        assert_eq!(next.nominee_count, 0);
        // A vacated position offers no second vacancy.
        assert!(!console.contains(&format!("{}/vacate\">Vacate</a>", base(&f, unopposed))));
        let (status, ..) = f.post(&uri, "reason=again").await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(audit_details(&f, "position_vacated").await.len(), 1);
    }

    #[tokio::test]
    async fn a_position_that_is_not_elected_or_not_in_this_election_cannot_be_vacated() {
        let f = fixture(true).await;
        let contested = f.positions[0];
        let uri = format!("{}/vacate", base(&f, contested));
        let (status, page) = fetch(&f, &uri).await;
        assert_eq!(status, StatusCode::OK);
        assert!(page.contains("Only an elected position can be vacated"));
        assert!(!page.contains("name=\"reason\""));
        let (status, ..) = f.post(&uri, "reason=no").await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(state_of(&f, contested).await, "ready");

        // A position of another election is not found, on both verbs.
        let other = format!(
            "/operator/elections/{}/positions/{contested}/vacate",
            f.election + 1
        );
        assert_eq!(fetch(&f, &other).await.0, StatusCode::NOT_FOUND);
        assert_eq!(f.post(&other, "reason=no").await.0, StatusCode::NOT_FOUND);
        assert!(audit_details(&f, "position_vacated").await.is_empty());
    }

    #[tokio::test]
    async fn confirm_nominees_at_session_start_searches_adds_and_starts() {
        let f = fixture(true).await;
        f.pass_gate().await;
        // Vacate the unopposed position to get a fresh draft position with 0 nominees.
        let unopposed = f.positions[2];
        let (status, ..) = f
            .post(&format!("{}/elect-unopposed", base(&f, unopposed)), "")
            .await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        let (status, ..) = f
            .post(&format!("{}/vacate", base(&f, unopposed)), "reason=moved")
            .await;
        assert_eq!(status, StatusCode::SEE_OTHER);

        let draft = f
            .store
            .positions(f.election)
            .await
            .unwrap()
            .into_iter()
            .find(|p| p.state == "draft")
            .unwrap();

        // Console offers Start for the draft position.
        let (_, console_body) = fetch(&f, &crate::console::tests::console(&f)).await;
        assert!(console_body.contains(&format!("{}/start\"", base(&f, draft.id))));

        // Confirm nominees screen shows the roll voter in scope and filters by q.
        let start_url = format!("{}/start", base(&f, draft.id));
        let (status, page) = fetch(&f, &start_url).await;
        assert_eq!(status, StatusCode::OK);
        assert!(page.contains("Confirm nominees"));
        assert!(page.contains("Ana Secretvoter"));
        assert!(page.contains("Confirm nominees and start"));

        let (_, filtered) = fetch(&f, &format!("{start_url}?q=nobody")).await;
        assert!(!filtered.contains("Ana Secretvoter"));

        // Add the roll voter and an outside person, redirecting back to /start.
        let voter_id = f
            .store
            .eligible_roll_voters_for_position(draft.id)
            .await
            .unwrap()[0]
            .id;
        let (status, loc, _) = f
            .post(
                &format!("{}/nominees/roll", base(&f, draft.id)),
                &format!("voter_id={voter_id}&next=start"),
            )
            .await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert_eq!(loc, start_url);

        let (status, loc, _) = f
            .post(
                &format!("{}/nominees/outside", base(&f, draft.id)),
                "name=Guest%20Candidate&exception_reason=invited&next=start",
            )
            .await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert_eq!(loc, start_url);

        // Submitting Start marks the draft position ready and opens the session.
        let (status, loc, _) = f.post(&start_url, "seconds=60").await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert_eq!(loc, crate::console::tests::console(&f));
        assert_eq!(state_of(&f, draft.id).await, "s1_open");
    }
}
