//! Route tests for setup, the Live screen and the receipt check.

use axum::{
    Router,
    http::{Method, StatusCode, header},
    response::Response,
};
use election_core::ballot::Choice;
use serde_json::{Value, json};

use crate::api::tests::{assert_error, get, json_of, local, post, remote, request, send};
use crate::app_with_controller;
use crate::clock::Clocks;
use crate::controller::SessionController;
use crate::test_fixtures::{closed_voted_session, open_voted_session};
use crate::voter_web::tests::{cookie_pair, seed_store_with_voter};

/// The operator, signed in on the server laptop.
struct Laptop {
    app: Router,
    cookies: String,
}

impl Laptop {
    async fn sign_in(app: Router, password: &str) -> Self {
        let body = json!({ "username": "admin", "password": password });
        let request = request(Method::POST, "/api/auth/login", "", Some(&body));
        let response = send(&app, local(request)).await;
        assert_eq!(response.status(), StatusCode::OK);
        let cookies = cookie_pair(&response, "evote_session").unwrap();
        Self { app, cookies }
    }

    async fn get(&self, uri: &str) -> Response {
        let request = request(Method::GET, uri, &self.cookies, None);
        send(&self.app, local(request)).await
    }

    async fn post(&self, uri: &str, body: Value) -> Response {
        let request = request(Method::POST, uri, &self.cookies, Some(&body));
        send(&self.app, local(request)).await
    }

    async fn ok(&self, uri: &str, body: Value) -> Value {
        let response = self.post(uri, body).await;
        assert_eq!(response.status(), StatusCode::OK, "{uri}");
        json_of(response).await
    }

    async fn read(&self, uri: &str) -> Value {
        let response = self.get(uri).await;
        assert_eq!(response.status(), StatusCode::OK, "{uri}");
        json_of(response).await
    }

    async fn verify(&self, code: &str) -> Value {
        self.ok("/api/verify", json!({ "code": code })).await
    }
}

#[tokio::test]
async fn operator_routes_need_a_sign_in_on_the_laptop() {
    let (_dir, store, _eid) = seed_store_with_voter().await;
    let app = app_with_controller(SessionController::new(store, Clocks::system()));

    let response = send(
        &app,
        local(request(Method::GET, "/api/operator/elections", "", None)),
    )
    .await;
    assert_error(response, StatusCode::UNAUTHORIZED, "not_signed_in").await;

    let response = send(
        &app,
        remote(request(Method::GET, "/api/operator/elections", "", None)),
    )
    .await;
    assert_error(response, StatusCode::FORBIDDEN, "laptop_only").await;

    let response = get(&app, "/api/operator/settings", "").await;
    assert_error(response, StatusCode::FORBIDDEN, "laptop_only").await;
    let response = post(&app, "/api/verify", "", json!({ "code": "" })).await;
    assert_error(response, StatusCode::FORBIDDEN, "laptop_only").await;
}

#[tokio::test]
async fn setup_manages_positions_and_nominees() {
    let (_dir, store, eid) = seed_store_with_voter().await;
    let app = app_with_controller(SessionController::new(store, Clocks::system()));
    let laptop = Laptop::sign_in(app, "correct-horse-battery-staple").await;
    let base = format!("/api/operator/elections/{eid}");

    let position = json!({
        "title": "President", "scope": "national", "district": null, "section": null,
        "min_license_rank": null, "min_age": null, "max_age": null, "sex_rule": "any",
        "s1_seconds": 60, "s2_seconds": 60,
    });
    let created = laptop.ok(&format!("{base}/positions"), position).await;
    let nominees = format!("{base}/positions/{}/nominees", created["id"]);
    let added = laptop
        .ok(
            &format!("{nominees}/outside"),
            json!({ "name": "Invented Nominee", "note": null }),
        )
        .await;

    let detail = laptop.read(&base).await;
    assert_eq!(detail["positions"][0]["title"], "President");
    assert_eq!(detail["positions"][0]["nominee_count"], 1);

    laptop
        .ok(&format!("{nominees}/{}/remove", added["id"]), json!({}))
        .await;
    assert_eq!(laptop.read(&nominees).await["nominees"], json!([]));

    let response = laptop.get("/api/operator/elections/999999").await;
    assert_error(response, StatusCode::NOT_FOUND, "not_found").await;
    let response = laptop.get("/api/operator/elections/abc").await;
    assert_error(response, StatusCode::NOT_FOUND, "not_found").await;
}

