//! The operator's tally action (`docs/implementation-tasks.md` M7.1,
//! decisions 2 and 3).
//!
//! `GET` shows the stored tally of a closed session (unpublished counts, for
//! the operator only) or the passphrase form; `POST` runs
//! [`crate::tally::run_tally`]. Both answer only a loopback peer: the app is
//! plain HTTP until M8.6, and a key passphrase must not cross the LAN in the
//! clear, so the operator uses a browser on the server machine. A request
//! with no peer address is refused too (fail closed).
//!
//! The handler holds the passphrase only in a `Zeroizing` string, passes it to
//! `run_tally` and shows nothing but the fixed text of a [`TallyError`]. No
//! log line, audit entry, cookie or response carries it.

use std::net::SocketAddr;

use axum::{
    Form,
    extract::{ConnectInfo, FromRequestParts, Path, State},
    http::{StatusCode, header, request::Parts},
    response::{IntoResponse, Redirect, Response},
};
use election_core::reconcile::{R1, R2, R3};
use maud::html;
use serde::Deserialize;
use zeroize::Zeroizing;

use crate::keys::KeyLoadError;
use crate::results::PublicResult;
use crate::tally::{TallyError, TallyOutcome, run_tally};
use crate::{AppState, operator_error_response, operator_message_response, ui};
use store::{PublishedResult, StoredTally};

/// Passes only a request whose peer address is a loopback address.
///
/// `X-Forwarded-For` is ignored, as everywhere else (M4). When Caddy fronts
/// the app (M8.6) every request will look local, so that milestone must
/// replace this guard with a bind-address or Unix-socket rule before the
/// proxy goes in.
pub(crate) struct LoopbackPeer;

impl<S> FromRequestParts<S> for LoopbackPeer
where
    S: Send + Sync,
{
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let local = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .is_some_and(|ConnectInfo(peer)| peer.ip().to_canonical().is_loopback());
        if local {
            Ok(Self)
        } else {
            let body = html! {
                (ui::alert(
                    ui::Tone::Error,
                    "Opening the ballots is only possible from a browser on the server machine \
                     itself, because the passphrase must not cross the network.",
                ))
            };
            Err((
                StatusCode::FORBIDDEN,
                ui::operator_shell(ui::Shell::new("Tally", ui::Section::Elections), body),
            )
                .into_response())
        }
    }
}

/// The stored counts of an unpublished tally as a [`PublicResult`], so the
/// operator page shows the same named, sorted table the public page will.
/// `None` when the session facts or counts cannot be read.
async fn tally_results(
    state: &AppState,
    election_name: &str,
    election_id: i64,
    session_id: i64,
    tally: &StoredTally,
) -> Option<PublicResult> {
    let facts = state.store.session_facts(session_id).await.ok()?;
    let positions = state.store.positions(election_id).await.ok()?;
    let position = positions.iter().find(|p| p.id == facts.position_id)?;
    let nominees = state.store.nominees(facts.position_id).await.ok()?;
    let published = PublishedResult {
        session_id,
        position_id: facts.position_id,
        election_id,
        election_name: election_name.to_owned(),
        position_title: position.title.clone(),
        stage: facts.stage,
        counts_json: tally.counts_json.clone(),
        merkle_root: tally.merkle_root.clone(),
        published_at: String::new(),
        nominees: nominees
            .into_iter()
            .map(|n| (n.id, n.display_name))
            .collect(),
        winner: None,
    };
    let mut view = PublicResult::from_published(&published)?;
    view.registered = facts.registered_count;
    Some(view)
}

fn tally_href(election_id: i64, session_id: i64) -> String {
    format!("/operator/elections/{election_id}/sessions/{session_id}/tally")
}

fn console_href(election_id: i64) -> String {
    format!("/operator/elections/{election_id}/console")
}

fn word(pass: bool) -> &'static str {
    if pass { "pass" } else { "FAIL" }
}

