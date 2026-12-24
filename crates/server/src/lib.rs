//! `axum` routes, the JSON API and the embedded React app.
//!
//! See `docs/software-plan.md` section 7 and `docs/react-migration-plan.md`.
//! All pages are the React app in `frontend/`; everything else is `/api`.

use axum::{
    Router,
    extract::{FromRef, Multipart, Path, State},
    http::{HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use roll::{ExistingRoll, Voter};
use serde::Deserialize;
use store::{ElectionScope, Store, StoreError};

mod api;
mod app_shell;
pub mod approve;
pub mod clock;
pub mod console;
pub mod controller;
pub mod enrollment;
pub mod evidence;
pub mod limits;
pub mod live;
pub mod operator;
mod printed;
mod publish;
#[cfg(test)]
mod publish_tests;
mod receipt_check;
mod reconcile_route;
pub mod results;
#[cfg(test)]
mod results_checkpoint;
#[cfg(test)]
mod secrecy_tests;
mod session;
mod setup_route;
pub mod startup;
#[cfg(test)]
mod submit_tests;
pub mod tally;
#[cfg(test)]
mod test_fixtures;
pub mod tie;
mod voter_web;
mod web;

use clock::Clocks;
use controller::SessionController;
use enrollment::{EnrollmentTicketStore, PerDeviceLocks, PinHasher, VoterSessionStore};
use limits::RateLimiters;
use session::SessionStore;
use std::sync::Arc;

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
    pub(crate) receipt_check_limiter: limits::RequestLimiter,
    /// Lets the operator API answer beyond this machine.
    pub(crate) operator_lan: bool,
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
        .merge(app_shell::router())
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

/// Like [`app_with_controller`], with the binary hash the tally action needs
/// (M7.1). The running server uses this one.
pub fn app_with_tally(controller: SessionController, config: tally::TallyConfig) -> Router {
    let mut state = AppState::new(controller);
    state.tally = Arc::new(config);
    router(state)
}

/// Like [`app_with_tally`], with the setting that lets the operator API answer
/// other machines on the network (`EVOTE_OPERATOR_LAN`).
pub fn app_for_server(
    controller: SessionController,
    config: tally::TallyConfig,
    operator_lan: bool,
) -> Router {
    let mut state = AppState::new(controller);
    state.tally = Arc::new(config);
    state.operator_lan = operator_lan;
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
            receipt_check_limiter: limits::RequestLimiter::new(
                limits::RECEIPT_CHECK_MAX,
                limits::RECEIPT_CHECK_WINDOW,
            ),
            operator_lan: false,
        }
    }
}

fn router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/favicon.ico", get(favicon))
        .merge(app_shell::router())
        .merge(api::router(&state))
        .fallback(api::fallback)
        .layer(middleware::from_fn(security_headers))
        .with_state(state)
}

/// Applies a restrictive same-origin policy to every response, including errors.
async fn security_headers(request: axum::extract::Request, next: Next) -> Response {
    let hashed_file = request.uri().path().starts_with("/static/");
    let mut response = next.run(request).await;
    let status = response.status();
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
    // The names of the React build's files change with their content, so a
    // found one keeps the long cache lifetime its handler set.
    if !(hashed_file && status == StatusCode::OK) {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
}

#[derive(Deserialize)]
pub(crate) struct ElectionInput {
    pub(crate) name: String,
    pub(crate) date: String,
    pub(crate) scope: String,
    /// Select value: an existing district name, or `NEW` to add
    /// `new_district` as managed reference data.
    pub(crate) district: Option<String>,
    pub(crate) new_district: Option<String>,
    /// Select value: an existing section name, or `NEW` to add
    /// `new_section` under the resolved district.
    pub(crate) section: Option<String>,
    pub(crate) new_section: Option<String>,
}

pub(crate) fn election_scope(
    kind: &str,
    district: Option<String>,
    section: Option<String>,
) -> Option<ElectionScope> {
    Some(match kind {
        "national" => ElectionScope::National,
        "district" => ElectionScope::District(district.unwrap_or_default()),
        "section" => ElectionScope::Section {
            district: district.unwrap_or_default(),
            section: section.unwrap_or_default(),
        },
        _ => return None,
    })
}

pub(crate) fn store_error_status(error: &StoreError) -> StatusCode {
    match error {
        StoreError::Busy => StatusCode::SERVICE_UNAVAILABLE,
        StoreError::PositionSessionStarted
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
        | StoreError::StageNamesLocked
        | StoreError::ReferenceExists => StatusCode::CONFLICT,
        StoreError::PositionOutOfScope
        | StoreError::InvalidStageName(_)
        | StoreError::InvalidPositionRule(_)
        | StoreError::InvalidReference(_)
        | StoreError::ExceptionReasonRequired
        | StoreError::ReasonRequired
        | StoreError::SessionRule(_)
        | StoreError::NoNominees => StatusCode::BAD_REQUEST,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

/// The gate for the actions that need a typed reason: void, vacate and roll
/// corrections. Every other action is a confirm button with a fixed wording in
/// the audit log.
///
/// Trims the reason and returns it, or `Err` when it is empty. TOTP and the
/// step-up step are deferred (plan section 2, M5 decision 19), so there is no
/// step-up check here. This is the single place to add one back.
///
/// The caller writes the audit entry with the returned reason in the same writer
/// command as the change.
pub(crate) fn require_reason(reason: &str) -> Result<&str, ()> {
    let trimmed = reason.trim();
    if trimmed.is_empty() {
        Err(())
    } else {
        Ok(trimmed)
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

/// Parses the workbook upload and classifies its rows.
pub(crate) async fn read_excel_upload(
    multipart: &mut Multipart,
) -> Result<(Vec<u8>, bool, bool), String> {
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

pub(crate) async fn classify_rows(
    store: &store::Store,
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
    Ok(roll::preview_import(
        rows,
        &existing,
        &references,
        update_matches,
    ))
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

async fn favicon() -> StatusCode {
    StatusCode::NO_CONTENT
}
