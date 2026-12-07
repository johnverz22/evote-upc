//! `axum` routes, templates, SSE, authentication and the session controller.
//!
//! See `docs/software-plan.md` sections 7 and 10.

use axum::{
    Extension, Form, Router,
    extract::{FromRef, Multipart, Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use std::sync::Arc;

use roll::{ExistingRoll, RowStatus, Voter, preview_import};
use serde::Deserialize;
use store::{ElectionScope, PositionInput, Store, StoreError};

mod actions;
pub mod approve;
mod audit_route;
mod backup;
#[cfg(test)]
mod backup_tests;
pub mod clock;
pub mod console;
pub mod controller;
pub mod enrollment;
pub mod evidence;
mod export_route;
pub mod keys;
pub mod limits;
pub mod live;
pub mod operator;
mod printed;
mod publish;
#[cfg(test)]
mod publish_tests;
mod receipt_check;
mod reconcile_route;
pub mod restore;
pub mod results;
#[cfg(test)]
mod results_checkpoint;
#[cfg(test)]
mod secrecy_tests;
mod session;
pub mod startup;
#[cfg(test)]
mod submit_tests;
pub mod tally;
mod tally_route;
#[cfg(test)]
mod test_fixtures;
mod tie;
mod voter_web;
mod web;

use clock::Clocks;
use controller::SessionController;
use enrollment::{EnrollmentTicketStore, PerDeviceLocks, PinHasher, VoterSessionStore};
use limits::RateLimiters;
use session::{AuthenticatedOperator, SESSION_COOKIE, SessionStore};

#[derive(Clone)]
pub(crate) struct AppState {
    pub(crate) store: Store,
    pub(crate) sessions: SessionStore,
    pub(crate) limits: RateLimiters,
    pub(crate) enroll_tickets: EnrollmentTicketStore,
    pub(crate) pin_hasher: PinHasher,
    pub(crate) device_locks: PerDeviceLocks,
    pub(crate) voter_sessions: VoterSessionStore,
    pub(crate) controller: SessionController,
    pub(crate) sse_slots: live::StreamSlots,
    pub(crate) tally: Arc<tally::TallyConfig>,
    pub(crate) key_limiter: limits::SlidingWindowLimiter,
    pub(crate) receipt_check_limiter: limits::RequestLimiter,
}

impl FromRef<AppState> for Store {
    fn from_ref(state: &AppState) -> Self {
        state.store.clone()
    }
}

impl FromRef<AppState> for SessionStore {
    fn from_ref(state: &AppState) -> Self {
        state.sessions.clone()
    }
}

impl FromRef<AppState> for SessionController {
    fn from_ref(state: &AppState) -> Self {
        state.controller.clone()
    }
}

/// Builds the application router.
pub fn app() -> Router {
    Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/favicon.ico", get(favicon))
        .route("/assets/{*path}", get(asset))
        .layer(middleware::from_fn(web::csrf))
        .layer(middleware::from_fn(security_headers))
}

/// Builds routes that operate on the writer-owned store, with operator
/// session authentication guarding every `/operator/*` route except login.
pub fn app_with_store(store: Store, clocks: Clocks) -> Router {
    app_with_controller(SessionController::new(store, clocks))
}

/// Like [`app_with_store`], for a caller that also drives the controller.
pub fn app_with_controller(controller: SessionController) -> Router {
    router(AppState::new(controller))
}

/// Like [`app_with_controller`], with the key directory and binary hash the
/// tally action needs (M7.1). The running server uses this one.
pub fn app_with_tally(controller: SessionController, config: tally::TallyConfig) -> Router {
    let mut state = AppState::new(controller);
    state.tally = Arc::new(config);
    router(state)
}

impl AppState {
    fn new(controller: SessionController) -> Self {
        Self {
            store: controller.store().clone(),
            controller,
            sessions: SessionStore::new(),
            limits: RateLimiters::new(),
            enroll_tickets: EnrollmentTicketStore::new(),
            pin_hasher: PinHasher::new(),
            device_locks: PerDeviceLocks::new(),
            voter_sessions: VoterSessionStore::new(),
            sse_slots: live::StreamSlots::default(),
            tally: Arc::new(tally::TallyConfig::default()),
            key_limiter: tally::passphrase_limiter(),
            receipt_check_limiter: limits::RequestLimiter::new(
                limits::RECEIPT_CHECK_MAX,
                limits::RECEIPT_CHECK_WINDOW,
            ),
        }
    }
}

fn router(state: AppState) -> Router {
    let protected_operator = Router::new()
        .route("/operator/logout", post(logout_submit))
        .route(
            "/operator/elections/{id}/positions/{position_id}/start",
            get(actions::start_page).post(actions::start_submit),
        )
        .route(
            "/operator/elections/{id}/positions/{position_id}/void",
            get(actions::void_page).post(actions::void_submit),
        )
        .route(
            "/operator/elections/{id}/positions/{position_id}/elect-unopposed",
            post(actions::elect_unopposed),
        )
        .route(
            "/operator/elections/{id}/positions/{position_id}/vacate",
            get(actions::vacate_page).post(actions::vacate_submit),
        )
        .route(
            "/operator/elections/{id}/sessions/{session_id}/close",
            post(actions::close_now),
        )
        .route(
            "/operator/elections/{id}/sessions/{session_id}/extend",
            get(actions::extend_page).post(actions::extend_submit),
        )
        .route(
            "/operator/elections/{id}/sessions/{session_id}/resume",
            get(actions::resume_page).post(actions::resume_submit),
        )
        .route(
            "/operator/elections/{id}/sessions/{session_id}/tally",
            get(tally_route::tally_page).post(tally_route::tally_submit),
        )
        .route(
            "/operator/elections/{id}/sessions/{session_id}/top3",
            get(approve::page).post(approve::submit),
        )
        .route(
            "/operator/elections/{id}/sessions/{session_id}/tie",
            get(tie::page).post(tie::submit),
        )
        .route(
            "/operator/elections/{id}/sessions/{session_id}/publish",
            post(publish::publish_submit),
        )
        .route(
            "/operator/elections/{id}/sessions/{session_id}/reconciliation",
            get(reconcile_route::page),
        )
        .route(
            "/operator/elections/{id}/sessions/{session_id}/reconciliation/run",
            post(reconcile_route::run),
        )
        .route(
            "/operator/elections/{id}/sessions/{session_id}/reconciliation/acknowledge",
            post(reconcile_route::acknowledge),
        )
        .route(
            "/operator/elections/{id}/sessions/{session_id}/reconciliation/note",
            post(reconcile_route::note),
        )
        .route("/operator/elections/{id}/console", get(console::page))
        .route("/operator/elections/{id}/console/live", get(console::live))
        .route(
            "/operator/elections/{id}/results",
            get(results::results_overview),
        )
        .route("/operator/elections/{id}/print", get(printed::print_page))
        .route("/operator/audit", get(audit_route::audit_page))
        .route("/operator/audit/chain.json", get(export_route::chain_json))
        .route(
            "/operator/elections/{id}/sessions/{session_id}/evidence.json",
            get(export_route::evidence_json),
        )
        .route("/operator/startup", get(startup::page))
        .route("/operator/startup/confirm", post(startup::confirm))
        .route(
            "/operator/startup/backup-override",
            post(startup::backup_override),
        )
        .route(
            "/operator/elections",
            get(election_page).post(create_election),
        )
        .route(
            "/operator/settings",
            get(settings_page).post(update_settings),
        )
        .route(
            "/operator/departments",
            get(departments_page).post(create_department),
        )
        .route("/operator/departments/{id}/rename", post(rename_department))
        .route("/operator/departments/{id}/remove", post(remove_department))
        .route("/operator/departments/reorder", post(reorder_departments))
        .route(
            "/operator/elections/{id}/positions",
            get(positions_page).post(create_position),
        )
        .route(
            "/operator/elections/{id}/positions/reorder",
            post(reorder_positions),
        )
        .route(
            "/operator/elections/{id}/positions/{position_id}",
            post(update_position),
        )
        .route(
            "/operator/elections/{id}/positions/{position_id}/nominees",
            get(nominees_page),
        )
        .route(
            "/operator/elections/{id}/positions/{position_id}/nominees/roll",
            post(add_roll_nominee),
        )
        .route(
            "/operator/elections/{id}/positions/{position_id}/nominees/outside",
            post(add_outside_nominee),
        )
        .route(
            "/operator/elections/{id}/positions/{position_id}/nominees/{nominee_id}/remove",
            post(remove_nominee),
        )
        .route(
            "/operator/elections/{id}/positions/{position_id}/ready",
            post(mark_position_ready),
        )
        .route(
            "/operator/elections/{id}/registration",
            post(start_registration),
        )
        .route("/operator/elections/{id}/open", post(open_election))
        .route("/operator/elections/{id}/close", post(close_election))
        .route(
            "/operator/elections/{id}/public-key",
            post(import_public_key),
        )
        .route(
            "/operator/elections/{id}/signing-key",
            post(import_signing_key),
        )
        .route(
            "/operator/elections/{id}/backup-recipient",
            post(import_backup_recipient),
        )
        .route(
            "/operator/elections/{id}/corrections",
            get(corrections_page),
        )
        .route(
            "/operator/elections/{id}/corrections/{correction_id}/approve",
            post(approve_correction),
        )
        .route(
            "/operator/elections/{id}/corrections/{correction_id}/reject",
            post(reject_correction),
        )
        .route(
            "/operator/elections/{id}/roll",
            get(reception_form).post(add_voter),
        )
        .route("/operator/elections/{id}/roll.csv", get(export_csv))
        .route("/operator/elections/{id}/roll.xlsx", get(export_excel))
        .route("/operator/roll/template.xlsx", get(excel_template))
        .route(
            "/operator/roll/references",
            get(reference_page).post(edit_reference),
        )
        .route(
            "/operator/elections/{id}/roll/import-preview",
            post(import_preview),
        )
        .route(
            "/operator/elections/{id}/roll/import-commit",
            post(import_commit),
        )
        .route(
            "/operator/elections/{id}/roll/import-xlsx/preview",
            post(import_excel_preview),
        )
        .route(
            "/operator/elections/{id}/roll/import-xlsx/commit",
            post(import_excel_commit),
        )
        .route(
            "/operator/elections/{id}/enrollments",
            get(voter_web::enrollments_page),
        )
        .route(
            "/operator/elections/{id}/enrollments/{device_id}/approve",
            post(voter_web::approve_enrollment),
        )
        .route(
            "/operator/elections/{id}/enrollments/{device_id}/revoke",
            post(voter_web::revoke_enrollment),
        )
        .route(
            "/operator/elections/{id}/enrollments/{device_id}/clear-lockout",
            post(voter_web::clear_enrollment_lockout),
        )
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            require_operator,
        ));

    let protected_voter = Router::new()
        .route("/vote", get(voter_web::vote_page))
        .route("/vote/ballot", get(voter_web::vote_ballot_page))
        .route("/vote/submit", post(voter_web::vote_submit))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            voter_web::require_voter_session,
        ));

    let voter_routes = Router::new()
        .route("/display", get(live::display_page))
        .route("/results", get(results::results_page))
        .route(
            "/results/{session_id}/ballots",
            get(results::published_ballots_page),
        )
        .route(
            "/results/{session_id}/ballots.txt",
            get(results::published_ballots_text),
        )
        .route(
            "/results/{session_id}/check",
            get(receipt_check::check_page),
        )
        .route(
            "/results/{session_id}/check/code",
            get(receipt_check::code_page).post(receipt_check::code_submit),
        )
        .route(
            "/results/{session_id}/check/stamp",
            get(receipt_check::stamp_page).post(receipt_check::stamp_submit),
        )
        .route("/session/events", get(live::events))
        .route("/session/state", get(live::state_json_response))
        .route("/", get(voter_web::voter_landing))
        .route(
            "/enroll",
            get(voter_web::enroll_match_page).post(voter_web::enroll_match_submit),
        )
        .route(
            "/enroll/confirm",
            get(voter_web::enroll_confirm_page).post(voter_web::enroll_confirm_submit),
        )
        .route(
            "/enroll/pin",
            get(voter_web::enroll_pin_page).post(voter_web::enroll_pin_submit),
        )
        .route("/enroll/done", get(voter_web::enroll_done_page))
        .route(
            "/vote/unlock",
            get(voter_web::vote_unlock_page).post(voter_web::vote_unlock_submit),
        )
        .merge(protected_voter)
        .layer(middleware::from_fn(voter_web::no_store_headers));

    Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/favicon.ico", get(favicon))
        .route("/assets/{*path}", get(asset))
        .route("/operator/login", get(login_page).post(login_submit))
        .merge(protected_operator)
        .merge(voter_routes)
        .layer(middleware::from_fn(web::csrf))
        .layer(middleware::from_fn(security_headers))
        .with_state(state)
}

