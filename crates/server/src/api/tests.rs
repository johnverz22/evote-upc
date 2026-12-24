//! API tests, including the submit and secrecy tests ported from the pages.

use std::net::SocketAddr;
use std::sync::atomic::Ordering;

use axum::{
    Router,
    body::Body,
    extract::ConnectInfo,
    http::{Method, Request, StatusCode, header},
    response::Response,
};
use serde_json::{Value, json};
use store::Store;
use tower::ServiceExt;

use crate::clock::Clocks;
use crate::controller::SessionController;
use crate::secrecy_tests::{
    Invented, assert_no_voter_ballot_link, audit_text, capture_logs, cast, invented_voters,
};
use crate::submit_tests::FlakySpool;
use crate::tally::TallyConfig;
use crate::voter_web::tests::{
    alpha_position, body_string, cookie_pair, open_with_position, seed_store_with_spool,
    seed_store_with_voter, start_running,
};
use crate::{app_for_server, app_with_controller};

const CODE: &str = "0123456789abcdef0123456789abcdef";
pub(super) const HOST: &str = "127.0.0.1:8080";
const PASSWORD: &str = "correct-horse-battery-staple";

fn sealed_hex(fill: &str) -> String {
    fill.repeat(304)
}

pub(super) fn request(
    method: Method,
    uri: &str,
    cookies: &str,
    body: Option<&Value>,
) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, HOST);
    if !cookies.is_empty() {
        builder = builder.header(header::COOKIE, cookies);
    }
    if body.is_some() {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
    }
    let body = body.map_or_else(Body::empty, |v| Body::from(v.to_string()));
    builder.body(body).unwrap()
}

pub(super) async fn send(app: &Router, request: Request<Body>) -> Response {
    app.clone().oneshot(request).await.unwrap()
}

/// A request from the server laptop itself.
pub(super) fn local(mut request: Request<Body>) -> Request<Body> {
    request
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40_000))));
    request
}

/// A request from another machine on the venue network.
pub(super) fn remote(mut request: Request<Body>) -> Request<Body> {
    request
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([192, 168, 1, 20], 40_000))));
    request
}

pub(super) async fn get(app: &Router, uri: &str, cookies: &str) -> Response {
    send(app, request(Method::GET, uri, cookies, None)).await
}

pub(super) async fn post(app: &Router, uri: &str, cookies: &str, body: Value) -> Response {
    send(app, request(Method::POST, uri, cookies, Some(&body))).await
}

pub(super) async fn json_of(response: Response) -> Value {
    serde_json::from_str(&body_string(response).await).unwrap()
}

/// Checks the status and the `{code, message}` shape.
pub(super) async fn assert_error(response: Response, status: StatusCode, code: &str) {
    assert_eq!(response.status(), status);
    let body = json_of(response).await;
    assert_eq!(body["code"], code, "{body}");
    assert!(body["message"].is_string(), "{body}");
}

struct Phones {
    app: Router,
    store: Store,
    controller: SessionController,
    dir: tempfile::TempDir,
}

impl Phones {
    async fn new(seed: (tempfile::TempDir, Store, i64)) -> (Self, i64) {
        let (dir, store, eid) = seed;
        store.start_registration(eid).await.unwrap();
        let controller = SessionController::new(store.clone(), Clocks::system());
        let app = app_with_controller(controller.clone());
        (
            Self {
                app,
                store,
                controller,
                dir,
            },
            eid,
        )
    }

    /// Enrols through the API with unchanged details; returns the device cookie.
    async fn enroll(&self, license: &str, birth: &str, pin: &str) -> String {
        let matched = post(
            &self.app,
            "/api/voter/enroll/match",
            "",
            json!({ "license_number": license, "birth_date": birth }),
        )
        .await;
        assert_eq!(matched.status(), StatusCode::OK);
        let ticket = cookie_pair(&matched, "evote_enroll").unwrap();
        let record = get(&self.app, "/api/voter/enroll/confirm", &ticket).await;
        assert_eq!(record.status(), StatusCode::OK);
        let confirmed = post(
            &self.app,
            "/api/voter/enroll/confirm",
            &ticket,
            json!({ "confirm": "ok" }),
        )
        .await;
        assert_eq!(confirmed.status(), StatusCode::OK);
        let done = post(
            &self.app,
            "/api/voter/enroll/pin",
            &ticket,
            json!({ "pin": pin, "pin_confirm": pin }),
        )
        .await;
        assert_eq!(done.status(), StatusCode::OK);
        cookie_pair(&done, "evote_device").unwrap()
    }

