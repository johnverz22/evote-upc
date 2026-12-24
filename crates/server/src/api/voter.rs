//! Enrollment, unlock and submit for the voter's phone. Every rule is the one
//! the server-rendered pages use (`voter_web`).

use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, Request, State},
    http::{HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};

use crate::AppState;
use crate::api::types::{
    Ballot, Candidate, EnrollRecord, OkBody, SectionRef, VoterFields, VoterStatus,
};
use crate::api::{ApiError, ApiJson};
use crate::enrollment::{
    CookieCredentialStore, CredentialStore, ENROLL_COOKIE, PIN_BUSY_RETRY_AFTER, VOTER_COOKIE,
    VoterSession, set_cookie,
};
use crate::voter_web::{
    BallotRefusal, ClientIp, ConfirmForm, ConfirmRefusal, DeviceRefusal, GuardRefusal, MatchForm,
    MatchRefusal, PinRefusal, PinSetupForm, SubmitForm, SubmitRefusal, UnlockForm, UnlockRefusal,
    check_voter_session, complete_enrollment, confirm_record, current_device,
    forget_device_cookies, load_ballot, match_voter, record_ballot, submit_retry_after,
    ticket_record, unlock_voter,
};
use crate::web;

/// A submit body is a 32-character code and 608 hex characters of sealed
/// ballot (M6 decision 4).
const MAX_SUBMIT_BYTES: usize = 1024;

pub(super) fn router(state: &AppState) -> Router<AppState> {
    let unlocked = Router::new()
        .route("/api/voter/ballot", get(ballot))
        .route(
            "/api/voter/submit",
            post(submit).layer(DefaultBodyLimit::max(MAX_SUBMIT_BYTES)),
        )
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            require_unlock,
        ));

    Router::new()
        .route("/api/voter/enroll/match", post(enroll_match))
        .route(
            "/api/voter/enroll/confirm",
            get(enroll_record).post(enroll_confirm),
        )
        .route("/api/voter/enroll/pin", post(enroll_pin))
        .route("/api/voter/status", get(status))
        .route("/api/voter/unlock", post(unlock))
        .merge(unlocked)
}

fn ok() -> Json<OkBody> {
    Json(OkBody { ok: true })
}

fn busy() -> ApiError {
    let error = ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "busy",
        "The server is busy. Please try again in a few seconds.",
    );
    match PIN_BUSY_RETRY_AFTER.parse() {
        Ok(seconds) => error.retry_after(seconds),
        Err(_) => error,
    }
}

fn rate_limited(seconds: u64) -> ApiError {
    ApiError::new(
        StatusCode::TOO_MANY_REQUESTS,
        "rate_limited",
        "Too many attempts. Please wait and try again.",
    )
    .retry_after(seconds)
}

fn enrollment_closed() -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        "enrollment_closed",
        "Enrollment is not open.",
    )
}

fn start_again() -> ApiError {
    ApiError::new(
        StatusCode::UNAUTHORIZED,
        "start_again",
        "Your enrollment timed out. Please start again.",
    )
}

fn device_error(refusal: DeviceRefusal) -> ApiError {
    let (status, code, message) = match refusal {
        DeviceRefusal::NotEnrolled => (
            StatusCode::UNAUTHORIZED,
            "not_enrolled",
            "This phone is not enrolled.",
        ),
        DeviceRefusal::Pending => (
            StatusCode::FORBIDDEN,
            "pending_approval",
            "Your enrollment is waiting for operator approval.",
        ),
        DeviceRefusal::Locked => (
            StatusCode::FORBIDDEN,
            "device_locked",
            "Too many wrong PIN attempts. Please see the operator to clear the lockout.",
        ),
        DeviceRefusal::Revoked => (
            StatusCode::FORBIDDEN,
            "device_revoked",
            "This device has been revoked. Please enroll again or see the operator.",
        ),
        DeviceRefusal::Stale => (
            StatusCode::FORBIDDEN,
            "enrollment_expired",
            "This enrollment is no longer valid. Please enroll again.",
        ),
    };
    ApiError::new(status, code, message)
}

async fn enroll_match(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    ApiJson(form): ApiJson<MatchForm>,
) -> Result<Response, ApiError> {
    let ticket = match_voter(&state, &client_ip, &form)
        .await
        .map_err(|refusal| match refusal {
            MatchRefusal::Closed => enrollment_closed(),
            MatchRefusal::RateLimited(wait) => rate_limited(wait.as_secs()),
            MatchRefusal::NoMatch { .. } => ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "no_match",
                "We could not match those details. Check your license number and birthdate \
                 and try again.",
            ),
            MatchRefusal::Store(error) => error.into(),
        })?;
    let mut headers = HeaderMap::new();
    set_cookie(&mut headers, web::set_cookie_header(ENROLL_COOKIE, &ticket));
    Ok((headers, ok()).into_response())
}

