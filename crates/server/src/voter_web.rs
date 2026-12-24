//! Voter enrollment, PIN unlock, voting session guard, and operator enrollment
//! management routes.

use std::{
    net::SocketAddr,
    time::{Duration, Instant},
};

use axum::{
    extract::{ConnectInfo, FromRequestParts},
    http::{HeaderMap, StatusCode, header, request::Parts},
};
use election_core::{audit::sha256_hex, pin::validate_pin};
use roll::{Voter, license_match_key, normalize_license, parse_birth_date_input, validate_voter};
use serde::{Deserialize, Serialize};
use store::{DeviceRecord, NomineeRecord, StagedCorrection, StoreError};

use crate::{
    AppState,
    enrollment::{
        CookieCredentialStore, CredentialStore, DeviceAuthOutcome, ENROLL_COOKIE, EnrollmentTicket,
        PinHashBusy, UnlockOutcome, VOTER_COOKIE, VoterSession, authenticate_device, device_label,
        now_unix_secs, set_cookie, unlock_attempt,
    },
    web,
};

/// Extracts the client's socket IP address from `ConnectInfo<SocketAddr>`.
///
/// `X-Forwarded-For` and `Forwarded` headers are intentionally ignored until
/// Caddy reverse-proxy support is added in M8.6.
#[derive(Clone, Debug)]
pub(crate) struct ClientIp(pub(crate) String);

impl<S> FromRequestParts<S> for ClientIp
where
    S: Send + Sync,
{
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let ip = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|ConnectInfo(addr)| addr.ip().to_string())
            .unwrap_or_else(|| "127.0.0.1".to_owned());
        Ok(Self(ip))
    }
}

#[derive(Deserialize)]
pub(crate) struct MatchForm {
    pub(crate) license_number: String,
    pub(crate) birth_date: String,
}

/// Why a license number and birthdate did not start an enrollment.
pub(crate) enum MatchRefusal {
    Closed,
    RateLimited(Duration),
    /// No record matches.
    NoMatch,
    Store(StoreError),
}

/// Matches a voter against the roll and issues an enrollment ticket.
pub(crate) async fn match_voter(
    state: &AppState,
    client_ip: &str,
    form: &MatchForm,
) -> Result<String, MatchRefusal> {
    let live = state
        .store
        .voter_election()
        .await
        .map_err(MatchRefusal::Store)?;
    // Enrollment closes when voting opens (`R` counts enrolled voters).
    let Some(election) = live.filter(|e| e.status == "registration") else {
        return Err(MatchRefusal::Closed);
    };

    // Voters type both values without dashes; dashes and spaces are accepted and
    // ignored, and stored values are not changed (docs/ui-revision-plan.md, decision 12).
    let normalized_license = license_match_key(&form.license_number);
    let license_hash = sha256_hex(normalized_license.as_bytes());
    let now = Instant::now();
    state
        .limits
        .check_match_at(client_ip, &license_hash, now)
        .map_err(MatchRefusal::RateLimited)?;

    let birth_input = parse_birth_date_input(&form.birth_date);
    let matched_voter = if normalized_license.is_empty() {
        None
    } else if let Some(birth_iso) = birth_input {
        state
            .store
            .find_voter_by_license(election.id, &normalized_license)
            .await
            .map_err(MatchRefusal::Store)?
            .filter(|voter| voter.voter.birth_date == birth_iso)
    } else {
        None
    };

    let Some(voter) = matched_voter else {
        state
            .limits
            .record_match_failure_at(client_ip, &license_hash, now);
        return Err(MatchRefusal::NoMatch);
    };

    let birth_date =
        store::parse_civil_date(&voter.voter.birth_date).map_err(MatchRefusal::Store)?;
    Ok(state
        .enroll_tickets
        .issue(election.id, voter.id, birth_date))
}

/// The roll record behind an enrollment ticket.
pub(crate) struct TicketRecord {
    pub(crate) token: String,
    pub(crate) ticket: EnrollmentTicket,
    pub(crate) voter: Voter,
    /// Fields with a correction already waiting for the operator.
    pub(crate) pending: Vec<String>,
}