/// Applies a restrictive same-origin policy to every response, including errors.
async fn security_headers(request: axum::extract::Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; \
             connect-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'; \
             frame-ancestors 'none'",
        ),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[derive(Deserialize)]
struct ReceptionInput {
    first_name: String,
    middle_name: String,
    last_name: String,
    license_number: String,
    birth_date: String,
    sex: String,
    district: String,
    section: String,
    license_level: String,
}

#[derive(Deserialize)]
struct ImportInput {
    csv: String,
    update_matches: Option<String>,
    confirm_new_references: Option<String>,
}

#[derive(Deserialize)]
struct ReferenceInput {
    action: String,
    name: Option<String>,
    district: Option<String>,
    old_name: Option<String>,
    levels: Option<String>,
}

#[derive(Deserialize)]
struct ElectionInput {
    name: String,
    date: String,
    scope: String,
    district: Option<String>,
    section: Option<String>,
}

#[derive(Deserialize)]
struct LoginInput {
    username: String,
    password: String,
}

async fn require_operator(
    State(state): State<AppState>,
    mut request: axum::extract::Request,
    next: Next,
) -> Response {
    let token = web::cookie_value(request.headers(), SESSION_COOKIE);
    if let Some(token) = token
        && let Some(username) = state.sessions.authenticate(&token)
    {
        request
            .extensions_mut()
            .insert(AuthenticatedOperator { username, token });
        return next.run(request).await;
    }

    let is_htmx = request.headers().contains_key("hx-request");
    let mut response = Redirect::to("/operator/login").into_response();
    if is_htmx {
        response
            .headers_mut()
            .insert("hx-redirect", HeaderValue::from_static("/operator/login"));
    }
    response
}

fn render_login(error: Option<&str>) -> Html<String> {
    let notice = error
        .map(|msg| format!("<p role=alert>{}</p>", escape_html(msg)))
        .unwrap_or_default();
    web::page(
        "Operator sign-in",
        &format!(
            "<h1>Operator sign-in</h1>{notice}\
             <form method=post action=\"/operator/login\">\
             <label>Username <input name=username autocomplete=username required></label>\
             <label>Password <input name=password type=password autocomplete=current-password required></label>\
             <button>Sign in</button></form>"
        ),
    )
}

async fn login_page() -> Response {
    render_login(None).into_response()
}

async fn login_submit(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(input): Form<LoginInput>,
) -> Response {
    let invalid = || {
        (
            StatusCode::UNAUTHORIZED,
            render_login(Some("Invalid credentials.")),
        )
            .into_response()
    };

    let operator = match state.store.operator().await {
        Ok(Some(op)) => op,
        Ok(None) => return invalid(),
        Err(error) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                escape_html(&error.to_string()),
            )
                .into_response();
        }
    };

    if input.username.trim() != operator.username
        || !operator::verify_password(&input.password, &operator.password_hash)
    {
        return invalid();
    }

    if let Err(error) = state
        .store
        .append_audit(&operator.username, "operator_login", "operator signed in")
        .await
    {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            escape_html(&error.to_string()),
        )
            .into_response();
    }

    let previous = web::cookie_value(&headers, SESSION_COOKIE);
    let token = state
        .sessions
        .create(&operator.username, previous.as_deref());
    let mut response = Redirect::to("/operator/elections").into_response();
    if let Some(cookie) = web::set_cookie_header(SESSION_COOKIE, &token) {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    response
}

async fn logout_submit(
    State(state): State<AppState>,
    Extension(operator): Extension<AuthenticatedOperator>,
) -> Response {
    state.sessions.remove(&operator.token);
    if let Err(error) = state
        .store
        .append_audit(&operator.username, "operator_logout", "operator signed out")
        .await
    {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            escape_html(&error.to_string()),
        )
            .into_response();
    }
    let mut response = Redirect::to("/operator/login").into_response();
    if let Some(cookie) = web::clear_cookie_header(SESSION_COOKIE) {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    response
}

