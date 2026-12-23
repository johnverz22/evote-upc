//! Receipt check (`docs/implementation-tasks.md` M7.5): whether an inclusion
//! code is in a published session's ballot list. It reads `ballots.db` only.
//! The handlers never see a voter id, write an audit entry or log the
//! submitted value.

use std::time::Instant;

use axum::{
    Form,
    extract::{Path, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;

use crate::{AppState, web};

const CODE_INCLUDED: &str = "This code is in the published ballot list.";
const CODE_MISSING: &str = "This code is not in the published ballot list.";
const CODE_NOTE: &str =
    "A match shows your ballot was counted in this session. It does not show what you chose.";
/// Exactly `N` bytes of hex, after trimming whitespace and lowercasing.
fn parse_hex<const N: usize>(raw: &str) -> Option<[u8; N]> {
    let raw = raw.trim().to_lowercase();
    if raw.len() != N * 2 || !raw.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0_u8; N];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&raw[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(out)
}

fn bad_request(message: &'static str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        web::page("Check refused", &format!("<h1>{message}</h1>")),
    )
        .into_response()
}

fn not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        web::page("Not found", "<h1>Not found</h1>"),
    )
        .into_response()
}

/// The shared request budget: 429 with `Retry-After` when it is spent.
fn limited(state: &AppState) -> Result<(), Response> {
    state
        .receipt_check_limiter
        .hit(Instant::now())
        .map_err(|wait| {
            let secs = wait.as_secs().saturating_add(1).to_string();
            (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::RETRY_AFTER, secs)],
                web::page(
                    "Too many checks",
                    "<h1>Too many checks. Try again in a little while.</h1>",
                ),
            )
                .into_response()
        })
}

/// `true` only when the session is published and unvoided; anything else is
/// a plain 404 so an unpublished session is indistinguishable from an
/// unknown one.
async fn open_session(state: &AppState, session_id: i64) -> Result<bool, Response> {
    match state.store.published_unvoided(session_id).await {
        Ok(open) => Ok(open),
        Err(error) => {
            tracing::warn!(%error, "receipt check cannot read the session state");
            Err((
                StatusCode::INTERNAL_SERVER_ERROR,
                web::page("Unavailable", "<h1>The check cannot run right now.</h1>"),
            )
                .into_response())
        }
    }
}

fn answer_page(session_id: i64, sentence: &str, note: &str) -> Response {
    web::page(
        "Receipt check",
        &format!(
            "<h1>Receipt check</h1><p>{}</p><p>{}</p>\
             <p><a href=\"/results\">Results</a> | \
             <a href=\"/results/{session_id}/check\">Check again</a></p>",
            sentence, note
        ),
    )
    .into_response()
}

fn check_form(action: &str, label: &str, name: &str) -> String {
    format!(
        "<form method=post action=\"{action}\"><label>{label} \
         <input name={name} required></label> <button>Check</button></form>"
    )
}

/// `GET /results/{session_id}/check`: the check form for one session.
pub(crate) async fn check_page(
    State(state): State<AppState>,
    Path(session_id): Path<i64>,
) -> Response {
    match open_session(&state, session_id).await {
        Ok(true) => web::page(
            "Receipt check",
            &format!(
                "<h1>Receipt check</h1><p>Session {session_id}.</p>{}",
                check_form(
                    &format!("/results/{session_id}/check/code"),
                    "Inclusion code",
                    "code"
                ),
            ),
        )
        .into_response(),
        Ok(false) => not_found(),
        Err(response) => response,
    }
}

/// `GET /results/{session_id}/check/code`: the inclusion-code form alone.
pub(crate) async fn code_page(
    State(state): State<AppState>,
    Path(session_id): Path<i64>,
) -> Response {
    match open_session(&state, session_id).await {
        Ok(true) => web::page(
            "Check an inclusion code",
            &format!(
                "<h1>Check an inclusion code</h1>{}",
                check_form(
                    &format!("/results/{session_id}/check/code"),
                    "Inclusion code",
                    "code"
                )
            ),
        )
        .into_response(),
        Ok(false) => not_found(),
        Err(response) => response,
    }
}

#[derive(Deserialize)]
pub(crate) struct CodeForm {
    code: String,
}

/// `POST /results/{session_id}/check/code`. Reads `ballots.db` only, through [`store::Store::ballot_included`].
pub(crate) async fn code_submit(
    State(state): State<AppState>,
    Path(session_id): Path<i64>,
    Form(form): Form<CodeForm>,
) -> Response {
    // The voter holds the 16-byte code; the ballot list stores its hash.
    let Some(code) = parse_hex::<16>(&form.code) else {
        return bad_request("An inclusion code is 32 hexadecimal characters.");
    };
    if let Err(response) = limited(&state) {
        return response;
    }
    let hash = election_core::ballot::inclusion_hash(&code);
    match open_session(&state, session_id).await {
        Ok(true) => match state.store.ballot_included(session_id, &hash).await {
            Ok(true) => answer_page(session_id, CODE_INCLUDED, CODE_NOTE),
            Ok(false) => answer_page(session_id, CODE_MISSING, CODE_NOTE),
            Err(error) => {
                tracing::warn!(%error, "inclusion check cannot read ballots");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    web::page("Unavailable", "<h1>The check cannot run right now.</h1>"),
                )
                    .into_response()
            }
        },
        Ok(false) => not_found(),
        Err(response) => response,
    }
}

