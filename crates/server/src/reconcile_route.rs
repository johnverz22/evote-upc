//! The reconciliation page of a closed session (`docs/implementation-tasks.md`
//! M7.2, decisions 8 and 13).
//!
//! `GET` is read-only: it shows R1 to R4 as they stand now, with their
//! numbers, and writes nothing. **Run again** records one `reconciliation`
//! audit entry. An R4 flag is acknowledged with a typed reason, and an
//! optional R5 note can be recorded after the event. No page here shows a
//! ballot, a ballot hash or a choice; R4 names voters only by roll id, as the
//! operator's review needs, and a voter id is never tied to a ballot.

use axum::{
    Form,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Redirect, Response},
};
use election_core::reconcile::{R1, R2, R3, R4, R4Reason};
use serde::Deserialize;
use store::SpoolState;

use crate::{AppState, escape_html, operator_error_response, require_reason, web};

/// The spool state R2 uses. The page only displays it (`rerun` false, nothing
/// is written); **Run again**, an acknowledgement and the tally re-run the
/// batch writer once first.
async fn spool_state(
    state: &AppState,
    session_id: i64,
    rerun: bool,
) -> Result<SpoolState, store::StoreError> {
    state.store.spool_state(session_id, rerun).await
}

/// The operator actor name recorded for these actions.
const ACTOR: &str = "operator";

fn href(election_id: i64, session_id: i64) -> String {
    format!("/operator/elections/{election_id}/sessions/{session_id}/reconciliation")
}

fn console_href(election_id: i64) -> String {
    format!("/operator/elections/{election_id}/console")
}

fn not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        web::page("Not found", "<h1>Not found</h1>"),
    )
        .into_response()
}

/// A session that belongs to this election, or the 404 to return.
async fn belongs(state: &AppState, election_id: i64, session_id: i64) -> Result<(), Response> {
    match state.store.session_election_id(session_id).await {
        Ok(Some(id)) if id == election_id => Ok(()),
        Ok(_) => Err(not_found()),
        Err(error) => Err(operator_error_response(error, &console_href(election_id))),
    }
}

fn r4_reason_text(reason: R4Reason) -> &'static str {
    match reason {
        R4Reason::NotOnRoll => "not on the frozen roll",
        R4Reason::OutOfScope => "outside the position's scope",
        R4Reason::NoActiveDevice => "never had an active device",
    }
}