async fn election_page(State(store): State<Store>) -> Response {
    let elections = match store.elections().await {
        Ok(rows) => rows,
        Err(error) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                escape_html(&error.to_string()),
            )
                .into_response();
        }
    };
    let rows = elections.into_iter().map(|e| {
        let action = match e.status.as_str() {
            "draft" => format!(
                "<form method=post action=\"/operator/elections/{}/registration\"><button>Start registration</button></form>",
                e.id
            ),
            "registration" => format!(
                "<form method=post action=\"/operator/elections/{}/public-key\">\
                 <input name=public_key_hex placeholder=\"Election public key (64 hex)\" required>\
                 <input name=expected_fingerprint placeholder=\"Fingerprint (optional)\">\
                 <button>Import public key</button></form>\
                 <form method=post action=\"/operator/elections/{}/signing-key\">\
                 <input name=value placeholder=\"Signing public key, signing.pub (64 hex)\" required>\
                 <button>Import signing key</button></form>\
                 <form method=post action=\"/operator/elections/{}/backup-recipient\">\
                 <input name=value placeholder=\"Backup recipient, backup.recipient (age1...)\" required>\
                 <button>Import backup recipient</button></form>\
                 <form method=post action=\"/operator/elections/{}/open\">\
                 <input name=reason placeholder=\"Reason to open\" required>\
                 <button>Open election</button></form>",
                e.id, e.id, e.id, e.id
            ),
            "open" => format!(
                "<form method=post action=\"/operator/elections/{}/close\">\
                 <input name=reason placeholder=\"Reason to close\" required>\
                 <button>Close election</button></form>",
                e.id
            ),
            _ => String::new(),
        };
        let key_status = if e.has_public_key {
            "key imported"
        } else {
            "no key"
        };
        format!(
            "<li>{} — {} — {} — {} ({key_status}) <a href=\"/operator/elections/{}/positions\">Positions</a> | <a href=\"/operator/elections/{}/corrections\">Corrections</a> {action}</li>",
            escape_html(&e.name), escape_html(&e.date), escape_html(&e.scope), escape_html(&e.status), e.id, e.id
        )
    }).collect::<String>();
    web::page("Election setup", &format!("<h1>Election setup</h1><p><a href=\"/operator/departments\">Departments</a> | <a href=\"/operator/settings\">Settings</a> | <a href=\"/operator/startup\">Start-up checks</a></p><ul>{rows}</ul><h2>Create event</h2><form method=post>
        <label>Name <input name=name required></label><label>Date <input name=date type=date required></label>
        <label>Scope <select name=scope><option value=national>National</option><option value=district>District</option><option value=section>Section</option></select></label>
        <label>District <input name=district></label><label>Section <input name=section></label><button>Create draft event</button></form>")).into_response()
}

async fn create_election(State(store): State<Store>, Form(input): Form<ElectionInput>) -> Response {
    let scope = match input.scope.as_str() {
        "national" => ElectionScope::National,
        "district" => ElectionScope::District(input.district.unwrap_or_default()),
        "section" => ElectionScope::Section {
            district: input.district.unwrap_or_default(),
            section: input.section.unwrap_or_default(),
        },
        _ => return (StatusCode::BAD_REQUEST, "Invalid event scope").into_response(),
    };
    match store.create_election(&input.name, &input.date, scope).await {
        Ok(_) => (
            StatusCode::SEE_OTHER,
            [(header::LOCATION, "/operator/elections")],
        )
            .into_response(),
        Err(error) => (
            StatusCode::BAD_REQUEST,
            Html(format!(
                "<p>{}</p><a href=\"/operator/elections\">Back</a>",
                escape_html(&error.to_string())
            )),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct SettingsForm {
    s1_default_seconds: i64,
    s2_default_seconds: i64,
    approve_enrollments: Option<String>,
    ballot_delay_max_seconds: i64,
}

async fn settings_page(State(store): State<Store>) -> Response {
    let s = match store.admin_settings().await {
        Ok(s) => s,
        Err(error) => return store_error_response(error, "/operator/elections"),
    };
    let checked = if s.approve_enrollments {
        " checked"
    } else {
        ""
    };
    let body = format!(
        "<h1>Settings</h1><p><a href=\"/operator/elections\">Elections</a></p>\
         <form method=post action=\"/operator/settings\">\
         <label>Stage 1 default duration (10–3600 s) \
         <input name=s1_default_seconds type=number min=10 max=3600 value=\"{}\" required></label>\
         <label>Stage 2 default duration (10–3600 s) \
         <input name=s2_default_seconds type=number min=10 max=3600 value=\"{}\" required></label>\
         <label><input type=checkbox name=approve_enrollments value=true{checked}> \
         Require operator approval for enrollments</label>\
         <label>Longest random wait before a voter\u{2019}s browser asks for the ballot \
         (0\u{2013}20 s; spreads the start-up burst, does not move the deadline) \
         <input name=ballot_delay_max_seconds type=number min=0 max=20 value=\"{}\" required></label>\
         <button>Save settings</button></form>",
        s.s1_default_seconds, s.s2_default_seconds, s.ballot_delay_max_seconds,
    );
    web::page("Settings", &body).into_response()
}

async fn update_settings(
    State(store): State<Store>,
    State(controller): State<SessionController>,
    Form(form): Form<SettingsForm>,
) -> Response {
    let settings = store::AdminSettings {
        s1_default_seconds: form.s1_default_seconds,
        s2_default_seconds: form.s2_default_seconds,
        approve_enrollments: form.approve_enrollments.as_deref() == Some("true"),
        ballot_delay_max_seconds: form.ballot_delay_max_seconds,
    };
    match store.update_admin_settings(settings).await {
        Ok(()) => {
            // Publish the new delay to every open page.
            if let Err(error) = controller.refresh_ballot_delay().await {
                return store_error_response(error, "/operator/settings");
            }
            Redirect::to("/operator/settings").into_response()
        }
        Err(error) => store_error_response(error, "/operator/settings"),
    }
}

#[derive(Deserialize)]
struct ReasonForm {
    reason: String,
}

/// The one gate every sensitive operator action passes: a typed reason.
///
/// Trims the reason and returns it, or a 400 response when it is empty. TOTP and
/// the step-up step are deferred (plan section 2, M5 decision 19), so there is no
/// step-up check here. This is the single place to add one back: it would take the
/// state and the operator again and refuse before the reason is accepted.
///
/// The caller writes the audit entry with the returned reason in the same writer
/// command as the change.
fn require_reason(reason: &str) -> Result<&str, Response> {
    let trimmed = reason.trim();
    if trimmed.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            web::page(
                "Reason required",
                "<h1>Reason required</h1><p>A typed reason is required. Go back and enter one.</p>",
            ),
        )
            .into_response());
    }
    Ok(trimmed)
}

async fn open_election(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Form(form): Form<ReasonForm>,
) -> Response {
    let reason = match require_reason(&form.reason) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    match state.store.open_election(id, reason).await {
        Ok(_) => Redirect::to("/operator/elections").into_response(),
        Err(error) => store_error_response(error, "/operator/elections"),
    }
}

async fn close_election(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Form(form): Form<ReasonForm>,
) -> Response {
    let reason = match require_reason(&form.reason) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    match state.store.close_election(id, reason).await {
        Ok(()) => Redirect::to("/operator/elections").into_response(),
        Err(error) => store_error_response(error, "/operator/elections"),
    }
}

async fn corrections_page(State(store): State<Store>, Path(election_id): Path<i64>) -> Response {
    let back = "/operator/elections";
    let corrections = match store.corrections(election_id).await {
        Ok(rows) => rows,
        Err(error) => return store_error_response(error, back),
    };
    let rows = corrections
        .iter()
        .map(|c| {
            let risk = if c.high_risk {
                " <strong>HIGH RISK</strong>"
            } else {
                ""
            };
            let warning = if c.post_opening_r_warning {
                " <em>Post-opening warning: approving a district or section change updates the voter record but does not change R.</em>"
            } else {
                ""
            };
            let actions = if c.status == "pending" {
                format!(
                    "<form method=post action=\"/operator/elections/{election_id}/corrections/{}/approve\">\
                     <input name=reason placeholder=\"Reason to approve\" required>\
                     <button>Approve</button></form>\
                     <form method=post action=\"/operator/elections/{election_id}/corrections/{}/reject\">\
                     <input name=reason placeholder=\"Reason to reject\" required>\
                     <button>Reject</button></form>",
                    c.id, c.id
                )
            } else {
                format!(
                    "<span>{} ({})</span>",
                    escape_html(&c.status),
                    escape_html(c.decided_at.as_deref().unwrap_or(""))
                )
            };
            format!(
                "<li><strong>{}</strong> — {} : \"{}\" → \"{}\"{risk}{warning} {actions}</li>",
                escape_html(&c.voter_name),
                escape_html(&c.field),
                escape_html(c.old_value.as_deref().unwrap_or("")),
                escape_html(c.new_value.as_deref().unwrap_or("")),
            )
        })
        .collect::<String>();
    let body = format!(
        "<h1>Corrections queue</h1>\
         <p><a href=\"/operator/elections\">Elections</a></p>\
         <ul>{rows}</ul>"
    );
    web::page("Corrections queue", &body).into_response()
}

async fn approve_correction(
    State(state): State<AppState>,
    Path((election_id, correction_id)): Path<(i64, i64)>,
    Form(form): Form<ReasonForm>,
) -> Response {
    let next = format!("/operator/elections/{election_id}/corrections");
    let reason = match require_reason(&form.reason) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    match state
        .store
        .decide_correction(correction_id, true, reason)
        .await
    {
        Ok(()) => Redirect::to(&next).into_response(),
        Err(error) => store_error_response(error, &next),
    }
}

async fn reject_correction(
    State(state): State<AppState>,
    Path((election_id, correction_id)): Path<(i64, i64)>,
    Form(form): Form<ReasonForm>,
) -> Response {
    let next = format!("/operator/elections/{election_id}/corrections");
    let reason = match require_reason(&form.reason) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    match state
        .store
        .decide_correction(correction_id, false, reason)
        .await
    {
        Ok(()) => Redirect::to(&next).into_response(),
        Err(error) => store_error_response(error, &next),
    }
}

#[derive(Deserialize)]
struct ImportPublicKeyForm {
    public_key_hex: String,
    expected_fingerprint: Option<String>,
}

async fn import_public_key(
    State(store): State<Store>,
    Path(id): Path<i64>,
    Form(form): Form<ImportPublicKeyForm>,
) -> Response {
    let key_bytes = match keys::parse_public_key_hex(&form.public_key_hex) {
        Ok(k) => k,
        Err(error) => {
            return (
                StatusCode::BAD_REQUEST,
                Html(format!(
                    "<p>{}</p><a href=\"/operator/elections\">Back</a>",
                    escape_html(&error.to_string())
                )),
            )
                .into_response();
        }
    };
    let actual_fp = election_core::audit::sha256_hex(&key_bytes);
    if let Some(expected) = form
        .expected_fingerprint
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && !expected.eq_ignore_ascii_case(&actual_fp)
    {
        return (
            StatusCode::BAD_REQUEST,
            Html("<p>Public key fingerprint does not match.</p><a href=\"/operator/elections\">Back</a>"),
        )
            .into_response();
    }
    match store.import_election_public_key(id, &key_bytes).await {
        Ok(_) => Redirect::to("/operator/elections").into_response(),
        Err(error) => store_error_response(error, "/operator/elections"),
    }
}

#[derive(Deserialize)]
struct ImportOnceKeyForm {
    value: String,
}

fn key_imported_page(what: &str, fingerprint: &str) -> Response {
    Html(format!(
        "<p>{} imported. Fingerprint: <code>{}</code></p><a href=\"/operator/elections\">Back</a>",
        escape_html(what),
        escape_html(fingerprint)
    ))
    .into_response()
}

fn bad_key_response(error: &anyhow::Error) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Html(format!(
            "<p>{}</p><a href=\"/operator/elections\">Back</a>",
            escape_html(&error.to_string())
        )),
    )
        .into_response()
}

/// Imports `signing.pub` once per election (M7 decision 6). Public material
/// only; no private key ever reaches this route.
async fn import_signing_key(
    State(store): State<Store>,
    Path(id): Path<i64>,
    Form(form): Form<ImportOnceKeyForm>,
) -> Response {
    let key_bytes = match keys::parse_public_key_hex(form.value.trim()) {
        Ok(k) => k,
        Err(error) => return bad_key_response(&error),
    };
    match store.import_signing_public_key(id, &key_bytes).await {
        Ok(fingerprint) => key_imported_page("Signing public key", &fingerprint),
        Err(error) => store_error_response(error, "/operator/elections"),
    }
}

/// Imports `backup.recipient` once per election (M7 decision 6).
async fn import_backup_recipient(
    State(store): State<Store>,
    Path(id): Path<i64>,
    Form(form): Form<ImportOnceKeyForm>,
) -> Response {
    let recipient = match keys::parse_backup_recipient(form.value.trim()) {
        Ok(r) => r,
        Err(error) => return bad_key_response(&error),
    };
    match store.import_backup_recipient(id, &recipient).await {
        Ok(fingerprint) => key_imported_page("Backup recipient", &fingerprint),
        Err(error) => store_error_response(error, "/operator/elections"),
    }
}

async fn start_registration(State(store): State<Store>, Path(id): Path<i64>) -> Response {
    match store.start_registration(id).await {
        Ok(()) => (
            StatusCode::SEE_OTHER,
            [(header::LOCATION, "/operator/elections")],
        )
            .into_response(),
        Err(error) => (StatusCode::BAD_REQUEST, escape_html(&error.to_string())).into_response(),
    }
}

#[derive(Deserialize)]
struct DepartmentNameForm {
    name: String,
}

#[derive(Deserialize)]
struct OrderForm {
    order: String,
}

#[derive(Deserialize)]
struct PositionForm {
    department_id: i64,
    title: String,
    scope: String,
    district: Option<String>,
    section: Option<String>,
    min_license_rank: Option<String>,
    min_age: Option<String>,
    max_age: Option<String>,
    sex_rule: String,
    s1_seconds: i64,
    s2_seconds: i64,
}

