//! The operator console: positions, the active session, the turnout count and
//! recent audit events (`docs/implementation-tasks.md` M5.1, decisions 16 and 18).
//!
//! Counts and states only. No voter or ballot field is read here, and the audit
//! list shows time, actor and action, never the detail text.

use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{Html, IntoResponse, Response},
};
use election_core::rules::PositionState;
use election_core::session::Stage;
use election_core::setup::StageNames;
use maud::{Markup, html};
use store::{ElectionSummary, LaunchData, PositionRecord, SessionRecord, StoreError};

use crate::controller::{PublicPhase, SessionController};
use crate::operator_error_response;
use crate::startup::GateRefusal;
use crate::ui::{self, ButtonKind, Tone};

const AUDIT_ROWS: u32 = 10;
const BACK: &str = "/operator/elections";

/// Why a position's Start button is disabled, in the order the reasons are checked.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum StartBlock {
    ElectionNotOpen,
    ChecksIncomplete,
    PositionNotReady,
    Unopposed,
    AnotherUnfinished,
}

impl StartBlock {
    fn text(self) -> &'static str {
        match self {
            Self::ElectionNotOpen => "election not open",
            Self::ChecksIncomplete => "start-up checks incomplete",
            Self::PositionNotReady => "this position is not ready to start",
            Self::Unopposed => "unopposed: elect unopposed instead",
            Self::AnotherUnfinished => "another position is unfinished",
        }
    }

    fn reason_id(self) -> &'static str {
        match self {
            Self::ElectionNotOpen => "block-reason-election-not-open",
            Self::ChecksIncomplete => "block-reason-checks-incomplete",
            Self::PositionNotReady => "block-reason-position-not-ready",
            Self::Unopposed => "block-reason-unopposed",
            Self::AnotherUnfinished => "block-reason-another-unfinished",
        }
    }
}

/// The reason Start is disabled for `position`, or `None` if it could start.
fn start_block(
    election_open: bool,
    gate: Option<GateRefusal>,
    position: &PositionRecord,
    all: &[PositionRecord],
) -> Option<StartBlock> {
    if !election_open {
        return Some(StartBlock::ElectionNotOpen);
    }
    let state = PositionState::parse(&position.state)?;
    let startable = matches!(
        state,
        PositionState::Draft | PositionState::Ready | PositionState::Stage2Ready
    );
    if !startable {
        return Some(StartBlock::PositionNotReady);
    }
    let others_unfinished = all.iter().any(|other| {
        other.id != position.id
            && PositionState::parse(&other.state).is_some_and(election_core::session::is_unfinished)
    });
    if others_unfinished {
        return Some(StartBlock::AnotherUnfinished);
    }
    if state == PositionState::Ready && position.is_unopposed {
        return Some(StartBlock::Unopposed);
    }
    if gate.is_some() {
        return Some(StartBlock::ChecksIncomplete);
    }
    None
}

/// How far setup has got and where to go next, from the same facts the setup
/// wizard marks as done: `(steps done of six, next step label, next step path)`.
fn setup_progress(data: &LaunchData) -> (usize, &'static str, &'static str) {
    let has_positions = !data.positions.is_empty();
    let done = 1
        + 2 * usize::from(has_positions)
        + usize::from(data.roll_voters > 0)
        + usize::from(data.enrolled_voters > 0);
    let (label, path) = if !has_positions {
        ("Positions", "positions")
    } else if data.roll_voters == 0 {
        ("Voters", "voters")
    } else if data.enrolled_voters == 0 {
        ("Enrollment", "enrollment")
    } else {
        ("Launch", "launch")
    };
    (done, label, path)
}

