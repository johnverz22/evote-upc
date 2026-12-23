//! The start-up checks that need a person, and the gate they put on session
//! starts (`docs/implementation-tasks.md` M5, decisions 10 and 11).

use std::sync::Mutex;

use axum::{
    Extension,
    extract::State,
    http::StatusCode,
    response::{Html, IntoResponse, Redirect, Response},
};
use election_core::utc;
use maud::html;
use store::{StartupReport, Store, StoreError};

use crate::clock::WallClock;
use crate::controller::{ControllerError, SessionController};
use crate::session::AuthenticatedOperator;
use crate::{operator_error_response, operator_message_response, ui};

const PAGE: &str = "/operator/startup";

/// Why sessions may not start or resume.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum GateRefusal {
    #[error("the server clock is earlier than the last audit entry")]
    ClockBehind,
    #[error("the operator has not confirmed the clock since the server started")]
    ClockUnconfirmed,
}

/// The checks as they stand at one moment.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StartupStatus {
    /// `None` when the process-start checks were not run, as in most tests.
    pub report: Option<StartupReport>,
    pub now_utc: String,
    pub last_audit_at: Option<String>,
    pub clock_ok: bool,
    pub clock_confirmed: bool,
}

impl StartupStatus {
    /// The first thing that still blocks a session, if any.
    #[must_use]
    pub fn blocker(&self) -> Option<GateRefusal> {
        if !self.clock_ok {
            Some(GateRefusal::ClockBehind)
        } else if !self.clock_confirmed {
            Some(GateRefusal::ClockUnconfirmed)
        } else {
            None
        }
    }
}

#[derive(Default)]
struct Answers {
    clock_confirmed: bool,
}

/// Held in memory only, so every process start begins closed.
pub(crate) struct StartupGate {
    report: Option<StartupReport>,
    answers: Mutex<Answers>,
}

impl StartupGate {
    pub(crate) fn new(report: Option<StartupReport>) -> Self {
        Self {
            report,
            answers: Mutex::new(Answers::default()),
        }
    }

    pub(crate) fn set_confirmed(&self) {
        self.answers
            .lock()
            .expect("gate lock poisoned")
            .clock_confirmed = true;
    }

    pub(crate) async fn status(
        &self,
        store: &Store,
        wall: &dyn WallClock,
    ) -> Result<StartupStatus, StoreError> {
        let last_audit_at = store.last_audit_time().await?;
        let now_utc = utc::format_unix_ms(wall.unix_ms());
        // Both are fixed-width UTC text, so text order is time order.
        let clock_ok = last_audit_at.as_ref().is_none_or(|last| now_utc >= *last);
        let answers = self.answers.lock().expect("gate lock poisoned");
        Ok(StartupStatus {
            report: self.report,
            now_utc,
            last_audit_at,
            clock_ok,
            clock_confirmed: answers.clock_confirmed,
        })
    }
}

fn render(status: &StartupStatus) -> Html<String> {
    let (integrity, chain) = match status.report {
        Some(report) => (
            "passed at server start".to_owned(),
            format!("passed at server start ({} entries)", report.audit_entries),
        ),
        None => ("not recorded".to_owned(), "not recorded".to_owned()),
    };
    let clock = match (status.clock_ok, status.clock_confirmed) {
        (false, _) => "failed: earlier than the last audit entry",
        (true, false) => "waiting for confirmation",
        (true, true) => "confirmed",
    };
    let (tone, gate) = status.blocker().map_or_else(
        || (ui::Tone::Success, "Sessions may start.".to_owned()),
        |refusal| (ui::Tone::Error, format!("Sessions are blocked: {refusal}.")),
    );
    let last_audit = status.last_audit_at.as_deref().unwrap_or("none");
    let body = html! {
        (ui::alert(tone, &gate))
        (ui::card(None, ui::definition_list(&[
            ("Database integrity", html! { (integrity) }),
            ("Audit chain", html! { (chain) }),
            ("Clock", html! { (clock) }),
            ("Server time (UTC)", html! { strong { (status.now_utc) } }),
            ("Last audit entry (UTC)", html! { (last_audit) }),
        ])))
        @if status.clock_ok && !status.clock_confirmed {
            form method="post" action={ (PAGE) "/confirm" } {
                (ui::button("Time is correct", ui::ButtonKind::Primary))
            }
        }
    };
    ui::operator_shell(
        ui::Shell::new("Start-up checks", ui::Section::Startup),
        body,
    )
}