pub(crate) fn store_error_response(error: StoreError, back_href: &str) -> Response {
    let status = match error {
        StoreError::Busy => StatusCode::SERVICE_UNAVAILABLE,
        StoreError::DepartmentInUse
        | StoreError::PositionSessionStarted
        | StoreError::ElectionState
        | StoreError::AnotherElectionLive
        | StoreError::OpenRequirementsNotMet(_)
        | StoreError::OpenSessionExists
        | StoreError::ElectionNotOpen
        | StoreError::PositionState
        | StoreError::AnotherPositionUnfinished
        | StoreError::NotEnoughNominees
        | StoreError::NotUnopposed
        | StoreError::SessionNotFound
        | StoreError::SessionSuspended
        | StoreError::SessionNotSuspended
        | StoreError::DuplicateNominee
        | StoreError::KeyAlreadyImported => StatusCode::CONFLICT,
        StoreError::PositionOutOfScope
        | StoreError::InvalidPositionRule(_)
        | StoreError::InvalidReference(_)
        | StoreError::ExceptionReasonRequired
        | StoreError::ReasonRequired
        | StoreError::SessionRule(_)
        | StoreError::NoNominees => StatusCode::BAD_REQUEST,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (
        status,
        Html(format!(
            "<p>{}</p><a href=\"{}\">Back</a>",
            escape_html(&error.to_string()),
            escape_html(back_href)
        )),
    )
        .into_response()
}

async fn departments_page(State(store): State<Store>) -> Response {
    let departments = match store.departments().await {
        Ok(rows) => rows,
        Err(error) => return store_error_response(error, "/operator/elections"),
    };
    let order_value = departments
        .iter()
        .map(|d| d.id.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let rows = departments
        .iter()
        .map(|d| {
            format!(
                "<li>#{} {} \
                 <form method=post action=\"/operator/departments/{}/rename\">\
                 <input name=name value=\"{}\" required><button>Rename</button></form>\
                 <form method=post action=\"/operator/departments/{}/remove\">\
                 <button>Remove</button></form></li>",
                d.id,
                escape_html(&d.name),
                d.id,
                escape_html(&d.name),
                d.id,
            )
        })
        .collect::<String>();
    let body = format!(
        "<h1>Departments</h1><p><a href=\"/operator/elections\">Elections</a></p>\
         <ul>{rows}</ul>\
         <h2>Add department</h2>\
         <form method=post action=\"/operator/departments\">\
         <label>Name <input name=name required></label><button>Add department</button></form>\
         <h2>Reorder departments</h2>\
         <form method=post action=\"/operator/departments/reorder\">\
         <label>Order (IDs) <input name=order value=\"{order_value}\" required></label>\
         <button>Save order</button></form>"
    );
    web::page("Departments", &body).into_response()
}

async fn create_department(
    State(store): State<Store>,
    Form(form): Form<DepartmentNameForm>,
) -> Response {
    match store.create_department(&form.name).await {
        Ok(_) => Redirect::to("/operator/departments").into_response(),
        Err(error) => store_error_response(error, "/operator/departments"),
    }
}

async fn rename_department(
    State(store): State<Store>,
    Path(id): Path<i64>,
    Form(form): Form<DepartmentNameForm>,
) -> Response {
    match store.rename_department(id, &form.name).await {
        Ok(()) => Redirect::to("/operator/departments").into_response(),
        Err(error) => store_error_response(error, "/operator/departments"),
    }
}

async fn remove_department(State(store): State<Store>, Path(id): Path<i64>) -> Response {
    match store.remove_department(id).await {
        Ok(()) => Redirect::to("/operator/departments").into_response(),
        Err(error) => store_error_response(error, "/operator/departments"),
    }
}

async fn reorder_departments(State(store): State<Store>, Form(form): Form<OrderForm>) -> Response {
    let Ok(ids) = parse_id_list(&form.order) else {
        return (StatusCode::BAD_REQUEST, "Invalid department ID list").into_response();
    };
    match store.reorder_departments(ids).await {
        Ok(()) => Redirect::to("/operator/departments").into_response(),
        Err(error) => store_error_response(error, "/operator/departments"),
    }
}

fn parse_id_list(raw: &str) -> Result<Vec<i64>, ()> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    trimmed
        .split(',')
        .map(|part| part.trim().parse::<i64>().map_err(|_| ()))
        .collect()
}

fn parse_optional_i64(raw: Option<&str>) -> Result<Option<i64>, &'static str> {
    let Some(s) = raw else {
        return Ok(None);
    };
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    trimmed
        .parse::<i64>()
        .map(Some)
        .map_err(|_| "enter a whole number")
}

fn position_input_from_form(form: PositionForm) -> Result<PositionInput, &'static str> {
    let scope = match form.scope.as_str() {
        "national" => ElectionScope::National,
        "district" => ElectionScope::District(form.district.unwrap_or_default()),
        "section" => ElectionScope::Section {
            district: form.district.unwrap_or_default(),
            section: form.section.unwrap_or_default(),
        },
        _ => return Err("Invalid position scope"),
    };
    Ok(PositionInput {
        department_id: form.department_id,
        title: form.title,
        scope,
        min_license_rank: parse_optional_i64(form.min_license_rank.as_deref())?,
        min_age: parse_optional_i64(form.min_age.as_deref())?,
        max_age: parse_optional_i64(form.max_age.as_deref())?,
        sex_rule: form.sex_rule,
        s1_seconds: form.s1_seconds,
        s2_seconds: form.s2_seconds,
    })
}

async fn positions_page(State(store): State<Store>, Path(election_id): Path<i64>) -> Response {
    let back = "/operator/elections";
    let positions = match store.positions(election_id).await {
        Ok(rows) => rows,
        Err(error) => return store_error_response(error, back),
    };
    let departments = match store.departments().await {
        Ok(rows) => rows,
        Err(error) => return store_error_response(error, back),
    };
    let refs = match store.roll_reference_data().await {
        Ok(r) => r,
        Err(error) => return store_error_response(error, back),
    };
    let (default_s1, default_s2) = match store.default_stage_durations().await {
        Ok(d) => d,
        Err(error) => return store_error_response(error, back),
    };

    let dept_options = departments
        .iter()
        .map(|d| {
            format!(
                "<option value=\"{}\">{}</option>",
                d.id,
                escape_html(&d.name)
            )
        })
        .collect::<String>();
    let license_options = refs
        .license_levels
        .iter()
        .enumerate()
        .map(|(idx, name)| {
            format!(
                "<option value=\"{}\">{}</option>",
                idx + 1,
                escape_html(name)
            )
        })
        .collect::<String>();
    let order_value = positions
        .iter()
        .map(|p| p.id.to_string())
        .collect::<Vec<_>>()
        .join(",");

    let rows = positions
        .iter()
        .map(|p| {
            let edit_block = if p.has_session {
                "<em>Session started; editing locked</em>".to_owned()
            } else {
                let dept_opts = departments
                    .iter()
                    .map(|d| {
                        let sel = if d.id == p.department_id { " selected" } else { "" };
                        format!(
                            "<option value=\"{}\"{sel}>{}</option>",
                            d.id,
                            escape_html(&d.name)
                        )
                    })
                    .collect::<String>();
                let nat_sel = if p.scope_kind == "national" { " selected" } else { "" };
                let dist_sel = if p.scope_kind == "district" { " selected" } else { "" };
                let sec_sel = if p.scope_kind == "section" { " selected" } else { "" };
                let any_sel = if p.sex_rule == "any" { " selected" } else { "" };
                let m_sel = if p.sex_rule == "M" { " selected" } else { "" };
                let f_sel = if p.sex_rule == "F" { " selected" } else { "" };
                format!(
                    "<form method=post action=\"/operator/elections/{election_id}/positions/{}\">\
                     <label>Department <select name=department_id>{dept_opts}</select></label>\
                     <label>Title <input name=title value=\"{}\" required></label>\
                     <label>Scope <select name=scope>\
                     <option value=national{nat_sel}>National</option>\
                     <option value=district{dist_sel}>District</option>\
                     <option value=section{sec_sel}>Section</option></select></label>\
                     <label>District <input name=district value=\"{}\"></label>\
                     <label>Section <input name=section value=\"{}\"></label>\
                     <label>Min license rank <input name=min_license_rank type=number value=\"{}\"></label>\
                     <label>Min age <input name=min_age type=number min=0 value=\"{}\"></label>\
                     <label>Max age <input name=max_age type=number min=0 value=\"{}\"></label>\
                     <label>Sex <select name=sex_rule>\
                     <option value=any{any_sel}>Any</option>\
                     <option value=M{m_sel}>Male</option>\
                     <option value=F{f_sel}>Female</option></select></label>\
                     <label>Stage 1 (s) <input name=s1_seconds type=number min=1 value=\"{}\" required></label>\
                     <label>Stage 2 (s) <input name=s2_seconds type=number min=1 value=\"{}\" required></label>\
                     <button>Update</button></form>",
                    p.id,
                    escape_html(&p.title),
                    escape_html(p.scope_district.as_deref().unwrap_or("")),
                    escape_html(p.scope_section.as_deref().unwrap_or("")),
                    p.min_license_rank.map_or(String::new(), |v| v.to_string()),
                    p.min_age.map_or(String::new(), |v| v.to_string()),
                    p.max_age.map_or(String::new(), |v| v.to_string()),
                    p.s1_seconds,
                    p.s2_seconds,
                )
            };
            let unopposed = if p.is_unopposed {
                " <strong>Unopposed</strong>"
            } else {
                ""
            };
            format!(
                "<li>#{} <strong>{}</strong> ({}) — {} — {}{} — S1 {}s / S2 {}s \
                 <a href=\"/operator/elections/{election_id}/positions/{}/nominees\">Nominees ({})</a> \
                 {edit_block}</li>",
                p.id,
                escape_html(&p.title),
                escape_html(&p.department_name),
                escape_html(&p.scope_label),
                escape_html(&p.state),
                unopposed,
                p.s1_seconds,
                p.s2_seconds,
                p.id,
                p.nominee_count,
            )
        })
        .collect::<String>();

    let body = format!(
        "<h1>Positions</h1><p><a href=\"/operator/elections\">Elections</a> | \
         <a href=\"/operator/departments\">Departments</a></p>\
         <ul>{rows}</ul>\
         <h2>Add position</h2>\
         <form method=post action=\"/operator/elections/{election_id}/positions\">\
         <label>Department <select name=department_id required>{dept_options}</select></label>\
         <label>Title <input name=title required></label>\
         <label>Scope <select name=scope>\
         <option value=national>National</option>\
         <option value=district>District</option>\
         <option value=section>Section</option></select></label>\
         <label>District <input name=district></label>\
         <label>Section <input name=section></label>\
         <label>Min license level <select name=min_license_rank><option value=\"\">None</option>{license_options}</select></label>\
         <label>Min age <input name=min_age type=number min=0></label>\
         <label>Max age <input name=max_age type=number min=0></label>\
         <label>Sex rule <select name=sex_rule>\
         <option value=any>Any</option><option value=M>Male</option><option value=F>Female</option></select></label>\
         <label>Stage 1 (s) <input name=s1_seconds type=number min=1 value=\"{default_s1}\" required></label>\
         <label>Stage 2 (s) <input name=s2_seconds type=number min=1 value=\"{default_s2}\" required></label>\
         <button>Add position</button></form>\
         <h2>Reorder positions</h2>\
         <form method=post action=\"/operator/elections/{election_id}/positions/reorder\">\
         <label>Order (IDs) <input name=order value=\"{order_value}\" required></label>\
         <button>Save order</button></form>"
    );
    web::page("Positions", &body).into_response()
}

