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
use election_core::session::Stage;
use election_core::setup::StageNames;
use store::{PositionRecord, SessionRecord, StoreError};

use election_core::rules::PositionState;

use crate::controller::{PublicPhase, SessionController};
use crate::startup::GateRefusal;
use crate::{escape_html, store_error_response, web};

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
    let startable = matches!(state, PositionState::Ready | PositionState::Stage2Ready);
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

fn mm_ss(milliseconds: u64) -> String {
    let seconds = milliseconds.div_ceil(1000);
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// A position's state in words. A state that belongs to a stage names it with its
/// label ("Stage 1: Nomination (open)"); the label is plain text and is escaped by
/// the caller.
fn state_label(state: &str, names: &StageNames) -> String {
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
        "vacated" => "vacated".to_owned(),
        _ => "unknown".to_owned(),
    }
}

fn session_panel(
    session: Option<&SessionRecord>,
    titles: &[PositionRecord],
    controller: &SessionController,
    turnout: i64,
    names: &StageNames,
) -> String {
    let Some(session) = session else {
        return "<p>No session is running.</p>".to_owned();
    };
    let title = titles
        .iter()
        .find(|p| p.id == session.position_id)
        .map_or_else(String::new, |p| escape_html(&p.title));
    let stage = if session.stage == Stage::Two.number() {
        Stage::Two
    } else {
        Stage::One
    };
    let stage_label = escape_html(&names.label_for(stage));
    let public = controller.public_state();
    let status = if session.suspended_at.is_some() {
        "paused (suspended by a restart)".to_owned()
    } else {
        match public.phase {
            PublicPhase::Open => format!("open, time left {}", mm_ss(public.remaining_ms)),
            PublicPhase::Closing => "closing".to_owned(),
            PublicPhase::Paused => "paused".to_owned(),
            PublicPhase::Waiting => "starting".to_owned(),
            PublicPhase::Closed => "closed".to_owned(),
        }
    };
    let base = format!("/operator/elections/{}", session.election_id);
    let void = format!(
        "<a href=\"{base}/positions/{}/void\">Void</a>",
        session.position_id
    );
    let actions = if session.suspended_at.is_some() {
        // A suspended session offers exactly these two actions (decision 9).
        format!(
            "<a href=\"{base}/sessions/{}/resume\">Resume</a> {void}",
            session.id
        )
    } else if public.phase == PublicPhase::Open {
        format!(
            "<form method=post action=\"{base}/sessions/{}/close\"><button>Close now</button></form> \
             <a href=\"{base}/sessions/{}/extend\">Extend</a> {void}",
            session.id, session.id
        )
    } else {
        void
    };
    format!(
        "<p><strong>{title}</strong>, {stage_label}</p>\
         <p>Status: {status}</p>\
         <p>Voters who have taken part: <strong>{turnout}</strong></p>\
         <p>{actions}</p>"
    )
}