fn respond(result: Result<(), ControllerError>) -> Response {
    match result {
        Ok(()) => Redirect::to(PAGE).into_response(),
        Err(ControllerError::Store(error)) => operator_error_response(error, PAGE),
        Err(error) => operator_message_response(StatusCode::CONFLICT, &error.to_string(), PAGE),
    }
}

pub(crate) async fn page(State(controller): State<SessionController>) -> Response {
    match controller.startup_status().await {
        Ok(status) => render(&status).into_response(),
        Err(error) => operator_error_response(error, "/operator/elections"),
    }
}

pub(crate) async fn confirm(
    State(controller): State<SessionController>,
    Extension(operator): Extension<AuthenticatedOperator>,
) -> Response {
    respond(controller.confirm_clock(&operator.username).await)
}

#[cfg(test)]
mod tests {
    use axum::{
        body::Body,
        http::{Request, StatusCode, header},
    };
    use tower::ServiceExt;

    use super::*;
    use crate::clock::Clocks;
    use crate::{app_with_controller, operator};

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

    fn post(uri: &str, cookies: &str, body: String) -> Request<Body> {
        Request::post(uri)
            .header(header::COOKIE, cookies)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(body))
            .unwrap()
    }

    #[tokio::test]
    async fn operator_confirms_the_clock() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        let account = operator::NewOperator::generate("admin", "correct horse battery").unwrap();
        store
            .create_operator(&account.username, &account.password_hash)
            .await
            .unwrap();
        let (clocks, _) = Clocks::manual();
        let controller = SessionController::new(store, clocks);
        let app = app_with_controller(controller.clone());

        let anonymous = app
            .clone()
            .oneshot(Request::get(PAGE).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(anonymous.status(), StatusCode::SEE_OTHER);

        let login = app
            .clone()
            .oneshot(Request::get("/operator/login").body(Body::empty()).unwrap())
            .await
            .unwrap();
        let csrf = cookie_pair(&login, "evote_csrf");
        let token = csrf.split_once('=').unwrap().1.to_owned();
        let signed_in = app
            .clone()
            .oneshot(post(
                "/operator/login",
                &csrf,
                format!("csrf={token}&username=admin&password=correct%20horse%20battery"),
            ))
            .await
            .unwrap();
        let cookies = format!("{csrf}; {}", cookie_pair(&signed_in, "evote_session"));

        let page = app
            .clone()
            .oneshot(
                Request::get(PAGE)
                    .header(header::COOKIE, &cookies)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(page.status(), StatusCode::OK);
        let body = axum::body::to_bytes(page.into_body(), 1024 * 64)
            .await
            .unwrap();
        let body = String::from_utf8_lossy(&body);
        assert!(body.contains("Time is correct"));
        assert!(!body.contains("Backup"));

        let without_csrf = app
            .clone()
            .oneshot(post(&format!("{PAGE}/confirm"), &cookies, String::new()))
            .await
            .unwrap();
        assert_eq!(without_csrf.status(), StatusCode::FORBIDDEN);

        let confirmed = app
            .clone()
            .oneshot(post(
                &format!("{PAGE}/confirm"),
                &cookies,
                format!("csrf={token}"),
            ))
            .await
            .unwrap();
        assert_eq!(confirmed.status(), StatusCode::SEE_OTHER);
        let removed = app
            .clone()
            .oneshot(post(
                &format!("{PAGE}/backup-override"),
                &cookies,
                format!("csrf={token}&reason=rehearsal"),
            ))
            .await
            .unwrap();
        assert_eq!(removed.status(), StatusCode::NOT_FOUND);
        assert_eq!(controller.startup_status().await.unwrap().blocker(), None);
    }
}