async fn create_position(
    State(store): State<Store>,
    Path(election_id): Path<i64>,
    Form(form): Form<PositionForm>,
) -> Response {
    let back = format!("/operator/elections/{election_id}/positions");
    let input = match position_input_from_form(form) {
        Ok(i) => i,
        Err(msg) => return (StatusCode::BAD_REQUEST, msg).into_response(),
    };
    match store.create_position(election_id, input).await {
        Ok(_) => Redirect::to(&back).into_response(),
        Err(error) => store_error_response(error, &back),
    }
}

async fn update_position(
    State(store): State<Store>,
    Path((election_id, position_id)): Path<(i64, i64)>,
    Form(form): Form<PositionForm>,
) -> Response {
    let back = format!("/operator/elections/{election_id}/positions");
    let input = match position_input_from_form(form) {
        Ok(i) => i,
        Err(msg) => return (StatusCode::BAD_REQUEST, msg).into_response(),
    };
    match store.update_position(position_id, input).await {
        Ok(()) => Redirect::to(&back).into_response(),
        Err(error) => store_error_response(error, &back),
    }
}

async fn reorder_positions(
    State(store): State<Store>,
    Path(election_id): Path<i64>,
    Form(form): Form<OrderForm>,
) -> Response {
    let back = format!("/operator/elections/{election_id}/positions");
    let Ok(ids) = parse_id_list(&form.order) else {
        return (StatusCode::BAD_REQUEST, "Invalid position ID list").into_response();
    };
    match store.reorder_positions(election_id, ids).await {
        Ok(()) => Redirect::to(&back).into_response(),
        Err(error) => store_error_response(error, &back),
    }
}

#[derive(Deserialize)]
struct RollNomineeForm {
    voter_id: i64,
    exception_reason: Option<String>,
}

#[derive(Deserialize)]
struct OutsideNomineeForm {
    name: String,
    note: Option<String>,
    exception_reason: String,
}

async fn nominees_page(
    State(store): State<Store>,
    Path((election_id, position_id)): Path<(i64, i64)>,
) -> Response {
    let back = format!("/operator/elections/{election_id}/positions");
    let nominees = match store.nominees(position_id).await {
        Ok(rows) => rows,
        Err(error) => return store_error_response(error, &back),
    };
    let voters = match store.eligible_roll_voters_for_position(position_id).await {
        Ok(rows) => rows,
        Err(error) => return store_error_response(error, &back),
    };

    let unopposed_banner = if nominees.len() == 1 {
        "<p><strong>Unopposed</strong> (single nominee)</p>"
    } else {
        ""
    };
    let nominee_rows = nominees
        .iter()
        .map(|n| {
            let status = if n.outside_person {
                "Outside person"
            } else if n.qualified {
                "Qualified"
            } else {
                "Exception"
            };
            let qual = n
                .qualification_reason
                .as_deref()
                .map(|r| format!(" — {}", escape_html(r)))
                .unwrap_or_default();
            let exc = n
                .exception_reason
                .as_deref()
                .map(|r| format!(" — Reason: {}", escape_html(r)))
                .unwrap_or_default();
            format!(
                "<li><strong>{}</strong> ({status}{qual}{exc}) \
                 <form method=post action=\"/operator/elections/{election_id}/positions/{position_id}/nominees/{}/remove\">\
                 <button>Remove</button></form></li>",
                escape_html(&n.display_name),
                n.id,
            )
        })
        .collect::<String>();

    let voter_options = voters
        .iter()
        .map(|v| {
            let tag = if v.qualified {
                "qualified".to_owned()
            } else {
                format!(
                    "not qualified: {}",
                    v.qualification_reason.as_deref().unwrap_or("")
                )
            };
            format!(
                "<option value=\"{}\">{} ({}) — {}</option>",
                v.id,
                escape_html(&v.display_name),
                escape_html(&v.license_number),
                escape_html(&tag),
            )
        })
        .collect::<String>();

    let body = format!(
        "<h1>Nominees</h1><p><a href=\"{back}\">Positions</a></p>\
         {unopposed_banner}\
         <ul>{nominee_rows}</ul>\
         <form method=post action=\"/operator/elections/{election_id}/positions/{position_id}/ready\">\
         <button>Mark position ready</button></form>\
         <h2>Add roll voter</h2>\
         <form method=post action=\"/operator/elections/{election_id}/positions/{position_id}/nominees/roll\">\
         <label>Voter <select name=voter_id required>{voter_options}</select></label>\
         <label>Exception reason (required if not qualified) <input name=exception_reason></label>\
         <button>Add nominee</button></form>\
         <h2>Add outside person</h2>\
         <form method=post action=\"/operator/elections/{election_id}/positions/{position_id}/nominees/outside\">\
         <label>Name <input name=name required></label>\
         <label>Note (optional) <input name=note></label>\
         <label>Reason <input name=exception_reason required></label>\
         <button>Add outside nominee</button></form>"
    );
    web::page("Nominees", &body).into_response()
}

async fn add_roll_nominee(
    State(store): State<Store>,
    Path((election_id, position_id)): Path<(i64, i64)>,
    Form(form): Form<RollNomineeForm>,
) -> Response {
    let back = format!("/operator/elections/{election_id}/positions/{position_id}/nominees");
    match store
        .add_roll_nominee(position_id, form.voter_id, form.exception_reason.as_deref())
        .await
    {
        Ok(_) => Redirect::to(&back).into_response(),
        Err(error) => store_error_response(error, &back),
    }
}

async fn add_outside_nominee(
    State(store): State<Store>,
    Path((election_id, position_id)): Path<(i64, i64)>,
    Form(form): Form<OutsideNomineeForm>,
) -> Response {
    let back = format!("/operator/elections/{election_id}/positions/{position_id}/nominees");
    match store
        .add_outside_nominee(
            position_id,
            &form.name,
            form.note.as_deref(),
            &form.exception_reason,
        )
        .await
    {
        Ok(_) => Redirect::to(&back).into_response(),
        Err(error) => store_error_response(error, &back),
    }
}

async fn remove_nominee(
    State(store): State<Store>,
    Path((election_id, position_id, nominee_id)): Path<(i64, i64, i64)>,
) -> Response {
    let back = format!("/operator/elections/{election_id}/positions/{position_id}/nominees");
    match store.remove_nominee(nominee_id).await {
        Ok(()) => Redirect::to(&back).into_response(),
        Err(error) => store_error_response(error, &back),
    }
}

async fn mark_position_ready(
    State(store): State<Store>,
    Path((election_id, position_id)): Path<(i64, i64)>,
) -> Response {
    let back = format!("/operator/elections/{election_id}/positions/{position_id}/nominees");
    match store.mark_position_ready(position_id).await {
        Ok(()) => Redirect::to(&back).into_response(),
        Err(error) => store_error_response(error, &back),
    }
}

impl ImportInput {
    fn update_matches(&self) -> bool {
        self.update_matches.as_deref() == Some("true")
    }
    fn confirm_new_references(&self) -> bool {
        self.confirm_new_references.as_deref() == Some("true")
    }
}

impl From<ReceptionInput> for Voter {
    fn from(input: ReceptionInput) -> Self {
        Voter {
            first_name: input.first_name,
            middle_name: (!input.middle_name.trim().is_empty()).then_some(input.middle_name),
            last_name: input.last_name,
            license_number: input.license_number,
            birth_date: input.birth_date,
            sex: input.sex,
            district: input.district,
            section: input.section,
            license_level: (!input.license_level.trim().is_empty()).then_some(input.license_level),
        }
    }
}

async fn reception_form(Path(id): Path<i64>) -> Html<String> {
    Html(format!(
        "<!doctype html><html><meta charset=utf-8><title>Reception roll</title><h1>Reception form</h1><form method=post action=\"/operator/elections/{id}/roll\">\
    <label>First name <input name=first_name required></label><label>Middle name <input name=middle_name></label>\
    <label>Last name <input name=last_name required></label><label>License number <input name=license_number required></label>\
    <label>Birth date <input name=birth_date type=date required></label><label>Sex <select name=sex required><option value=M>M</option><option value=F>F</option></select></label>\
    <label>District <input name=district required></label><label>Section <input name=section required></label>\
    <label>License level <input name=license_level></label><button>Add voter</button></form>\
    <h2>Import CSV</h2><form method=post action=\"/operator/elections/{id}/roll/import-preview\">\
    <label>CSV data<textarea name=csv required></textarea></label>\
    <label><input type=checkbox name=update_matches value=true>Update license matches</label>\
    <label><input type=checkbox name=confirm_new_references value=true>Confirm new districts and sections</label>\
    <button>Preview import</button></form>\
    <h2>Import Excel workbook</h2><form method=post enctype=multipart/form-data action=\"/operator/elections/{id}/roll/import-xlsx/preview\">\
    <label>Workbook <input type=file name=file accept=\".xlsx\" required></label>\
    <label><input type=checkbox name=update_matches value=true>Update license matches</label>\
    <label><input type=checkbox name=confirm_new_references value=true>Confirm new districts and sections</label>\
    <button>Preview workbook</button></form>\
    <p><a href=\"/operator/elections/{id}/roll.csv\">Export CSV</a> · <a href=\"/operator/elections/{id}/roll.xlsx\">Export Excel</a></p></html>"
    ))
}

