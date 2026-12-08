//! Voter enrollment, PIN unlock, voting session guard, and operator enrollment
//! management routes.

use std::{
    net::SocketAddr,
    time::{Duration, Instant},
};

use axum::{
    Extension, Form,
    extract::{ConnectInfo, FromRequestParts, Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header, request::Parts},
    middleware::Next,
    response::{Html, IntoResponse, Redirect, Response},
};
use election_core::{audit::sha256_hex, pin::validate_pin};
use roll::{Voter, license_match_key, normalize_license, parse_birth_date_input, validate_voter};
use serde::Deserialize;
use store::{StagedCorrection, StoreError};

use crate::live;
use crate::{
    AppState,
    enrollment::{
        CookieCredentialStore, CredentialStore, DeviceAuthOutcome, ENROLL_COOKIE,
        PIN_BUSY_RETRY_AFTER, PinHashBusy, UnlockOutcome, VOTER_COOKIE, authenticate_device,
        device_label, now_unix_secs, set_cookie, unlock_attempt,
    },
    escape_html, store_error_response, web,
};

const MATCH_ERROR_MSG: &str =
    "We could not match those details. Check your license number and birthdate and try again.";
const RATE_LIMIT_MSG: &str = "Too many attempts. Please wait and try again.";
const PIN_FORM_ERROR_MSG: &str =
    "Enter matching 4-digit PINs that avoid repeated digits, sequences, or your birthdate.";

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

/// Adds `Cache-Control: no-store` to voter-facing pages (`/`, `/enroll*`, `/vote*`).
pub(crate) async fn no_store_headers(request: axum::extract::Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn too_many_requests(retry_after: Duration) -> Response {
    let secs = retry_after.as_secs().max(1).to_string();
    let mut headers = HeaderMap::new();
    if let Ok(val) = HeaderValue::from_str(&secs) {
        headers.insert(header::RETRY_AFTER, val);
    }
    (
        StatusCode::TOO_MANY_REQUESTS,
        headers,
        web::page(
            "Please wait",
            &format!(
                "<h1>Please wait</h1><p>{RATE_LIMIT_MSG}</p><p><a href=\"/enroll\">Back</a></p>"
            ),
        ),
    )
        .into_response()
}

fn service_busy() -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::RETRY_AFTER,
        HeaderValue::from_static(PIN_BUSY_RETRY_AFTER),
    );
    (
        StatusCode::SERVICE_UNAVAILABLE,
        headers,
        web::page(
            "Server busy",
            "<h1>Server busy</h1><p>Please try again in a few seconds.</p>",
        ),
    )
        .into_response()
}

pub(crate) async fn voter_landing(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let creds = CookieCredentialStore;
    let secret = creds.read(&headers);
    let live_id = match state.store.voter_election().await {
        Ok(e) => e.map(|e| e.id),
        Err(err) => return store_error_response(err, "/enroll"),
    };
    match authenticate_device(&state.store, live_id, secret.as_deref(), now_unix_secs()).await {
        Ok(
            DeviceAuthOutcome::Valid(_)
            | DeviceAuthOutcome::PendingApproval(_)
            | DeviceAuthOutcome::Locked(_),
        ) => Redirect::to("/vote/unlock").into_response(),
        Ok(
            DeviceAuthOutcome::WrongElection
            | DeviceAuthOutcome::Expired
            | DeviceAuthOutcome::Revoked,
        ) => {
            let mut resp_headers = HeaderMap::new();
            set_cookie(&mut resp_headers, creds.clear());
            (resp_headers, Redirect::to("/enroll")).into_response()
        }
        Ok(DeviceAuthOutcome::Unknown) => Redirect::to("/enroll").into_response(),
        Err(err) => store_error_response(err, "/enroll"),
    }
}

fn render_enroll_match(election_name: &str, error: Option<&str>) -> Html<String> {
    let err_html = error
        .map(|msg| format!("<p role=\"alert\">{}</p>", escape_html(msg)))
        .unwrap_or_default();
    web::page(
        "Voter Enrollment",
        &format!(
            "<h1>Voter Enrollment</h1>\
             <p>{}</p>\
             {err_html}\
             <form method=\"post\" action=\"/enroll\">\
             <input type=\"hidden\" name=\"csrf\" value=\"{{{{csrf}}}}\">\
             <label>License number <span class=\"hint\">Type it without dashes.</span> <input type=\"text\" name=\"license_number\" required autocomplete=\"off\" autocapitalize=\"characters\" spellcheck=\"false\" enterkeyhint=\"next\"></label>\
             <label>Birthdate <span class=\"hint\">Year, month, day without dashes, for example 19500327 for March 27, 1950.</span> <input type=\"text\" name=\"birth_date\" placeholder=\"19500327\" required autocomplete=\"off\" spellcheck=\"false\" enterkeyhint=\"go\"></label>\
             <button type=\"submit\">Continue</button>\
             </form>",
            escape_html(election_name),
        ),
    )
}

pub(crate) async fn enroll_match_page(State(state): State<AppState>) -> Response {
    let live = match state.store.voter_election().await {
        Ok(e) => e,
        Err(err) => return store_error_response(err, "/enroll"),
    };
    // Enrollment closes when voting opens (`R` counts enrolled voters).
    let Some(election) = live.filter(|e| e.status == "registration") else {
        return web::page(
            "Voter Enrollment",
            "<h1>Voter Enrollment</h1><p>Enrollment is not open.</p>",
        )
        .into_response();
    };
    render_enroll_match(&election.name, None).into_response()
}

#[derive(Deserialize)]
pub(crate) struct MatchForm {
    license_number: String,
    birth_date: String,
}

pub(crate) async fn enroll_match_submit(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    Form(form): Form<MatchForm>,
) -> Response {
    let live = match state.store.voter_election().await {
        Ok(e) => e,
        Err(err) => return store_error_response(err, "/enroll"),
    };
    // Enrollment closes when voting opens (`R` counts enrolled voters).
    let Some(election) = live.filter(|e| e.status == "registration") else {
        return (
            StatusCode::FORBIDDEN,
            web::page(
                "Voter Enrollment",
                "<h1>Voter Enrollment</h1><p>Enrollment is not open.</p>",
            ),
        )
            .into_response();
    };

    // Voters type both values without dashes; dashes and spaces are accepted and
    // ignored, and stored values are not changed (docs/ui-revision-plan.md, decision 12).
    let normalized_license = license_match_key(&form.license_number);
    let license_hash = sha256_hex(normalized_license.as_bytes());
    let now = Instant::now();
    if let Err(retry_after) = state.limits.check_match_at(&client_ip, &license_hash, now) {
        return too_many_requests(retry_after);
    }

    let birth_input = parse_birth_date_input(&form.birth_date);
    let matched_voter = if normalized_license.is_empty() {
        None
    } else if let Some(birth_iso) = birth_input {
        match state
            .store
            .find_voter_by_license(election.id, &normalized_license)
            .await
        {
            Ok(Some(voter)) if voter.voter.birth_date == birth_iso => Some(voter),
            Ok(_) => None,
            Err(err) => return store_error_response(err, "/enroll"),
        }
    } else {
        None
    };

    let Some(voter) = matched_voter else {
        state
            .limits
            .record_match_failure_at(&client_ip, &license_hash, now);
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            render_enroll_match(&election.name, Some(MATCH_ERROR_MSG)),
        )
            .into_response();
    };

    match state.store.has_live_device(voter.id).await {
        Ok(true) => {
            return (
                StatusCode::CONFLICT,
                web::page(
                    "Already Enrolled",
                    "<h1>Already Enrolled</h1>\
                     <p>This voter is already enrolled, please see the operator.</p>\
                     <p><a href=\"/enroll\">Back</a></p>",
                ),
            )
                .into_response();
        }
        Ok(false) => {}
        Err(err) => return store_error_response(err, "/enroll"),
    }

    let birth_date = match store::parse_civil_date(&voter.voter.birth_date) {
        Ok(d) => d,
        Err(err) => return store_error_response(err, "/enroll"),
    };
    let ticket = state
        .enroll_tickets
        .issue(election.id, voter.id, birth_date);
    let mut headers = HeaderMap::new();
    set_cookie(&mut headers, web::set_cookie_header(ENROLL_COOKIE, &ticket));
    (headers, Redirect::to("/enroll/confirm")).into_response()
}