/// `GET .../sessions/{session_id}/reconciliation`.
pub(crate) async fn page(
    State(state): State<AppState>,
    Path((election_id, session_id)): Path<(i64, i64)>,
) -> Response {
    if let Err(response) = belongs(&state, election_id, session_id).await {
        return response;
    }
    let back = console_href(election_id);
    let spool = match spool_state(&state, session_id, false).await {
        Ok(spool) => spool,
        Err(error) => return operator_error_response(error, &back),
    };
    let report = match state.store.reconciliation_report(session_id, spool).await {
        Ok(report) => report,
        Err(error) => return operator_error_response(error, &back),
    };
    let result = &report.result;
    let flags = result.audit_counts().1;
    let acknowledged = if flags > 0 {
        match state.store.r4_acknowledged(session_id, flags).await {
            Ok(value) => value,
            Err(error) => return operator_error_response(error, &back),
        }
    } else {
        false
    };
    let notes = match state.store.r5_notes(session_id).await {
        Ok(notes) => notes,
        Err(error) => return operator_error_response(error, &back),
    };

    let r1 = match result.r1 {
        R1::Pass => format!(
            "pass: {} receipts and {} ballots",
            report.participation, report.ballots
        ),
        R1::UnreceiptedBallots {
            participation,
            ballots,
        } => format!(
            "FAIL: {ballots} ballots but only {participation} receipts; {} ballots have no receipt",
            ballots - participation
        ),
        R1::MissingBallots {
            participation,
            ballots,
        } => format!(
            "FAIL: {participation} receipts but only {ballots} ballots; {} receipts have no ballot",
            participation - ballots
        ),
    };
    let r2 = match result.r2 {
        R2::Pass => "pass: the spool is empty".to_owned(),
        R2::Fail {
            segments_remaining,
            spooled_not_committed,
        } => format!(
            "FAIL: {segments_remaining} spool files remain and {spooled_not_committed} spooled \
             ballots are not committed"
        ),
    };
    let r3 = match &result.r3 {
        R3::Pass => {
            "pass: the ballots match the sealed root and the audit chain verifies".to_owned()
        }
        R3::NoRecordedRoot => "FAIL: the session was never sealed".to_owned(),
        R3::RootMismatch { .. } => {
            "FAIL: the ballots no longer match the root recorded when the session was sealed"
                .to_owned()
        }
        R3::ChainBroken(error) => format!("FAIL: the audit chain is broken ({error})"),
    };
    let r4 = match &result.r4 {
        R4::Pass => "pass: every participant was eligible".to_owned(),
        R4::Flagged(list) => {
            let mut items = String::new();
            for flag in list {
                items.push_str(&format!(
                    "<li>roll id {}: {}</li>",
                    flag.voter.0,
                    r4_reason_text(flag.reason)
                ));
            }
            format!(
                "FLAGGED: {} ({}). <ul>{items}</ul>",
                list.len(),
                if acknowledged {
                    "acknowledged"
                } else {
                    "needs a typed acknowledgement before publishing"
                }
            )
        }
    };

    let tally = if result.allows_tally() {
        "The tally may run."
    } else {
        "The tally is blocked: R1, R2 or R3 failed. Fix the cause, or void and re-run the position."
    };
    let publish = if result.allows_publish(acknowledged) {
        "Publishing is not blocked by reconciliation."
    } else {
        "Publishing is blocked until every check passes and any R4 flag is acknowledged."
    };

    let here = href(election_id, session_id);
    let mut body = format!(
        "<h1>Reconciliation</h1>\
         <table><tbody>\
         <tr><th>R1 receipts and ballots</th><td>{}</td></tr>\
         <tr><th>R2 spool drained</th><td>{}</td></tr>\
         <tr><th>R3 root and audit chain</th><td>{}</td></tr>\
         <tr><th>R4 eligibility</th><td>{r4}</td></tr>\
         </tbody></table>\
         <p>{tally} {publish}</p>\
         <form method=post action=\"{here}/run\"><button>Run again</button></form>",
        escape_html(&r1),
        escape_html(&r2),
        escape_html(&r3),
    );
    if flags > 0 && !acknowledged {
        body.push_str(&format!(
            "<h2>Acknowledge the R4 flags</h2>\
             <form method=post action=\"{here}/acknowledge\">\
             <label>Reason <input name=reason required></label>\
             <button>Acknowledge {flags} flagged</button></form>"
        ));
    }
    body.push_str(&format!(
        "<h2>R5 manual check</h2><p>R5 is checked by hand against the printed report. \
         An optional note can be recorded after the event.</p>\
         <form method=post action=\"{here}/note\">\
         <label>Note <input name=note maxlength={} required></label>\
         <button>Record note</button></form>",
        store::R5_NOTE_MAX_CHARS
    ));
    if !notes.is_empty() {
        body.push_str("<ul>");
        for note in &notes {
            body.push_str(&format!("<li>{}</li>", escape_html(note)));
        }
        body.push_str("</ul>");
    }
    body.push_str(&format!(
        "<p><a href=\"/operator/elections/{election_id}/sessions/{session_id}/tally\">Tally</a> \
         <a href=\"{back}\">Back to the console</a></p>"
    ));
    web::page("Reconciliation", &body).into_response()
}

/// `POST .../reconciliation/run`.
pub(crate) async fn run(
    State(state): State<AppState>,
    Path((election_id, session_id)): Path<(i64, i64)>,
) -> Response {
    if let Err(response) = belongs(&state, election_id, session_id).await {
        return response;
    }
    let spool = match spool_state(&state, session_id, true).await {
        Ok(spool) => spool,
        Err(error) => return operator_error_response(error, &console_href(election_id)),
    };
    match state.store.reconcile_session(session_id, spool).await {
        Ok(_) => Redirect::to(&href(election_id, session_id)).into_response(),
        Err(error) => operator_error_response(error, &console_href(election_id)),
    }
}

#[derive(Deserialize)]
pub(crate) struct AcknowledgeForm {
    reason: String,
}

/// `POST .../reconciliation/acknowledge`.
pub(crate) async fn acknowledge(
    State(state): State<AppState>,
    Path((election_id, session_id)): Path<(i64, i64)>,
    Form(form): Form<AcknowledgeForm>,
) -> Response {
    if let Err(response) = belongs(&state, election_id, session_id).await {
        return response;
    }
    let reason = match require_reason(&form.reason) {
        Ok(reason) => reason,
        Err(response) => return response,
    };
    let spool = match spool_state(&state, session_id, true).await {
        Ok(spool) => spool,
        Err(error) => return operator_error_response(error, &href(election_id, session_id)),
    };
    match state
        .store
        .acknowledge_r4(session_id, ACTOR, reason, spool)
        .await
    {
        Ok(_) => Redirect::to(&href(election_id, session_id)).into_response(),
        Err(error) => operator_error_response(error, &href(election_id, session_id)),
    }
}

