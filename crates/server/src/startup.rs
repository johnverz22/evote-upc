//! The start-up checks that need a person, and the gate they put on session
//! starts (`docs/implementation-tasks.md` M5, decisions 10 and 11).

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use axum::{
    Extension, Form,
    extract::State,
    http::StatusCode,
    response::{Html, IntoResponse, Redirect, Response},
};
use election_core::utc;
use serde::Deserialize;
use store::{StartupReport, Store, StoreError};

use crate::clock::WallClock;
use crate::controller::{ControllerError, SessionController};
use crate::session::AuthenticatedOperator;
use crate::{escape_html, store_error_response, web};

const PAGE: &str = "/operator/startup";

/// Why sessions may not start or resume.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum GateRefusal {
    #[error("the server clock is earlier than the last audit entry")]
    ClockBehind,
    #[error("the operator has not confirmed the clock since the server started")]
    ClockUnconfirmed,
    #[error("backup media is missing")]
    BackupMissing,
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
    pub backup_present: bool,
    pub backup_override: Option<String>,
}

impl StartupStatus {
    /// The first thing that still blocks a session, if any.
    #[must_use]
    pub fn blocker(&self) -> Option<GateRefusal> {
        if !self.clock_ok {
            Some(GateRefusal::ClockBehind)
        } else if !self.clock_confirmed {
            Some(GateRefusal::ClockUnconfirmed)
        } else if !self.backup_present && self.backup_override.is_none() {
            Some(GateRefusal::BackupMissing)
        } else {
            None
        }
    }
}

#[derive(Default)]
struct Answers {
    clock_confirmed: bool,
    backup_override: Option<String>,
    /// Set by a failed session backup, cleared by the next success (M7.7-D).
    /// While set the backup directory counts as missing, so only the typed
    /// override gets a session started.
    backup_failed: bool,
}

/// Held in memory only, so every process start begins closed.
pub(crate) struct StartupGate {
    backup_dir: Option<PathBuf>,
    report: Option<StartupReport>,
    answers: Mutex<Answers>,
}

impl StartupGate {
    pub(crate) fn new(backup_dir: Option<PathBuf>, report: Option<StartupReport>) -> Self {
        Self {
            backup_dir,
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

    pub(crate) fn set_override(&self, reason: &str) {
        self.answers
            .lock()
            .expect("gate lock poisoned")
            .backup_override = Some(reason.to_owned());
    }

    /// A session backup failed: the directory no longer counts as present.
    pub(crate) fn note_backup_failure(&self) {
        self.answers
            .lock()
            .expect("gate lock poisoned")
            .backup_failed = true;
    }

    /// A session backup succeeded: clear a previous failure.
    pub(crate) fn note_backup_success(&self) {
        self.answers
            .lock()
            .expect("gate lock poisoned")
            .backup_failed = false;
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
        let writable = self.backup_dir.as_deref().is_some_and(is_writable_dir);
        let answers = self.answers.lock().expect("gate lock poisoned");
        let backup_present = writable && !answers.backup_failed;
        Ok(StartupStatus {
            report: self.report,
            now_utc,
            last_audit_at,
            clock_ok,
            clock_confirmed: answers.clock_confirmed,
            backup_present,
            backup_override: answers.backup_override.clone(),
        })
    }
}

/// Whether a probe file can be written to and removed from `dir`.
fn is_writable_dir(dir: &Path) -> bool {
    let probe = dir.join(format!(".evote-probe-{}", web::new_token()));
    let written = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .and_then(|mut file| {
            file.write_all(b"probe")?;
            file.sync_all()
        });
    let removed = std::fs::remove_file(&probe);
    written.is_ok() && removed.is_ok()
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
    let backup = match (status.backup_present, &status.backup_override) {
        (true, _) => "present".to_owned(),
        (false, Some(reason)) => format!("missing, overridden: {}", escape_html(reason)),
        (false, None) => "missing".to_owned(),
    };
    let gate = status.blocker().map_or_else(
        || "Sessions may start.".to_owned(),
        |refusal| format!("Sessions are blocked: {refusal}."),
    );
    let confirm = if status.clock_ok && !status.clock_confirmed {
        format!(
            "<form method=post action=\"{PAGE}/confirm\"><button>Time is correct</button></form>"
        )
    } else {
        String::new()
    };
    let override_form = if !status.backup_present && status.backup_override.is_none() {
        format!(
            "<form method=post action=\"{PAGE}/backup-override\">\
             <label>Reason to continue without backup media <input name=reason required></label>\
             <button>Override</button></form>"
        )
    } else {
        String::new()
    };
    web::page(
        "Start-up checks",
        &format!(
            "<h1>Start-up checks</h1><p><a href=\"/operator/elections\">Elections</a></p>\
             <p role=status>{gate}</p><ul>\
             <li>Database integrity: {integrity}</li>\
             <li>Audit chain: {chain}</li>\
             <li>Clock: {clock}</li>\
             <li>Backup media: {backup}</li></ul>\
             <p>Server time (UTC): <strong>{}</strong></p>\
             <p>Last audit entry (UTC): {}</p>{confirm}{override_form}",
            escape_html(&status.now_utc),
            escape_html(status.last_audit_at.as_deref().unwrap_or("none")),
        ),
    )
}

fn respond(result: Result<(), ControllerError>) -> Response {
    match result {
        Ok(()) => Redirect::to(PAGE).into_response(),
        Err(ControllerError::Store(error)) => store_error_response(error, PAGE),
        Err(error) => (
            StatusCode::CONFLICT,
            Html(format!(
                "<p>{}</p><a href=\"{PAGE}\">Back</a>",
                escape_html(&error.to_string())
            )),
        )
            .into_response(),
    }
}

pub(crate) async fn page(State(controller): State<SessionController>) -> Response {
    match controller.startup_status().await {
        Ok(status) => render(&status).into_response(),
        Err(error) => store_error_response(error, "/operator/elections"),
    }
}

pub(crate) async fn confirm(
    State(controller): State<SessionController>,
    Extension(operator): Extension<AuthenticatedOperator>,
) -> Response {
    respond(controller.confirm_clock(&operator.username).await)
}

#[derive(Deserialize)]
pub(crate) struct OverrideForm {
    reason: String,
}

pub(crate) async fn backup_override(
    State(controller): State<SessionController>,
    Extension(operator): Extension<AuthenticatedOperator>,
    Form(form): Form<OverrideForm>,
) -> Response {
    respond(
        controller
            .override_backup(&operator.username, &form.reason)
            .await,
    )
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
    async fn operator_confirms_the_clock_and_overrides_backup() {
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
        assert!(body.contains("Backup media: missing"));

        let without_csrf = app
            .clone()
            .oneshot(post(&format!("{PAGE}/confirm"), &cookies, String::new()))
            .await
            .unwrap();
        assert_eq!(without_csrf.status(), StatusCode::FORBIDDEN);

        for (path, body) in [
            ("confirm", format!("csrf={token}")),
            ("backup-override", format!("csrf={token}&reason=rehearsal")),
        ] {
            let response = app
                .clone()
                .oneshot(post(&format!("{PAGE}/{path}"), &cookies, body))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::SEE_OTHER, "{path}");
        }
        assert_eq!(controller.startup_status().await.unwrap().blocker(), None);
    }
}