fn render_confirm_page(
    voter: &Voter,
    pending_fields: &[String],
    errors: &[String],
) -> Html<String> {
    let err_html = if errors.is_empty() {
        String::new()
    } else {
        let items: String = errors
            .iter()
            .map(|e| format!("<li>{}</li>", escape_html(e)))
            .collect();
        format!("<ul role=\"alert\">{items}</ul>")
    };
    let field_input = |name: &str, label: &str, value: &str, required: bool| -> String {
        let is_pending = pending_fields.iter().any(|f| f == name);
        let req = if required { " required" } else { "" };
        if is_pending {
            format!(
                "<label>{label} <input type=\"text\" name=\"{name}\" value=\"{}\" readonly> <span class=\"hint\">Waiting for operator approval. You cannot change this now.</span></label>",
                escape_html(value)
            )
        } else {
            format!(
                "<label>{label} <input type=\"text\" name=\"{name}\" value=\"{}\"{req}></label>",
                escape_html(value)
            )
        }
    };

    let body = format!(
        "<h1>Confirm Your Record</h1>\
         <p>Please check each line. If something is wrong, correct it. Then press <strong>Save and continue</strong>.</p>\
         {err_html}\
         <form method=\"post\" action=\"/enroll/confirm\">\
         <input type=\"hidden\" name=\"csrf\" value=\"{{{{csrf}}}}\">{}{}{}{}{}{}{}{}\
         <button type=\"submit\">Save and continue</button>\
         </form>",
        field_input("first_name", "First name", &voter.first_name, true),
        field_input(
            "middle_name",
            "Middle name",
            voter.middle_name.as_deref().unwrap_or(""),
            false,
        ),
        field_input("last_name", "Last name", &voter.last_name, true),
        field_input(
            "license_number",
            "License number",
            &voter.license_number,
            true
        ),
        field_input(
            "birth_date",
            "Birthdate (YYYY-MM-DD)",
            &voter.birth_date,
            true
        ),
        field_input("sex", "Sex (M/F)", &voter.sex, true),
        field_input("district", "District", &voter.district, true),
        field_input("section", "Section", &voter.section, true),
    );
    web::page("Confirm Record", &body)
}

pub(crate) async fn enroll_confirm_page(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = web::cookie_value(&headers, ENROLL_COOKIE) else {
        return Redirect::to("/enroll").into_response();
    };
    let Some(ticket) = state.enroll_tickets.get(&token) else {
        return Redirect::to("/enroll").into_response();
    };
    let voter = match state.store.voter_by_id(ticket.voter_id).await {
        Ok(Some(v)) => v,
        Ok(None) => return Redirect::to("/enroll").into_response(),
        Err(err) => return store_error_response(err, "/enroll"),
    };
    let pending = match state.store.pending_correction_fields(ticket.voter_id).await {
        Ok(p) => p,
        Err(err) => return store_error_response(err, "/enroll"),
    };
    render_confirm_page(&voter.voter, &pending, &[]).into_response()
}

#[derive(Deserialize)]
pub(crate) struct ConfirmForm {
    first_name: String,
    middle_name: Option<String>,
    last_name: String,
    license_number: String,
    birth_date: String,
    sex: String,
    district: String,
    section: String,
}

pub(crate) async fn enroll_confirm_submit(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<ConfirmForm>,
) -> Response {
    let Some(token) = web::cookie_value(&headers, ENROLL_COOKIE) else {
        return Redirect::to("/enroll").into_response();
    };
    let Some(ticket) = state.enroll_tickets.get(&token) else {
        return Redirect::to("/enroll").into_response();
    };
    let voter_rec = match state.store.voter_by_id(ticket.voter_id).await {
        Ok(Some(v)) => v,
        Ok(None) => return Redirect::to("/enroll").into_response(),
        Err(err) => return store_error_response(err, "/enroll"),
    };
    let pending = match state.store.pending_correction_fields(ticket.voter_id).await {
        Ok(p) => p,
        Err(err) => return store_error_response(err, "/enroll"),
    };
    let refs = match state.store.roll_reference_data().await {
        Ok(r) => r,
        Err(err) => return store_error_response(err, "/enroll"),
    };

    let is_pending = |field: &str| pending.iter().any(|p| p == field);
    let roll = &voter_rec.voter;

    let candidate = Voter {
        first_name: if is_pending("first_name") {
            roll.first_name.clone()
        } else {
            form.first_name.trim().to_owned()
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
            form.last_name.trim().to_owned()
        },
        license_number: if is_pending("license_number") {
            roll.license_number.clone()
        } else {
            normalize_license(&form.license_number)
        },
        birth_date: if is_pending("birth_date") {
            roll.birth_date.clone()
        } else {
            form.birth_date.trim().to_owned()
        },
        sex: if is_pending("sex") {
            roll.sex.clone()
        } else {
            form.sex.trim().to_owned()
        },
        district: if is_pending("district") {
            roll.district.clone()
        } else {
            form.district.trim().to_owned()
        },
        section: if is_pending("section") {
            roll.section.clone()
        } else {
            form.section.trim().to_owned()
        },
        license_level: roll.license_level.clone(),
    };

    let mut errors: Vec<String> = validate_voter(&candidate, &refs)
        .into_iter()
        .map(|e| format!("{}: {}", e.field, e.reason))
        .collect();

    if candidate.license_number != roll.license_number && !candidate.license_number.is_empty() {
        match state
            .store
            .license_exists_in_election(
                ticket.election_id,
                &candidate.license_number,
                ticket.voter_id,
            )
            .await
        {
            Ok(true) => errors.push("license_number: already used in this election".to_owned()),
            Ok(false) => {}
            Err(err) => return store_error_response(err, "/enroll/confirm"),
        }
    }

    if !errors.is_empty() {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            render_confirm_page(&candidate, &pending, &errors),
        )
            .into_response();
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

    if !state.enroll_tickets.set_corrections(&token, staged) {
        return Redirect::to("/enroll").into_response();
    }
    Redirect::to("/enroll/pin").into_response()
}

fn render_pin_page(error: Option<&str>) -> Html<String> {
    let err_html = error
        .map(|msg| format!("<p role=\"alert\">{}</p>", escape_html(msg)))
        .unwrap_or_default();
    web::page(
        "Choose PIN",
        &format!(
            "<h1>Choose a 4-Digit PIN</h1>\
             <p>You will type this PIN on this phone to unlock voting. Remember it or write it down and keep it private.</p>\
             {err_html}\
             <form method=\"post\" action=\"/enroll/pin\">\
             <input type=\"hidden\" name=\"csrf\" value=\"{{{{csrf}}}}\">\
             <label>PIN <span class=\"hint\">Four numbers. Do not use 1234, 1111 or your birthdate.</span> <input type=\"password\" name=\"pin\" inputmode=\"numeric\" pattern=\"[0-9]*\" minlength=\"4\" maxlength=\"4\" required autocomplete=\"new-password\" enterkeyhint=\"next\"></label>\
             <label>Type the PIN again <input type=\"password\" name=\"pin_confirm\" inputmode=\"numeric\" pattern=\"[0-9]*\" minlength=\"4\" maxlength=\"4\" required autocomplete=\"new-password\" enterkeyhint=\"go\"></label>\
             <button type=\"submit\">Complete Enrollment</button>\
             </form>"
        ),
    )
}

pub(crate) async fn enroll_pin_page(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let Some(token) = web::cookie_value(&headers, ENROLL_COOKIE) else {
        return Redirect::to("/enroll").into_response();
    };
    if state.enroll_tickets.get(&token).is_none() {
        return Redirect::to("/enroll").into_response();
    }
    render_pin_page(None).into_response()
}

#[derive(Deserialize)]
pub(crate) struct PinSetupForm {
    pin: String,
    pin_confirm: String,
}