/// `GET .../sessions/{session_id}/tally`.
pub(crate) async fn tally_page(
    _peer: LoopbackPeer,
    State(state): State<AppState>,
    Path((election_id, session_id)): Path<(i64, i64)>,
) -> Response {
    let back = console_href(election_id);
    let election = match state.store.elections().await {
        Ok(rows) => rows.into_iter().find(|e| e.id == election_id),
        Err(error) => return operator_error_response(error, &back),
    };
    let Some(election) = election else {
        return operator_message_response(
            StatusCode::NOT_FOUND,
            "Not found.",
            "/operator/elections",
        );
    };
    let stored = match state.store.stored_tally(session_id).await {
        Ok(stored) => stored,
        Err(error) => return operator_error_response(error, &back),
    };
    let body = if let Some(tally) = stored {
        let (badge, status) = if tally.published {
            (
                ui::status_badge("Published", ui::Tone::Success),
                "published",
            )
        } else {
            (
                ui::status_badge("Not published", ui::Tone::Warn),
                "not published yet; only the operator sees these counts",
            )
        };
        let publish_action =
            format!("/operator/elections/{election_id}/sessions/{session_id}/publish");
        // Names for stored counts, using the same card as public results.
        let results = tally_results(&state, &election.name, election_id, session_id, &tally).await;
        let counts_markup = match results {
            Some(view) => maud::html! {
                (maud::PreEscaped(crate::results::result_html(&view)))
            },
            None => maud::html! {
                (ui::alert(
                    ui::Tone::Error,
                    "The named result cannot be shown because the session details are unavailable.",
                ))
            },
        };
        html! {
            (ui::card(None, html! {
                p { (badge) " This session has been tallied (" (status) ")." }
                p { "Counts by candidate, most votes first:" }
                (counts_markup)
                    (ui::definition_list(&[
                    ("Merkle root", html! { code { (tally.merkle_root) } }),
                ]))
            }))
            @if !tally.published {
                form method="post" action=(publish_action) {
                    (ui::button("Show result", ui::ButtonKind::Primary))
                }
            }
            p { (ui::link_button("Back to the console", &back)) }
        }
    } else if state.tally.key_dir.is_none() {
        html! {
            (ui::alert(
                ui::Tone::Warn,
                "The server was started without EVOTE_KEY_DIR, so no key stick is mounted. \
                 Restart it with the stick's directory to count.",
            ))
            p { (ui::link_button("Back to the console", &back)) }
        }
    } else {
        ui::card(
            Some("Count the ballots"),
            html! {
                p {
                    "Open the ballots of this closed session and count them. Insert the key \
                     stick, then type its passphrase. The key stays in memory only for the count \
                     and is dropped at once. Five wrong passphrases lock this form for fifteen \
                     minutes."
                }
                form method="post" action=(tally_href(election_id, session_id)) {
                    (ui::field(ui::Field {
                        label: "Key passphrase",
                        name: "passphrase",
                        kind: "password",
                        autocomplete: Some("off"),
                        required: true,
                        ..ui::Field::default()
                    }))
                    div.actions {
                        (ui::link_button("Cancel", &back))
                        " "
                        (ui::button("Count the ballots", ui::ButtonKind::Primary))
                    }
                }
            },
        )
    };
    let crumbs = [("Console", back.as_str())];
    let mut shell = ui::Shell::for_election("Tally", &election, ui::Tab::Results);
    shell.breadcrumbs = &crumbs;
    ui::operator_shell(shell, body).into_response()
}

/// The passphrase form. No `Debug`, so it cannot be printed by accident.
#[derive(Deserialize)]
pub(crate) struct TallyForm {
    passphrase: String,
}