    async fn ana(&self) -> String {
        self.enroll("LIC-100", "1990-04-27", "4829").await
    }

    async fn ben(&self) -> String {
        self.enroll("LIC-200", "1988-05-12", "7351").await
    }

    /// Unlocks and returns the device and voter cookies together.
    async fn unlock(&self, device: &str, pin: &str) -> String {
        let response = post(
            &self.app,
            "/api/voter/unlock",
            device,
            json!({ "pin": pin }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let voter = cookie_pair(&response, "evote_voter").unwrap();
        format!("{device}; {voter}")
    }

    async fn submit(&self, cookies: &str, code: &str, sealed: &str) -> Response {
        post(
            &self.app,
            "/api/voter/submit",
            cookies,
            json!({ "inclusion_code": code, "sealed_payload": sealed }),
        )
        .await
    }

    fn spool_len(&self, session: i64) -> u64 {
        let path = self
            .dir
            .path()
            .join(format!("spool/session-{session}/0.seg"));
        std::fs::metadata(path).unwrap().len()
    }

    fn has_spool(&self) -> bool {
        self.dir.path().join("spool").exists()
    }
}

#[tokio::test]
async fn unknown_api_paths_and_methods_answer_in_json() {
    let (p, _eid) = Phones::new(seed_store_with_voter().await).await;
    for uri in ["/api", "/api/", "/api/nothing", "/api/voter/nothing"] {
        let response = get(&p.app, uri, "").await;
        assert_error(response, StatusCode::NOT_FOUND, "not_found").await;
    }
    let response = post(&p.app, "/api/session/state", "", json!({})).await;
    assert_error(
        response,
        StatusCode::METHOD_NOT_ALLOWED,
        "method_not_allowed",
    )
    .await;
    let other = get(&p.app, "/nothing", "").await;
    assert_eq!(other.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn public_reads_need_no_sign_in() {
    let (p, _eid) = Phones::new(seed_store_with_voter().await).await;
    let state = get(&p.app, "/api/session/state", "").await;
    assert_eq!(state.status(), StatusCode::OK);
    assert_eq!(json_of(state).await["phase"], "waiting");

    let events = get(&p.app, "/api/session/events", "").await;
    assert_eq!(events.status(), StatusCode::OK);

    let results = get(&p.app, "/api/results", "").await;
    assert_eq!(json_of(results).await, json!({ "results": [] }));

    for uri in ["/api/results/1/ballots", "/api/results/x/ballots"] {
        let response = get(&p.app, uri, "").await;
        assert_error(response, StatusCode::NOT_FOUND, "not_found").await;
    }
}

#[tokio::test]
async fn an_eligible_voter_reads_the_ballot_and_gets_a_receipt() {
    let (p, eid) = Phones::new(seed_store_with_voter().await).await;
    let device = p.ana().await;
    let position = open_with_position(&p.store, eid).await;
    let session = start_running(&p.controller, position).await;
    let cookies = p.unlock(&device, "4829").await;

    let ballot = json_of(get(&p.app, "/api/voter/ballot", &cookies).await).await;
    assert_eq!(ballot["session_id"], session);
    assert_eq!(ballot["candidates"].as_array().unwrap().len(), 2);
    assert_eq!(ballot["public_key"].as_str().unwrap().len(), 64);

    let response = p.submit(&cookies, CODE, &sealed_hex("cd")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let receipt = json_of(response).await;
    assert_eq!(receipt["inclusion_code"], CODE);
    assert!(receipt["qr_svg"].as_str().unwrap().contains("<svg"));
    assert_eq!(p.store.participation_count(session).await.unwrap(), 1);
    let one_record = p.spool_len(session);

    // The unlock ended with the receipt.
    let after = get(&p.app, "/api/voter/ballot", &cookies).await;
    assert_error(after, StatusCode::UNAUTHORIZED, "unlock_required").await;

    // A retry with the same code returns the same receipt.
    let cookies = p.unlock(&device, "4829").await;
    let retry = p.submit(&cookies, CODE, &sealed_hex("ee")).await;
    assert_eq!(json_of(retry).await, receipt);
    assert_eq!(p.spool_len(session), one_record);

    let cookies = p.unlock(&device, "4829").await;
    let again = p
        .submit(
            &cookies,
            "ffffffffffffffffffffffffffffffff",
            &sealed_hex("ee"),
        )
        .await;
    assert_error(again, StatusCode::CONFLICT, "already_voted").await;
    assert_eq!(p.spool_len(session), one_record);
}

#[tokio::test]
async fn concurrent_same_code_submits_create_one_record() {
    let (p, eid) = Phones::new(seed_store_with_voter().await).await;
    let device = p.ana().await;
    let position = open_with_position(&p.store, eid).await;
    let session = start_running(&p.controller, position).await;
    let cookies = p.unlock(&device, "4829").await;
    let sealed = sealed_hex("cd");

    let (first, second) = tokio::join!(
        p.submit(&cookies, CODE, &sealed),
        p.submit(&cookies, CODE, &sealed),
    );
    assert_eq!(first.status(), StatusCode::OK);
    assert_eq!(second.status(), StatusCode::OK);
    assert_eq!(body_string(first).await, body_string(second).await);
    assert_eq!(p.store.participation_count(session).await.unwrap(), 1);
}

#[tokio::test]
async fn refused_submits_write_nothing() {
    let (p, eid) = Phones::new(seed_store_with_voter().await).await;
    let device = p.ana().await;
    let position = open_with_position(&p.store, eid).await;
    let session = start_running(&p.controller, position).await;
    let cookies = p.unlock(&device, "4829").await;

    for (code, sealed) in [
        ("abcd", sealed_hex("cd")),
        (CODE, "cd".repeat(100)),
        (CODE, "zz".repeat(304)),
    ] {
        let response = p.submit(&cookies, code, &sealed).await;
        assert_error(response, StatusCode::BAD_REQUEST, "malformed_ballot").await;
    }
    let huge = p.submit(&cookies, CODE, &"cd".repeat(2000)).await;
    assert_error(huge, StatusCode::PAYLOAD_TOO_LARGE, "too_large").await;

    let body = json!({ "inclusion_code": CODE, "sealed_payload": sealed_hex("cd") });
    let mut cross_site = request(Method::POST, "/api/voter/submit", &cookies, Some(&body));
    cross_site.headers_mut().insert(
        header::ORIGIN,
        header::HeaderValue::from_static("http://evil.example"),
    );
    let response = send(&p.app, cross_site).await;
    assert_error(response, StatusCode::FORBIDDEN, "cross_site").await;

    for row in &p.store.list_enrollments(eid).await.unwrap().rows {
        p.store.revoke_device(row.device_id, "lost").await.unwrap();
    }
    let revoked = p.submit(&cookies, CODE, &sealed_hex("cd")).await;
    assert_error(revoked, StatusCode::FORBIDDEN, "device_revoked").await;

    assert_eq!(p.store.participation_count(session).await.unwrap(), 0);
    assert!(!p.has_spool());
}

#[tokio::test]
async fn a_session_that_is_not_running_refuses_submit_without_writing() {
    for end in ["close", "suspend", "void"] {
        let (p, eid) = Phones::new(seed_store_with_voter().await).await;
        let device = p.ana().await;
        let position = open_with_position(&p.store, eid).await;
        let session = start_running(&p.controller, position).await;
        let cookies = p.unlock(&device, "4829").await;
        match end {
            "close" => p.controller.close_now(session).await.unwrap(),
            "suspend" => {
                p.controller.recover().await.unwrap();
            }
            _ => p.controller.void(position, "rehearsal").await.unwrap(),
        }

        let response = p.submit(&cookies, CODE, &sealed_hex("cd")).await;
        assert_error(response, StatusCode::UNAUTHORIZED, "unlock_required").await;
        assert_eq!(p.store.participation_count(session).await.unwrap(), 0);
        assert!(!p.has_spool(), "{end}");
    }
}

#[tokio::test]
async fn an_out_of_scope_voter_is_refused() {
    let (p, eid) = Phones::new(seed_store_with_voter().await).await;
    let ben = p.ben().await;
    let _ = open_with_position(&p.store, eid).await;
    let alpha = alpha_position(&p.store, eid).await;
    let session = start_running(&p.controller, alpha).await;
    let cookies = p.unlock(&ben, "7351").await;

    let ballot = get(&p.app, "/api/voter/ballot", &cookies).await;
    assert_error(ballot, StatusCode::FORBIDDEN, "not_eligible").await;
    let response = p.submit(&cookies, CODE, &sealed_hex("cd")).await;
    assert_error(response, StatusCode::FORBIDDEN, "not_eligible").await;
    assert_eq!(p.store.participation_count(session).await.unwrap(), 0);
    assert!(!p.has_spool());
}

#[tokio::test]
async fn a_failed_spool_write_answers_503_and_the_retry_succeeds() {
    let spool = FlakySpool::default();
    spool.fail.store(true, Ordering::SeqCst);
    let (p, eid) = Phones::new(seed_store_with_spool(Some(Box::new(spool.clone()))).await).await;
    let device = p.ana().await;
    let position = open_with_position(&p.store, eid).await;
    let session = start_running(&p.controller, position).await;
    let cookies = p.unlock(&device, "4829").await;

    let response = p.submit(&cookies, CODE, &sealed_hex("cd")).await;
    assert!(response.headers().contains_key(header::RETRY_AFTER));
    assert_error(response, StatusCode::SERVICE_UNAVAILABLE, "busy").await;
    assert_eq!(p.store.participation_count(session).await.unwrap(), 0);

    spool.fail.store(false, Ordering::SeqCst);
    let retry = p.submit(&cookies, CODE, &sealed_hex("cd")).await;
    assert_eq!(retry.status(), StatusCode::OK);
}

#[tokio::test]
async fn a_session_over_the_api_leaves_no_voter_to_ballot_link() {
    let (_logs_guard, logs) = capture_logs();
    let (p, eid) = Phones::new(seed_store_with_voter().await).await;
    let ana = p.ana().await;
    let ben = p.ben().await;
    let position = open_with_position(&p.store, eid).await;
    let session = start_running(&p.controller, position).await;

    let first = cast(session, election_core::ballot::Choice::Nominee(1), 0x11);
    let second = cast(session, election_core::ballot::Choice::Abstain, 0x22);
    let invented = Invented {
        voter_tokens: invented_voters(),
        codes: vec![first.code, second.code],
        plaintexts: vec![first.plaintext.clone(), second.plaintext.clone()],
        sealed: vec![first.sealed.clone(), second.sealed.clone()],
    };
    for (device, pin, ballot) in [(&ana, "4829", &first), (&ben, "7351", &second)] {
        let cookies = p.unlock(device, pin).await;
        let response = p
            .submit(
                &cookies,
                &hex::encode(ballot.code),
                &hex::encode(&ballot.sealed),
            )
            .await;
        assert_eq!(response.status(), StatusCode::OK);
    }
    assert_no_voter_ballot_link(
        p.dir.path(),
        &audit_text(&p.store).await,
        &logs.text(),
        &invented,
    );

    p.controller.close_now(session).await.unwrap();
    p.controller.tick().await.unwrap();
    assert_eq!(p.store.ballot_count(session).await.unwrap(), 2);
    assert_no_voter_ballot_link(
        p.dir.path(),
        &audit_text(&p.store).await,
        &logs.text(),
        &invented,
    );
}

#[tokio::test]
async fn unlock_needs_an_open_position_and_the_right_pin() {
    let (p, eid) = Phones::new(seed_store_with_voter().await).await;
    let device = p.ana().await;
    let status = json_of(get(&p.app, "/api/voter/status", &device).await).await;
    assert_eq!(status["device"], "active");
    assert_eq!(status["unlocked"], false);

    let early = post(
        &p.app,
        "/api/voter/unlock",
        &device,
        json!({ "pin": "4829" }),
    )
    .await;
    assert_error(early, StatusCode::CONFLICT, "no_open_position").await;

    let position = open_with_position(&p.store, eid).await;
    let session = start_running(&p.controller, position).await;
    let wrong = post(
        &p.app,
        "/api/voter/unlock",
        &device,
        json!({ "pin": "0000" }),
    )
    .await;
    assert_error(wrong, StatusCode::UNPROCESSABLE_ENTITY, "wrong_pin").await;

    let cookies = p.unlock(&device, "4829").await;
    let status = json_of(get(&p.app, "/api/voter/status", &cookies).await).await;
    assert_eq!(status["unlocked"], true);
    p.controller.close_now(session).await.unwrap();
    let status = json_of(get(&p.app, "/api/voter/status", &cookies).await).await;
    assert_eq!(status["unlocked"], false);
}

/// An app on an empty data folder: no operator yet.
async fn operator_app(operator_lan: bool) -> (Router, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).await.unwrap();
    let controller = SessionController::new(store, Clocks::system());
    let app = app_for_server(controller, TallyConfig::default(), operator_lan);
    (app, dir)
}

fn credentials(password: &str) -> Value {
    json!({ "username": "admin", "password": password })
}

fn post_request(uri: &str, cookies: &str, body: &Value) -> Request<Body> {
    request(Method::POST, uri, cookies, Some(body))
}

#[tokio::test]
async fn first_run_sign_in_me_and_logout() {
    let (app, _dir) = operator_app(false).await;
    let me = || request(Method::GET, "/api/auth/me", "", None);
    let response = send(&app, local(me())).await;
    assert_error(response, StatusCode::UNAUTHORIZED, "setup_required").await;

    let short = post_request("/api/auth/setup-operator", "", &credentials("short"));
    let response = send(&app, local(short)).await;
    assert_error(
        response,
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid_operator",
    )
    .await;

    let setup = || post_request("/api/auth/setup-operator", "", &credentials(PASSWORD));
    let response = send(&app, local(setup())).await;
    assert_eq!(response.status(), StatusCode::OK);
    let cookie = cookie_pair(&response, "evote_session").unwrap();
    let response = send(&app, local(setup())).await;
    assert_error(response, StatusCode::CONFLICT, "already_set_up").await;

    let signed_in = local(request(Method::GET, "/api/auth/me", &cookie, None));
    assert_eq!(
        json_of(send(&app, signed_in).await).await["username"],
        "admin"
    );

    let logout = post_request("/api/auth/logout", &cookie, &json!({}));
    assert_eq!(send(&app, local(logout)).await.status(), StatusCode::OK);
    let after = local(request(Method::GET, "/api/auth/me", &cookie, None));
    let response = send(&app, after).await;
    assert_error(response, StatusCode::UNAUTHORIZED, "not_signed_in").await;

    let wrong = post_request("/api/auth/login", "", &credentials("not the password"));
    let response = send(&app, local(wrong)).await;
    assert_error(response, StatusCode::UNAUTHORIZED, "invalid_credentials").await;
    let right = post_request("/api/auth/login", "", &credentials(PASSWORD));
    assert_eq!(send(&app, local(right)).await.status(), StatusCode::OK);
}

#[tokio::test]
async fn operator_routes_answer_only_to_the_laptop_by_default() {
    let (app, _dir) = operator_app(false).await;
    for (method, uri) in [
        (Method::POST, "/api/auth/setup-operator"),
        (Method::POST, "/api/auth/login"),
        (Method::POST, "/api/auth/logout"),
        (Method::GET, "/api/auth/me"),
    ] {
        let body = credentials(PASSWORD);
        let response = send(&app, remote(request(method, uri, "", Some(&body)))).await;
        assert_error(response, StatusCode::FORBIDDEN, "laptop_only").await;
    }

    // A loopback peer under another name is refused too.
    let mut rebound = local(request(Method::GET, "/api/auth/me", "", None));
    rebound.headers_mut().insert(
        header::HOST,
        header::HeaderValue::from_static("evil.example"),
    );
    let response = send(&app, rebound).await;
    assert_error(response, StatusCode::FORBIDDEN, "laptop_only").await;
}

#[tokio::test]
async fn the_lan_setting_allows_sign_in_but_never_first_run() {
    let (app, _dir) = operator_app(true).await;
    let setup = post_request("/api/auth/setup-operator", "", &credentials(PASSWORD));
    let response = send(&app, remote(setup)).await;
    assert_error(response, StatusCode::FORBIDDEN, "laptop_only").await;

    let me = remote(request(Method::GET, "/api/auth/me", "", None));
    let response = send(&app, me).await;
    assert_error(response, StatusCode::UNAUTHORIZED, "setup_required").await;
}