pub(crate) async fn enroll_pin_submit(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<PinSetupForm>,
) -> Response {
    let Some(token) = web::cookie_value(&headers, ENROLL_COOKIE) else {
        return Redirect::to("/enroll").into_response();
    };
    let Some(ticket) = state.enroll_tickets.get(&token) else {
        return Redirect::to("/enroll").into_response();
    };

    if form.pin != form.pin_confirm || validate_pin(&form.pin, ticket.birth_date).is_err() {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            render_pin_page(Some(PIN_FORM_ERROR_MSG)),
        )
            .into_response();
    }

    let pin_hash = match state.pin_hasher.hash_pin(&form.pin).await {
        Ok(h) => h,
        Err(PinHashBusy) => return service_busy(),
    };

    // Consume the single-use ticket only after PIN validation and hashing succeed.
    let Some(ticket) = state.enroll_tickets.take(&token) else {
        return Redirect::to("/enroll").into_response();
    };

    let secret = web::new_token();
    let token_hash = sha256_hex(secret.as_bytes());
    let label = device_label(
        headers
            .get(header::USER_AGENT)
            .and_then(|v| v.to_str().ok()),
    );

    let mut resp_headers = HeaderMap::new();
    set_cookie(&mut resp_headers, web::clear_cookie_header(ENROLL_COOKIE));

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
        Ok(_status) => {
            set_cookie(&mut resp_headers, CookieCredentialStore.issue(&secret));
            (resp_headers, Redirect::to("/enroll/done")).into_response()
        }
        Err(StoreError::DeviceAlreadyLive) => (
            StatusCode::CONFLICT,
            resp_headers,
            web::page(
                "Already Enrolled",
                "<h1>Already Enrolled</h1><p>This voter is already enrolled, please see the operator.</p>",
            ),
        )
            .into_response(),
        Err(StoreError::ElectionState) => (
            StatusCode::FORBIDDEN,
            resp_headers,
            web::page(
                "Enrollment Closed",
                "<h1>Enrollment Closed</h1><p>Enrollment is not open.</p>",
            ),
        )
            .into_response(),
        Err(err) => (resp_headers, store_error_response(err, "/enroll")).into_response(),
    }
}

pub(crate) async fn enroll_done_page(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    let creds = CookieCredentialStore;
    let secret = creds.read(&headers);
    let live_id = match state.store.voter_election().await {
        Ok(e) => e.map(|e| e.id),
        Err(err) => return store_error_response(err, "/enroll"),
    };
    match authenticate_device(&state.store, live_id, secret.as_deref(), now_unix_secs()).await {
        Ok(DeviceAuthOutcome::Valid(_)) => web::page(
            "Enrollment Complete",
            "<h1>Device Enrolled</h1>\
             <p>Your phone is enrolled for this election.</p>\
             <p>Keep using this same normal browser and do not clear site data, or you will need the operator to revoke this device so you can enroll again.</p>\
             <p><a href=\"/vote/unlock\">Continue to voting</a></p>",
        )
        .into_response(),
        Ok(DeviceAuthOutcome::PendingApproval(_)) => web::page(
            "Waiting for Approval",
            "<h1>Enrollment Submitted</h1>\
             <p>Your enrollment is waiting for operator approval before you can vote.</p>\
             <p>Keep using this same normal browser and do not clear site data.</p>",
        )
        .into_response(),
        Ok(DeviceAuthOutcome::WrongElection | DeviceAuthOutcome::Expired | DeviceAuthOutcome::Revoked) => {
            let mut resp_headers = HeaderMap::new();
            set_cookie(&mut resp_headers, creds.clear());
            (resp_headers, Redirect::to("/enroll")).into_response()
        }
        Ok(_) => Redirect::to("/enroll").into_response(),
        Err(err) => store_error_response(err, "/enroll"),
    }
}

// ---------------------------------------------------------------------------
// Voting unlock & session guard (M4.6 & M4.8)
// ---------------------------------------------------------------------------

fn render_unlock_page(live: &str, error: Option<&str>) -> Html<String> {
    let err_html = error
        .map(|msg| format!("<p role=\"alert\">{}</p>", escape_html(msg)))
        .unwrap_or_default();
    web::page(
        "Unlock Voting",
        &format!(
            "<h1>Unlock with Your PIN</h1>\
             {err_html}\
             <form method=\"post\" action=\"/vote/unlock\">\
             <input type=\"hidden\" name=\"csrf\" value=\"{{{{csrf}}}}\">\
             <label>Your 4-digit PIN <input type=\"password\" name=\"pin\" inputmode=\"numeric\" pattern=\"[0-9]*\" minlength=\"4\" maxlength=\"4\" required autocomplete=\"current-password\" enterkeyhint=\"go\"></label>\
             <button type=\"submit\">Unlock</button>\
             </form>{live}"
        ),
    )
}

pub(crate) async fn vote_unlock_page(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    let creds = CookieCredentialStore;
    let secret = creds.read(&headers);
    let live_id = match state.store.voter_election().await {
        Ok(e) => e.map(|e| e.id),
        Err(err) => return store_error_response(err, "/enroll"),
    };
    match authenticate_device(&state.store, live_id, secret.as_deref(), now_unix_secs()).await {
        Ok(DeviceAuthOutcome::Valid(_)) => render_unlock_page(
            &live::live_block(&state.controller.live_snapshot(), false),
            None,
        )
        .into_response(),
        Ok(DeviceAuthOutcome::PendingApproval(_)) => web::page(
            "Waiting for Approval",
            "<h1>Waiting for Approval</h1><p>Your enrollment is waiting for operator approval.</p>",
        )
        .into_response(),
        Ok(DeviceAuthOutcome::Locked(_)) => web::page(
            "Device Locked",
            "<h1>Device Locked</h1><p>Too many wrong PIN attempts. Please see the operator to clear the lockout.</p>",
        )
        .into_response(),
        Ok(DeviceAuthOutcome::Revoked) => {
            let mut resp_headers = HeaderMap::new();
            set_cookie(&mut resp_headers, creds.clear());
            set_cookie(&mut resp_headers, web::clear_cookie_header(VOTER_COOKIE));
            (
                resp_headers,
                web::page(
                    "Device Revoked",
                    "<h1>Device Revoked</h1><p>This device has been revoked. Please <a href=\"/enroll\">enroll again</a> or see the operator.</p>",
                ),
            )
                .into_response()
        }
        Ok(DeviceAuthOutcome::WrongElection | DeviceAuthOutcome::Expired) => {
            let mut resp_headers = HeaderMap::new();
            set_cookie(&mut resp_headers, creds.clear());
            set_cookie(&mut resp_headers, web::clear_cookie_header(VOTER_COOKIE));
            (resp_headers, Redirect::to("/enroll")).into_response()
        }
        Ok(DeviceAuthOutcome::Unknown) => Redirect::to("/enroll").into_response(),
        Err(err) => store_error_response(err, "/enroll"),
    }
}

#[derive(Deserialize)]
pub(crate) struct UnlockForm {
    pin: String,
}

pub(crate) async fn vote_unlock_submit(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
    Form(form): Form<UnlockForm>,
) -> Response {
    let creds = CookieCredentialStore;
    let secret = creds.read(&headers);
    let live_id = match state.store.voter_election().await {
        Ok(e) => e.map(|e| e.id),
        Err(err) => return store_error_response(err, "/vote/unlock"),
    };
    let device = match authenticate_device(
        &state.store,
        live_id,
        secret.as_deref(),
        now_unix_secs(),
    )
    .await
    {
        Ok(DeviceAuthOutcome::Valid(d)) => d,
        Ok(DeviceAuthOutcome::PendingApproval(_)) => {
            return (
                StatusCode::FORBIDDEN,
                web::page(
                    "Waiting for Approval",
                    "<h1>Waiting for Approval</h1><p>Your enrollment is waiting for operator approval.</p>",
                ),
            )
                .into_response();
        }
        Ok(DeviceAuthOutcome::Locked(_)) => {
            return (
                StatusCode::FORBIDDEN,
                web::page(
                    "Device Locked",
                    "<h1>Device Locked</h1><p>Too many wrong PIN attempts. Please see the operator to clear the lockout.</p>",
                ),
            )
                .into_response();
        }
        Ok(DeviceAuthOutcome::Revoked) => {
            let mut resp_headers = HeaderMap::new();
            set_cookie(&mut resp_headers, creds.clear());
            set_cookie(&mut resp_headers, web::clear_cookie_header(VOTER_COOKIE));
            return (
                StatusCode::FORBIDDEN,
                resp_headers,
                web::page(
                    "Device Revoked",
                    "<h1>Device Revoked</h1><p>This device has been revoked. Please <a href=\"/enroll\">enroll again</a> or see the operator.</p>",
                ),
            )
                .into_response();
        }
        Ok(DeviceAuthOutcome::WrongElection | DeviceAuthOutcome::Expired) => {
            let mut resp_headers = HeaderMap::new();
            set_cookie(&mut resp_headers, creds.clear());
            set_cookie(&mut resp_headers, web::clear_cookie_header(VOTER_COOKIE));
            return (resp_headers, Redirect::to("/enroll")).into_response();
        }
        Ok(DeviceAuthOutcome::Unknown) => return Redirect::to("/enroll").into_response(),
        Err(err) => return store_error_response(err, "/vote/unlock"),
    };

    // A voter can unlock only while a session is open, and the unlock is bound
    // to that session (M5 decision 15). Refused before any PIN work is done.
    let Some(position_session_id) = state.controller.open_session_id() else {
        return (
            StatusCode::CONFLICT,
            web::page(
                "No position is open",
                "<h1>No position is open</h1><p>Unlock your device when a position opens. \
                 <a href=\"/vote/unlock\">Try again</a></p>",
            ),
        )
            .into_response();
    };

    match unlock_attempt(
        &state.store,
        &state.pin_hasher,
        &state.limits,
        &state.device_locks,
        device.id,
        &client_ip,
        &form.pin,
    )
    .await
    {
        Ok(UnlockOutcome::Unlocked) => {
            let prev = web::cookie_value(&headers, VOTER_COOKIE);
            let session_tok = state.voter_sessions.create(
                device.id,
                device.voter_id,
                device.election_id,
                position_session_id,
                prev.as_deref(),
            );
            let mut resp_headers = HeaderMap::new();
            set_cookie(
                &mut resp_headers,
                web::set_cookie_header(VOTER_COOKIE, &session_tok),
            );
            (resp_headers, Redirect::to("/vote")).into_response()
        }
        Ok(UnlockOutcome::WrongPin { locked: true, .. } | UnlockOutcome::Locked) => (
            StatusCode::FORBIDDEN,
            web::page(
                "Device Locked",
                "<h1>Device Locked</h1><p>Too many wrong PIN attempts. Please see the operator to clear the lockout.</p>",
            ),
        )
            .into_response(),
        Ok(UnlockOutcome::WrongPin { locked: false, .. }) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            render_unlock_page(
                &live::live_block(&state.controller.live_snapshot(), false),
                Some("Incorrect PIN. Try again."),
            ),
        )
            .into_response(),
        Ok(UnlockOutcome::RateLimited(retry_after)) => too_many_requests(retry_after),
        Ok(UnlockOutcome::Busy) => service_busy(),
        Ok(UnlockOutcome::Revoked) => {
            let mut resp_headers = HeaderMap::new();
            set_cookie(&mut resp_headers, creds.clear());
            set_cookie(&mut resp_headers, web::clear_cookie_header(VOTER_COOKIE));
            (
                StatusCode::FORBIDDEN,
                resp_headers,
                web::page(
                    "Device Revoked",
                    "<h1>Device Revoked</h1><p>This device has been revoked.</p>",
                ),
            )
                .into_response()
        }
        Ok(UnlockOutcome::NotActive) => (
            StatusCode::FORBIDDEN,
            web::page(
                "Not Active",
                "<h1>Not Active</h1><p>Your device is not active.</p>",
            ),
        )
            .into_response(),
        Err(err) => store_error_response(err, "/vote/unlock"),
    }
}