/// A corrected record that did not pass validation.
pub(crate) struct InvalidRecord {
    pub(crate) errors: Vec<String>,
}

/// Why the confirm step did not go through.
pub(crate) enum ConfirmRefusal {
    /// No usable enrollment ticket: start again.
    Expired,
    Invalid(Box<InvalidRecord>),
    Store(StoreError),
}

pub(crate) async fn ticket_record(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<TicketRecord, ConfirmRefusal> {
    let token = web::cookie_value(headers, ENROLL_COOKIE).ok_or(ConfirmRefusal::Expired)?;
    let ticket = state
        .enroll_tickets
        .get(&token)
        .ok_or(ConfirmRefusal::Expired)?;
    let record = state
        .store
        .voter_by_id(ticket.voter_id)
        .await
        .map_err(ConfirmRefusal::Store)?
        .ok_or(ConfirmRefusal::Expired)?;
    let pending = state
        .store
        .pending_correction_fields(ticket.voter_id)
        .await
        .map_err(ConfirmRefusal::Store)?;
    Ok(TicketRecord {
        token,
        ticket,
        voter: record.voter,
        pending,
    })
}

#[derive(Deserialize)]
pub(crate) struct ConfirmForm {
    pub(crate) confirm: Option<String>,
    first_name: Option<String>,
    middle_name: Option<String>,
    last_name: Option<String>,
    license_number: Option<String>,
    birth_date: Option<String>,
    sex: Option<String>,
    district: Option<String>,
    section: Option<String>,
}

/// Accepts the record as it stands, or stages the voter's corrections on the
/// enrollment ticket.
pub(crate) async fn confirm_record(
    state: &AppState,
    headers: &HeaderMap,
    form: &ConfirmForm,
) -> Result<(), ConfirmRefusal> {
    let TicketRecord {
        token,
        ticket,
        voter,
        pending,
    } = ticket_record(state, headers).await?;
    let refs = state
        .store
        .roll_reference_data()
        .await
        .map_err(ConfirmRefusal::Store)?;

    if form.confirm.as_deref() == Some("ok") {
        return if state.enroll_tickets.set_corrections(&token, Vec::new()) {
            Ok(())
        } else {
            Err(ConfirmRefusal::Expired)
        };
    }

    let roll = &voter;
    let is_pending = |field: &str| pending.iter().any(|p| p == field);

    let candidate = Voter {
        first_name: if is_pending("first_name") {
            roll.first_name.clone()
        } else {
            form.first_name
                .as_deref()
                .unwrap_or_default()
                .trim()
                .to_owned()
        },
        middle_name: if is_pending("middle_name") {
            roll.middle_name.clone()
        } else {
            form.middle_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        },
        last_name: if is_pending("last_name") {
            roll.last_name.clone()
        } else {
            form.last_name
                .as_deref()
                .unwrap_or_default()
                .trim()
                .to_owned()
        },
        license_number: if is_pending("license_number") {
            roll.license_number.clone()
        } else {
            normalize_license(form.license_number.as_deref().unwrap_or_default())
        },
        birth_date: if is_pending("birth_date") {
            roll.birth_date.clone()
        } else {
            form.birth_date
                .as_deref()
                .unwrap_or_default()
                .trim()
                .to_owned()
        },
        sex: if is_pending("sex") {
            roll.sex.clone()
        } else {
            form.sex.as_deref().unwrap_or_default().trim().to_owned()
        },
        district: if is_pending("district") {
            roll.district.clone()
        } else {
            form.district
                .as_deref()
                .unwrap_or_default()
                .trim()
                .to_owned()
        },
        section: if is_pending("section") {
            roll.section.clone()
        } else {
            form.section
                .as_deref()
                .unwrap_or_default()
                .trim()
                .to_owned()
        },
        license_level: roll.license_level.clone(),
    };

    let mut errors: Vec<String> = validate_voter(&candidate, &refs)
        .into_iter()
        .map(|e| format!("{}: {}", e.field, e.reason))
        .collect();

    if candidate.license_number != roll.license_number
        && !candidate.license_number.is_empty()
        && state
            .store
            .license_exists_in_election(
                ticket.election_id,
                &candidate.license_number,
                ticket.voter_id,
            )
            .await
            .map_err(ConfirmRefusal::Store)?
    {
        errors.push("license_number: already used in this election".to_owned());
    }

    if !errors.is_empty() {
        return Err(ConfirmRefusal::Invalid(Box::new(InvalidRecord { errors })));
    }

    let mut staged = Vec::new();
    let mut push_if_changed = |field: &str, old: Option<&str>, new: Option<&str>| {
        if !is_pending(field) && old != new {
            staged.push(StagedCorrection {
                field: field.to_owned(),
                old_value: old.map(str::to_owned),
                new_value: new.map(str::to_owned),
            });
        }
    };
    push_if_changed(
        "first_name",
        Some(&roll.first_name),
        Some(&candidate.first_name),
    );
    push_if_changed(
        "middle_name",
        roll.middle_name.as_deref().filter(|s| !s.is_empty()),
        candidate.middle_name.as_deref().filter(|s| !s.is_empty()),
    );
    push_if_changed(
        "last_name",
        Some(&roll.last_name),
        Some(&candidate.last_name),
    );
    push_if_changed(
        "license_number",
        Some(&roll.license_number),
        Some(&candidate.license_number),
    );
    push_if_changed(
        "birth_date",
        Some(&roll.birth_date),
        Some(&candidate.birth_date),
    );
    push_if_changed("sex", Some(&roll.sex), Some(&candidate.sex));
    push_if_changed("district", Some(&roll.district), Some(&candidate.district));
    push_if_changed("section", Some(&roll.section), Some(&candidate.section));

    if state.enroll_tickets.set_corrections(&token, staged) {
        Ok(())
    } else {
        Err(ConfirmRefusal::Expired)
    }
}

#[derive(Deserialize)]
pub(crate) struct PinSetupForm {
    pin: String,
    pin_confirm: String,
}

/// Why the PIN step did not enroll the phone.
pub(crate) enum PinRefusal {
    Expired,
    Invalid,
    Busy,
    /// The three below happen after the single-use ticket is consumed.
    AlreadyEnrolled,
    Closed,
    Store(StoreError),
}

/// Enrolls this phone and returns the new device secret for its cookie.
pub(crate) async fn complete_enrollment(
    state: &AppState,
    headers: &HeaderMap,
    form: &PinSetupForm,
) -> Result<String, PinRefusal> {
    let token = web::cookie_value(headers, ENROLL_COOKIE).ok_or(PinRefusal::Expired)?;
    let ticket = state
        .enroll_tickets
        .get(&token)
        .ok_or(PinRefusal::Expired)?;

    if form.pin != form.pin_confirm || validate_pin(&form.pin, ticket.birth_date).is_err() {
        return Err(PinRefusal::Invalid);
    }

    let pin_hash = state
        .pin_hasher
        .hash_pin(&form.pin)
        .await
        .map_err(|PinHashBusy| PinRefusal::Busy)?;

    // Consume the single-use ticket only after PIN validation and hashing succeed.
    let ticket = state
        .enroll_tickets
        .take(&token)
        .ok_or(PinRefusal::Expired)?;

    let secret = web::new_token();
    let token_hash = sha256_hex(secret.as_bytes());
    let label = device_label(
        headers
            .get(header::USER_AGENT)
            .and_then(|v| v.to_str().ok()),
    );

    match state
        .store
        .enroll_device(
            ticket.election_id,
            ticket.voter_id,
            &token_hash,
            &pin_hash,
            &label,
            ticket.staged_corrections,
        )
        .await
    {
        Ok(_) => Ok(secret),
        Err(StoreError::DeviceAlreadyLive) => Err(PinRefusal::AlreadyEnrolled),
        Err(StoreError::ElectionState) => Err(PinRefusal::Closed),
        Err(err) => Err(PinRefusal::Store(err)),
    }
}

// ---------------------------------------------------------------------------
// Voting unlock & session guard (M4.6 & M4.8)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub(crate) struct UnlockForm {
    pin: String,
}