fn mm_ss(milliseconds: u64) -> String {
    let seconds = milliseconds.div_ceil(1000);
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// A position's state in words. A state that belongs to a stage names it with its
/// label ("Stage 1: Nomination (open)"); the label is plain text and is escaped by
/// the caller.
pub(crate) fn state_label(state: &str, names: &StageNames) -> String {
    let one = names.label_for(Stage::One);
    let two = names.label_for(Stage::Two);
    match state {
        "draft" => "draft".to_owned(),
        "ready" => "ready".to_owned(),
        "s1_open" => format!("{one} (open)"),
        "s1_closed" => format!("{one} (closed)"),
        "top3_review" => "top-3 review".to_owned(),
        "s2_ready" => format!("{two} (ready)"),
        "s2_open" => format!("{two} (open)"),
        "s2_closed" => format!("{two} (closed)"),
        "elected" => "elected".to_owned(),
        "voided" => "voided".to_owned(),
        "vacated" => "vacated".to_owned(),
        _ => "unknown".to_owned(),
    }
}

pub(crate) fn state_tone(state: &str) -> Tone {
    match state {
        "ready" | "s2_ready" | "elected" => Tone::Success,
        "s1_open" | "s2_open" => Tone::Info,
        "s1_closed" | "s2_closed" | "top3_review" | "vacated" | "voided" => Tone::Warn,
        _ => Tone::Info,
    }
}

fn session_panel(
    session: Option<&SessionRecord>,
    titles: &[PositionRecord],
    controller: &SessionController,
    turnout: i64,
    tallied: bool,
    names: &StageNames,
) -> Markup {
    let Some(session) = session else {
        return html! {
            div.card.session-idle {
                strong { "Active session" }
                p.meta { "No session running. Start a position below." }
            }
        };
    };
    let pos = titles.iter().find(|p| p.id == session.position_id);
    let title = pos.map_or("", |p| p.title.as_str());
    let registered = pos.and_then(|p| p.registered_count).unwrap_or(0);
    let stage = if session.stage == Stage::Two.number() {
        Stage::Two
    } else {
        Stage::One
    };
    let stage_label = names.label_for(stage);
    let public = controller.public_state();
    let status = if session.suspended_at.is_some() {
        "paused (suspended by a restart)".to_owned()
    } else {
        match public.phase {
            PublicPhase::Open => "open".to_owned(),
            PublicPhase::Closing => "closing".to_owned(),
            PublicPhase::Paused => "paused".to_owned(),
            PublicPhase::Waiting => "starting".to_owned(),
            PublicPhase::Closed => "closed".to_owned(),
        }
    };
    let base = format!("/operator/elections/{}", session.election_id);
    let void_href = format!("{base}/positions/{}/void", session.position_id);
    let resume_href = format!("{base}/sessions/{}/resume", session.id);
    let close_action = format!("{base}/sessions/{}/close", session.id);
    let total = registered.max(turnout).max(1);
    html! {
        div.card.session-live {
            div.session-live-head {
                div {
                    h2 { (title) }
                    p.meta { (stage_label) " · " (status) }
                }
                @if public.phase == PublicPhase::Open && session.suspended_at.is_none() {
                    div.timer aria-live="polite" { (mm_ss(public.remaining_ms)) }
                }
            }
            div.session-progress {
                p { strong { (turnout) } " of " (registered.max(turnout)) " registered voters have taken part" }
                progress.progress value=(turnout) max=(total) aria-label="Session participation" {
                    (turnout) " of " (registered.max(turnout))
                }
            }
            div.actions {
                @if session.suspended_at.is_some() {
                    (ui::link_button("Resume", &resume_href))
                    " "
                    a.button.danger href=(void_href) { "Void" }
                } @else if public.phase == PublicPhase::Open {
                    form method="post" action=(close_action) {
                        (ui::button("Close now", ButtonKind::Primary))
                    }
                    " "
                    form method="post" action=(format!("{base}/sessions/{}/extend", session.id)) {
                        input type="hidden" name="seconds" value="30";
                        (ui::button("+30 s", ButtonKind::Secondary))
                    }
                    div.session-danger-actions {
                        a.button.danger href=(void_href) { "Void session" }
                    }
                } @else {
                    @if !tallied {
                        form.inline-tally method="post" action=(format!("{base}/sessions/{}/tally", session.id)) {
                            div.field {
                                label for="console-tally-passphrase" { "Tally key passphrase" }
                                input #console-tally-passphrase type="password" name="passphrase" required autocomplete="off" hx-preserve="true";
                            }
                            (ui::button("Count votes", ButtonKind::Primary))
                        }
                    } @else {
                        (ui::link_button(
                            "Reconciliation",
                            &format!("{base}/sessions/{}/reconciliation", session.id),
                        ))
                    }
                    div.session-danger-actions {
                        a.button.danger href=(void_href) { "Void session" }
                    }
                }
            }
        }
    }
}

async fn live_data(
    controller: &SessionController,
    election_id: i64,
) -> Result<Option<(ElectionSummary, Markup)>, StoreError> {
    let store = controller.store();
    let Some(election) = store
        .elections()
        .await?
        .into_iter()
        .find(|e| e.id == election_id)
    else {
        return Ok(None);
    };
    let election_open = election.status == "open";
    // Before voting opens nothing can start, and the start-up checks do not
    // matter yet: the console points back to setup instead.
    let in_setup = matches!(election.status.as_str(), "draft" | "registration");
    let launch = if in_setup {
        store.launch_data(election_id).await?
    } else {
        None
    };
    let positions = store.positions(election_id).await?;
    let names = store.stage_names(election_id).await?.unwrap_or_default();
    let session = store.unfinished_session().await?;
    let session = session.filter(|s| s.election_id == election_id);
    let (turnout, tallied) = match &session {
        Some(s) => (
            store.turnout(s.id).await?,
            store.stored_tally(s.id).await?.is_some(),
        ),
        None => (0, false),
    };
    let gate = controller.startup_status().await?.blocker();
    let audit = store.recent_audit(AUDIT_ROWS).await?;

    let mut distinct_blocks: Vec<StartBlock> = Vec::new();
    let mut ready_rows: Vec<Markup> = Vec::new();
    let mut needs_nominees_rows: Vec<Markup> = Vec::new();
    let mut active_rows: Vec<Markup> = Vec::new();
    let mut published_rows: Vec<Markup> = Vec::new();

    for (index, position) in positions.iter().enumerate() {
        let r = position
            .registered_count
            .map_or_else(|| "Fixed when voting opens".to_owned(), |r| r.to_string());
        let base = format!(
            "/operator/elections/{election_id}/positions/{}",
            position.id
        );
        let parsed = PositionState::parse(&position.state);
        let unfinished = parsed.is_some_and(election_core::session::is_unfinished);
        let start_action = if in_setup
            || unfinished
            || matches!(position.state.as_str(), "elected" | "voided" | "vacated")
        {
            html! {}
        } else {
            match start_block(election_open, gate, position, &positions) {
                None => ui::link_button("Start", &format!("{base}/start")),
                Some(StartBlock::Unopposed) if election_open => html! {
                    form method="post" action={ (base) "/elect-unopposed" } {
                        (ui::button("Elect unopposed", ButtonKind::Primary))
                    }
                },
                Some(block) => {
                    if !distinct_blocks.contains(&block) {
                        distinct_blocks.push(block);
                    }
                    let blocking_other = if block == StartBlock::AnotherUnfinished {
                        positions.iter().find(|other| {
                            other.id != position.id
                                && PositionState::parse(&other.state)
                                    .is_some_and(election_core::session::is_unfinished)
                        })
                    } else {
                        None
                    };
                    html! {
                        (ui::disabled_button("Start", block.reason_id()))
                        @if let Some(other) = blocking_other {
                            a.meta href={ "#pos-" (other.id) } { "Blocked by " (other.title) }
                        }
                    }
                }
            }
        };
        let can_vacate = position.state == "elected" && election_open;
        let top3_session = if position.state == "top3_review" {
            store.latest_closed_session(position.id).await?
        } else {
            None
        };
        let reconcile_session = if matches!(position.state.as_str(), "s1_closed" | "s2_closed") {
            store.latest_closed_session(position.id).await?
        } else {
            None
        };
        let actions = html! {
            (start_action)
            @if unfinished {
                " "
                (ui::link_button("Void", &format!("{base}/void")))
            }
            @if can_vacate {
                " "
                (ui::link_button("Vacate", &format!("{base}/vacate")))
            }
            @if position.state == "elected" {
                " "
                (ui::link_button("View result", &format!("/operator/elections/{election_id}/results")))
            }
            @if let Some(session_id) = top3_session {
                " "
                (ui::link_button(
                    "Top-3 review",
                    &format!("/operator/elections/{election_id}/sessions/{session_id}/top3"),
                ))
            }
            @if let Some(session_id) = reconcile_session {
                " "
                (ui::link_button(
                    "Reconciliation",
                    &format!("/operator/elections/{election_id}/sessions/{session_id}/reconciliation"),
                ))
            }
        };
        let row = html! {
            div.pos-row id={ "pos-" (position.id) } {
                div.pos-row-main {
                    div.pos-row-head {
                        span.pos-order { (index + 1) }
                        strong { (position.title) }
                        (ui::status_badge(&position.scope_label, Tone::Info))
                        (ui::status_badge(
                            &state_label(&position.state, &names),
                            state_tone(&position.state),
                        ))
                    }
                    p.meta {
                        "Registered voters: " (r) " · Nominees: " (position.nominee_count)
                        @if !in_setup && position.nominee_count == 0 {
                            " · "
                            span.warn-text { "Add at least one nominee: " }
                            a href={ (base) "/nominees" } { "Nominees" }
                        }
                    }
                }
                @if !in_setup {
                    div.pos-row-actions { (actions) }
                }
            }
        };
        if matches!(position.state.as_str(), "elected" | "voided") {
            published_rows.push(row);
        } else if unfinished {
            active_rows.push(row);
        } else if position.nominee_count == 0 {
            needs_nominees_rows.push(row);
        } else {
            ready_rows.push(row);
        }
    }

    let not_open_msg = format!(
        "This election is {}, not open. No session can start.",
        election.status
    );
    let setup_callout = launch.as_ref().map(|data| {
        let (done, next, path) = setup_progress(data);
        let href = format!("/operator/elections/{election_id}/setup/{path}");
        ui::callout(
            Tone::Info,
            "This election is still in setup.",
            &format!("{done} of 6 steps done. Next: {next}."),
            Some(("Continue setup", &href)),
        )
    });
    let positions_href = format!("/operator/elections/{election_id}/setup/positions");
    let markup = html! {
        @if controller.clock_jump_seen() {
            (ui::alert(
                Tone::Warn,
                "The server clock jumped. Check the time on the start-up page. Deadlines are not affected.",
            ))
        }
        @if let Some(callout) = setup_callout {
            (callout)
        } @else {
            @if let Some(refusal) = gate {
                p.alert.tone-warn role="alert" {
                    span aria-hidden="true" { "! " }
                    "Start-up checks incomplete: " (refusal.to_string()) ". "
                    a href="/operator/startup" { "Open the start-up page" }
                    "."
                }
            }
            @if !election_open {
                (ui::alert(Tone::Info, &not_open_msg))
            }
        }
        (session_panel(session.as_ref(), &positions, controller, turnout, tallied, &names))
        (ui::card(Some("Positions"), html! {
            @if !in_setup {
                details.how-it-works {
                    summary { "How starting works" }
                    ul {
                        li { "A closed position blocks every other start until its result is published." }
                        li { "Void a position to run the vote again." }
                        li { "An elected position can be vacated, which opens a new round of it." }
                    }
                }
            }
            @if positions.is_empty() {
                (ui::empty_state(
                    ui::Icon::List,
                    "No positions yet",
                    "Add the positions to be voted on in setup.",
                    Some(ui::link_button("Add positions", &positions_href)),
                ))
            } @else {
                @if !distinct_blocks.is_empty() {
                    div.block-reasons {
                        @for block in &distinct_blocks {
                            p.meta id=(block.reason_id()) { "Start is unavailable: " (block.text()) "." }
                        }
                    }
                }
                @for (heading, group) in [
                    ("Ready to start", &ready_rows),
                    ("Needs nominees", &needs_nominees_rows),
                    ("In progress / closed", &active_rows),
                    ("Published", &published_rows),
                ] {
                    @if !group.is_empty() {
                        div.pos-group {
                            h3.pos-group-title { (heading) }
                            div.pos-list {
                                @for row in group {
                                    (row)
                                }
                            }
                        }
                    }
                }
            }
        }))
        (ui::card(Some("Recent audit events"), html! {
            @if audit.is_empty() {
                p.empty { "No audit events yet." }
            } @else {
                ul {
                    @for entry in &audit {
                        li { (entry.at) " " (entry.actor) " " (entry.action) }
                    }
                }
            }
        }))
    };
    Ok(Some((election, markup)))
}

pub(crate) async fn page(
    State(controller): State<SessionController>,
    Path(election_id): Path<i64>,
) -> Response {
    match live_data(&controller, election_id).await {
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Ok(Some((election, body))) => {
            let live_url = format!("/operator/elections/{election_id}/console/live");
            let content = html! {
                div #console-live hx-get=(live_url) hx-trigger="every 2s" hx-swap="innerHTML" {
                    (body)
                }
            };
            ui::operator_shell(
                ui::Shell::for_election("Operator console", &election, ui::Tab::Console),
                content,
            )
            .into_response()
        }
        Err(error) => operator_error_response(error, BACK),
    }
}