async fn live_html(
    controller: &SessionController,
    election_id: i64,
) -> Result<Option<String>, StoreError> {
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
    let positions = store.positions(election_id).await?;
    let names = store
        .stage_names(election_id)
        .await?
        .unwrap_or_default();
    let session = store.unfinished_session().await?;
    let session = session.filter(|s| s.election_id == election_id);
    let turnout = match &session {
        Some(s) => store.turnout(s.id).await?,
        None => 0,
    };
    let gate = controller.startup_status().await?.blocker();
    let audit = store.recent_audit(AUDIT_ROWS).await?;

    let mut out = String::new();
    if controller.clock_jump_seen() {
        out.push_str(
            "<p class=\"banner\" role=\"alert\">The server clock jumped. Check the time on the \
             start-up page. Deadlines are not affected.</p>",
        );
    }
    if let Some(refusal) = gate {
        out.push_str(&format!(
            "<p class=\"banner\" role=\"alert\">Start-up checks incomplete: {}. \
             <a href=\"/operator/startup\">Open the start-up page</a>.</p>",
            escape_html(&refusal.to_string())
        ));
    }
    if !election_open {
        out.push_str(&format!(
            "<p class=\"banner\">This election is {}, not open. No session can start.</p>",
            escape_html(&election.status)
        ));
    }

    out.push_str("<h2>Active session</h2>");
    out.push_str(&session_panel(
        session.as_ref(),
        &positions,
        controller,
        turnout,
        &names,
    ));

    out.push_str(
        "<h2>Positions</h2><p>A closed position blocks every other start until its result is \
         published. Void it to run the vote again. An elected position can be vacated, which \
         opens a new round of it.</p>\
         <table><thead><tr><th>Position</th><th>Scope</th><th>State</th><th>R</th>\
         <th>Nominees</th><th>Actions</th></tr></thead><tbody>",
    );
    for position in &positions {
        let r = position
            .registered_count
            .map_or_else(|| "not fixed".to_owned(), |r| r.to_string());
        let base = format!(
            "/operator/elections/{election_id}/positions/{}",
            position.id
        );
        let parsed = PositionState::parse(&position.state);
        let mut start = match start_block(election_open, gate, position, &positions) {
            None => format!("<a href=\"{base}/start\">Start</a>"),
            Some(StartBlock::Unopposed) if election_open => format!(
                "<form method=post action=\"{base}/elect-unopposed\">\
                 <button>Elect unopposed</button></form>"
            ),
            Some(block) => format!(
                "<button type=button disabled>Start</button> <small>{}</small>",
                block.text()
            ),
        };
        if parsed.is_some_and(election_core::session::is_unfinished) {
            start.push_str(&format!(" <a href=\"{base}/void\">Void</a>"));
        }
        if position.state == "elected" && election_open {
            start.push_str(&format!(" <a href=\"{base}/vacate\">Vacate</a>"));
        }
        if position.state == "top3_review"
            && let Some(session_id) = store.latest_closed_session(position.id).await?
        {
            start.push_str(&format!(
                " <a href=\"/operator/elections/{election_id}/sessions/{session_id}/top3\">\
                 Top-3 review</a>"
            ));
        }
        if matches!(position.state.as_str(), "s1_closed" | "s2_closed")
            && let Some(session_id) = store.latest_closed_session(position.id).await?
        {
            start.push_str(&format!(
                " <a href=\"/operator/elections/{election_id}/sessions/{session_id}/reconciliation\">\
                 Reconciliation</a>"
            ));
        }
        out.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>{r}</td><td>{}</td><td>{start}</td></tr>",
            escape_html(&position.title),
            escape_html(&position.scope_label),
            escape_html(&state_label(&position.state, &names)),
            position.nominee_count,
        ));
    }
    out.push_str("</tbody></table><h2>Recent audit events</h2><ul>");
    for entry in &audit {
        out.push_str(&format!(
            "<li>{} {} {}</li>",
            escape_html(&entry.at),
            escape_html(&entry.actor),
            escape_html(&entry.action)
        ));
    }
    out.push_str("</ul>");
    Ok(Some(out))
}

pub(crate) async fn page(
    State(controller): State<SessionController>,
    Path(election_id): Path<i64>,
) -> Response {
    match live_html(&controller, election_id).await {
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Ok(Some(body)) => web::page(
            "Operator console",
            &format!(
                "<h1>Operator console</h1><p><a href=\"{BACK}\">Elections</a> | \
                 <a href=\"/operator/elections/{election_id}/results\">Results</a> | \
                 <a href=\"/operator/audit\">Audit log</a> | \
                 <a href=\"/operator/startup\">Start-up checks</a></p>\
                 <div id=\"console-live\" hx-get=\"/operator/elections/{election_id}/console/live\" \
                 hx-trigger=\"every 2s\" hx-swap=\"innerHTML\">{body}</div>"
            ),
        )
        .into_response(),
        Err(error) => store_error_response(error, BACK),
    }
}

pub(crate) async fn live(
    State(controller): State<SessionController>,
    Path(election_id): Path<i64>,
) -> Response {
    match live_html(&controller, election_id).await {
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Ok(Some(body)) => Html(body).into_response(),
        Err(error) => store_error_response(error, BACK),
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
    async fn an_election_that_is_not_open_says_so_and_blocks_every_start() {
        let fixture = fixture(false).await;
        let (status, body) = fetch(&fixture, &console(&fixture)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("registration, not open"));
        assert_eq!(body.matches("election not open").count(), 3);
        assert!(body.contains("No session is running."));
        let (status, _) = fetch(&fixture, "/operator/elections/999/console").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn the_console_shows_states_r_turnout_and_start_reasons() {
        let fixture = fixture(true).await;
        let (_, body) = fetch(&fixture, &console(&fixture)).await;
        // R is fixed at opening: the one voter on the roll.
        assert!(body.contains("<td>ready</td><td>1</td><td>2</td>"));
        assert!(body.contains("Start-up checks incomplete"));
        assert_eq!(body.matches("start-up checks incomplete").count(), 2);
        assert!(body.contains("Elect unopposed"));
        assert!(body.contains("hx-trigger=\"every 2s\""));
        assert!(body.contains("blocks every other start"));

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
        assert!(live.contains("Position 0</strong>, Stage 1: Nomination"));
        assert!(live.contains("open, time left 1:30"));
        assert!(live.contains("<td>Stage 1: Nomination (open)</td>"));
        assert!(live.contains("Close now") && live.contains(">Extend</a>"));
        assert!(live.contains("/void\">Void</a>"));
        assert!(live.contains("another position is unfinished"));
        assert!(live.contains("Voters who have taken part: <strong>0</strong>"));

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
        assert!(live.contains("Voters who have taken part: <strong>1</strong>"));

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