#[derive(Deserialize)]
pub(crate) struct NoteForm {
    note: String,
}

/// `POST .../reconciliation/note`.
pub(crate) async fn note(
    State(state): State<AppState>,
    Path((election_id, session_id)): Path<(i64, i64)>,
    Form(form): Form<NoteForm>,
) -> Response {
    if let Err(response) = belongs(&state, election_id, session_id).await {
        return response;
    }
    match state
        .store
        .record_r5_note(session_id, ACTOR, &form.note)
        .await
    {
        Ok(()) => Redirect::to(&href(election_id, session_id)).into_response(),
        Err(error) => operator_error_response(error, &href(election_id, session_id)),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use election_core::session::Stage;
    use sqlx::ConnectOptions;
    use tower::ServiceExt;

    use crate::console::tests::{Fixture, fetch, fixture};
    use crate::keys::parse_public_key_hex;

    fn fixture_pub(name: &str) -> [u8; 32] {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name);
        parse_public_key_hex(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    /// An open election with the first position's session closed. The close
    /// sequence has sealed it and run R1 to R4 once (M7.2); nobody voted, so
    /// all four pass.
    async fn closed_session() -> (Fixture, i64) {
        let f = fixture(false).await;
        f.store
            .import_election_public_key(f.election, &fixture_pub("election.pub"))
            .await
            .unwrap();
        f.store
            .import_signing_public_key(f.election, &fixture_pub("signing.pub"))
            .await
            .unwrap();
        crate::test_fixtures::enroll_unenrolled(&f.store, f.election).await;
        f.store.open_election(f.election, "start").await.unwrap();
        f.pass_gate().await;
        let started = f
            .controller
            .start(f.positions[0], Stage::One, 60)
            .await
            .unwrap();
        let session = started.session_id;
        f.controller.close_now(session).await.unwrap();
        f.controller.tick().await.unwrap();
        (f, session)
    }

    fn uri(f: &Fixture, session: i64, tail: &str) -> String {
        format!(
            "/operator/elections/{}/sessions/{session}/reconciliation{tail}",
            f.election
        )
    }

    async fn entries(f: &Fixture, action: &str) -> Vec<String> {
        f.store
            .audit_entries()
            .await
            .unwrap()
            .into_iter()
            .filter(|e| e.action == action)
            .map(|e| e.detail)
            .collect()
    }

    #[tokio::test]
    async fn the_page_needs_the_operator_session() {
        let (f, session) = closed_session().await;
        let target = uri(&f, session, "");
        let response = f
            .app
            .clone()
            .oneshot(Request::get(&target).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        for tail in ["/run", "/acknowledge", "/note"] {
            let response = f
                .app
                .clone()
                .oneshot(
                    Request::post(uri(&f, session, tail))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_ne!(response.status(), StatusCode::OK, "{tail}");
            assert!(entries(&f, "r4_acknowledged").await.is_empty());
        }
    }

    #[tokio::test]
    async fn viewing_the_page_shows_the_four_results_and_writes_nothing() {
        let (f, session) = closed_session().await;
        let before = entries(&f, "reconciliation").await.len();
        let audit_before = f.store.verify_audit_chain().await.unwrap();
        let (status, body) = fetch(&f, &uri(&f, session, "")).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("R1 receipts and ballots"), "{body}");
        assert!(body.contains("pass: 0 receipts and 0 ballots"), "{body}");
        assert!(body.contains("pass: the spool is empty"));
        assert!(body.contains("pass: every participant was eligible"));
        assert!(body.contains("The tally may run."));
        assert!(body.contains("Publishing is not blocked"));
        assert!(!body.contains("Acknowledge the R4 flags"));
        assert_eq!(entries(&f, "reconciliation").await.len(), before);
        assert_eq!(f.store.verify_audit_chain().await.unwrap(), audit_before);
    }

    #[tokio::test]
    async fn run_again_leaves_exactly_one_entry_per_press_and_returns_to_the_page() {
        let (f, session) = closed_session().await;
        let base = entries(&f, "reconciliation").await.len();
        assert_eq!(base, 1, "the close sequence ran the checks once");
        for expected in base + 1..=base + 2 {
            let (status, location, _) = f.post(&uri(&f, session, "/run"), "").await;
            assert_eq!(status, StatusCode::SEE_OTHER);
            assert_eq!(location, uri(&f, session, ""));
            assert_eq!(entries(&f, "reconciliation").await.len(), expected);
        }
        let detail = entries(&f, "reconciliation").await.pop().unwrap();
        assert!(
            detail.contains("r1=pass") && detail.contains("r3=pass"),
            "{detail}"
        );
    }

    #[tokio::test]
    async fn an_extra_ballot_fails_r1_and_r3_and_the_page_says_the_tally_is_blocked() {
        let (f, session) = closed_session().await;
        let mut conn = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(f._dir.path().join(store::BALLOTS_DB))
            .connect()
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO ballots (id, position_session_id, sealed_payload, inclusion_hash)
             VALUES (?, ?, x'01', ?)",
        )
        .bind([7_u8; 16].as_slice())
        .bind(session)
        .bind([7_u8; 32].as_slice())
        .execute(&mut conn)
        .await
        .unwrap();
        let (_, body) = fetch(&f, &uri(&f, session, "")).await;
        assert!(
            body.contains("FAIL: 1 ballots but only 0 receipts"),
            "{body}"
        );
        assert!(body.contains("FAIL: the ballots no longer match"), "{body}");
        assert!(body.contains("The tally is blocked"));
        assert!(body.contains("Publishing is blocked"));
    }

    #[tokio::test]
    async fn closing_seals_the_session_and_runs_the_checks_once() {
        let (f, session) = closed_session().await;
        assert_eq!(
            entries(&f, "ballots_sealed").await.len(),
            1,
            "sealed at close"
        );
        let runs = entries(&f, "reconciliation").await;
        assert_eq!(runs.len(), 1);
        assert!(runs[0].starts_with(&format!("session={session}; r1=pass; r2=pass; r3=pass")));
        assert!(
            f.store
                .recorded_sealed_root(session)
                .await
                .unwrap()
                .is_some()
        );
    }

    #[tokio::test]
    async fn nothing_flagged_means_nothing_to_acknowledge() {
        let (f, session) = closed_session().await;
        let (status, _, _) = f
            .post(&uri(&f, session, "/acknowledge"), "reason=looks+fine")
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _, _) = f.post(&uri(&f, session, "/acknowledge"), "reason=").await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(entries(&f, "r4_acknowledged").await.is_empty());
    }

    #[tokio::test]
    async fn an_r5_note_is_recorded_shown_escaped_and_bounded() {
        let (f, session) = closed_session().await;
        let (status, location, _) = f
            .post(
                &uri(&f, session, "/note"),
                "note=count+matched+%3Cb%3Ethe+report%3C%2Fb%3E",
            )
            .await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert_eq!(location, uri(&f, session, ""));
        let (_, body) = fetch(&f, &uri(&f, session, "")).await;
        assert!(
            body.contains("count matched &lt;b&gt;the report&lt;/b&gt;"),
            "{body}"
        );
        assert!(!body.contains("<b>the report"));

        let (status, _, _) = f.post(&uri(&f, session, "/note"), "note=").await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let long = "x".repeat(store::R5_NOTE_MAX_CHARS + 1);
        let (status, _, _) = f
            .post(&uri(&f, session, "/note"), &format!("note={long}"))
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(entries(&f, "r5_recorded").await.len(), 1);
    }

    #[tokio::test]
    async fn a_session_of_another_election_or_an_unknown_one_is_not_found() {
        let (f, session) = closed_session().await;
        let other = format!(
            "/operator/elections/{}/sessions/{session}/reconciliation",
            f.election + 1
        );
        let unknown = uri(&f, session + 50, "");
        for target in [other, unknown] {
            let (status, _) = fetch(&f, &target).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{target}");
        }
        let before = entries(&f, "reconciliation").await.len();
        let (status, _, _) = f.post(&uri(&f, session + 50, "/run"), "").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(entries(&f, "reconciliation").await.len(), before);
    }

    #[tokio::test]
    async fn the_console_links_a_closed_position_to_its_reconciliation() {
        let (f, session) = closed_session().await;
        let (_, body) = fetch(&f, &crate::console::tests::console(&f)).await;
        assert!(body.contains(&uri(&f, session, "")), "{body}");
        assert!(body.contains("Reconciliation</a>"));
    }
}
