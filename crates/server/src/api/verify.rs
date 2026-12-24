//! The operator's receipt check: whether a ballot was counted, never the
//! choice. It writes nothing and logs nothing.

use std::time::Instant;

use axum::{Json, Router, extract::State, http::StatusCode, routing::post};

use crate::AppState;
use crate::api::types::{Verification, VerifyBody};
use crate::api::{ApiError, ApiJson};
use crate::receipt_check::parse_hex;

/// What the receipt QR puts before the inclusion code.
const QR_PREFIX: &str = "EVOTE2:";

pub(super) fn router() -> Router<AppState> {
    Router::new().route("/api/verify", post(verify))
}

async fn verify(
    State(state): State<AppState>,
    ApiJson(body): ApiJson<VerifyBody>,
) -> Result<Json<Verification>, ApiError> {
    state
        .receipt_check_limiter
        .hit(Instant::now())
        .map_err(|wait| {
            ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "rate_limited",
                "Too many checks. Please wait and try again.",
            )
            .retry_after(wait.as_secs().saturating_add(1))
        })?;
    let code = body.code.trim();
    let code = code.strip_prefix(QR_PREFIX).unwrap_or(code);
    let code = parse_hex::<16>(code).ok_or_else(|| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_code",
            "An inclusion code is 32 hexadecimal characters.",
        )
    })?;
    let hash = election_core::ballot::inclusion_hash(&code);
    let Some(found) = state.store.find_ballot(&hash).await? else {
        return Ok(Json(Verification {
            status: "not_found".to_owned(),
            position_title: None,
            stage: None,
            stage_label: None,
        }));
    };
    let names = state
        .store
        .stage_names(found.election_id)
        .await?
        .unwrap_or_default();
    Ok(Json(Verification {
        status: if found.counted { "counted" } else { "recorded" }.to_owned(),
        position_title: Some(found.position_title),
        stage: Some(found.stage.number()),
        stage_label: Some(names.label_for(found.stage)),
    }))
}