#[tokio::test]
async fn verify_says_recorded_while_the_position_is_open() {
    let v = open_voted_session(&[Choice::Nominee(1)]).await;
    let laptop = Laptop::sign_in(v.app.clone(), "correct horse battery").await;

    let found = laptop.verify(&v.receipts[0]).await;
    assert_eq!(found["status"], "recorded");
    assert_eq!(found["position_title"], "Fixture position");
    assert!(found.get("choice").is_none());

    let missing = laptop.verify(&"f".repeat(32)).await;
    assert_eq!(missing["status"], "not_found");

    let response = laptop.post("/api/verify", json!({ "code": "nope" })).await;
    assert_error(response, StatusCode::BAD_REQUEST, "invalid_code").await;
}

#[tokio::test]
async fn receipt_checks_are_rate_limited() {
    let (_dir, store, _eid) = seed_store_with_voter().await;
    let app = app_with_controller(SessionController::new(store, Clocks::system()));
    let laptop = Laptop::sign_in(app, "correct-horse-battery-staple").await;

    for _ in 0..crate::limits::RECEIPT_CHECK_MAX {
        let response = laptop.post("/api/verify", json!({ "code": "nope" })).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
    let response = laptop.post("/api/verify", json!({ "code": "nope" })).await;
    assert!(response.headers().contains_key(header::RETRY_AFTER));
    assert_error(response, StatusCode::TOO_MANY_REQUESTS, "rate_limited").await;
}

#[tokio::test]
async fn count_then_publish_makes_the_receipt_counted() {
    let choice = Choice::Nominee(1);
    let v = closed_voted_session(&[choice, choice, choice]).await;
    let laptop = Laptop::sign_in(v.app.clone(), "correct horse battery").await;
    let session = format!(
        "/api/operator/elections/{}/sessions/{}",
        v.election, v.session_id
    );

    let response = laptop.post(&format!("{session}/publish"), json!({})).await;
    assert_error(response, StatusCode::CONFLICT, "not_ready").await;

    laptop.ok(&format!("{session}/count"), json!({})).await;
    assert_eq!(laptop.verify(&v.receipts[0]).await["status"], "recorded");
    let console = laptop
        .read(&format!("/api/operator/elections/{}/console", v.election))
        .await;
    assert_eq!(console["positions"][0]["counted"], true);

    laptop.ok(&format!("{session}/publish"), json!({})).await;
    let qr = format!("EVOTE2:{}", v.receipts[0]);
    assert_eq!(laptop.verify(&qr).await["status"], "counted");
}

#[tokio::test]
async fn a_runoff_goes_through_the_top_three_review() {
    let v = closed_voted_session(&[Choice::Nominee(1), Choice::Nominee(2)]).await;
    let laptop = Laptop::sign_in(v.app.clone(), "correct horse battery").await;
    let session = format!(
        "/api/operator/elections/{}/sessions/{}",
        v.election, v.session_id
    );

    laptop.ok(&format!("{session}/count"), json!({})).await;
    laptop.ok(&format!("{session}/publish"), json!({})).await;
    let review = laptop.read(&format!("{session}/review")).await;
    let preselected = review["top3"]["preselected"].clone();
    assert_eq!(preselected.as_array().map(Vec::len), Some(2));

    laptop
        .ok(
            &format!("{session}/top3"),
            json!({ "advance": preselected, "disqualify": [] }),
        )
        .await;
    let console = laptop
        .read(&format!("/api/operator/elections/{}/console", v.election))
        .await;
    assert_eq!(console["positions"][0]["state"], "s2_ready");
}