/// Why this phone's device credential cannot be used.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DeviceRefusal {
    NotEnrolled,
    Pending,
    Locked,
    Revoked,
    /// Enrolled for another election, or older than the cap.
    Stale,
}

/// Reads and checks the device credential of one request.
pub(crate) async fn current_device(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<Result<DeviceRecord, DeviceRefusal>, StoreError> {
    let secret = CookieCredentialStore.read(headers);
    let live_id = state.store.voter_election().await?.map(|e| e.id);
    let outcome =
        authenticate_device(&state.store, live_id, secret.as_deref(), now_unix_secs()).await?;
    Ok(match outcome {
        DeviceAuthOutcome::Valid(device) => Ok(device),
        DeviceAuthOutcome::PendingApproval(_) => Err(DeviceRefusal::Pending),
        DeviceAuthOutcome::Locked(_) => Err(DeviceRefusal::Locked),
        DeviceAuthOutcome::Revoked => Err(DeviceRefusal::Revoked),
        DeviceAuthOutcome::WrongElection | DeviceAuthOutcome::Expired => Err(DeviceRefusal::Stale),
        DeviceAuthOutcome::Unknown => Err(DeviceRefusal::NotEnrolled),
    })
}

/// `Set-Cookie` values that forget both the device and the unlock.
pub(crate) fn forget_device_cookies() -> HeaderMap {
    let mut headers = HeaderMap::new();
    set_cookie(&mut headers, CookieCredentialStore.clear());
    set_cookie(&mut headers, web::clear_cookie_header(VOTER_COOKIE));
    headers
}

/// Why a PIN did not unlock voting.
pub(crate) enum UnlockRefusal {
    Device(DeviceRefusal),
    NoOpenPosition,
    WrongPin,
    LockedOut,
    RateLimited(Duration),
    Busy,
    /// The device was revoked while the PIN was being checked.
    RevokedNow,
    NotActive,
    Store(StoreError),
}

/// Checks the PIN and returns a new voter session token.
pub(crate) async fn unlock_voter(
    state: &AppState,
    client_ip: &str,
    headers: &HeaderMap,
    form: &UnlockForm,
) -> Result<String, UnlockRefusal> {
    let device = current_device(state, headers)
        .await
        .map_err(UnlockRefusal::Store)?
        .map_err(UnlockRefusal::Device)?;

    // A voter can unlock only while a session is open, and the unlock is bound
    // to that session (M5 decision 15). Refused before any PIN work is done.
    let position_session_id = state
        .controller
        .open_session_id()
        .ok_or(UnlockRefusal::NoOpenPosition)?;

    let outcome = unlock_attempt(
        &state.store,
        &state.pin_hasher,
        &state.limits,
        &state.device_locks,
        device.id,
        client_ip,
        &form.pin,
    )
    .await
    .map_err(UnlockRefusal::Store)?;

    match outcome {
        UnlockOutcome::Unlocked => {
            let prev = web::cookie_value(headers, VOTER_COOKIE);
            Ok(state.voter_sessions.create(
                device.id,
                device.voter_id,
                device.election_id,
                position_session_id,
                prev.as_deref(),
            ))
        }
        UnlockOutcome::WrongPin { locked: true, .. } | UnlockOutcome::Locked => {
            Err(UnlockRefusal::LockedOut)
        }
        UnlockOutcome::WrongPin { locked: false, .. } => Err(UnlockRefusal::WrongPin),
        UnlockOutcome::RateLimited(retry_after) => Err(UnlockRefusal::RateLimited(retry_after)),
        UnlockOutcome::Busy => Err(UnlockRefusal::Busy),
        UnlockOutcome::Revoked => Err(UnlockRefusal::RevokedNow),
        UnlockOutcome::NotActive => Err(UnlockRefusal::NotActive),
    }
}

/// Why a request does not carry a usable unlock.
pub(crate) enum GuardRefusal {
    Device(DeviceRefusal),
    NotUnlocked,
    SessionEnded,
    Store(StoreError),
}

impl GuardRefusal {
    /// The cookies this refusal makes the phone forget.
    pub(crate) fn cleared_cookies(&self) -> HeaderMap {
        match self {
            Self::Device(DeviceRefusal::Revoked | DeviceRefusal::Stale) => forget_device_cookies(),
            Self::Device(DeviceRefusal::Pending | DeviceRefusal::Locked) | Self::SessionEnded => {
                let mut headers = HeaderMap::new();
                set_cookie(&mut headers, web::clear_cookie_header(VOTER_COOKIE));
                headers
            }
            Self::Device(DeviceRefusal::NotEnrolled) | Self::NotUnlocked | Self::Store(_) => {
                HeaderMap::new()
            }
        }
    }
}

/// Re-reads the device credential and verifies the unlocked voter session.
pub(crate) async fn check_voter_session(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<VoterSession, GuardRefusal> {
    let voter_tok = web::cookie_value(headers, VOTER_COOKIE);
    let forget = || {
        if let Some(tok) = voter_tok.as_deref() {
            state.voter_sessions.remove(tok);
        }
    };
    let device = match current_device(state, headers)
        .await
        .map_err(GuardRefusal::Store)?
    {
        Ok(device) => device,
        Err(refusal) => {
            if refusal != DeviceRefusal::NotEnrolled {
                forget();
            }
            return Err(GuardRefusal::Device(refusal));
        }
    };

    let session = voter_tok
        .as_deref()
        .and_then(|tok| state.voter_sessions.authenticate(tok, device.id))
        .ok_or(GuardRefusal::NotUnlocked)?;
    // The unlock ends with the session it was bound to (S5, M5 decision 15).
    if !state.controller.is_running(session.position_session_id) {
        forget();
        return Err(GuardRefusal::SessionEnded);
    }
    Ok(session)
}

/// What one voter's ballot shows.
pub(crate) struct BallotData {
    pub(crate) session_id: i64,
    /// The session's public sealing key, hex.
    pub(crate) public_key: String,
    pub(crate) position_title: String,
    pub(crate) stage: i64,
    pub(crate) stage_label: String,
    pub(crate) candidates: Vec<NomineeRecord>,
}

/// Why there is no ballot to show.
pub(crate) enum BallotRefusal {
    Paused,
    NoPosition,
    /// The unlock belongs to an earlier session.
    OtherSession,
    KeyUnavailable,
    NoCandidates,
    NotEligible,
    Store(StoreError),
}

/// Loads the ballot for the session bound to this unlocked voter.
pub(crate) async fn load_ballot(
    state: &AppState,
    voter_session: &VoterSession,
) -> Result<BallotData, BallotRefusal> {
    let Some(open_id) = state.controller.open_session_id() else {
        let phase = state.controller.live_snapshot().state.phase;
        return Err(if phase == crate::controller::PublicPhase::Paused {
            BallotRefusal::Paused
        } else {
            BallotRefusal::NoPosition
        });
    };
    if open_id != voter_session.position_session_id {
        return Err(BallotRefusal::OtherSession);
    }
    let current = state
        .store
        .unfinished_session()
        .await
        .map_err(BallotRefusal::Store)?
        .filter(|session| session.id == open_id)
        .ok_or(BallotRefusal::NoPosition)?;
    let info = state
        .store
        .ballot_page_info(current.id)
        .await
        .map_err(BallotRefusal::Store)?
        .ok_or(BallotRefusal::KeyUnavailable)?;
    if !state
        .store
        .voter_in_position_scope(current.position_id, voter_session.voter_id)
        .await
        .map_err(BallotRefusal::Store)?
    {
        return Err(BallotRefusal::NotEligible);
    }
    let stage = if current.stage == election_core::session::Stage::Two.number() {
        election_core::session::Stage::Two
    } else {
        election_core::session::Stage::One
    };
    let stage_label = state
        .store
        .stage_names(current.election_id)
        .await
        .map_err(BallotRefusal::Store)?
        .unwrap_or_default()
        .label_for(stage);
    let candidates = state
        .store
        .ballot_candidates(current.position_id, stage)
        .await
        .map_err(BallotRefusal::Store)?;
    if candidates.is_empty() {
        return Err(BallotRefusal::NoCandidates);
    }
    Ok(BallotData {
        session_id: current.id,
        public_key: hex::encode(info.ballot_public_key),
        position_title: info.position.title,
        stage: current.stage,
        stage_label,
        candidates,
    })
}

/// The form `ballot.js` posts to `/vote/submit` (M6 decision 4). The CSRF
/// field is checked by the middleware and ignored here.
#[derive(Deserialize)]
pub(crate) struct SubmitForm {
    inclusion_code: String,
    sealed_payload: String,
}

/// `Retry-After` for a 503 on the submit path: 1 to 3 seconds, jittered so a
/// crowd of retrying phones does not return in step (M6 decision 14).
pub(crate) fn submit_retry_after() -> u8 {
    let mut byte = [0_u8; 1];
    if getrandom::fill(&mut byte).is_ok() {
        1 + (byte[0] % 3)
    } else {
        2
    }
}

/// What a phone keeps after a recorded ballot.
#[derive(Serialize)]
pub(crate) struct Receipt {
    pub(crate) inclusion_code: String,
    pub(crate) qr_svg: String,
}

/// Why a ballot was not receipted.
pub(crate) enum SubmitRefusal {
    Closed,
    Malformed,
    NotEligible,
    AlreadyVoted,
    CodeRefused,
    Store(StoreError),
}

impl SubmitRefusal {
    /// Whether nothing was recorded and the same code may be sent again.
    pub(crate) fn is_retryable(&self) -> bool {
        matches!(
            self,
            Self::Store(
                StoreError::Busy | StoreError::SubmitFailed(_) | StoreError::SpoolFailed(_)
            )
        )
    }

    /// The status and the words for the voter.
    pub(crate) fn describe(&self) -> (StatusCode, &'static str) {
        match self {
            Self::Closed => (
                StatusCode::GONE,
                "Voting for this position has closed. Your ballot was not recorded.",
            ),
            Self::Malformed => (StatusCode::BAD_REQUEST, "Malformed ballot."),
            Self::NotEligible => (
                StatusCode::FORBIDDEN,
                "You are not eligible to vote in this position.",
            ),
            Self::AlreadyVoted => (
                StatusCode::CONFLICT,
                "A ballot has already been recorded for you in this session.",
            ),
            Self::CodeRefused => (
                StatusCode::BAD_REQUEST,
                "This ballot cannot be accepted. Ask a helper at the desk.",
            ),
            Self::Store(_) if self.is_retryable() => (
                StatusCode::SERVICE_UNAVAILABLE,
                "The server is busy. Please try again.",
            ),
            Self::Store(_) => (StatusCode::INTERNAL_SERVER_ERROR, "Something went wrong."),
        }
    }
}

/// Records one sealed ballot from an unlocked, eligible voter.
///
/// Order of checks (M6 decision 5): the permit first (a cheap refusal once the
/// session is closing), then the form, then the voter's scope, then the
/// writer, which checks idempotency, spools, and records participation. The
/// receipt is returned only after the spool entry and the participation
/// row are durable, and the voter session ends in the same request (decision
/// 13). Nothing here logs the body, the code or the voter.
pub(crate) async fn record_ballot(
    state: &AppState,
    voter_session: &VoterSession,
    headers: &HeaderMap,
    form: &SubmitForm,
) -> Result<Receipt, SubmitRefusal> {
    let permit = state
        .controller
        .admit_submit()
        .ok_or(SubmitRefusal::Closed)?;
    if permit.session_id() != voter_session.position_session_id {
        return Err(SubmitRefusal::Closed);
    }
    let code = decode_hex::<{ election_core::ballot::INCLUSION_CODE_LEN }>(&form.inclusion_code)
        .ok_or(SubmitRefusal::Malformed)?;
    let sealed = decode_hex::<{ election_core::ballot::SEALED_LEN }>(&form.sealed_payload)
        .ok_or(SubmitRefusal::Malformed)?;

    let session = state
        .store
        .unfinished_session()
        .await
        .map_err(SubmitRefusal::Store)?
        .filter(|session| session.id == permit.session_id())
        .ok_or(SubmitRefusal::Closed)?;
    if !state
        .store
        .voter_in_position_scope(session.position_id, voter_session.voter_id)
        .await
        .map_err(SubmitRefusal::Store)?
    {
        return Err(SubmitRefusal::NotEligible);
    }

    let item = store::SubmitItem {
        voter_id: voter_session.voter_id,
        position_session_id: permit.session_id(),
        inclusion_hash: election_core::ballot::inclusion_hash(&code),
        sealed_payload: sealed,
        // The permit lives in the item, so it is held until the writer has
        // finished with the submit (M5 decision 4).
        may_commit: Box::new(move || permit.may_commit()),
    };
    match state
        .store
        .submit_ballot(item)
        .await
        .map_err(SubmitRefusal::Store)?
    {
        store::SubmitOutcome::Receipt => {
            // The voter session ends in the same request that returns the
            // receipt; the device credential stays (decision 13).
            if let Some(token) = web::cookie_value(headers, VOTER_COOKIE) {
                state.voter_sessions.remove(&token);
            }
            let inclusion_code = hex::encode(code);
            let qr_svg = receipt_qr_svg(&receipt_qr_payload(&inclusion_code));
            Ok(Receipt {
                inclusion_code,
                qr_svg,
            })
        }
        store::SubmitOutcome::AlreadyVoted => Err(SubmitRefusal::AlreadyVoted),
        store::SubmitOutcome::Closed => Err(SubmitRefusal::Closed),
        store::SubmitOutcome::CodeRefused => Err(SubmitRefusal::CodeRefused),
    }
}

/// What the receipt QR code holds: the format version and the inclusion code.
fn receipt_qr_payload(inclusion_code: &str) -> String {
    format!("EVOTE2:{inclusion_code}")
}

/// The receipt QR as inline SVG, or empty when it cannot be drawn.
pub(crate) fn receipt_qr_svg(payload: &str) -> String {
    qrcode::QrCode::new(payload.as_bytes())
        .ok()
        .map(|qr| {
            qr.render::<qrcode::render::svg::Color<'_>>()
                .min_dimensions(240, 240)
                .build()
        })
        .unwrap_or_default()
}

/// Reads exactly `N` bytes from a lowercase or uppercase hex string.
fn decode_hex<const N: usize>(text: &str) -> Option<[u8; N]> {
    if text.len() != N * 2 {
        return None;
    }
    let mut out = [0_u8; N];
    hex::decode_to_slice(text, &mut out).ok()?;
    Some(out)
}

// ---------------------------------------------------------------------------
// Operator enrollment list & device actions (M4.7)
// ---------------------------------------------------------------------------

#[cfg(test)]
pub(crate) mod tests {
    #[test]
    fn the_receipt_qr_holds_only_the_version_and_the_inclusion_code() {
        let code = "0123456789abcdef0123456789abcdef";
        assert_eq!(
            super::receipt_qr_payload(code),
            "EVOTE2:0123456789abcdef0123456789abcdef"
        );
        assert!(super::receipt_qr_svg(&super::receipt_qr_payload(code)).contains("<svg"));
    }

    use axum::http::header;
    use roll::Voter;
    use store::{ElectionScope, Store};

    use crate::controller::SessionController;
    use crate::operator;

    /// Opens the election with one contested position (the roll is frozen from here).
    const ALPHA_POSITION_TITLE: &str = "Alpha section rep";

    pub(crate) async fn alpha_position(store: &Store, eid: i64) -> i64 {
        store
            .positions(eid)
            .await
            .unwrap()
            .into_iter()
            .find(|p| p.title == ALPHA_POSITION_TITLE)
            .unwrap()
            .id
    }

    pub(crate) async fn open_with_position(store: &Store, eid: i64) -> i64 {
        let position = store
            .create_position(
                eid,
                store::PositionInput {
                    title: "President".into(),
                    scope: ElectionScope::National,
                    min_license_rank: None,
                    min_age: None,
                    max_age: None,
                    sex_rule: "any".into(),
                    s1_seconds: 60,
                    s2_seconds: 60,
                },
            )
            .await
            .unwrap();
        for name in ["First", "Second"] {
            store
                .add_outside_nominee(position, name, None, "invited")
                .await
                .unwrap();
        }
        store.mark_position_ready(position).await.unwrap();
        // A second, section-scoped position for out-of-scope cases (M6.3). It is
        // ready but never started unless a test asks for it.
        let alpha = store
            .create_position(
                eid,
                store::PositionInput {
                    title: ALPHA_POSITION_TITLE.into(),
                    scope: ElectionScope::Section {
                        district: "North".into(),
                        section: "Alpha".into(),
                    },
                    min_license_rank: None,
                    min_age: None,
                    max_age: None,
                    sex_rule: "any".into(),
                    s1_seconds: 60,
                    s2_seconds: 60,
                },
            )
            .await
            .unwrap();
        for name in ["Alpha pick", "Alpha other"] {
            store
                .add_outside_nominee(alpha, name, None, "invited")
                .await
                .unwrap();
        }
        store.mark_position_ready(alpha).await.unwrap();
        crate::test_fixtures::enroll_unenrolled(store, eid).await;
        store.open_election(eid, "start").await.unwrap();
        position
    }

    pub(crate) async fn start_running(controller: &SessionController, position: i64) -> i64 {
        controller.confirm_clock("admin").await.unwrap();
        controller
            .start(position, election_core::session::Stage::One, 3600)
            .await
            .unwrap()
            .session_id
    }

    pub(crate) fn cookie_pair(res: &axum::response::Response, name: &str) -> Option<String> {
        res.headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find_map(|raw| {
                let first = raw.split(';').next()?.trim();
                let (k, v) = first.split_once('=')?;
                (k == name && !v.is_empty()).then(|| format!("{k}={v}"))
            })
    }

    pub(crate) async fn body_string(res: axum::response::Response) -> String {
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    pub(crate) async fn seed_store_with_voter() -> (tempfile::TempDir, Store, i64) {
        seed_store_with_spool(None).await
    }

    /// The same seed, with the ballot spool supplied by the test so it can make
    /// the disk fail.
    pub(crate) async fn seed_store_with_spool(
        spool: Option<Box<dyn store::SpoolFiles>>,
    ) -> (tempfile::TempDir, Store, i64) {
        let dir = tempfile::tempdir().unwrap();
        let store = match spool {
            Some(spool) => Store::open_with_spool(dir.path(), spool).await.unwrap(),
            None => Store::open(dir.path()).await.unwrap(),
        };
        let op = operator::NewOperator::generate("admin", "correct-horse-battery-staple").unwrap();
        store
            .create_operator(&op.username, &op.password_hash)
            .await
            .unwrap();
        store.create_district("North").await.unwrap();
        store.create_section("North", "Alpha").await.unwrap();
        store.create_section("North", "Beta").await.unwrap();
        let eid = store
            .create_election("General 2026", "2026-10-15", ElectionScope::National)
            .await
            .unwrap();
        store
            .add_roll_voter(
                eid,
                Voter {
                    first_name: "Ana".into(),
                    middle_name: None,
                    last_name: "Reyes".into(),
                    license_number: "LIC-100".into(),
                    birth_date: "1990-04-27".into(),
                    sex: "F".into(),
                    district: "North".into(),
                    section: "Alpha".into(),
                    license_level: None,
                },
            )
            .await
            .unwrap();
        store
            .add_roll_voter(
                eid,
                Voter {
                    first_name: "Ben".into(),
                    middle_name: None,
                    last_name: "Cruz".into(),
                    license_number: "LIC-200".into(),
                    birth_date: "1988-05-12".into(),
                    sex: "M".into(),
                    district: "North".into(),
                    section: "Beta".into(),
                    license_level: None,
                },
            )
            .await
            .unwrap();
        (dir, store, eid)
    }
}