#[cfg(test)]
mod tests {
    use axum::{
        body::Body,
        http::{Request, StatusCode, header},
    };
    use election_core::ballot::Choice;
    use tower::ServiceExt;

    use crate::test_fixtures::closed_voted_session;

    /// One GET or POST through the public router. `cookies` and `csrf` come
    /// from an earlier GET of the check page.
    async fn send(
        app: &axum::Router,
        method: &str,
        uri: &str,
        cookies: Option<&str>,
        csrf: Option<&str>,
        form: Option<String>,
    ) -> (StatusCode, String) {
        let mut builder = Request::builder().method(method).uri(uri);
        if let Some(cookies) = cookies {
            builder = builder.header(header::COOKIE, cookies);
        }
        let body = if let Some(form) = form {
            builder = builder.header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
            Body::from(format!("csrf={}&{form}", csrf.unwrap()))
        } else {
            Body::empty()
        };
        let response = app
            .clone()
            .oneshot(builder.body(body).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 256)
            .await
            .unwrap();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Fetches the check page, returning its CSRF cookie and token.
    async fn check_csrf(voted: &crate::test_fixtures::VotedSession) -> (String, String) {
        let response = voted
            .app
            .clone()
            .oneshot(
                Request::get(format!("/results/{}/check", voted.session_id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let cookie = response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .filter_map(|raw| raw.split(';').next())
            .find(|pair| pair.starts_with("evote_csrf="))
            .unwrap()
            .to_owned();
        let token = cookie.split_once('=').unwrap().1.to_owned();
        (cookie, token)
    }

    /// Tallies through the loopback route, leaving the tally unpublished.
    async fn tally(voted: &crate::test_fixtures::VotedSession) {
        let (cookies, csrf) = voted.operator_login().await;
        let response = voted
            .app
            .clone()
            .oneshot(
                Request::post(format!(
                    "/operator/elections/{}/sessions/{}/tally",
                    voted.election, voted.session_id
                ))
                .extension(axum::extract::ConnectInfo(std::net::SocketAddr::from((
                    [127, 0, 0, 1],
                    50_000,
                ))))
                .header(header::COOKIE, &cookies)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(format!(
                    "csrf={csrf}&passphrase=test-invented-passphrase"
                )))
                .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
    }

    async fn publish(voted: &crate::test_fixtures::VotedSession) {
        tally(voted).await;
    }

    async fn post(
        voted: &crate::test_fixtures::VotedSession,
        uri: &str,
        cookies: &str,
        token: &str,
        field: &str,
    ) -> (StatusCode, String) {
        send(
            &voted.app,
            "POST",
            uri,
            Some(cookies),
            Some(token),
            Some(field.to_owned()),
        )
        .await
    }

    #[tokio::test]
    async fn a_malformed_code_is_refused_before_any_lookup() {
        let voted = closed_voted_session(&[Choice::Nominee(1)]).await;
        publish(&voted).await;
        let (cookie, token) = check_csrf(&voted).await;
        for bad in ["", "xyz", &"a".repeat(31), &"a".repeat(33), &"g".repeat(32)] {
            let (status, body) = send(
                &voted.app,
                "POST",
                &format!("/results/{}/check/code", voted.session_id),
                Some(&cookie),
                Some(&token),
                Some(format!("code={bad}")),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
            assert!(!body.contains("published ballot list"));
            assert!(!body.contains("not in the published"));
        }
        // Whitespace and case are fine.
        let code = voted.receipts[0].to_uppercase();
        let (status, body) = send(
            &voted.app,
            "POST",
            &format!("/results/{}/check/code", voted.session_id),
            Some(&cookie),
            Some(&token),
            Some(format!("code=%20{code}%20")),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("is in the published ballot list"));
    }

    #[tokio::test]
    async fn an_unpublished_or_unknown_session_is_not_found() {
        let voted = closed_voted_session(&[Choice::Abstain]).await;
        let (cookie, token) = check_csrf(&voted).await;
        for uri in [
            format!("/results/{}/check", voted.session_id),
            format!("/results/{}/check/code", voted.session_id),
            "/results/999/check".to_owned(),
        ] {
            let (status, _) = send(&voted.app, "GET", &uri, None, None, None).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
        }
        let (status, body) = send(
            &voted.app,
            "POST",
            &format!("/results/{}/check/code", voted.session_id),
            Some(&cookie),
            Some(&token),
            Some(format!("code={}", "a".repeat(32))),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    }

    #[tokio::test]
    async fn the_check_page_holds_only_the_code_form() {
        let voted = closed_voted_session(&[Choice::Nominee(1)]).await;
        publish(&voted).await;
        let response = voted
            .app
            .clone()
            .oneshot(
                Request::get(format!("/results/{}/check", voted.session_id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 256)
            .await
            .unwrap();
        let body = String::from_utf8_lossy(&bytes);
        assert!(body.contains(&format!("/results/{}/check/code", voted.session_id)));
        assert!(body.contains("name=code"));
        assert!(!body.contains("stamp"));
        // The form carries only its own field: no voter id anywhere. The body
        // class `ui-voter` is page styling, not data, so it is set aside.
        assert!(!body.replace("class=\"ui-voter\"", "").contains("voter"));
    }

    /// The same string with its last hex digit changed.
    fn flip_last(raw: &str) -> String {
        let mut chars: Vec<char> = raw.chars().collect();
        let last = chars.pop().unwrap();
        chars.push(if last == '0' { '1' } else { '0' });
        chars.into_iter().collect()
    }

    #[tokio::test]
    async fn every_receipt_code_verifies_and_the_stamp_route_is_gone() {
        // Three voters split across the choices: no stage-1 winner, so the
        // publish decision is Top3Review.
        let voted =
            closed_voted_session(&[Choice::Nominee(1), Choice::Nominee(2), Choice::Abstain]).await;
        tally(&voted).await;
        assert!(
            voted
                .store
                .stored_tally(voted.session_id)
                .await
                .unwrap()
                .is_some_and(|t| t.published)
        );
        let (cookie, token) = check_csrf(&voted).await;
        let code_uri = format!("/results/{}/check/code", voted.session_id);
        for code in &voted.receipts {
            let (status, body) =
                post(&voted, &code_uri, &cookie, &token, &format!("code={code}")).await;
            assert_eq!(status, StatusCode::OK);
            assert!(body.contains("is in the published ballot list"), "{body}");
            let bad_code = flip_last(code);
            let (status, body) = post(
                &voted,
                &code_uri,
                &cookie,
                &token,
                &format!("code={bad_code}"),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            assert!(
                body.contains("is not in the published ballot list"),
                "{body}"
            );
        }
        let stamp_uri = format!("/results/{}/check/stamp", voted.session_id);
        let (status, _) = post(&voted, &stamp_uri, &cookie, &token, "stamp=00").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn unpublished_sessions_answer_not_found() {
        let voted = closed_voted_session(&[Choice::Nominee(1)]).await;
        let (cookie, token) = check_csrf(&voted).await;
        // Even a real code answers 404 before publish: the response does not
        // reveal that the session exists.
        let uri = format!("/results/{}/check/code", voted.session_id);
        let field = format!("code={}", voted.receipts[0]);
        let (status, _) = post(&voted, &uri, &cookie, &token, &field).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
    }

    #[tokio::test]
    async fn the_checks_leave_no_trace() {
        let voted = closed_voted_session(&[Choice::Nominee(1)]).await;
        publish(&voted).await;
        let (cookie, token) = check_csrf(&voted).await;
        let before = voted.store.audit_entries().await.unwrap().len();
        let code = &voted.receipts[0];
        for _ in 0..5 {
            post(
                &voted,
                &format!("/results/{}/check/code", voted.session_id),
                &cookie,
                &token,
                &format!("code={code}"),
            )
            .await;
        }
        let after = voted.store.audit_entries().await.unwrap().len();
        assert_eq!(before, after);
        // The check page's only fields are the code and the CSRF token.
        let response = voted
            .app
            .clone()
            .oneshot(
                Request::get(format!("/results/{}/check", voted.session_id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 256)
            .await
            .unwrap();
        let body = String::from_utf8_lossy(&bytes);
        let mut names: Vec<&str> = body
            .split("name=")
            .skip(1)
            .filter_map(|rest| rest.split([' ', '>', '\"']).next())
            .filter(|name| !name.is_empty())
            .collect();
        names.sort_unstable();
        assert_eq!(names, ["code", "csrf"]);
    }

    #[tokio::test]
    async fn code_checks_are_rate_limited() {
        let voted = closed_voted_session(&[Choice::Nominee(1)]).await;
        publish(&voted).await;
        let (cookie, token) = check_csrf(&voted).await;
        let code = voted.receipts[0].clone();
        let code_uri = format!("/results/{}/check/code", voted.session_id);
        // Spend the whole budget.
        for _ in 0..crate::limits::RECEIPT_CHECK_MAX {
            let (status, _) =
                post(&voted, &code_uri, &cookie, &token, &format!("code={code}")).await;
            assert_eq!(status, StatusCode::OK);
        }
        let (status, headers) = {
            let response = voted
                .app
                .clone()
                .oneshot(
                    Request::post(&code_uri)
                        .header(header::COOKIE, &cookie)
                        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                        .body(Body::from(format!("csrf={token}&code={code}")))
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = response.status();
            let has_retry = response.headers().contains_key(header::RETRY_AFTER);
            (status, has_retry)
        };
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert!(headers);
    }
}