/// Guard middleware for `/vote/*` (excluding `/vote/unlock`): re-reads the
/// device credential on every request and verifies the unlocked voter session.
pub(crate) async fn require_voter_session(
    State(state): State<AppState>,
    mut request: axum::extract::Request,
    next: Next,
) -> Response {
    let creds = CookieCredentialStore;
    let secret = creds.read(request.headers());
    let live_id = match state.store.voter_election().await {
        Ok(e) => e.map(|e| e.id),
        Err(err) => return store_error_response(err, "/vote/unlock"),
    };
    let device = match authenticate_device(
        &state.store,
        live_id,
        secret.as_deref(),
        now_unix_secs(),
    )
    .await
    {
        Ok(DeviceAuthOutcome::Valid(d)) => d,
        Ok(
            DeviceAuthOutcome::Revoked
            | DeviceAuthOutcome::WrongElection
            | DeviceAuthOutcome::Expired,
        ) => {
            if let Some(tok) = web::cookie_value(request.headers(), VOTER_COOKIE) {
                state.voter_sessions.remove(&tok);
            }
            let mut resp_headers = HeaderMap::new();
            set_cookie(&mut resp_headers, creds.clear());
            set_cookie(&mut resp_headers, web::clear_cookie_header(VOTER_COOKIE));
            return (resp_headers, Redirect::to("/enroll")).into_response();
        }
        Ok(DeviceAuthOutcome::PendingApproval(_) | DeviceAuthOutcome::Locked(_)) => {
            if let Some(tok) = web::cookie_value(request.headers(), VOTER_COOKIE) {
                state.voter_sessions.remove(&tok);
            }
            let mut resp_headers = HeaderMap::new();
            set_cookie(&mut resp_headers, web::clear_cookie_header(VOTER_COOKIE));
            return (resp_headers, Redirect::to("/vote/unlock")).into_response();
        }
        Ok(DeviceAuthOutcome::Unknown) => return Redirect::to("/enroll").into_response(),
        Err(err) => return store_error_response(err, "/vote/unlock"),
    };

    let Some(voter_tok) = web::cookie_value(request.headers(), VOTER_COOKIE) else {
        return Redirect::to("/vote/unlock").into_response();
    };
    let Some(voter_session) = state.voter_sessions.authenticate(&voter_tok, device.id) else {
        return Redirect::to("/vote/unlock").into_response();
    };
    // The unlock ends with the session it was bound to (S5, M5 decision 15).
    if !state
        .controller
        .is_running(voter_session.position_session_id)
    {
        state.voter_sessions.remove(&voter_tok);
        let mut resp_headers = HeaderMap::new();
        set_cookie(&mut resp_headers, web::clear_cookie_header(VOTER_COOKIE));
        return (resp_headers, Redirect::to("/vote/unlock")).into_response();
    }

    request.extensions_mut().insert(voter_session);
    next.run(request).await
}

/// The unlocked voter's page: the live announcement, and the link to the
/// ballot once the random delay has passed (M5.3). The ballot page itself
/// arrives with M6.3, so the link points at a placeholder until then.
pub(crate) async fn vote_page(State(state): State<AppState>) -> Html<String> {
    let live = live::live_block(&state.controller.live_snapshot(), true);
    web::page("Voting", &format!("<h1>Voting</h1>{live}"))
}