fn confirm_error(refusal: ConfirmRefusal) -> ApiError {
    match refusal {
        ConfirmRefusal::Expired => start_again(),
        ConfirmRefusal::Invalid(invalid) => ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_record",
            invalid.errors.join("; "),
        ),
        ConfirmRefusal::Store(error) => error.into(),
    }
}

/// The record to check, what is already waiting for approval and the names to
/// choose from.
async fn enroll_record(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let record = ticket_record(&state, &headers)
        .await
        .map_err(confirm_error)?;
    let refs = state.store.roll_reference_data().await?;
    let voter = &record.voter;
    let sections = refs
        .sections
        .iter()
        .map(|(district, section)| SectionRef {
            district: district.clone(),
            section: section.clone(),
        })
        .collect();
    Ok(Json(EnrollRecord {
        voter: VoterFields {
            first_name: voter.first_name.clone(),
            middle_name: voter.middle_name.clone(),
            last_name: voter.last_name.clone(),
            license_number: voter.license_number.clone(),
            birth_date: voter.birth_date.clone(),
            sex: voter.sex.clone(),
            district: voter.district.clone(),
            section: voter.section.clone(),
        },
        pending: record.pending.clone(),
        districts: refs.districts,
        sections,
    })
    .into_response())
}

/// `{"confirm": "ok"}` accepts the record; otherwise the body is the corrected
/// record.
async fn enroll_confirm(
    State(state): State<AppState>,
    headers: HeaderMap,
    ApiJson(form): ApiJson<ConfirmForm>,
) -> Result<Response, ApiError> {
    confirm_record(&state, &headers, &form)
        .await
        .map_err(confirm_error)?;
    Ok(ok().into_response())
}

async fn enroll_pin(
    State(state): State<AppState>,
    headers: HeaderMap,
    ApiJson(form): ApiJson<PinSetupForm>,
) -> Result<Response, ApiError> {
    let outcome = complete_enrollment(&state, &headers, &form).await;
    let mut cookies = HeaderMap::new();
    set_cookie(&mut cookies, web::clear_cookie_header(ENROLL_COOKIE));
    let secret = outcome.map_err(|refusal| match refusal {
        PinRefusal::Expired => start_again(),
        PinRefusal::Invalid => ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_pin",
            "Enter matching 4-digit PINs that avoid repeated digits, sequences, or your \
             birthdate.",
        ),
        PinRefusal::Busy => busy(),
        PinRefusal::AlreadyEnrolled => ApiError::new(
            StatusCode::CONFLICT,
            "already_enrolled",
            "This voter already has an enrolled device. Ask the operator to revoke it before \
             enrolling again.",
        )
        .with_cookies(&cookies),
        PinRefusal::Closed => enrollment_closed().with_cookies(&cookies),
        PinRefusal::Store(error) => ApiError::from(error).with_cookies(&cookies),
    })?;
    set_cookie(&mut cookies, CookieCredentialStore.issue(&secret));
    Ok((cookies, ok()).into_response())
}

/// Where this phone stands, so the app knows which screen to show.
async fn status(State(state): State<AppState>, headers: HeaderMap) -> Result<Response, ApiError> {
    let election = state.store.voter_election().await?;
    let mut cookies = HeaderMap::new();
    let mut unlocked = false;
    let device = match current_device(&state, &headers).await? {
        Ok(device) => {
            unlocked = web::cookie_value(&headers, VOTER_COOKIE)
                .and_then(|token| state.voter_sessions.peek(&token, device.id))
                .is_some_and(|s| state.controller.is_running(s.position_session_id));
            "active"
        }
        Err(DeviceRefusal::NotEnrolled) => "none",
        Err(DeviceRefusal::Pending) => "pending_approval",
        Err(DeviceRefusal::Locked) => "locked",
        Err(DeviceRefusal::Revoked) => {
            cookies = forget_device_cookies();
            "revoked"
        }
        Err(DeviceRefusal::Stale) => {
            cookies = forget_device_cookies();
            "expired"
        }
    };
    let enrollment_open = election
        .as_ref()
        .is_some_and(|e| e.status == "registration");
    let body = Json(VoterStatus {
        election: election.map(|e| e.name),
        enrollment_open,
        device: device.to_owned(),
        unlocked,
    });
    Ok((cookies, body).into_response())
}