async fn add_voter(
    State(store): State<Store>,
    Path(id): Path<i64>,
    Form(input): Form<ReceptionInput>,
) -> Response {
    match store.add_roll_voter(id, input.into()).await {
        Ok(()) => (
            StatusCode::SEE_OTHER,
            [(header::LOCATION, format!("/operator/elections/{id}/roll"))],
        )
            .into_response(),
        Err(error) => (
            StatusCode::BAD_REQUEST,
            Html(format!(
                "<p>Could not add voter: {}</p><a href=\"/operator/elections/{id}/roll\">Back</a>",
                escape_html(&error.to_string())
            )),
        )
            .into_response(),
    }
}

async fn export_csv(State(store): State<Store>, Path(id): Path<i64>) -> Response {
    match store.roll_voters(id).await {
        Ok(voters) => (
            [
                (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
                (header::CONTENT_DISPOSITION, "attachment; filename=roll.csv"),
            ],
            roll::export_csv(&voters),
        )
            .into_response(),
        Err(error) => (StatusCode::BAD_REQUEST, error.to_string()).into_response(),
    }
}

async fn export_excel(State(store): State<Store>, Path(id): Path<i64>) -> Response {
    let voters = match store.roll_voters(id).await {
        Ok(value) => value,
        Err(error) => return (StatusCode::BAD_REQUEST, error.to_string()).into_response(),
    };
    match roll::export_excel(&voters) {
        Ok(bytes) => (
            [
                (
                    header::CONTENT_TYPE,
                    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                ),
                (
                    header::CONTENT_DISPOSITION,
                    "attachment; filename=roll.xlsx",
                ),
            ],
            bytes,
        )
            .into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "Excel export failed").into_response(),
    }
}

async fn excel_template() -> Response {
    match roll::excel_template() {
        Ok(bytes) => (
            [
                (
                    header::CONTENT_TYPE,
                    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                ),
                (
                    header::CONTENT_DISPOSITION,
                    "attachment; filename=roll-template.xlsx",
                ),
            ],
            bytes,
        )
            .into_response(),
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Excel template generation failed",
        )
            .into_response(),
    }
}

async fn reference_page(State(store): State<Store>) -> Response {
    match store.roll_reference_data().await {
        Ok(data) => Html(format!("<h1>Roll reference data</h1><p>Districts: {}</p><p>Sections: {}</p><p>License levels: {}</p>\
            <form method=post><input type=hidden name=action value=district><label>District <input name=name required></label><button>Add district</button></form>\
            <form method=post><input type=hidden name=action value=section><label>District <input name=district required></label><label>Section <input name=name required></label><button>Add section</button></form>\
            <form method=post><input type=hidden name=action value=level><label>License level <input name=name required></label><button>Add level</button></form>\
            <form method=post><input type=hidden name=action value=remove_level><label>Remove license level <input name=name required></label><button>Remove level</button></form>\
            <form method=post><input type=hidden name=action value=rename_district><label>Current district <input name=old_name required></label><label>New district <input name=name required></label><button>Rename</button></form>\
            <form method=post><input type=hidden name=action value=rename_section><label>District <input name=district required></label><label>Current section <input name=old_name required></label><label>New section <input name=name required></label><button>Rename</button></form>\
            <form method=post><input type=hidden name=action value=rename_level><label>Current level <input name=old_name required></label><label>New level <input name=name required></label><button>Rename</button></form>\
            <form method=post><input type=hidden name=action value=reorder_levels><label>License levels, lowest to highest (comma-separated) <input name=levels required></label><button>Save order</button></form>\
            <a href=\"/operator/roll/template.xlsx\">Download Excel template</a>",
            escape_html(&data.districts.join(", ")), escape_html(&data.sections.iter().map(|(district, section)| format!("{district}/{section}")).collect::<Vec<_>>().join(", ")),
            escape_html(&data.license_levels.join(", ")))).into_response(),
        Err(error) => (StatusCode::BAD_REQUEST, escape_html(&error.to_string())).into_response(),
    }
}

async fn edit_reference(State(store): State<Store>, Form(input): Form<ReferenceInput>) -> Response {
    let name = input.name.as_deref().unwrap_or_default();
    let old_name = input.old_name.as_deref().unwrap_or_default();
    let result = match input.action.as_str() {
        "district" => store.create_district(name).await,
        "section" => {
            store
                .create_section(input.district.as_deref().unwrap_or_default(), name)
                .await
        }
        "level" => store.create_license_level(name).await,
        "remove_level" => store.remove_license_level(name).await,
        "rename_district" => store.rename_district(old_name, name).await,
        "rename_section" => {
            store
                .rename_section(
                    input.district.as_deref().unwrap_or_default(),
                    old_name,
                    name,
                )
                .await
        }
        "rename_level" => store.rename_license_level(old_name, name).await,
        "reorder_levels" => {
            store
                .reorder_license_levels(
                    input
                        .levels
                        .as_deref()
                        .unwrap_or_default()
                        .split(',')
                        .map(str::trim)
                        .filter(|name| !name.is_empty())
                        .map(str::to_owned)
                        .collect(),
                )
                .await
        }
        _ => return (StatusCode::BAD_REQUEST, "unknown reference action").into_response(),
    };
    match result {
        Ok(()) => (
            StatusCode::SEE_OTHER,
            [(header::LOCATION, "/operator/roll/references")],
        )
            .into_response(),
        Err(error) => (
            StatusCode::BAD_REQUEST,
            Html(format!(
                "<p>{}</p><a href=\"/operator/roll/references\">Back</a>",
                escape_html(&error.to_string())
            )),
        )
            .into_response(),
    }
}

async fn import_preview(
    State(store): State<Store>,
    Path(id): Path<i64>,
    Form(input): Form<ImportInput>,
) -> Response {
    let rows = match roll::read_csv(&input.csv) {
        Ok(rows) => rows,
        Err(error) => {
            return (
                StatusCode::BAD_REQUEST,
                Html(format!("<p>CSV could not be read: {error:?}</p>")),
            )
                .into_response();
        }
    };
    let current = match store.roll_voters(id).await {
        Ok(rows) => rows,
        Err(error) => return (StatusCode::BAD_REQUEST, error.to_string()).into_response(),
    };
    let existing = ExistingRoll::from_iter(
        current
            .into_iter()
            .map(|v| (roll::normalize_license(&v.license_number), v)),
    );
    let mut references = match store.roll_reference_data().await {
        Ok(data) => data,
        Err(error) => return (StatusCode::BAD_REQUEST, error.to_string()).into_response(),
    };
    add_confirmed_references(&mut references, &rows, input.confirm_new_references());
    let preview = preview_import(rows, &existing, &references, input.update_matches());
    let counts = [
        RowStatus::New,
        RowStatus::Changed,
        RowStatus::Unchanged,
        RowStatus::Rejected,
    ]
    .map(|status| preview.iter().filter(|row| row.status == status).count());
    let mut html = format!(
        "<h1>Import preview</h1><p>New: {}; changed: {}; unchanged: {}; rejected: {}</p><table><tr><th>Row</th><th>Status</th><th>Reason</th></tr>",
        counts[0], counts[1], counts[2], counts[3]
    );
    for row in preview {
        html.push_str(&format!(
            "<tr><td>{}</td><td>{:?}</td><td>{}</td></tr>",
            row.source_row,
            row.status,
            escape_html(&row.reasons.join("; "))
        ));
    }
    html.push_str(&format!("</table><form method=post action=\"/operator/elections/{id}/roll/import-commit\"><textarea hidden name=csv>{}</textarea><input type=hidden name=update_matches value={}><input type=hidden name=confirm_new_references value={}><button>Commit valid rows atomically</button></form>", escape_html(&input.csv), input.update_matches(), input.confirm_new_references()));
    Html(html).into_response()
}

async fn import_commit(
    State(store): State<Store>,
    Path(id): Path<i64>,
    Form(input): Form<ImportInput>,
) -> Response {
    let rows = match roll::read_csv(&input.csv) {
        Ok(rows) => rows,
        Err(error) => {
            return (
                StatusCode::BAD_REQUEST,
                format!("CSV could not be read: {error:?}"),
            )
                .into_response();
        }
    };
    let current = match store.roll_voters(id).await {
        Ok(rows) => rows,
        Err(error) => return (StatusCode::BAD_REQUEST, error.to_string()).into_response(),
    };
    let existing = ExistingRoll::from_iter(
        current
            .into_iter()
            .map(|v| (roll::normalize_license(&v.license_number), v)),
    );
    let mut references = match store.roll_reference_data().await {
        Ok(data) => data,
        Err(error) => return (StatusCode::BAD_REQUEST, error.to_string()).into_response(),
    };
    add_confirmed_references(&mut references, &rows, input.confirm_new_references());
    let preview = preview_import(rows, &existing, &references, input.update_matches());
    let valid: Vec<Voter> = preview
        .into_iter()
        .filter(|row| matches!(row.status, RowStatus::New | RowStatus::Changed))
        .map(|row| row.voter)
        .collect();
    if valid.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            "There are no new or changed valid rows to commit.",
        )
            .into_response();
    }
    match store.commit_roll(id, valid, input.update_matches(), input.confirm_new_references()).await {
        Ok((new, changed)) => Html(format!("<p>Import committed atomically: {new} new, {changed} updated.</p><a href=\"/operator/elections/{id}/roll\">Return</a>")).into_response(),
        Err(error) => (StatusCode::BAD_REQUEST, escape_html(&error.to_string())).into_response(),
    }
}