/// `POST .../sessions/{session_id}/tally`.
pub(crate) async fn tally_submit(
    _peer: LoopbackPeer,
    State(state): State<AppState>,
    Path((election_id, session_id)): Path<(i64, i64)>,
    Form(form): Form<TallyForm>,
) -> Response {
    let passphrase = Zeroizing::new(form.passphrase);
    let back = tally_href(election_id, session_id);
    if passphrase.is_empty() {
        return refusal(StatusCode::BAD_REQUEST, "Type the key passphrase.", &back);
    }
    let Some(key_dir) = state.tally.key_dir.clone() else {
        return refusal(
            StatusCode::CONFLICT,
            "The server was started without EVOTE_KEY_DIR, so no key stick is mounted.",
            &back,
        );
    };
    let result = run_tally(
        &state.store,
        &state.key_limiter,
        key_dir,
        passphrase,
        session_id,
        state.tally.binary_hash.clone(),
    )
    .await;
    match result {
        Ok(TallyOutcome::Computed(tally) | TallyOutcome::Existing(tally)) => {
            if !tally.published {
                match crate::publish::release(&state, session_id, "released after count").await {
                    Ok(()) => {}
                    Err(crate::publish::PublishError::TieDecisionNeeded) => {
                        return Redirect::to(&format!(
                            "/operator/elections/{election_id}/sessions/{session_id}/tie"
                        ))
                        .into_response();
                    }
                    Err(crate::publish::PublishError::NothingToRank) => {
                        return operator_message_response(
                            StatusCode::CONFLICT,
                            "No votes to rank. Void and run again.",
                            &console_href(election_id),
                        );
                    }
                    Err(crate::publish::PublishError::Blocked(_)) => {
                        return Redirect::to(&format!(
                            "/operator/elections/{election_id}/sessions/{session_id}/reconciliation"
                        ))
                        .into_response();
                    }
                    Err(error) => {
                        return operator_message_response(
                            StatusCode::CONFLICT,
                            &error.to_string(),
                            &console_href(election_id),
                        );
                    }
                }
            }
            Redirect::to(&console_href(election_id)).into_response()
        }
        Err(error) => error_response(error, election_id, session_id),
    }
}

fn refusal(status: StatusCode, message: &str, back: &str) -> Response {
    operator_message_response(status, message, back)
}

