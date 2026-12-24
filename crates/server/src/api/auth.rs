//! Operator sign-in.
//!
//! The operator API answers only to the server laptop unless
//! `EVOTE_OPERATOR_LAN=1`. Creating the first account always needs the laptop.

use std::net::SocketAddr;

use axum::{
    Extension, Json, Router,
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use store::StoreError;

use crate::AppState;
use crate::api::types::{Account, OkBody};
use crate::api::{ApiError, ApiJson, operate, setup, verify};
use crate::operator::{NewOperator, verify_password};
use crate::session::{AuthenticatedOperator, SESSION_COOKIE};
use crate::web;

pub(super) fn router(state: &AppState) -> Router<AppState> {
    let laptop_signed_in = operate::laptop_router()
        .route_layer(middleware::from_fn(allow_this_machine));
    let signed_in = Router::new()
        .route("/api/auth/logout", post(logout))
        .merge(setup::router())
        .merge(operate::router())
        .merge(verify::router())
        .merge(laptop_signed_in)
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            require_operator,
        ));

    let operator_network = Router::new()
        .route("/api/auth/login", post(login))
        .route("/api/auth/me", get(me))
        .merge(signed_in)
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            allow_operator_network,
        ));

    let laptop_only = Router::new()
        .route("/api/auth/setup-operator", post(setup_operator))
        .route_layer(middleware::from_fn(allow_this_machine));

    operator_network.merge(laptop_only)
}

/// Whether the request comes from a browser on the server itself: a loopback
/// peer, addressed by a loopback name. The name check stops a web page that
/// points its own domain at 127.0.0.1. A request with no peer address is
/// refused.
fn from_this_machine(request: &Request) -> bool {
    let loopback_peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .is_some_and(|ConnectInfo(addr)| addr.ip().to_canonical().is_loopback());
    let loopback_name = request
        .headers()
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .is_some_and(is_loopback_host);
    loopback_peer && loopback_name
}

fn is_loopback_host(host: &str) -> bool {
    let name = match host.rsplit_once(':') {
        Some((name, port)) if port.bytes().all(|b| b.is_ascii_digit()) => name,
        _ => host,
    };
    matches!(name, "localhost" | "127.0.0.1" | "[::1]")
}

fn laptop_only() -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        "laptop_only",
        "Use the server laptop, at http://127.0.0.1 or http://localhost.",
    )
}

async fn allow_operator_network(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    if !state.operator_lan && !from_this_machine(&request) {
        return laptop_only().into_response();
    }
    next.run(request).await
}

async fn allow_this_machine(request: Request, next: Next) -> Response {
    if !from_this_machine(&request) {
        return laptop_only().into_response();
    }
    next.run(request).await
}

fn not_signed_in() -> ApiError {
    ApiError::new(
        StatusCode::UNAUTHORIZED,
        "not_signed_in",
        "Sign in to continue.",
    )
}

/// The signed-in operator of a request, if any.
fn signed_in_operator(state: &AppState, headers: &HeaderMap) -> Option<AuthenticatedOperator> {
    let token = web::cookie_value(headers, SESSION_COOKIE)?;
    let username = state.sessions.authenticate(&token)?;
    Some(AuthenticatedOperator { username, token })
}

async fn require_operator(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Response {
    let Some(operator) = signed_in_operator(&state, request.headers()) else {
        return not_signed_in().into_response();
    };
    request.extensions_mut().insert(operator);
    next.run(request).await
}

#[derive(Deserialize)]
struct Credentials {
    username: String,
    password: String,
}

/// Starts a session, records the sign-in and sets the cookie.
async fn start_session(
    state: &AppState,
    headers: &HeaderMap,
    username: &str,
) -> Result<Response, ApiError> {
    state
        .store
        .append_audit(username, "operator_login", "operator signed in")
        .await?;
    let previous = web::cookie_value(headers, SESSION_COOKIE);
    let token = state.sessions.create(username, previous.as_deref());
    let mut cookies = HeaderMap::new();
    if let Some(cookie) = web::set_cookie_header(SESSION_COOKIE, &token) {
        cookies.append(header::SET_COOKIE, cookie);
    }
    let body = Json(Account {
        username: username.to_owned(),
    });
    Ok((cookies, body).into_response())
}

fn internal() -> ApiError {
    ApiError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal",
        "Something went wrong.",
    )
}

/// First run: creates the only operator account and signs in.
async fn setup_operator(
    State(state): State<AppState>,
    headers: HeaderMap,
    ApiJson(input): ApiJson<Credentials>,
) -> Result<Response, ApiError> {
    let already = || {
        ApiError::new(
            StatusCode::CONFLICT,
            "already_set_up",
            "An operator account already exists. Sign in instead.",
        )
    };
    if state.store.operator().await?.is_some() {
        return Err(already());
    }
    let operator = tokio::task::spawn_blocking(move || {
        NewOperator::generate(&input.username, &input.password)
    })
    .await
    .map_err(|_| internal())?
    .map_err(|error| {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_operator",
            error.to_string(),
        )
    })?;
    // The writer checks again, so two first runs cannot both succeed.
    match state
        .store
        .create_operator(&operator.username, &operator.password_hash)
        .await
    {
        Ok(_) => start_session(&state, &headers, &operator.username).await,
        Err(StoreError::OperatorExists) => Err(already()),
        Err(error) => Err(error.into()),
    }
}

async fn login(
    State(state): State<AppState>,
    headers: HeaderMap,
    ApiJson(input): ApiJson<Credentials>,
) -> Result<Response, ApiError> {
    let invalid = || {
        ApiError::new(
            StatusCode::UNAUTHORIZED,
            "invalid_credentials",
            "Invalid credentials.",
        )
    };
    let operator = state.store.operator().await?.ok_or_else(invalid)?;
    if input.username.trim() != operator.username {
        return Err(invalid());
    }
    let hash = operator.password_hash.clone();
    let valid = tokio::task::spawn_blocking(move || verify_password(&input.password, &hash))
        .await
        .map_err(|_| internal())?;
    if !valid {
        return Err(invalid());
    }
    start_session(&state, &headers, &operator.username).await
}

async fn logout(
    State(state): State<AppState>,
    Extension(operator): Extension<AuthenticatedOperator>,
) -> Result<Response, ApiError> {
    state.sessions.remove(&operator.token);
    state
        .store
        .append_audit(&operator.username, "operator_logout", "operator signed out")
        .await?;
    let mut cookies = HeaderMap::new();
    if let Some(cookie) = web::clear_cookie_header(SESSION_COOKIE) {
        cookies.append(header::SET_COOKIE, cookie);
    }
    let body = Json(OkBody { ok: true });
    Ok((cookies, body).into_response())
}

/// Who is signed in. `setup_required` tells the app to show the first-run
/// screen.
async fn me(State(state): State<AppState>, headers: HeaderMap) -> Result<Response, ApiError> {
    if let Some(operator) = signed_in_operator(&state, &headers) {
        return Ok(Json(Account {
            username: operator.username,
        })
        .into_response());
    }
    if state.store.operator().await?.is_none() {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "setup_required",
            "Create the operator account to begin.",
        ));
    }
    Err(not_signed_in())
}