async fn import_excel_preview(
    State(store): State<Store>,
    Path(id): Path<i64>,
    mut multipart: Multipart,
) -> Response {
    let (bytes, update_matches, confirm_new_references) =
        match read_excel_upload(&mut multipart).await {
            Ok(value) => value,
            Err(error) => return (StatusCode::BAD_REQUEST, escape_html(&error)).into_response(),
        };
    let rows = match roll::read_excel(&bytes) {
        Ok(rows) => rows,
        Err(error) => {
            return (
                StatusCode::BAD_REQUEST,
                format!("Workbook could not be read: {error:?}"),
            )
                .into_response();
        }
    };
    let preview =
        match classify_rows(&store, id, rows, update_matches, confirm_new_references).await {
            Ok(preview) => preview,
            Err(error) => return (StatusCode::BAD_REQUEST, escape_html(&error)).into_response(),
        };
    let mut html = render_preview_rows(&preview);
    html.push_str(&format!("<p>Select the same workbook again to commit the previewed valid rows.</p><form method=post enctype=multipart/form-data action=\"/operator/elections/{id}/roll/import-xlsx/commit\"><input type=file name=file accept=\".xlsx\" required><input type=hidden name=update_matches value={update_matches}><input type=hidden name=confirm_new_references value={confirm_new_references}><button>Commit valid rows atomically</button></form>"));
    Html(html).into_response()
}

async fn import_excel_commit(
    State(store): State<Store>,
    Path(id): Path<i64>,
    mut multipart: Multipart,
) -> Response {
    let (bytes, update_matches, confirm_new_references) =
        match read_excel_upload(&mut multipart).await {
            Ok(value) => value,
            Err(error) => return (StatusCode::BAD_REQUEST, escape_html(&error)).into_response(),
        };
    let rows = match roll::read_excel(&bytes) {
        Ok(rows) => rows,
        Err(error) => {
            return (
                StatusCode::BAD_REQUEST,
                format!("Workbook could not be read: {error:?}"),
            )
                .into_response();
        }
    };
    let preview =
        match classify_rows(&store, id, rows, update_matches, confirm_new_references).await {
            Ok(preview) => preview,
            Err(error) => return (StatusCode::BAD_REQUEST, escape_html(&error)).into_response(),
        };
    commit_preview(&store, id, preview, update_matches, confirm_new_references).await
}

async fn read_excel_upload(multipart: &mut Multipart) -> Result<(Vec<u8>, bool, bool), String> {
    let mut file = None;
    let mut update_matches = false;
    let mut confirm_new_references = false;
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|_| "invalid multipart form".to_owned())?
    {
        let name = field.name().unwrap_or_default().to_owned();
        match name.as_str() {
            "file" => {
                file = Some(
                    field
                        .bytes()
                        .await
                        .map_err(|_| "could not read workbook upload".to_owned())?
                        .to_vec(),
                )
            }
            "update_matches" => {
                update_matches = field
                    .text()
                    .await
                    .map_err(|_| "invalid update-matches option".to_owned())?
                    == "true"
            }
            "confirm_new_references" => {
                confirm_new_references = field
                    .text()
                    .await
                    .map_err(|_| "invalid reference-confirmation option".to_owned())?
                    == "true"
            }
            _ => {}
        }
    }
    let file = file
        .filter(|bytes| !bytes.is_empty())
        .ok_or_else(|| "select an Excel workbook".to_owned())?;
    Ok((file, update_matches, confirm_new_references))
}

async fn classify_rows(
    store: &Store,
    election_id: i64,
    rows: Vec<(usize, Voter)>,
    update_matches: bool,
    confirm_new_references: bool,
) -> Result<Vec<roll::PreviewRow>, String> {
    let current = store
        .roll_voters(election_id)
        .await
        .map_err(|error| error.to_string())?;
    let existing = ExistingRoll::from_iter(
        current
            .into_iter()
            .map(|voter| (roll::normalize_license(&voter.license_number), voter)),
    );
    let mut references = store
        .roll_reference_data()
        .await
        .map_err(|error| error.to_string())?;
    add_confirmed_references(&mut references, &rows, confirm_new_references);
    Ok(preview_import(rows, &existing, &references, update_matches))
}

fn render_preview_rows(preview: &[roll::PreviewRow]) -> String {
    let counts = [
        RowStatus::New,
        RowStatus::Changed,
        RowStatus::Unchanged,
        RowStatus::Rejected,
    ]
    .map(|status| preview.iter().filter(|row| row.status == status).count());
    let mut html = format!(
        "<h1>Import preview</h1><p>New: {}; changed: {}; unchanged: {}; rejected: {}</p><table><tr><th>Row</th><th>Status</th><th>Reason</th></tr>",
        counts[0], counts[1], counts[2], counts[3]
    );
    for row in preview {
        html.push_str(&format!(
            "<tr><td>{}</td><td>{:?}</td><td>{}</td></tr>",
            row.source_row,
            row.status,
            escape_html(&row.reasons.join("; "))
        ));
    }
    html.push_str("</table>");
    html
}

async fn commit_preview(
    store: &Store,
    election_id: i64,
    preview: Vec<roll::PreviewRow>,
    update_matches: bool,
    confirm_new_references: bool,
) -> Response {
    let valid: Vec<Voter> = preview
        .into_iter()
        .filter(|row| matches!(row.status, RowStatus::New | RowStatus::Changed))
        .map(|row| row.voter)
        .collect();
    if valid.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            "There are no new or changed valid rows to commit.",
        )
            .into_response();
    }
    match store.commit_roll(election_id, valid, update_matches, confirm_new_references).await {
        Ok((new, changed)) => Html(format!("<p>Import committed atomically: {new} new, {changed} updated.</p><a href=\"/operator/elections/{election_id}/roll\">Return</a>")).into_response(),
        Err(error) => (StatusCode::BAD_REQUEST, escape_html(&error.to_string())).into_response(),
    }
}

fn add_confirmed_references(
    references: &mut roll::ReferenceData,
    rows: &[(usize, Voter)],
    confirmed: bool,
) {
    if !confirmed {
        return;
    }
    for (_, voter) in rows {
        if !references
            .districts
            .iter()
            .any(|name| name.eq_ignore_ascii_case(&voter.district))
        {
            references.districts.push(voter.district.clone());
        }
        if !references.sections.iter().any(|(district, section)| {
            district.eq_ignore_ascii_case(&voter.district)
                && section.eq_ignore_ascii_case(&voter.section)
        }) {
            references
                .sections
                .push((voter.district.clone(), voter.section.clone()));
        }
    }
}

pub(crate) fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

async fn favicon() -> StatusCode {
    StatusCode::NO_CONTENT
}