async fn unlock(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
    ApiJson(form): ApiJson<UnlockForm>,
) -> Result<Response, ApiError> {
    let token = unlock_voter(&state, &client_ip, &headers, &form)
        .await
        .map_err(|refusal| match refusal {
            UnlockRefusal::Device(device) => {
                let error = device_error(device);
                if matches!(device, DeviceRefusal::Revoked | DeviceRefusal::Stale) {
                    error.with_cookies(&forget_device_cookies())
                } else {
                    error
                }
            }
            UnlockRefusal::NoOpenPosition => ApiError::new(
                StatusCode::CONFLICT,
                "no_open_position",
                "No position is open. Unlock your device when a position opens.",
            ),
            UnlockRefusal::WrongPin => ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "wrong_pin",
                "Incorrect PIN. Try again.",
            ),
            UnlockRefusal::LockedOut => device_error(DeviceRefusal::Locked),
            UnlockRefusal::RateLimited(wait) => rate_limited(wait.as_secs()),
            UnlockRefusal::Busy => busy(),
            UnlockRefusal::RevokedNow => {
                device_error(DeviceRefusal::Revoked).with_cookies(&forget_device_cookies())
            }
            UnlockRefusal::NotActive => ApiError::new(
                StatusCode::FORBIDDEN,
                "not_active",
                "Your device is not active.",
            ),
            UnlockRefusal::Store(error) => error.into(),
        })?;
    let mut cookies = HeaderMap::new();
    set_cookie(&mut cookies, web::set_cookie_header(VOTER_COOKIE, &token));
    Ok((cookies, ok()).into_response())
}

/// Lets only an unlocked voter of the running session through.
async fn require_unlock(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Response {
    let headers = request.headers().clone();
    match check_voter_session(&state, &headers).await {
        Ok(session) => {
            request.extensions_mut().insert(session);
            next.run(request).await
        }
        Err(refusal) => {
            let cookies = refusal.cleared_cookies();
            let error = match refusal {
                GuardRefusal::Device(device) => device_error(device),
                GuardRefusal::NotUnlocked | GuardRefusal::SessionEnded => ApiError::new(
                    StatusCode::UNAUTHORIZED,
                    "unlock_required",
                    "Unlock with your PIN to continue.",
                ),
                GuardRefusal::Store(error) => error.into(),
            };
            error.with_cookies(&cookies).into_response()
        }
    }
}

/// The candidates and the key to seal to. The choice "abstain" is nominee 0
/// and is added by the app.
async fn ballot(
    State(state): State<AppState>,
    Extension(voter_session): Extension<VoterSession>,
) -> Result<Response, ApiError> {
    let ballot = load_ballot(&state, &voter_session)
        .await
        .map_err(|refusal| {
            let (status, code, message) = match refusal {
                BallotRefusal::Paused => (
                    StatusCode::CONFLICT,
                    "paused",
                    "Voting is paused. Please wait for the operator.",
                ),
                BallotRefusal::NoPosition => (
                    StatusCode::CONFLICT,
                    "no_open_position",
                    "No position is open. Wait for the next position to open.",
                ),
                BallotRefusal::OtherSession => (
                    StatusCode::UNAUTHORIZED,
                    "unlock_required",
                    "Unlock with your PIN to continue.",
                ),
                BallotRefusal::KeyUnavailable | BallotRefusal::NoCandidates => (
                    StatusCode::CONFLICT,
                    "ballot_unavailable",
                    "The ballot is not available.",
                ),
                BallotRefusal::NotEligible => (
                    StatusCode::FORBIDDEN,
                    "not_eligible",
                    "You are not eligible to vote in this position.",
                ),
                BallotRefusal::Store(error) => return ApiError::from(error),
            };
            ApiError::new(status, code, message)
        })?;
    let candidates = ballot
        .candidates
        .iter()
        .map(|n| Candidate {
            id: n.id,
            name: n.display_name.clone(),
        })
        .collect();
    Ok(Json(Ballot {
        session_id: ballot.session_id,
        position_title: ballot.position_title,
        stage: ballot.stage,
        stage_label: ballot.stage_label,
        public_key: ballot.public_key,
        candidates,
    })
    .into_response())
}

fn submit_error(refusal: &SubmitRefusal) -> ApiError {
    let (status, message) = refusal.describe();
    let code = match refusal {
        SubmitRefusal::Closed => "closed",
        SubmitRefusal::Malformed => "malformed_ballot",
        SubmitRefusal::NotEligible => "not_eligible",
        SubmitRefusal::AlreadyVoted => "already_voted",
        SubmitRefusal::CodeRefused => "ballot_refused",
        SubmitRefusal::Store(_) if refusal.is_retryable() => "busy",
        SubmitRefusal::Store(_) => "internal",
    };
    let error = ApiError::new(status, code, message);
    if refusal.is_retryable() {
        error.retry_after(u64::from(submit_retry_after()))
    } else {
        error
    }
}

/// One sealed ballot. Nothing here logs the body, the code or the voter.
async fn submit(
    State(state): State<AppState>,
    Extension(voter_session): Extension<VoterSession>,
    headers: HeaderMap,
    ApiJson(form): ApiJson<SubmitForm>,
) -> Result<Response, ApiError> {
    let receipt = record_ballot(&state, &voter_session, &headers, &form)
        .await
        .map_err(|refusal| submit_error(&refusal))?;
    let mut cookies = HeaderMap::new();
    set_cookie(&mut cookies, web::clear_cookie_header(VOTER_COOKIE));
    Ok((cookies, Json(receipt)).into_response())
}