/// Ballot page for the session bound to this unlocked voter.
pub(crate) async fn vote_ballot_page(
    State(state): State<AppState>,
    Extension(voter_session): Extension<crate::enrollment::VoterSession>,
) -> Response {
    let Some(open_id) = state.controller.open_session_id() else {
        let snapshot = state.controller.live_snapshot();
        if snapshot.state.phase == crate::controller::PublicPhase::Paused {
            return web::page(
                "Voting paused",
                &format!(
                    "<h1>Voting is paused</h1>{}",
                    live::live_block(&snapshot, false)
                ),
            )
            .into_response();
        }
        return web::page(
            "No position is open",
            "<h1>No position is open</h1><p>Wait for the next position to open.</p>",
        )
        .into_response();
    };
    if open_id != voter_session.position_session_id {
        return Redirect::to("/vote/unlock").into_response();
    }
    let current = match state.store.unfinished_session().await {
        Ok(Some(session)) if session.id == open_id => session,
        Ok(_) => {
            return web::page("No position is open", "<h1>No position is open</h1>")
                .into_response();
        }
        Err(error) => return store_error_response(error, "/vote"),
    };
    let info =
        match state.store.ballot_page_info(current.position_id).await {
            Ok(Some(info)) => info,
            Ok(None) => return web::page(
                "Ballot unavailable",
                "<h1>Ballot unavailable</h1><p>The election key or position is unavailable.</p>",
            )
            .into_response(),
            Err(error) => return store_error_response(error, "/vote"),
        };
    let eligible = match state
        .store
        .voter_in_position_scope(current.position_id, voter_session.voter_id)
        .await
    {
        Ok(eligible) => eligible,
        Err(error) => return store_error_response(error, "/vote"),
    };
    if !eligible {
        return web::page("Not eligible", "<h1>Not eligible for this position</h1>")
            .into_response();
    }
    let stage = if current.stage == election_core::session::Stage::Two.number() {
        election_core::session::Stage::Two
    } else {
        election_core::session::Stage::One
    };
    let stage_label = match state.store.stage_names(current.election_id).await {
        Ok(names) => names.unwrap_or_default().label_for(stage),
        Err(error) => return store_error_response(error, "/vote"),
    };
    let candidates = match state
        .store
        .ballot_candidates(current.position_id, stage)
        .await
    {
        Ok(candidates) => candidates,
        Err(error) => return store_error_response(error, "/vote"),
    };
    if candidates.is_empty() {
        return web::page(
            "Ballot unavailable",
            "<h1>Ballot unavailable</h1><p>The candidate list is not available.</p>",
        )
        .into_response();
    }
    let mut choices = String::new();
    for nominee in &candidates {
        choices.push_str(&format!(
            "<label class=\"choice\"><input type=\"radio\" name=\"choice\" value=\"{}\" data-name=\"{}\" required> <span>{}</span></label>",
            nominee.id, escape_html(&nominee.display_name), escape_html(&nominee.display_name)
        ));
    }
    choices.push_str("<label class=\"choice choice-abstain\"><input type=\"radio\" name=\"choice\" value=\"0\" data-name=\"Abstain\" required> <span>Abstain (choose nobody)</span></label>");
    let key = hex::encode(info.election_public_key);
    let body = format!(
        "<div id=\"ballot\" data-session=\"{}\" data-public-key=\"{key}\" data-csrf=\"{{{{csrf}}}}\">\
         <p class=\"eyebrow\">Ballot, {}</p><h1>{}</h1>{}<div id=\"ballot-content\">\
         <form id=\"ballot-choice\"><fieldset><legend>Choose one, then press the button below.</legend>{choices}</fieldset><button type=\"submit\">Review my choice</button></form>\
         <section id=\"ballot-review\" hidden><h2 id=\"review-heading\" tabindex=\"-1\">Check your choice</h2><p>You chose:</p><p class=\"choice-text\"><strong id=\"choice-text\"></strong></p>\
         <p class=\"notice\">After you submit, you cannot change your vote.</p>\
         <button id=\"submit-ballot\" type=\"button\">Yes, submit my ballot</button> <button id=\"edit-choice\" type=\"button\" class=\"secondary\">No, go back and change</button></section></div>\
         <section id=\"receipt\" hidden><h2 id=\"receipt-heading\" tabindex=\"-1\">Your vote was recorded</h2><p>This receipt proves your ballot was counted. It does not show who you chose.</p>\
         <p>Inclusion code: <strong id=\"receipt-code\"></strong></p><p>Participation stamp: <strong id=\"receipt-stamp\"></strong></p>\
         <canvas id=\"receipt-qr\" role=\"img\" aria-label=\"Receipt QR code\"></canvas>\
         <p>Take a screenshot or write down the inclusion code if you want to keep it.</p><button id=\"receipt-done\" type=\"button\">I am finished</button><p class=\"hint\">This phone locks itself after one minute.</p></section>\
         <p id=\"ballot-error\" role=\"alert\"></p></div>\
         <script src=\"/assets/nacl-fast.min.js\" defer></script><script src=\"/assets/blake2b.js\" defer></script>\
         <script src=\"/assets/seal.js\" defer></script><script src=\"/assets/qrcodegen.js\" defer></script>\
         <script src=\"/assets/ballot.js\" defer></script>",
        current.id,
        escape_html(&stage_label),
        escape_html(&info.position.title),
        live::live_block(&state.controller.live_snapshot(), false)
    );
    web::page("Ballot", &body).into_response()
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
fn submit_retry_after() -> HeaderValue {
    let mut byte = [0_u8; 1];
    let seconds = if getrandom::fill(&mut byte).is_ok() {
        1 + (byte[0] % 3)
    } else {
        2
    };
    HeaderValue::from(u16::from(seconds))
}

fn submit_busy() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [(header::RETRY_AFTER, submit_retry_after())],
        "The server is busy. Please try again.",
    )
        .into_response()
}

/// `POST /vote/submit`: one sealed ballot from an unlocked, eligible voter.
///
/// Order of checks (M6 decision 5): the permit first (a cheap refusal once the
/// session is closing), then the form, then the voter's scope, then the
/// writer, which checks idempotency, spools, and records participation. The
/// receipt stamp is returned only after the spool entry and the participation
/// row are durable, and the voter session ends in the same request (decision
/// 13). Nothing here logs the body, the code or the voter.
pub(crate) async fn vote_submit(
    State(state): State<AppState>,
    Extension(voter_session): Extension<crate::enrollment::VoterSession>,
    headers: HeaderMap,
    Form(form): Form<SubmitForm>,
) -> Response {
    let Some(permit) = state.controller.admit_submit() else {
        return closed_response();
    };
    if permit.session_id() != voter_session.position_session_id {
        return closed_response();
    }
    let Some(code) =
        decode_hex::<{ election_core::ballot::INCLUSION_CODE_LEN }>(&form.inclusion_code)
    else {
        return (StatusCode::BAD_REQUEST, "Malformed ballot.").into_response();
    };
    let Some(sealed) = decode_hex::<{ election_core::ballot::SEALED_LEN }>(&form.sealed_payload)
    else {
        return (StatusCode::BAD_REQUEST, "Malformed ballot.").into_response();
    };

    let session = match state.store.unfinished_session().await {
        Ok(Some(session)) if session.id == permit.session_id() => session,
        Ok(_) => return closed_response(),
        Err(error) => return submit_store_error(&error),
    };
    match state
        .store
        .voter_in_position_scope(session.position_id, voter_session.voter_id)
        .await
    {
        Ok(true) => {}
        Ok(false) => {
            return (
                StatusCode::FORBIDDEN,
                "You are not eligible to vote in this position.",
            )
                .into_response();
        }
        Err(error) => return submit_store_error(&error),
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
    match state.store.submit_ballot(item).await {
        Ok(store::SubmitOutcome::Receipt { receipt_stamp }) => {
            // The voter session ends in the same request that returns the
            // receipt; the device credential stays (decision 13).
            if let Some(token) = web::cookie_value(&headers, VOTER_COOKIE) {
                state.voter_sessions.remove(&token);
            }
            let mut response_headers = HeaderMap::new();
            set_cookie(
                &mut response_headers,
                web::clear_cookie_header(VOTER_COOKIE),
            );
            response_headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
            let inclusion_code = hex::encode(code);
            (
                StatusCode::OK,
                response_headers,
                format!(
                    "{{\"inclusion_code\":\"{inclusion_code}\",\"receipt_stamp\":\"{receipt_stamp}\"}}"
                ),
            )
                .into_response()
        }
        Ok(store::SubmitOutcome::AlreadyVoted) => (
            StatusCode::CONFLICT,
            "A ballot has already been recorded for you in this session.",
        )
            .into_response(),
        Ok(store::SubmitOutcome::Closed) => closed_response(),
        Ok(store::SubmitOutcome::CodeRefused) => (
            StatusCode::BAD_REQUEST,
            "This ballot cannot be accepted. Ask a helper at the desk.",
        )
            .into_response(),
        Err(error) => submit_store_error(&error),
    }
}

fn closed_response() -> Response {
    (
        StatusCode::GONE,
        "Voting for this position has closed. Your ballot was not recorded.",
    )
        .into_response()
}

/// A store failure on the submit path. Nothing was recorded and no receipt was
/// issued, so the browser may retry with the same code.
fn submit_store_error(error: &StoreError) -> Response {
    match error {
        StoreError::Busy | StoreError::SubmitFailed(_) | StoreError::SpoolFailed(_) => {
            submit_busy()
        }
        _ => (StatusCode::INTERNAL_SERVER_ERROR, "Something went wrong.").into_response(),
    }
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

pub(crate) async fn enrollments_page(
    State(state): State<AppState>,
    Path(election_id): Path<i64>,
) -> Response {
    let summary = match state.store.list_enrollments(election_id).await {
        Ok(s) => s,
        Err(err) => return store_error_response(err, "/operator/elections"),
    };

    let mut rows_html = String::new();
    for row in &summary.rows {
        let display_status = if row.status != "revoked" && row.locked_at.is_some() {
            "locked"
        } else {
            row.status.as_str()
        };
        let mut actions = String::new();
        if row.status == "pending_approval" {
            actions.push_str(&format!(
                "<form method=\"post\" action=\"/operator/elections/{election_id}/enrollments/{}/approve\">\
                 <input type=\"hidden\" name=\"csrf\" value=\"{{{{csrf}}}}\">\
                 <button type=\"submit\">Approve</button></form> ",
                row.device_id
            ));
        }
        if row.status != "revoked" && row.locked_at.is_some() {
            actions.push_str(&format!(
                "<form method=\"post\" action=\"/operator/elections/{election_id}/enrollments/{}/clear-lockout\">\
                 <input type=\"hidden\" name=\"csrf\" value=\"{{{{csrf}}}}\">\
                 <button type=\"submit\">Clear lockout</button></form> ",
                row.device_id
            ));
        }
        if row.status != "revoked" {
            actions.push_str(&format!(
                "<form method=\"post\" action=\"/operator/elections/{election_id}/enrollments/{}/revoke\">\
                 <input type=\"hidden\" name=\"csrf\" value=\"{{{{csrf}}}}\">\
                 <input type=\"text\" name=\"reason\" placeholder=\"Reason\" required>\
                 <button type=\"submit\">Revoke</button></form>",
                row.device_id
            ));
        } else if let Some(reason) = &row.revoked_reason {
            actions.push_str(&format!("Revoked: {}", escape_html(reason)));
        }
        rows_html.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{actions}</td></tr>",
            escape_html(&row.enrolled_at),
            escape_html(&row.label),
            escape_html(&row.voter_name),
            escape_html(&row.section),
            escape_html(display_status),
            row.failed_attempts,
        ));
    }

    web::page(
        "Enrollments",
        &format!(
            "<h1>Enrollments</h1>\
             <p>Enrolled: {} / {}</p>\
             <table><thead><tr><th>Enrolled</th><th>Device</th><th>Voter</th><th>Section</th><th>Status</th><th>Failed PINs</th><th>Actions</th></tr></thead>\
             <tbody>{rows_html}</tbody></table>\
             <p><a href=\"/operator/elections\">Back to elections</a></p>",
            summary.enrolled_count, summary.roll_count
        ),
    )
    .into_response()
}

