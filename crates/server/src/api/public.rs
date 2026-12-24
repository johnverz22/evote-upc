//! What anyone on the venue network may read.

use axum::{
    Json, Router,
    extract::{Path, State, rejection::PathRejection},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use election_core::merkle::to_hex;

use crate::api::ApiError;
use crate::api::types::PublishedList;
use crate::results::{load_all, result_json};
use crate::{AppState, live};

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/api/session/state", get(live::state_json_response))
        .route("/api/session/events", get(events))
        .route("/api/results", get(results))
        .route("/api/results/{session_id}/ballots", get(ballots))
        .route("/api/results/{session_id}/ballots.txt", get(ballots_txt))
}

async fn events(State(state): State<AppState>) -> Response {
    let response = live::events(State(state)).await;
    if response.status() == StatusCode::SERVICE_UNAVAILABLE {
        return ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "busy",
            "Too many live connections. The page will check again by itself.",
        )
        .retry_after(5)
        .into_response();
    }
    response
}

/// `{"results": [...]}`, each item the `result` block of the live state.
async fn results(State(state): State<AppState>) -> Result<Response, ApiError> {
    let items: Vec<String> = load_all(&state.store)
        .await?
        .iter()
        .map(result_json)
        .collect();
    let body = format!("{{\"results\":[{}]}}", items.join(","));
    Ok(([(header::CONTENT_TYPE, "application/json")], body).into_response())
}

/// The published inclusion hashes of one session: no ballot and no voter.
async fn ballots(
    State(state): State<AppState>,
    session_id: Result<Path<i64>, PathRejection>,
) -> Result<Response, ApiError> {
    let not_found = || {
        ApiError::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "There is no published ballot list for that session.",
        )
    };
    let Path(session_id) = session_id.map_err(|_| not_found())?;
    let list = state
        .store
        .published_ballots(session_id)
        .await?
        .ok_or_else(not_found)?;
    let hashes: Vec<String> = list.hashes.iter().map(to_hex).collect();
    Ok(Json(PublishedList {
        session_id,
        count: list.count,
        merkle_root: to_hex(&list.root),
        hashes,
    })
    .into_response())
}

/// `GET /api/results/{session_id}/ballots.txt`: the published inclusion
/// hashes as plain text — the Merkle root, the count, then one hash per
/// line. No ballot and no voter.
async fn ballots_txt(
    State(state): State<AppState>,
    session_id: Result<Path<i64>, PathRejection>,
) -> Result<Response, ApiError> {
    let not_found = || {
        ApiError::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "There is no published ballot list for that session.",
        )
    };
    let Path(session_id) = session_id.map_err(|_| not_found())?;
    let list = state
        .store
        .published_ballots(session_id)
        .await?
        .ok_or_else(not_found)?;
    let mut out = format!("{}\n{}\n", to_hex(&list.root), list.count);
    for hash in &list.hashes {
        out.push_str(&to_hex(hash));
        out.push('\n');
    }
    Ok((
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        out,
    )
        .into_response())
}