async fn asset(Path(path): Path<String>) -> Response {
    match web_assets::asset(&path) {
        Some(asset) => ([(header::CONTENT_TYPE, asset.content_type)], asset.body).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use axum::{body::Body, http::Request, http::StatusCode, http::header};
    use tower::ServiceExt;

    async fn get(uri: &str) -> axum::response::Response {
        let request = Request::get(uri).body(Body::empty()).unwrap();
        super::app().oneshot(request).await.unwrap()
    }

    #[tokio::test]
    async fn health_responds_ok() {
        assert_eq!(get("/health").await.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn embedded_css_is_served() {
        let response = get("/assets/app.css").await;
        assert_eq!(response.status(), StatusCode::OK);
        let content_type = response.headers().get(header::CONTENT_TYPE).unwrap();
        assert!(content_type.to_str().unwrap().starts_with("text/css"));
    }

    #[tokio::test]
    async fn favicon_is_not_found_free() {
        assert_eq!(get("/favicon.ico").await.status(), StatusCode::NO_CONTENT);
    }

    #[tokio::test]
    async fn unknown_asset_is_not_found() {
        assert_eq!(get("/assets/nope.js").await.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn responses_include_restrictive_security_headers() {
        let response = get("/health").await;
        let headers = response.headers();
        assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(headers[header::X_FRAME_OPTIONS], "DENY");
        assert_eq!(headers[header::REFERRER_POLICY], "no-referrer");
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        let csp = headers[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
        assert!(csp.contains("default-src 'self'"));
        assert!(csp.contains("frame-ancestors 'none'"));
    }

    fn cookie_pair(response: &axum::response::Response, name: &str) -> Option<String> {
        response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find_map(|raw| {
                let first = raw.split(';').next()?.trim();
                first
                    .starts_with(&format!("{name}="))
                    .then(|| first.to_owned())
            })
    }

    async fn setup_store_with_operator() -> (tempfile::TempDir, store::Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = store::Store::open(dir.path()).await.unwrap();
        let op = super::operator::NewOperator::generate("admin", "correct horse battery").unwrap();
        store
            .create_operator(&op.username, &op.password_hash)
            .await
            .unwrap();
        (dir, store)
    }

    /// Fetches the sign-in page; returns the CSRF cookie pair and its token.
    async fn csrf_for_login(app: &axum::Router) -> (String, String) {
        let login_get = app
            .clone()
            .oneshot(Request::get("/operator/login").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(login_get.status(), StatusCode::OK);
        let csrf_cookie = cookie_pair(&login_get, "evote_csrf").unwrap();
        let csrf_token = csrf_cookie.split_once('=').unwrap().1.to_owned();
        (csrf_cookie, csrf_token)
    }

    /// POSTs the sign-in form with the given cookies and urlencoded body.
    async fn post_login(
        app: &axum::Router,
        cookies: &str,
        body: String,
    ) -> axum::response::Response {
        app.clone()
            .oneshot(
                Request::post("/operator/login")
                    .header(header::COOKIE, cookies)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn operator_routes_require_session_and_redirect_to_login() {
        let (_dir, store) = setup_store_with_operator().await;
        let app = super::app_with_store(store, crate::clock::Clocks::system());

        let response = app
            .clone()
            .oneshot(
                Request::get("/operator/elections")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(response.headers()[header::LOCATION], "/operator/login");

        let htmx_response = app
            .oneshot(
                Request::get("/operator/elections")
                    .header("hx-request", "true")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(htmx_response.status(), StatusCode::SEE_OTHER);
        assert_eq!(htmx_response.headers()["hx-redirect"], "/operator/login");
    }

    #[tokio::test]
    async fn login_generic_failure_success_logout_and_restart_clears_sessions() {
        let (dir, store) = setup_store_with_operator().await;
        let app = super::app_with_store(store.clone(), crate::clock::Clocks::system());
        let (csrf_cookie, csrf_token) = csrf_for_login(&app).await;

        // A wrong password and an unknown username return the exact same generic
        // failure, and neither starts a session.
        let bad_pw = post_login(
            &app,
            &csrf_cookie,
            format!("csrf={csrf_token}&username=admin&password=wrongpassword123"),
        )
        .await;
        assert_eq!(bad_pw.status(), StatusCode::UNAUTHORIZED);
        assert!(cookie_pair(&bad_pw, "evote_session").is_none());
        let bad_pw_body = axum::body::to_bytes(bad_pw.into_body(), 1024 * 64)
            .await
            .unwrap();

        let bad_user = post_login(
            &app,
            &csrf_cookie,
            format!("csrf={csrf_token}&username=nobody&password=correct%20horse%20battery"),
        )
        .await;
        assert_eq!(bad_user.status(), StatusCode::UNAUTHORIZED);
        assert!(cookie_pair(&bad_user, "evote_session").is_none());
        let bad_user_body = axum::body::to_bytes(bad_user.into_body(), 1024 * 64)
            .await
            .unwrap();
        assert_eq!(bad_pw_body, bad_user_body);
        assert!(String::from_utf8_lossy(&bad_pw_body).contains("Invalid credentials."));

        // The password alone signs in, with an HttpOnly, SameSite=Strict session cookie.
        let ok_login = post_login(
            &app,
            &csrf_cookie,
            format!("csrf={csrf_token}&username=admin&password=correct%20horse%20battery"),
        )
        .await;
        assert_eq!(ok_login.status(), StatusCode::SEE_OTHER);
        assert_eq!(ok_login.headers()[header::LOCATION], "/operator/elections");
        let set_cookies: Vec<&str> = ok_login
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .collect();
        let session_header = set_cookies
            .iter()
            .find(|c| c.starts_with("evote_session="))
            .unwrap();
        assert!(session_header.contains("HttpOnly"));
        assert!(session_header.contains("SameSite=Strict"));
        let session_cookie = cookie_pair(&ok_login, "evote_session").unwrap();
        let combined_cookies = format!("{csrf_cookie}; {session_cookie}");

        // Session grants access to protected operator routes.
        let elections = app
            .clone()
            .oneshot(
                Request::get("/operator/elections")
                    .header(header::COOKIE, &combined_cookies)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(elections.status(), StatusCode::OK);

        // A restarted server (new app_with_store on the same DB) clears all sessions.
        drop(app);
        drop(store);
        let restarted_store = store::Store::open(dir.path()).await.unwrap();
        let restarted_app =
            super::app_with_store(restarted_store.clone(), crate::clock::Clocks::system());

        let after_restart = restarted_app
            .clone()
            .oneshot(
                Request::get("/operator/elections")
                    .header(header::COOKIE, &combined_cookies)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(after_restart.status(), StatusCode::SEE_OTHER);

        // The same credentials sign in again: nothing is single-use.
        let again = post_login(
            &restarted_app,
            &csrf_cookie,
            format!("csrf={csrf_token}&username=admin&password=correct%20horse%20battery"),
        )
        .await;
        assert_eq!(again.status(), StatusCode::SEE_OTHER);
    }

    #[tokio::test]
    async fn login_takes_a_username_and_password_only_and_audits_the_sign_in() {
        let (_dir, store) = setup_store_with_operator().await;
        let app = super::app_with_store(store.clone(), crate::clock::Clocks::system());

        // The form has no TOTP field.
        let login_get = app
            .clone()
            .oneshot(Request::get("/operator/login").body(Body::empty()).unwrap())
            .await
            .unwrap();
        let csrf_cookie = cookie_pair(&login_get, "evote_csrf").unwrap();
        let csrf_token = csrf_cookie.split_once('=').unwrap().1.to_owned();
        let page_bytes = axum::body::to_bytes(login_get.into_body(), 1024 * 64)
            .await
            .unwrap();
        let page = String::from_utf8_lossy(&page_bytes).to_lowercase();
        assert!(page.contains("name=username") && page.contains("name=password"));
        assert!(!page.contains("totp") && !page.contains("one-time-code"));

        // A form with a username and a password and nothing else signs in.
        let ok = post_login(
            &app,
            &csrf_cookie,
            format!("csrf={csrf_token}&username=admin&password=correct%20horse%20battery"),
        )
        .await;
        assert_eq!(ok.status(), StatusCode::SEE_OTHER);
        assert!(cookie_pair(&ok, "evote_session").is_some());

        // One audit entry for the sign-in, and a failed attempt adds none.
        let failed = post_login(
            &app,
            &csrf_cookie,
            format!("csrf={csrf_token}&username=admin&password=wrongpassword123"),
        )
        .await;
        assert_eq!(failed.status(), StatusCode::UNAUTHORIZED);
        let entries = store.audit_entries().await.unwrap();
        let logins: Vec<_> = entries
            .iter()
            .filter(|e| e.action == "operator_login")
            .collect();
        assert_eq!(logins.len(), 1);
        assert_eq!(logins[0].actor, "admin");
    }

    #[tokio::test]
    async fn login_rotates_the_session_id_and_logout_revokes_session() {
        let (_dir, store) = setup_store_with_operator().await;
        let app = super::app_with_store(store.clone(), crate::clock::Clocks::system());
        let (csrf_cookie, csrf_token) = csrf_for_login(&app).await;
        let form = format!("csrf={csrf_token}&username=admin&password=correct%20horse%20battery");

        let first = post_login(&app, &csrf_cookie, form.clone()).await;
        assert_eq!(first.status(), StatusCode::SEE_OTHER);
        let first_session = cookie_pair(&first, "evote_session").unwrap();
        let first_cookies = format!("{csrf_cookie}; {first_session}");

        // Signing in again while holding a session replaces its ID.
        let second = post_login(&app, &first_cookies, form).await;
        assert_eq!(second.status(), StatusCode::SEE_OTHER);
        let second_session = cookie_pair(&second, "evote_session").unwrap();
        assert_ne!(first_session, second_session);

        // The old session cookie is no longer valid.
        let old_check = app
            .clone()
            .oneshot(
                Request::get("/operator/elections")
                    .header(header::COOKIE, &first_cookies)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(old_check.status(), StatusCode::SEE_OTHER);

        // The new one works; the step-up page is gone; logout revokes the session.
        let second_cookies = format!("{csrf_cookie}; {second_session}");
        let works = app
            .clone()
            .oneshot(
                Request::get("/operator/elections")
                    .header(header::COOKIE, &second_cookies)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(works.status(), StatusCode::OK);
        let step_up = app
            .clone()
            .oneshot(
                Request::get("/operator/step-up")
                    .header(header::COOKIE, &second_cookies)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(step_up.status(), StatusCode::NOT_FOUND);

        let logout = app
            .clone()
            .oneshot(
                Request::post("/operator/logout")
                    .header(header::COOKIE, &second_cookies)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!("csrf={csrf_token}")))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(logout.status(), StatusCode::SEE_OTHER);
        assert_eq!(logout.headers()[header::LOCATION], "/operator/login");

        let after_logout = app
            .oneshot(
                Request::get("/operator/elections")
                    .header(header::COOKIE, &second_cookies)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(after_logout.status(), StatusCode::SEE_OTHER);

        // Audit log recorded both sign-ins and the sign-out, and no step-up.
        let entries = store.audit_entries().await.unwrap();
        let actions: Vec<&str> = entries.iter().map(|e| e.action.as_str()).collect();
        assert_eq!(
            actions.iter().filter(|a| **a == "operator_login").count(),
            2
        );
        assert!(actions.contains(&"operator_logout"));
        assert!(!actions.contains(&"operator_step_up"));
    }

    #[tokio::test]
    async fn departments_and_positions_routes_work_end_to_end() {
        let dir = tempfile::tempdir().unwrap();
        let store = store::Store::open(dir.path()).await.unwrap();
        let hash = crate::operator::hash_password("correct-horse-battery-staple").unwrap();
        store.create_operator("admin", &hash).await.unwrap();
        let app = super::app_with_store(store.clone(), crate::clock::Clocks::system());

        // Obtain CSRF cookie and sign in.
        let login_get = app
            .clone()
            .oneshot(Request::get("/operator/login").body(Body::empty()).unwrap())
            .await
            .unwrap();
        let csrf_cookie = cookie_pair(&login_get, "evote_csrf").unwrap();
        let csrf_token = csrf_cookie.split_once('=').unwrap().1.to_owned();
        let login_res = app
            .clone()
            .oneshot(
                Request::post("/operator/login")
                    .header(header::COOKIE, &csrf_cookie)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!(
                        "csrf={csrf_token}&username=admin&password=correct-horse-battery-staple"
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(login_res.status(), StatusCode::SEE_OTHER);
        let session_cookie = cookie_pair(&login_res, "evote_session").unwrap();
        let cookies = format!("{csrf_cookie}; {session_cookie}");

        // Create a department via POST /operator/departments.
        let dep_res = app
            .clone()
            .oneshot(
                Request::post("/operator/departments")
                    .header(header::COOKIE, &cookies)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!("csrf={csrf_token}&name=Executive")))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(dep_res.status(), StatusCode::SEE_OTHER);

        // Create an election and load its positions page (checking pre-filled 60s defaults).
        let eid = store
            .create_election("National", "2026-10-01", store::ElectionScope::National)
            .await
            .unwrap();
        let pos_page = app
            .clone()
            .oneshot(
                Request::get(format!("/operator/elections/{eid}/positions"))
                    .header(header::COOKIE, &cookies)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(pos_page.status(), StatusCode::OK);
        let body_bytes = axum::body::to_bytes(pos_page.into_body(), usize::MAX)
            .await
            .unwrap();
        let body_str = String::from_utf8(body_bytes.to_vec()).unwrap();
        assert!(body_str.contains("Executive"));
        assert!(body_str.contains("value=\"60\""));

        // Invalid age range returns 400.
        let dep_id = store.departments().await.unwrap()[0].id;
        let bad_pos = app
            .clone()
            .oneshot(
                Request::post(format!("/operator/elections/{eid}/positions"))
                    .header(header::COOKIE, &cookies)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!(
                        "csrf={csrf_token}&department_id={dep_id}&title=Chair&scope=national&min_age=50&max_age=20&sex_rule=any&s1_seconds=60&s2_seconds=60"
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_pos.status(), StatusCode::BAD_REQUEST);

        // Valid position creation succeeds.
        let good_pos = app
            .oneshot(
                Request::post(format!("/operator/elections/{eid}/positions"))
                    .header(header::COOKIE, &cookies)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!(
                        "csrf={csrf_token}&department_id={dep_id}&title=Chair&scope=national&min_age=25&max_age=65&sex_rule=any&s1_seconds=60&s2_seconds=60"
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(good_pos.status(), StatusCode::SEE_OTHER);
        assert_eq!(store.positions(eid).await.unwrap().len(), 1);
    }
}
