//! The printed results sheet's data (`docs/implementation-tasks.md` M7.5-F).
//!
//! Operator only: the figures carry the audit head and the binary hash, so
//! they are never public. The React app renders the sheet itself; this file
//! gathers the plain-text facts the JSON endpoint returns.

use crate::api::{ApiError, ApiPath};
use axum::{Json, extract::State, http::StatusCode};
use election_core::domain::NomineeId;
use election_core::session::Stage;
use serde_json::{Value, json};
use store::PrintPositionFacts;

use crate::AppState;
use crate::publish::parse_counts;

/// One published stage of a position on the printed page.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PrintStage {
    pub stage: Stage,
    /// Candidate name and votes, most votes first, ties in nominee id order.
    pub rows: Vec<(String, u64)>,
    pub abstain: u64,
    pub invalid: u64,
    /// The winner and the rule that chose it, when the stage decided one.
    pub winner: Option<(String, String)>,
    /// Hex of the session's sealed Merkle root.
    pub merkle_root: String,
    /// Ballots sealed for this session.
    pub ballot_count: u64,
}

/// One position on the printed page.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PrintPosition {
    pub title: String,
    /// Published stages, oldest first; empty means "not published".
    pub stages: Vec<PrintStage>,
    /// Vacancy lines, oldest first.
    pub vacancy_history: Vec<String>,
    /// R5 notes of the position's published sessions.
    pub r5_notes: Vec<String>,
}

/// One store position as print data. A tally whose counts cannot be read is
/// left out, as on the public page.
fn print_position(position: &PrintPositionFacts) -> PrintPosition {
    let ballot_count = |session_id: i64| {
        position
            .ballot_counts
            .iter()
            .find(|(id, _)| *id == session_id)
            .map_or(0, |(_, count)| *count)
    };
    let stages = position
        .results
        .iter()
        .filter_map(|result| {
            let counts = parse_counts(&result.counts_json).ok()?;
            let mut rows: Vec<(String, u64)> = Vec::new();
            for (id, name) in &result.nominees {
                let Ok(id) = u64::try_from(*id) else {
                    continue;
                };
                if let Some(votes) = counts.votes.get(&NomineeId(id)) {
                    rows.push((name.clone(), *votes));
                }
            }
            // Stable: equal votes keep nominee id order.
            rows.sort_by_key(|row| std::cmp::Reverse(row.1));
            Some(PrintStage {
                stage: result.stage,
                rows,
                abstain: counts.abstain,
                invalid: counts.invalid,
                winner: result
                    .winner
                    .as_ref()
                    .map(|(_, name, rule)| (name.clone(), rule.clone())),
                merkle_root: result.merkle_root.clone(),
                ballot_count: ballot_count(result.session_id),
            })
        })
        .collect();
    PrintPosition {
        title: position.title.clone(),
        stages,
        vacancy_history: position
            .vacancies
            .iter()
            .map(|v| {
                let holder = v.holder_name.as_deref().unwrap_or("the winner");
                format!(
                    "Holder {holder} vacated: {}. Next round: {}.",
                    v.reason, v.replacement_title
                )
            })
            .collect(),
        r5_notes: position.r5_notes.clone(),
    }
}

/// `GET /api/operator/elections/{id}/print`: the printed results sheet's
/// figures for the React app.
pub(crate) async fn print_json(
    State(state): State<AppState>,
    ApiPath(election_id): ApiPath<i64>,
) -> Result<Json<Value>, ApiError> {
    let source = state.store.print_facts(election_id).await?.ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "There is no such election.",
        )
    })?;
    let names = state
        .store
        .stage_names(election_id)
        .await?
        .unwrap_or_default();
    let positions: Vec<Value> = source
        .positions
        .iter()
        .map(print_position)
        .map(|position| {
            let stages: Vec<Value> = position
                .stages
                .iter()
                .map(|stage| {
                    json!({
                        "label": names.label_for(stage.stage),
                        "rows": stage.rows,
                        "abstain": stage.abstain,
                        "invalid": stage.invalid,
                        "winner": stage.winner,
                        "merkle_root": stage.merkle_root,
                        "ballot_count": stage.ballot_count,
                    })
                })
                .collect();
            json!({
                "title": position.title,
                "stages": stages,
                "vacancy_history": position.vacancy_history,
                "r5_notes": position.r5_notes,
            })
        })
        .collect();
    Ok(Json(json!({
        "election_name": source.election_name,
        "positions": positions,
        "audit_head_hash": source.audit_head_hash,
        "binary_hash": state.tally.binary_hash,
    })))
}