/// One clear reason for a refused tally. The text is the fixed `Display` of
/// the error, which never carries a passphrase, a key or a ballot.
fn error_response(error: TallyError, election_id: i64, session_id: i64) -> Response {
    let back = tally_href(election_id, session_id);
    let message = error.to_string();
    match error {
        TallyError::Store(store_error) => {
            operator_error_response(store_error, &console_href(election_id))
        }
        TallyError::Locked(wait) => {
            let mut response = refusal(StatusCode::TOO_MANY_REQUESTS, &message, &back);
            let seconds = wait.as_secs().saturating_add(1);
            if let Ok(value) = seconds.to_string().parse() {
                response.headers_mut().insert(header::RETRY_AFTER, value);
            }
            response
        }
        TallyError::NotReconciled(result) => {
            let detail = format!(
                "{message}. R1 {}, R2 {}, R3 {}. Fix the cause, or void and re-run the position.",
                word(result.r1 == R1::Pass),
                word(result.r2 == R2::Pass),
                word(result.r3 == R3::Pass),
            );
            refusal(StatusCode::CONFLICT, &detail, &console_href(election_id))
        }
        TallyError::Key(KeyLoadError::Decrypt) => refusal(StatusCode::FORBIDDEN, &message, &back),
        TallyError::TaskFailed => refusal(StatusCode::INTERNAL_SERVER_ERROR, &message, &back),
        _ => refusal(StatusCode::CONFLICT, &message, &back),
    }
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use axum::{
        Router,
        body::Body,
        extract::ConnectInfo,
        http::{Request, StatusCode, header},
    };
    use election_core::session::Stage;
    use sqlx::ConnectOptions;
    use tower::ServiceExt;

    use crate::console::tests::{Fixture, fixture};
    use crate::keys::parse_public_key_hex;
    use crate::tally::TallyConfig;

    const PASSPHRASE: &str = "test-invented-passphrase";
    const WRONG: &str = "wrong-invented-passphrase";

    fn key_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
    }

    fn fixture_pub(name: &str) -> [u8; 32] {
        parse_public_key_hex(&std::fs::read_to_string(key_dir().join(name)).unwrap()).unwrap()
    }

    fn peer(address: [u8; 4]) -> ConnectInfo<SocketAddr> {
        ConnectInfo(SocketAddr::from((address, 50_000)))
    }

    /// A closed (and, unless `sealed` is false, sealed) session whose election
    /// uses the fixture key pair, served by a router that knows the key stick.
    struct Setup {
        f: Fixture,
        app: Router,
        cookies: String,
        csrf: String,
        session: i64,
        uri: String,
    }

    async fn setup(close: bool, sealed: bool, key_dir: Option<PathBuf>) -> Setup {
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
        if close {
            f.controller.close_now(session).await.unwrap();
            f.controller.tick().await.unwrap();
            if sealed {
                f.store.seal_session_ballots(session).await.unwrap();
            }
        }

        let mut state = crate::AppState::new(f.controller.clone());
        state.tally = Arc::new(TallyConfig {
            key_dir,
            binary_hash: "b1".repeat(32),
        });
        let app = crate::router(state);
        let login = app
            .clone()
            .oneshot(Request::get("/operator/login").body(Body::empty()).unwrap())
            .await
            .unwrap();
        let csrf = cookie(&login, "evote_csrf");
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
        let cookies = format!("{csrf}; {}", cookie(&signed_in, "evote_session"));
        let uri = format!(
            "/operator/elections/{}/sessions/{session}/tally",
            f.election
        );
        Setup {
            f,
            app,
            cookies,
            csrf: token,
            session,
            uri,
        }
    }

    fn cookie(response: &axum::response::Response, name: &str) -> String {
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

    impl Setup {
        async fn send(
            &self,
            request: Request<Body>,
        ) -> (StatusCode, Option<String>, Option<String>, String) {
            let response = self.app.clone().oneshot(request).await.unwrap();
            let status = response.status();
            let header_text = |name| {
                response
                    .headers()
                    .get(name)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned)
            };
            let location = header_text(header::LOCATION);
            let retry = header_text(header::RETRY_AFTER);
            let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
                .await
                .unwrap();
            (
                status,
                location,
                retry,
                String::from_utf8_lossy(&bytes).into_owned(),
            )
        }

        async fn post_from(
            &self,
            from: Option<ConnectInfo<SocketAddr>>,
            passphrase: &str,
        ) -> (StatusCode, Option<String>, Option<String>, String) {
            let mut builder = Request::post(&self.uri)
                .header(header::COOKIE, &self.cookies)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
            if let Some(from) = from {
                builder = builder.extension(from);
            }
            let body = format!("csrf={}&passphrase={passphrase}", self.csrf);
            self.send(builder.body(Body::from(body)).unwrap()).await
        }

        async fn post(
            &self,
            passphrase: &str,
        ) -> (StatusCode, Option<String>, Option<String>, String) {
            self.post_from(Some(peer([127, 0, 0, 1])), passphrase).await
        }

        async fn get_from(&self, from: Option<ConnectInfo<SocketAddr>>) -> (StatusCode, String) {
            let mut builder = Request::get(&self.uri).header(header::COOKIE, &self.cookies);
            if let Some(from) = from {
                builder = builder.extension(from);
            }
            let (status, _, _, body) = self.send(builder.body(Body::empty()).unwrap()).await;
            (status, body)
        }

        async fn audit(&self, action: &str) -> Vec<String> {
            self.f
                .store
                .audit_entries()
                .await
                .unwrap()
                .into_iter()
                .filter(|entry| entry.action == action)
                .map(|entry| entry.detail)
                .collect()
        }
    }

    fn files_under(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                files_under(&path, out);
            } else {
                out.push(path);
            }
        }
    }

    fn contains(haystack: &[u8], needle: &[u8]) -> bool {
        haystack.windows(needle.len()).any(|w| w == needle)
    }

    /// X0.3: real ballots submitted through the router are counted by the
    /// tally route with the fixture passphrase.
    #[tokio::test]
    async fn a_tally_through_the_route_counts_real_ballots() {
        use election_core::ballot::Choice;

        let voted = crate::test_fixtures::closed_voted_session(&[
            Choice::Nominee(1),
            Choice::Nominee(1),
            Choice::Abstain,
        ])
        .await;
        let (cookies, csrf) = voted.operator_login().await;
        let uri = format!(
            "/operator/elections/{}/sessions/{}/tally",
            voted.election, voted.session_id
        );
        let request = Request::post(&uri)
            .extension(peer([127, 0, 0, 1]))
            .header(header::COOKIE, &cookies)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(format!("csrf={csrf}&passphrase={PASSPHRASE}")))
            .unwrap();
        let response = voted.app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER);

        let stored = voted
            .store
            .stored_tally(voted.session_id)
            .await
            .unwrap()
            .unwrap();
        let first = voted.nominee_ids[0].to_string();
        let second = voted.nominee_ids[1].to_string();
        for expected in [
            format!("\"{first}\":2"),
            format!("\"{second}\":0"),
            "\"abstain\":1".to_owned(),
            "\"invalid\":0".to_owned(),
        ] {
            assert!(
                stored.counts_json.contains(&expected),
                "{} missing from {}",
                expected,
                stored.counts_json
            );
        }
    }

    #[tokio::test]
    async fn a_peer_that_is_not_loopback_is_refused_and_nothing_changes() {
        let s = setup(true, true, Some(key_dir())).await;
        for address in [Some([192, 168, 1, 20]), None] {
            let (status, _, _, body) = s.post_from(address.map(peer), PASSPHRASE).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
            assert!(!body.contains(PASSPHRASE));
            let (status, _) = s.get_from(address.map(peer)).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
        }
        assert!(s.f.store.stored_tally(s.session).await.unwrap().is_none());
        assert!(s.audit("key_load_failed").await.is_empty());
        assert!(s.audit("tally_computed").await.is_empty());
        // The same request from the machine itself is accepted, and stops
        // at auto-release because there are no votes to rank.
        let (status, ..) = s.post(PASSPHRASE).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(s.f.store.stored_tally(s.session).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn the_operator_session_is_still_needed() {
        let s = setup(true, true, Some(key_dir())).await;
        let request = Request::get(&s.uri)
            .extension(peer([127, 0, 0, 1]))
            .body(Body::empty())
            .unwrap();
        let (status, ..) = s.send(request).await;
        assert_ne!(status, StatusCode::OK);
        assert!(s.f.store.stored_tally(s.session).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn a_no_vote_tally_stops_for_void_and_repeat_needs_no_passphrase() {
        let s = setup(true, true, Some(key_dir())).await;
        let (_, form) = s.get_from(Some(peer([127, 0, 0, 1]))).await;
        assert!(form.contains("name=\"passphrase\"") && form.contains("type=\"password\""));

        let (status, _, _, body) = s.post(PASSPHRASE).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(body.contains("No votes to rank. Void and run again."));
        let stored = s.f.store.stored_tally(s.session).await.unwrap().unwrap();
        assert!(!stored.published);
        assert!(stored.counts_json.contains("\"abstain\":0"));
        assert_eq!(s.audit("tally_computed").await.len(), 1);

        let (_, page) = s.get_from(Some(peer([127, 0, 0, 1]))).await;
        assert!(page.contains("has been tallied") && !page.contains("name=passphrase"));

        // A repeat, even with a wrong passphrase, returns the stored result:
        // no passphrase is used, no failure is counted or audited.
        let (status, ..) = s.post(WRONG).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(s.audit("key_load_failed").await.is_empty());
        assert_eq!(s.audit("tally_computed").await.len(), 1);
    }

    #[tokio::test]
    async fn a_wrong_passphrase_changes_nothing_but_one_counts_only_audit_entry() {
        let s = setup(true, true, Some(key_dir())).await;
        let before = s.f.store.audit_entries().await.unwrap().len();
        let (status, _, _, body) = s.post(WRONG).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(!body.contains(WRONG));
        assert!(s.f.store.stored_tally(s.session).await.unwrap().is_none());
        assert_eq!(
            s.audit("key_load_failed").await,
            vec![format!(
                "purpose=tally; session={}; reason=bad_passphrase",
                s.session
            )]
        );
        // One reconciliation run and one refusal entry were added, no more.
        let after = s.f.store.audit_entries().await.unwrap().len();
        assert_eq!(after, before + 2);
        assert!(s.audit("tally_computed").await.is_empty());
    }

    #[tokio::test]
    async fn five_wrong_passphrases_lock_the_form_even_for_the_right_one() {
        let s = setup(true, true, Some(key_dir())).await;
        for _ in 0..5 {
            assert_eq!(s.post(WRONG).await.0, StatusCode::FORBIDDEN);
        }
        let (status, _, retry, _) = s.post(PASSPHRASE).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert!(retry.is_some_and(|value| value.parse::<u64>().is_ok()));
        assert!(s.f.store.stored_tally(s.session).await.unwrap().is_none());
        assert_eq!(s.audit("key_load_failed").await.len(), 5);
    }

    #[tokio::test]
    async fn a_session_that_is_not_ready_is_refused_before_the_passphrase_is_used() {
        // Still open.
        let open = setup(false, false, Some(key_dir())).await;
        let (status, _, _, body) = open.post(PASSPHRASE).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(body.contains("not closed"));
        assert!(open.audit("key_load_failed").await.is_empty());

        // Closed, then an extra ballot appears outside the app: R3 fails, so
        // no ballot is opened.
        let unsealed = setup(true, true, Some(key_dir())).await;
        let mut conn = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(unsealed.f._dir.path().join(store::BALLOTS_DB))
            .connect()
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO ballots (id, position_session_id, sealed_payload, inclusion_hash)
             VALUES (?, ?, x'01', ?)",
        )
        .bind([7_u8; 16].as_slice())
        .bind(unsealed.session)
        .bind([7_u8; 32].as_slice())
        .execute(&mut conn)
        .await
        .unwrap();
        let runs_before = unsealed.audit("reconciliation").await.len();
        let (status, _, _, body) = unsealed.post(PASSPHRASE).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(body.contains("R3 FAIL"), "{body}");
        assert!(
            unsealed
                .f
                .store
                .stored_tally(unsealed.session)
                .await
                .unwrap()
                .is_none()
        );
        assert!(unsealed.audit("key_load_failed").await.is_empty());
        assert_eq!(
            unsealed.audit("reconciliation").await.len(),
            runs_before + 1
        );
        // The refusal did not count against the passphrase limiter.
        for _ in 0..4 {
            assert_eq!(unsealed.post(PASSPHRASE).await.0, StatusCode::CONFLICT);
        }
    }

    #[tokio::test]
    async fn a_server_without_a_key_dir_says_so_and_changes_nothing() {
        let s = setup(true, true, None).await;
        let (status, _, _, body) = s.post(PASSPHRASE).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(body.contains("EVOTE_KEY_DIR"));
        let (status, page) = s.get_from(Some(peer([127, 0, 0, 1]))).await;
        assert_eq!(status, StatusCode::OK);
        assert!(page.contains("EVOTE_KEY_DIR") && !page.contains("name=passphrase"));
        assert!(s.audit("key_load_failed").await.is_empty());
    }

    #[tokio::test]
    async fn neither_passphrase_appears_in_any_response_audit_entry_or_database_file() {
        let s = setup(true, true, Some(key_dir())).await;
        let mut seen = Vec::new();
        let (_, _, _, body) = s.post(WRONG).await;
        seen.push(body);
        let (_, location, _, body) = s.post(PASSPHRASE).await;
        seen.push(body);
        seen.extend(location);
        let (_, page) = s.get_from(Some(peer([127, 0, 0, 1]))).await;
        seen.push(page);
        for entry in s.f.store.audit_entries().await.unwrap() {
            seen.push(format!("{} {} {}", entry.actor, entry.action, entry.detail));
        }
        for text in &seen {
            assert!(!text.contains(PASSPHRASE) && !text.contains(WRONG));
        }
        // The data directory (both databases, their write-ahead logs, the
        // spool) never saw either passphrase.
        let mut files = Vec::new();
        files_under(s.f._dir.path(), &mut files);
        assert!(!files.is_empty());
        for file in files {
            let bytes = std::fs::read(&file).unwrap();
            assert!(
                !contains(&bytes, PASSPHRASE.as_bytes()),
                "{}",
                file.display()
            );
            assert!(!contains(&bytes, WRONG.as_bytes()), "{}", file.display());
        }
    }
}