pub(crate) async fn live(
    State(controller): State<SessionController>,
    Path(election_id): Path<i64>,
) -> Response {
    match live_data(&controller, election_id).await {
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Ok(Some((_, body))) => Html(body.into_string()).into_response(),
        Err(error) => operator_error_response(error, BACK),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use axum::{
        Router,
        body::Body,
        http::{Request, StatusCode, header},
    };
    use sqlx::{ConnectOptions, Executor, sqlite::SqliteConnectOptions};
    use store::{ElectionScope, PositionInput, Store};
    use tower::ServiceExt;

    use super::*;

    use crate::clock::Clocks;
    use crate::operator;

    pub(crate) struct Fixture {
        pub(crate) _dir: tempfile::TempDir,
        pub(crate) store: Store,
        pub(crate) controller: SessionController,
        pub(crate) clock: std::sync::Arc<crate::clock::ManualClock>,
        pub(crate) app: Router,
        pub(crate) cookies: String,
        pub(crate) csrf: String,
        pub(crate) election: i64,
        pub(crate) positions: [i64; 3],
    }

    fn cookie_pair(response: &Response, name: &str) -> String {
        response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .filter_map(|raw| raw.split(';').next())
            .find(|pair| pair.starts_with(&format!("{name}=")))
            .unwrap()
            .to_owned()
    }

    /// Two contested positions and one unopposed one; the election is left in
    /// registration unless `open` is set.
    pub(crate) async fn fixture(open: bool) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        let account = operator::NewOperator::generate("admin", "correct horse battery").unwrap();
        store
            .create_operator(&account.username, &account.password_hash)
            .await
            .unwrap();
        store.create_district("North").await.unwrap();
        store.create_section("North", "Alpha").await.unwrap();
        let election = store
            .create_election("Test", "2026-12-06", ElectionScope::National)
            .await
            .unwrap();
        store.start_registration(election).await.unwrap();
        let mut positions = [0; 3];
        for (index, nominees) in [2, 2, 1].into_iter().enumerate() {
            let id = store
                .create_position(
                    election,
                    PositionInput {
                        title: format!("Position {index}"),
                        scope: ElectionScope::National,
                        min_license_rank: None,
                        min_age: None,
                        max_age: None,
                        sex_rule: "any".into(),
                        s1_seconds: 60,
                        s2_seconds: 60,
                    },
                )
                .await
                .unwrap();
            for n in 0..nominees {
                store
                    .add_outside_nominee(id, &format!("Nominee {n}"), None, "invited")
                    .await
                    .unwrap();
            }
            store.mark_position_ready(id).await.unwrap();
            positions[index] = id;
        }
        store
            .add_roll_voter(
                election,
                roll::Voter {
                    first_name: "Ana".into(),
                    middle_name: None,
                    last_name: "Secretvoter".into(),
                    license_number: "L-1".into(),
                    birth_date: "1990-01-01".into(),
                    sex: "F".into(),
                    district: "North".into(),
                    section: "Alpha".into(),
                    license_level: None,
                },
            )
            .await
            .unwrap();
        if open {
            store
                .import_election_public_key(election, &[7; 32])
                .await
                .unwrap();
            crate::test_fixtures::enroll_unenrolled(&store, election).await;
            store.open_election(election, "start").await.unwrap();
        }
        let (clocks, clock) = Clocks::manual();
        let controller = SessionController::new(store.clone(), clocks);
        let state = crate::AppState::new(controller.clone());
        let app = crate::router(state);
        let login = app
            .clone()
            .oneshot(Request::get("/operator/login").body(Body::empty()).unwrap())
            .await
            .unwrap();
        let csrf = cookie_pair(&login, "evote_csrf");
        let token = csrf.split_once('=').unwrap().1.to_owned();
        let signed_in = app
            .clone()
            .oneshot(
                Request::post("/operator/login")
                    .header(header::COOKIE, &csrf)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!(
                        "csrf={token}&username=admin&password=correct%20horse%20battery"
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        let cookies = format!("{csrf}; {}", cookie_pair(&signed_in, "evote_session"));
        Fixture {
            _dir: dir,
            store,
            controller,
            clock,
            app,
            cookies,
            csrf: token,
            election,
            positions,
        }
    }

    impl Fixture {
        /// POSTs a form with the CSRF field added; returns status, `Location` and body.
        pub(crate) async fn post(&self, uri: &str, form: &str) -> (StatusCode, String, String) {
            let response = self
                .app
                .clone()
                .oneshot(
                    Request::post(uri)
                        .header(header::COOKIE, &self.cookies)
                        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                        .body(Body::from(format!("csrf={}&{form}", self.csrf)))
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = response.status();
            let location = response
                .headers()
                .get(header::LOCATION)
                .map(|v| v.to_str().unwrap().to_owned())
                .unwrap_or_default();
            let body = axum::body::to_bytes(response.into_body(), 1024 * 256)
                .await
                .unwrap();
            (
                status,
                location,
                String::from_utf8_lossy(&body).into_owned(),
            )
        }

        /// Passes the start-up gate for a rehearsal.
        pub(crate) async fn pass_gate(&self) {
            self.controller.confirm_clock("admin").await.unwrap();
            self.controller
                .override_backup("admin", "rehearsal")
                .await
                .unwrap();
        }
    }

    pub(crate) async fn fetch(fixture: &Fixture, uri: &str) -> (StatusCode, String) {
        let response = fixture
            .app
            .clone()
            .oneshot(
                Request::get(uri)
                    .header(header::COOKIE, &fixture.cookies)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 1024 * 256)
            .await
            .unwrap();
        (status, String::from_utf8_lossy(&body).into_owned())
    }

    pub(crate) fn console(fixture: &Fixture) -> String {
        format!("/operator/elections/{}/console", fixture.election)
    }

    #[tokio::test]
    async fn the_console_needs_the_operator_session() {
        let fixture = fixture(true).await;
        for uri in [console(&fixture), format!("{}/live", console(&fixture))] {
            let response = fixture
                .app
                .clone()
                .oneshot(Request::get(&uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::SEE_OTHER, "{uri}");
        }
    }

    #[tokio::test]
    async fn an_election_in_setup_points_back_to_setup_and_offers_no_start() {
        let fixture = fixture(false).await;
        let (status, body) = fetch(&fixture, &console(&fixture)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("/setup/details\">Setup</a>"));
        assert!(!body.contains("/console\""));
        assert!(body.contains("This election is still in setup."));
        // Positions and roll are in place; nobody has enrolled yet.
        assert!(body.contains("4 of 6 steps done. Next: Enrollment."));
        assert!(body.contains(&format!(
            "/operator/elections/{}/setup/enrollment\">Continue setup</a>",
            fixture.election
        )));
        // No start controls and no start-up warning before voting can open.
        assert!(!body.contains("Start-up checks incomplete"));
        assert!(!body.contains("election not open"));
        assert!(!body.contains(">Start</"));
        assert!(!body.contains(">Actions</th>"));
        assert!(body.contains("Registered voters") && body.contains("Fixed when voting opens"));
        assert!(body.contains("No session running. Start a position below."));
        let (status, _) = fetch(&fixture, "/operator/elections/999/console").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn the_console_shows_states_r_turnout_and_start_reasons() {
        let fixture = fixture(true).await;
        let (_, body) = fetch(&fixture, &console(&fixture)).await;
        assert!(!body.contains("/setup/details"));
        assert!(body.contains("/console\" aria-current=\"page\">Console</a>"));
        // R is fixed at opening: the one voter on the roll.
        assert!(body.contains("Registered voters: 1 · Nominees: 2"));
        assert!(body.contains("Start-up checks incomplete"));
        assert_eq!(body.matches("start-up checks incomplete").count(), 1);
        assert!(body.contains("Elect unopposed"));
        assert!(body.contains("hx-trigger=\"every 2s\""));
        assert!(body.contains("blocks every other start"));
        assert!(body.contains("Registered voters:") && !body.contains(">R</th>"));

        fixture.controller.confirm_clock("admin").await.unwrap();
        fixture
            .controller
            .override_backup("admin", "rehearsal")
            .await
            .unwrap();
        fixture
            .controller
            .start(fixture.positions[0], election_core::session::Stage::One, 90)
            .await
            .unwrap();
        let (_, live) = fetch(&fixture, &format!("{}/live", console(&fixture))).await;
        assert!(!live.contains("<html"));
        assert!(live.contains("Position 0</h2>") && live.contains("Nomination"));
        assert!(live.contains("1:30") && live.contains("open"));
        assert!(live.contains("Stage 1: Nomination (open)</span>"));
        assert!(live.contains("Close now") && live.contains(">+30 s</button>"));
        assert!(live.contains("class=\"button danger\""));
        assert!(live.contains("another position is unfinished"));
        assert!(live.contains("<strong>0</strong> of 1 registered voters have taken part"));

        // The turnout count follows participation rows.
        let session = fixture.store.unfinished_session().await.unwrap().unwrap();
        let mut conn = SqliteConnectOptions::new()
            .filename(fixture._dir.path().join(store::MAIN_DB))
            .foreign_keys(false)
            .connect()
            .await
            .unwrap();
        conn.execute(sqlx::query("INSERT INTO participation VALUES (1, ?, 'r1')").bind(session.id))
            .await
            .unwrap();
        let (_, live) = fetch(&fixture, &format!("{}/live", console(&fixture))).await;
        assert!(live.contains("<strong>1</strong> of 1 registered voters have taken part"));

        // No voter or ballot field, and no audit detail, reaches the page.
        for forbidden in [
            "Secretvoter",
            "L-1",
            "1990-01-01",
            "r1",
            "receipt",
            "reason=",
        ] {
            assert!(!live.contains(forbidden), "{forbidden}");
        }
        assert!(live.contains("clock_confirmed"));
        assert!(!live.contains("utc="));
    }
}