pub(crate) async fn approve_enrollment(
    State(state): State<AppState>,
    Path((election_id, device_id)): Path<(i64, i64)>,
) -> Response {
    let back = format!("/operator/elections/{election_id}/enrollments");
    match state.store.approve_device(device_id).await {
        Ok(()) => Redirect::to(&back).into_response(),
        Err(err) => store_error_response(err, &back),
    }
}

#[derive(Deserialize)]
pub(crate) struct RevokeForm {
    reason: String,
}

pub(crate) async fn revoke_enrollment(
    State(state): State<AppState>,
    Path((election_id, device_id)): Path<(i64, i64)>,
    Form(form): Form<RevokeForm>,
) -> Response {
    let back = format!("/operator/elections/{election_id}/enrollments");
    match state.store.revoke_device(device_id, &form.reason).await {
        Ok(()) => Redirect::to(&back).into_response(),
        Err(err) => store_error_response(err, &back),
    }
}

pub(crate) async fn clear_enrollment_lockout(
    State(state): State<AppState>,
    Path((election_id, device_id)): Path<(i64, i64)>,
) -> Response {
    let back = format!("/operator/elections/{election_id}/enrollments");
    match state.store.clear_device_lockout(device_id).await {
        Ok(()) => Redirect::to(&back).into_response(),
        Err(err) => store_error_response(err, &back),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use axum::{
        body::Body,
        http::{Request, StatusCode, header},
    };
    use election_core::audit::sha256_hex;
    use roll::Voter;
    use store::{AdminSettings, ElectionScope, Store};
    use tower::ServiceExt;

    use crate::controller::SessionController;
    use crate::{app_with_controller, app_with_store, operator};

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
        store
            .import_election_public_key(eid, &[7; 32])
            .await
            .unwrap();
        crate::test_fixtures::enroll_unenrolled(store, eid).await;
        store.open_election(eid, "start").await.unwrap();
        position
    }

    pub(crate) async fn start_running(controller: &SessionController, position: i64) -> i64 {
        controller.confirm_clock("admin").await.unwrap();
        controller
            .override_backup("admin", "rehearsal")
            .await
            .unwrap();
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

    fn raw_set_cookie(res: &axum::response::Response, name: &str) -> Option<String> {
        res.headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find(|raw| raw.trim_start().starts_with(&format!("{name}=")))
            .map(str::to_owned)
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

    pub(crate) async fn get_csrf(app: &axum::Router) -> (String, String) {
        let res = app
            .clone()
            .oneshot(Request::get("/enroll").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(
            res.headers()
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("no-store")
        );
        let pair = cookie_pair(&res, "evote_csrf").unwrap();
        let token = pair.split_once('=').unwrap().1.to_owned();
        (pair, token)
    }

    #[tokio::test]
    async fn match_has_no_oracle_refuses_draft_closed_and_rate_limits() {
        let (_dir, store, eid) = seed_store_with_voter().await;
        let app = app_with_store(store.clone(), crate::clock::Clocks::system());

        // Draft election refuses enrollment.
        let (csrf_cookie, csrf_token) = get_csrf(&app).await;
        let draft_res = app
            .clone()
            .oneshot(
                Request::post("/enroll")
                    .header(header::COOKIE, &csrf_cookie)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!(
                        "csrf={csrf_token}&license_number=LIC-100&birth_date=1990-04-27"
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(draft_res.status(), StatusCode::FORBIDDEN);
        assert!(
            body_string(draft_res)
                .await
                .contains("Enrollment is not open")
        );

        // Start registration -> match failures have byte-identical bodies apart from CSRF.
        store.start_registration(eid).await.unwrap();
        let wrong_lic = app
            .clone()
            .oneshot(
                Request::post("/enroll")
                    .header(header::COOKIE, &csrf_cookie)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!(
                        "csrf={csrf_token}&license_number=NOPE-999&birth_date=1990-04-27"
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        let wrong_dob = app
            .clone()
            .oneshot(
                Request::post("/enroll")
                    .header(header::COOKIE, &csrf_cookie)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!(
                        "csrf={csrf_token}&license_number=LIC-100&birth_date=1999-01-01"
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(wrong_lic.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(wrong_dob.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body_string(wrong_lic).await, body_string(wrong_dob).await);

        // 4 more wrong attempts on LIC-100 (total 5) lock LIC-100 even with the right birthdate.
        for _ in 0..4 {
            let r = app
                .clone()
                .oneshot(
                    Request::post("/enroll")
                        .header(header::COOKIE, &csrf_cookie)
                        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                        .body(Body::from(format!(
                            "csrf={csrf_token}&license_number=LIC-100&birth_date=1999-01-01"
                        )))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(r.status(), StatusCode::UNPROCESSABLE_ENTITY);
        }
        let blocked = app
            .clone()
            .oneshot(
                Request::post("/enroll")
                    .header(header::COOKIE, &csrf_cookie)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!(
                        "csrf={csrf_token}&license_number=LIC-100&birth_date=1990-04-27"
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(blocked.status(), StatusCode::TOO_MANY_REQUESTS);
        assert!(blocked.headers().contains_key(header::RETRY_AFTER));
    }

    #[tokio::test]
    async fn confirm_stages_edits_without_db_write_and_pin_lockout_survives_reopen() {
        let (dir, store, eid) = seed_store_with_voter().await;
        store.start_registration(eid).await.unwrap();
        let controller = SessionController::new(store.clone(), crate::clock::Clocks::system());
        let app = app_with_controller(controller.clone());
        let (csrf_cookie, csrf_token) = get_csrf(&app).await;

        // 1. Match LIC-100.
        let m = app
            .clone()
            .oneshot(
                Request::post("/enroll")
                    .header(header::COOKIE, &csrf_cookie)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!(
                        "csrf={csrf_token}&license_number=lic-100&birth_date=1990-04-27"
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(m.status(), StatusCode::SEE_OTHER);
        let enroll_cookie = cookie_pair(&m, "evote_enroll").unwrap();
        let cookies = format!("{csrf_cookie}; {enroll_cookie}");

        // 2. Duplicate license in confirm is refused.
        let dup = app
            .clone()
            .oneshot(
                Request::post("/enroll/confirm")
                    .header(header::COOKIE, &cookies)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!(
                        "csrf={csrf_token}&first_name=Ana&middle_name=&last_name=Reyes&license_number=LIC-200&birth_date=1990-04-27&sex=F&district=North&section=Alpha"
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(dup.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(store.corrections(eid).await.unwrap().is_empty());

        // 3. Valid confirm with unchanged fields stages nothing in DB before PIN step.
        let ok_confirm = app
            .clone()
            .oneshot(
                Request::post("/enroll/confirm")
                    .header(header::COOKIE, &cookies)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!(
                        "csrf={csrf_token}&first_name=Ana&middle_name=&last_name=Reyes&license_number=LIC-100&birth_date=1990-04-27&sex=F&district=North&section=Alpha"
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok_confirm.status(), StatusCode::SEE_OTHER);
        assert!(store.corrections(eid).await.unwrap().is_empty());

        // 4. Obvious PIN (birth year 1990) rejected; valid PIN 4829 succeeds.
        let bad_pin = app
            .clone()
            .oneshot(
                Request::post("/enroll/pin")
                    .header(header::COOKIE, &cookies)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!(
                        "csrf={csrf_token}&pin=1990&pin_confirm=1990"
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_pin.status(), StatusCode::UNPROCESSABLE_ENTITY);

        let good_pin = app
            .clone()
            .oneshot(
                Request::post("/enroll/pin")
                    .header(header::COOKIE, &cookies)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!(
                        "csrf={csrf_token}&pin=4829&pin_confirm=4829"
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(good_pin.status(), StatusCode::SEE_OTHER);
        let raw_device_hdr = raw_set_cookie(&good_pin, "evote_device").unwrap();
        assert!(raw_device_hdr.contains("HttpOnly"));
        assert!(raw_device_hdr.contains("SameSite=Strict"));
        let device_cookie = cookie_pair(&good_pin, "evote_device").unwrap();
        let secret = device_cookie.split_once('=').unwrap().1;
        let stored_dev = store
            .device_by_token_hash(&sha256_hex(secret.as_bytes()))
            .await
            .unwrap()
            .unwrap();
        assert!(stored_dev.pin_hash.starts_with("$argon2id$"));

        // Ticket cannot be reused.
        let reuse = app
            .clone()
            .oneshot(
                Request::post("/enroll/pin")
                    .header(header::COOKIE, &cookies)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!(
                        "csrf={csrf_token}&pin=4829&pin_confirm=4829"
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(reuse.status(), StatusCode::SEE_OTHER);
        assert_eq!(reuse.headers().get(header::LOCATION).unwrap(), "/enroll");

        // 5. Five wrong PINs lock the device; 6th correct PIN is refused even after store reopen.
        // Unlocking needs a running session (M5 decision 15).
        let position = open_with_position(&store, eid).await;
        start_running(&controller, position).await;
        let unlock_cookies = format!("{csrf_cookie}; {device_cookie}");
        for attempt in 1..=5 {
            let res = app
                .clone()
                .oneshot(
                    Request::post("/vote/unlock")
                        .header(header::COOKIE, &unlock_cookies)
                        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                        .body(Body::from(format!("csrf={csrf_token}&pin=9051")))
                        .unwrap(),
                )
                .await
                .unwrap();
            if attempt < 5 {
                assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
            } else {
                assert_eq!(res.status(), StatusCode::FORBIDDEN);
            }
        }

        // Reopen store and router (simulating server restart): lockout survives.
        drop(app);
        drop(store);
        let reopened_store = Store::open(dir.path()).await.unwrap();
        reopened_store
            .void_position(position, "restart")
            .await
            .unwrap();
        let reopened_controller =
            SessionController::new(reopened_store.clone(), crate::clock::Clocks::system());
        start_running(&reopened_controller, position).await;
        let reopened_app = app_with_controller(reopened_controller);
        let sixth = reopened_app
            .oneshot(
                Request::post("/vote/unlock")
                    .header(header::COOKIE, &unlock_cookies)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!("csrf={csrf_token}&pin=4829")))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(sixth.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn enrollment_checkpoint() {
        let (_dir, store, eid) = seed_store_with_voter().await;
        store.start_registration(eid).await.unwrap();
        let controller = SessionController::new(store.clone(), crate::clock::Clocks::system());
        let app = app_with_controller(controller.clone());

        // Sign in as operator.
        let (csrf_cookie, csrf_token) = get_csrf(&app).await;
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
        let op_session = cookie_pair(&login_res, "evote_session").unwrap();
        let op_cookies = format!("{csrf_cookie}; {op_session}");

        // Voter matches, edits last_name and section, and sets PIN 4829.
        let m = app
            .clone()
            .oneshot(
                Request::post("/enroll")
                    .header(header::COOKIE, &csrf_cookie)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!(
                        "csrf={csrf_token}&license_number=LIC-100&birth_date=1990-04-27"
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        let enroll_cookie = cookie_pair(&m, "evote_enroll").unwrap();
        let voter_enroll_cookies = format!("{csrf_cookie}; {enroll_cookie}");

        let confirm = app
            .clone()
            .oneshot(
                Request::post("/enroll/confirm")
                    .header(header::COOKIE, &voter_enroll_cookies)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!(
                        "csrf={csrf_token}&first_name=Ana&middle_name=&last_name=Santos&license_number=LIC-100&birth_date=1990-04-27&sex=F&district=North&section=Beta"
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(confirm.status(), StatusCode::SEE_OTHER);

        let pin_res = app
            .clone()
            .oneshot(
                Request::post("/enroll/pin")
                    .header(header::COOKIE, &voter_enroll_cookies)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!(
                        "csrf={csrf_token}&pin=4829&pin_confirm=4829"
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(pin_res.status(), StatusCode::SEE_OTHER);
        let device_cookie = cookie_pair(&pin_res, "evote_device").unwrap();

        // Pending corrections appear in queue while roll still shows old values.
        let queue_page = app
            .clone()
            .oneshot(
                Request::get(format!("/operator/elections/{eid}/corrections"))
                    .header(header::COOKIE, &op_cookies)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let queue_html = body_string(queue_page).await;
        assert!(queue_html.contains("Reyes"));
        assert!(queue_html.contains("Santos"));
        assert!(queue_html.contains("Alpha"));
        assert!(queue_html.contains("Beta"));

        let roll_before = store.roll_voters(eid).await.unwrap();
        let ana_before = roll_before
            .iter()
            .find(|v| v.license_number == "LIC-100")
            .unwrap();
        assert_eq!(ana_before.last_name, "Reyes");
        assert_eq!(ana_before.section, "Alpha");

        // Operator approves both corrections with a direct store call.
        let corrections = store.corrections(eid).await.unwrap();
        assert_eq!(corrections.len(), 2);
        for c in corrections {
            store
                .decide_correction(c.id, true, "Verified ID")
                .await
                .unwrap();
        }
        let roll_after = store.roll_voters(eid).await.unwrap();
        let ana_after = roll_after
            .iter()
            .find(|v| v.license_number == "LIC-100")
            .unwrap();
        assert_eq!(ana_after.last_name, "Santos");
        assert_eq!(ana_after.section, "Beta");

        // Variant: approve_enrollments on -> new enrollment for Ben starts pending_approval, then operator approves.
        // Enrollment closes when voting opens, and opening is refused while one waits, so this comes first.
        store
            .update_admin_settings(AdminSettings {
                s1_default_seconds: 60,
                s2_default_seconds: 60,
                approve_enrollments: true,
                ballot_delay_max_seconds: 20,
            })
            .await
            .unwrap();
        let m_ben = app
            .clone()
            .oneshot(
                Request::post("/enroll")
                    .header(header::COOKIE, &csrf_cookie)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!(
                        "csrf={csrf_token}&license_number=LIC-200&birth_date=1988-05-12"
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        let ben_enroll = cookie_pair(&m_ben, "evote_enroll").unwrap();
        let ben_cookies = format!("{csrf_cookie}; {ben_enroll}");
        app.clone()
            .oneshot(
                Request::post("/enroll/confirm")
                    .header(header::COOKIE, &ben_cookies)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!(
                        "csrf={csrf_token}&first_name=Ben&middle_name=&last_name=Cruz&license_number=LIC-200&birth_date=1988-05-12&sex=M&district=North&section=Beta"
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        let ben_pin = app
            .clone()
            .oneshot(
                Request::post("/enroll/pin")
                    .header(header::COOKIE, &ben_cookies)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!(
                        "csrf={csrf_token}&pin=7391&pin_confirm=7391"
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        let ben_device = cookie_pair(&ben_pin, "evote_device").unwrap();

        let done_pending = app
            .clone()
            .oneshot(
                Request::get("/enroll/done")
                    .header(header::COOKIE, format!("{csrf_cookie}; {ben_device}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(
            body_string(done_pending)
                .await
                .contains("waiting for operator approval")
        );

        let ben_dev_id = store
            .list_enrollments(eid)
            .await
            .unwrap()
            .rows
            .into_iter()
            .find(|r| r.status == "pending_approval")
            .unwrap()
            .device_id;
        let approve_res = app
            .clone()
            .oneshot(
                Request::post(format!(
                    "/operator/elections/{eid}/enrollments/{ben_dev_id}/approve"
                ))
                .header(header::COOKIE, &op_cookies)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(format!("csrf={csrf_token}")))
                .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(approve_res.status(), StatusCode::SEE_OTHER);

        // With no session running the unlock is refused (M5 decision 15).
        let refused = app
            .clone()
            .oneshot(
                Request::post("/vote/unlock")
                    .header(header::COOKIE, format!("{csrf_cookie}; {device_cookie}"))
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!("csrf={csrf_token}&pin=4829")))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(refused.status(), StatusCode::CONFLICT);
        assert!(body_string(refused).await.contains("No position is open"));

        // Unlock with PIN while a session runs -> enters /vote.
        let position = open_with_position(&store, eid).await;
        let session_id = start_running(&controller, position).await;
        let unlock = app
            .clone()
            .oneshot(
                Request::post("/vote/unlock")
                    .header(header::COOKIE, format!("{csrf_cookie}; {device_cookie}"))
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!("csrf={csrf_token}&pin=4829")))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unlock.status(), StatusCode::SEE_OTHER);
        let voter_session = cookie_pair(&unlock, "evote_voter").unwrap();
        let vote_page = app
            .clone()
            .oneshot(
                Request::get("/vote")
                    .header(
                        header::COOKIE,
                        format!("{csrf_cookie}; {device_cookie}; {voter_session}"),
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(vote_page.status(), StatusCode::OK);
        let vote_body = body_string(vote_page).await;
        // The live announcement for the running position, with every phase
        // rendered and only the open one shown; the ballot link stays hidden
        // until the script's random delay has passed (M5 decision 14).
        assert!(vote_body.contains("<section data-phase=\"open\">"));
        assert!(vote_body.contains("<section data-phase=\"waiting\" hidden>"));
        assert!(vote_body.contains("President"));
        assert!(vote_body.contains("All registered voters"));
        assert!(vote_body.contains("id=\"ballot-link\" hidden"));
        assert!(vote_body.contains("<script src=\"/assets/session-live.js\" defer></script>"));
        assert!(!vote_body.contains("<script>"));
        assert!(vote_body.contains("<noscript>"));
        // Nothing about turnout, voters or ballots reaches the page.
        for forbidden in ["turnout", "Voters who have taken part", "nominee"] {
            assert!(!vote_body.contains(forbidden), "{forbidden}");
        }

        let ballot = app
            .clone()
            .oneshot(
                Request::get("/vote/ballot")
                    .header(
                        header::COOKIE,
                        format!("{csrf_cookie}; {device_cookie}; {voter_session}"),
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ballot.status(), StatusCode::OK);
        assert_eq!(
            ballot.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );
        let ballot_body = body_string(ballot).await;
        assert!(ballot_body.contains("First"));
        assert!(ballot_body.contains("Second"));
        assert!(ballot_body.contains("Abstain"));
        assert!(ballot_body.contains("/assets/ballot.js"));
        assert!(ballot_body.contains("/assets/qrcodegen.js"));
        assert!(ballot_body.contains("id=\"receipt-code\""));
        assert!(ballot_body.contains("id=\"receipt-stamp\""));
        assert!(ballot_body.contains("id=\"receipt-qr\""));
        assert!(ballot_body.contains("proves your ballot was counted"));
        assert!(ballot_body.contains("Take a screenshot or write down the inclusion code"));
        assert!(ballot_body.contains("data-session=\""));
        for forbidden in ["Ana", "LIC-100", "turnout", "Voters who have taken part"] {
            assert!(!ballot_body.contains(forbidden), "{forbidden}");
        }

        // The unlock page carries the same announcement, without a ballot link.
        let unlock_page = app
            .clone()
            .oneshot(
                Request::get("/vote/unlock")
                    .header(header::COOKIE, format!("{csrf_cookie}; {device_cookie}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unlock_page.status(), StatusCode::OK);
        let unlock_body = body_string(unlock_page).await;
        assert!(unlock_body.contains("<section data-phase=\"open\">"));
        assert!(unlock_body.contains("President"));
        assert!(!unlock_body.contains("ballot-link"));

        // The unlock ends with the session it was bound to.
        controller.void(position, "rehearsal").await.unwrap();
        assert!(!controller.is_running(session_id));
        let after_void = app
            .clone()
            .oneshot(
                Request::get("/vote")
                    .header(
                        header::COOKIE,
                        format!("{csrf_cookie}; {device_cookie}; {voter_session}"),
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(after_void.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            after_void.headers().get(header::LOCATION).unwrap(),
            "/vote/unlock"
        );
        // Unlocking again at the next session works and is bound to the new one.
        let next = start_running(&controller, position).await;
        assert_ne!(next, session_id);
        let again = app
            .clone()
            .oneshot(
                Request::post("/vote/unlock")
                    .header(header::COOKIE, format!("{csrf_cookie}; {device_cookie}"))
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!("csrf={csrf_token}&pin=4829")))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(again.status(), StatusCode::SEE_OTHER);
        let _bound_to_voided_session = cookie_pair(&again, "evote_voter").unwrap();

        // M6.3: Ana now sits in section Beta (approved correction), so the
        // section Alpha position is outside her scope. She still unlocks, but
        // the ballot page shows no form and nothing to submit.
        controller.void(position, "rehearsal").await.unwrap();
        let alpha = alpha_position(&store, eid).await;
        let alpha_session = start_running(&controller, alpha).await;
        assert_ne!(alpha_session, next);
        let alpha_unlock = app
            .clone()
            .oneshot(
                Request::post("/vote/unlock")
                    .header(header::COOKIE, format!("{csrf_cookie}; {device_cookie}"))
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!("csrf={csrf_token}&pin=4829")))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(alpha_unlock.status(), StatusCode::SEE_OTHER);
        let alpha_voter = cookie_pair(&alpha_unlock, "evote_voter").unwrap();
        let out_of_scope = app
            .clone()
            .oneshot(
                Request::get("/vote/ballot")
                    .header(
                        header::COOKIE,
                        format!("{csrf_cookie}; {device_cookie}; {alpha_voter}"),
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(out_of_scope.status(), StatusCode::OK);
        assert_eq!(
            out_of_scope.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );
        let out_of_scope_body = body_string(out_of_scope).await;
        assert!(out_of_scope_body.contains("Not eligible for this position"));
        for forbidden in [
            "<form",
            "Abstain",
            "Alpha pick",
            "/assets/ballot.js",
            "data-session",
        ] {
            assert!(!out_of_scope_body.contains(forbidden), "{forbidden}");
        }
        controller.void(alpha, "rehearsal").await.unwrap();
        let restarted = start_running(&controller, position).await;
        assert_ne!(restarted, alpha_session);
        let again = app
            .clone()
            .oneshot(
                Request::post("/vote/unlock")
                    .header(header::COOKIE, format!("{csrf_cookie}; {device_cookie}"))
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!("csrf={csrf_token}&pin=4829")))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(again.status(), StatusCode::SEE_OTHER);
        let voter_session = cookie_pair(&again, "evote_voter").unwrap();

        // Variant: operator revokes device -> live voter session stops immediately and voter can re-enroll.
        let enrollments = store.list_enrollments(eid).await.unwrap();
        let ana_dev_id = enrollments
            .rows
            .iter()
            .find(|r| r.voter_name.contains("Ana"))
            .unwrap()
            .device_id;
        let revoke_no_reason = app
            .clone()
            .oneshot(
                Request::post(format!(
                    "/operator/elections/{eid}/enrollments/{ana_dev_id}/revoke"
                ))
                .header(header::COOKIE, &op_cookies)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(format!("csrf={csrf_token}&reason=   ")))
                .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(revoke_no_reason.status(), StatusCode::BAD_REQUEST);

        let revoke_ok = app
            .clone()
            .oneshot(
                Request::post(format!(
                    "/operator/elections/{eid}/enrollments/{ana_dev_id}/revoke"
                ))
                .header(header::COOKIE, &op_cookies)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(format!("csrf={csrf_token}&reason=Lost+phone")))
                .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(revoke_ok.status(), StatusCode::SEE_OTHER);

        let vote_after_revoke = app
            .clone()
            .oneshot(
                Request::get("/vote")
                    .header(
                        header::COOKIE,
                        format!("{csrf_cookie}; {device_cookie}; {voter_session}"),
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(vote_after_revoke.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            vote_after_revoke.headers().get(header::LOCATION).unwrap(),
            "/enroll"
        );

        // Close eid and start a second election: Ben's credential from closed eid is refused in the new live one.
        // The election was opened for the unlock above; end its running session first.
        controller.void(position, "Done").await.unwrap();
        store.close_election(eid, "Done").await.unwrap();

        let eid2 = store
            .create_election("Second", "2026-11-01", ElectionScope::National)
            .await
            .unwrap();
        store.start_registration(eid2).await.unwrap();

        let stale_unlock = app
            .oneshot(
                Request::get("/vote/unlock")
                    .header(header::COOKIE, format!("{csrf_cookie}; {ben_device}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(stale_unlock.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            stale_unlock.headers().get(header::LOCATION).unwrap(),
            "/enroll"
        );
        assert!(
            raw_set_cookie(&stale_unlock, "evote_device")
                .unwrap()
                .contains("Max-Age=0")
        );
    }
}
