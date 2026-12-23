//! The stage 2 first-place tie decision (`docs/implementation-tasks.md` M7.4,
//! decisions 10 and 11).
//!
//! When the stage 2 count has several leaders, `Stage2Tally::decision` says
//! `Tie` and publishing waits. The operator picks one of the tied candidates
//! and types a reason; `Stage2Tally::resolve_tie` in `election-core` checks the
//! choice and this file hands the record to the store. The page is loopback
//! only for the same reason as the tally page. Publishing then applies the
//! recorded winner with the rule `stage2_tie_decision`.

use std::collections::HashMap;

use axum::{
    Form,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Redirect, Response},
};
use election_core::domain::NomineeId;
use election_core::rules::{PositionState, Stage2Decision, Stage2Tally, TieResolution};
use election_core::session::Stage;
use evidence_format::{Candidate, TieDecision};
use maud::{Markup, html};
use store::{Store, StoreError, TieDecisionWrite};

use crate::approve::{ApproveError, id_i64};
use crate::publish::parse_counts;
use crate::tally_route::LoopbackPeer;
use crate::{AppState, operator_error_response, operator_message_response, ui};

/// What the decision record holds besides the resolution.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TieFacts {
    pub position_id: i64,
    pub session_id: i64,
    /// `(nominee id, display name)` of the approved candidates.
    pub names: Vec<(i64, String)>,
    /// The candidates tied for first place.
    pub tied: Vec<NomineeId>,
}

/// The stage 2 tally of a closed session, rebuilt from the stored counts.
fn stage2_tally(
    counts_json: &str,
    registered_count: u64,
    approved: &[i64],
) -> Result<Stage2Tally, ApproveError> {
    let counts =
        parse_counts(counts_json).map_err(|error| ApproveError::BadTally(error.to_string()))?;
    let ids = approved
        .iter()
        .filter_map(|id| u64::try_from(*id).ok().map(NomineeId));
    Ok(Stage2Tally::new(
        registered_count,
        ids,
        counts.votes,
        counts.abstain,
        counts.invalid,
    )?)
}

/// Runs `resolve_tie` over the stored counts: no store, nothing written. Returns the tied candidates and the resolution.
///
/// # Errors
///
/// The counts are unreadable, there is no tie, the choice is not among the
/// tied candidates or the reason is empty.
pub fn resolution_of(
    counts_json: &str,
    registered_count: u64,
    approved: &[i64],
    winner: NomineeId,
    reason: &str,
) -> Result<(Vec<NomineeId>, TieResolution), ApproveError> {
    let tally = stage2_tally(counts_json, registered_count, approved)?;
    let tied = match tally.decision() {
        Stage2Decision::Tie(tied) => tied,
        _ => Vec::new(),
    };
    let resolution = tally.resolve_tie(winner, reason)?;
    Ok((tied, resolution))
}

/// Builds the record of a tie decision and what the store writes for it.
///
/// # Errors
///
/// A candidate has no name, or a number is out of range.
pub fn compute_tie_decision(
    facts: &TieFacts,
    resolution: &TieResolution,
) -> Result<TieDecisionWrite, ApproveError> {
    let name_of = |id: NomineeId| -> Result<Candidate, ApproveError> {
        let wanted = id_i64(id)?;
        facts
            .names
            .iter()
            .find(|(nominee, _)| *nominee == wanted)
            .map(|(_, name)| Candidate {
                nominee_id: id.0,
                display_name: name.clone(),
            })
            .ok_or_else(|| ApproveError::BadTally("a tied candidate has no name".into()))
    };
    let tied = facts
        .tied
        .iter()
        .map(|id| name_of(*id))
        .collect::<Result<Vec<_>, _>>()?;
    let record = TieDecision {
        format_version: evidence_format::FORMAT_VERSION,
        position_id: u64::try_from(facts.position_id)
            .map_err(|_| ApproveError::BadTally("position id out of range".into()))?,
        position_session_id: u64::try_from(facts.session_id)
            .map_err(|_| ApproveError::BadTally("session id out of range".into()))?,
        tied,
        winner: name_of(resolution.winner())?,
        reason: resolution.reason().to_owned(),
    };
    let record_json = serde_json::to_string(&record)
        .map_err(|_| ApproveError::BadTally("the decision could not be encoded".into()))?;
    Ok(TieDecisionWrite {
        tied: facts
            .tied
            .iter()
            .map(|id| id_i64(*id))
            .collect::<Result<_, _>>()?,
        winner: id_i64(resolution.winner())?,
        reason: resolution.reason().to_owned(),
        record_json,
    })
}

/// Records the first-place tie decision of a stage 2 session.
///
/// # Errors
///
/// See [`ApproveError`]. On any error nothing was stored.
pub async fn run_tie_decision(
    store: &Store,
    session_id: i64,
    winner: NomineeId,
    reason: &str,
) -> Result<(), ApproveError> {
    let not_ready = |error: StoreError| match error {
        StoreError::InvalidReference(reason) => ApproveError::NotReady(reason),
        other => ApproveError::Store(other),
    };
    let facts = store.session_facts(session_id).await.map_err(not_ready)?;
    if facts.stage != Stage::Two || facts.position_state != PositionState::Stage2Closed {
        return Err(ApproveError::NotReady(
            "the position has no closed stage 2 session waiting for a result".into(),
        ));
    }
    let tally = store
        .stored_tally(session_id)
        .await
        .map_err(ApproveError::Store)?
        .filter(|tally| !tally.published)
        .ok_or_else(|| {
            ApproveError::NotReady("the stage 2 tally is missing or already published".into())
        })?;
    let registered = facts
        .registered_count
        .ok_or_else(|| ApproveError::NotReady("the position has no registered count".into()))?;
    let approved = store
        .stage2_candidates(facts.position_id)
        .await
        .map_err(ApproveError::Store)?
        .ok_or_else(|| {
            ApproveError::NotReady("the position has no top-3 approval".into())
        })?;
    let (tied, resolution) =
        resolution_of(&tally.counts_json, registered, &approved, winner, reason)?;

    let names = store
        .nominees(facts.position_id)
        .await
        .map_err(ApproveError::Store)?
        .into_iter()
        .map(|nominee| (nominee.id, nominee.display_name))
        .collect();
    let tie_facts = TieFacts {
        position_id: facts.position_id,
        session_id,
        names,
        tied,
    };

    let write = compute_tie_decision(&tie_facts, &resolution)?;
    store.decide_tie(session_id, write).await.map_err(not_ready)
}

fn href(election_id: i64, session_id: i64) -> String {
    format!("/operator/elections/{election_id}/sessions/{session_id}/tie")
}

fn console_href(election_id: i64) -> String {
    format!("/operator/elections/{election_id}/console")
}

fn refusal(status: StatusCode, message: &str, back: &str) -> Response {
    operator_message_response(status, message, back)
}

/// `GET .../sessions/{session_id}/tie`.
pub(crate) async fn page(
    _peer: LoopbackPeer,
    State(state): State<AppState>,
    Path((election_id, session_id)): Path<(i64, i64)>,
) -> Response {
    let console = console_href(election_id);
    let election = match state.store.elections().await {
        Ok(rows) => rows.into_iter().find(|e| e.id == election_id),
        Err(error) => return operator_error_response(error, &console),
    };
    let Some(election) = election else {
        return refusal(StatusCode::NOT_FOUND, "Not found.", "/operator/elections");
    };
    match state.store.session_election_id(session_id).await {
        Ok(Some(id)) if id == election_id => {}
        Ok(_) => return refusal(StatusCode::NOT_FOUND, "Not found.", &console),
        Err(error) => return operator_error_response(error, &console),
    }
    let facts = match state.store.session_facts(session_id).await {
        Ok(facts) => facts,
        Err(StoreError::InvalidReference(reason)) => {
            return refusal(StatusCode::CONFLICT, &reason, &console);
        }
        Err(error) => return operator_error_response(error, &console),
    };
    if facts.stage != Stage::Two || facts.position_state != PositionState::Stage2Closed {
        return refusal(
            StatusCode::CONFLICT,
            "This position has no stage 2 result waiting for a decision.",
            &console,
        );
    }
    let tally = match state.store.stored_tally(session_id).await {
        Ok(tally) => tally.filter(|tally| !tally.published),
        Err(error) => return operator_error_response(error, &console),
    };
    let (Some(tally), Some(registered)) = (tally, facts.registered_count) else {
        return refusal(
            StatusCode::CONFLICT,
            "The stage 2 tally is missing or already published.",
            &console,
        );
    };
    let approved = match state.store.stage2_candidates(facts.position_id).await {
        Ok(Some(approved)) => approved,
        Ok(None) => {
            return refusal(
                StatusCode::CONFLICT,
                "The position has no top-3 approval.",
                &console,
            );
        }
        Err(error) => return operator_error_response(error, &console),
    };
    let stage2 = match stage2_tally(&tally.counts_json, registered, &approved) {
        Ok(stage2) => stage2,
        Err(error) => return refusal(StatusCode::CONFLICT, &error.to_string(), &console),
    };
    let Stage2Decision::Tie(tied) = stage2.decision() else {
        return refusal(
            StatusCode::CONFLICT,
            "First place is not tied, so there is nothing to decide.",
            &console,
        );
    };
    match state.store.tie_decision(session_id).await {
        Ok(None) => {}
        Ok(Some(_)) => {
            return refusal(
                StatusCode::CONFLICT,
                "The tie is already decided.",
                &console,
            );
        }
        Err(error) => return operator_error_response(error, &console),
    }
    let nominees = match state.store.nominees(facts.position_id).await {
        Ok(nominees) => nominees,
        Err(error) => return operator_error_response(error, &console),
    };
    let table_rows: Vec<Vec<Markup>> = tied
        .iter()
        .map(|id| {
            let name = nominees
                .iter()
                .find(|n| u64::try_from(n.id).ok() == Some(id.0))
                .map_or_else(|| format!("nominee {}", id.0), |n| n.display_name.clone());
            let votes = stage2.votes().get(id).copied().unwrap_or_default();
            vec![
                html! {
                    input type="radio" name="winner" value=(id.0) required
                        aria-label={ "Choose " (name) };
                },
                html! { (name) " (id " (id.0) ")" },
                html! { (votes) },
            ]
        })
        .collect();
    let body = ui::card(
        None,
        html! {
            p {
                "These candidates received the same highest number of votes. Choose the winner \
                 and type the reason. The decision cannot be changed."
            }
            form method="post" action=(href(election_id, session_id)) {
                (ui::data_table(
                    &["Pick", "Candidate", "Votes"],
                    &table_rows,
                    "No tied candidates.",
                ))
                (ui::field(ui::Field {
                    label: "Reason",
                    name: "reason",
                    required: true,
                    ..ui::Field::default()
                }))
                div.actions {
                    (ui::link_button("Cancel", &console))
                    " "
                    (ui::button("Decide", ui::ButtonKind::Primary))
                }
            }
        },
    );
    let crumbs = [("Console", console.as_str())];
    let mut shell = ui::Shell::for_election("Tie for first place", &election, ui::Tab::Results);
    shell.breadcrumbs = &crumbs;
    ui::operator_shell(shell, body).into_response()
}

/// `POST .../sessions/{session_id}/tie`.
pub(crate) async fn submit(
    _peer: LoopbackPeer,
    State(state): State<AppState>,
    Path((election_id, session_id)): Path<(i64, i64)>,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let back = href(election_id, session_id);
    let console = console_href(election_id);
    match state.store.session_election_id(session_id).await {
        Ok(Some(id)) if id == election_id => {}
        Ok(_) => return refusal(StatusCode::NOT_FOUND, "Not found.", &console),
        Err(error) => return operator_error_response(error, &console),
    }
    let Some(winner) = form.get("winner").and_then(|raw| raw.trim().parse().ok()) else {
        return refusal(StatusCode::BAD_REQUEST, "Choose the winner.", &back);
    };
    let reason = form.get("reason").cloned().unwrap_or_default();
    match run_tie_decision(
        &state.store,
        session_id,
        NomineeId(winner),
        &reason,
    )
    .await
    {
        Ok(()) => {
            match crate::publish::release(&state, session_id, "released after tie decision").await {
                Ok(()) => Redirect::to(&console).into_response(),
                Err(error) => {
                    operator_message_response(StatusCode::CONFLICT, &error.to_string(), &console)
                }
            }
        }
        Err(ApproveError::Store(error)) => operator_error_response(error, &console),
        Err(error @ ApproveError::Rule(_)) => {
            refusal(StatusCode::BAD_REQUEST, &error.to_string(), &back)
        }
        Err(error) => refusal(StatusCode::CONFLICT, &error.to_string(), &back),
    }
}

#[cfg(test)]
mod tests {
    use election_core::rules::TallyError;

    use super::*;

    const TIED: &str = r#"{"1":4,"2":4,"3":1,"abstain":0,"invalid":0}"#;
    const APPROVED: [i64; 3] = [1, 2, 3];

    fn resolve(counts: &str, winner: u64, reason: &str) -> Result<TieResolution, ApproveError> {
        resolution_of(counts, 20, &APPROVED, NomineeId(winner), reason).map(|(_, r)| r)
    }

    fn facts() -> TieFacts {
        TieFacts {
            position_id: 7,
            session_id: 21,
            names: APPROVED
                .iter()
                .map(|id| (*id, format!("Candidate {id}")))
                .collect(),
            tied: vec![NomineeId(1), NomineeId(2)],
        }
    }

    #[test]
    fn the_rule_picks_among_the_tied_and_needs_a_reason() {
        let (tied, got) =
            resolution_of(TIED, 20, &APPROVED, NomineeId(2), "  drew lots  ").unwrap();
        assert_eq!(tied, vec![NomineeId(1), NomineeId(2)]);
        assert_eq!(got.winner(), NomineeId(2));
        assert_eq!(got.reason(), "drew lots");
        assert!(matches!(
            resolve(TIED, 3, "drew lots"),
            Err(ApproveError::Rule(TallyError::TieChoiceNotTied))
        ));
        assert!(matches!(
            resolve(TIED, 1, "   "),
            Err(ApproveError::Rule(TallyError::MissingTieReason))
        ));
    }

    #[test]
    fn a_clear_winner_or_an_empty_count_has_no_tie_to_decide() {
        assert!(matches!(
            resolve(r#"{"1":4,"2":2,"3":1}"#, 1, "x"),
            Err(ApproveError::Rule(TallyError::NoTieToResolve))
        ));
        assert!(matches!(
            resolve(r#"{"abstain":3}"#, 1, "x"),
            Err(ApproveError::Rule(TallyError::NoTieToResolve))
        ));
        assert!(matches!(
            resolve("[]", 1, "x"),
            Err(ApproveError::BadTally(_))
        ));
    }

    #[test]
    fn the_decision_record_names_the_tied_and_the_winner_without_a_signature() {
        let resolution = resolve(TIED, 2, "drew lots").unwrap();
        let write = compute_tie_decision(&facts(), &resolution).unwrap();
        assert_eq!(write.tied, vec![1, 2]);
        assert_eq!(write.winner, 2);
        assert_eq!(write.reason, "drew lots");
        assert!(!write.record_json.contains("signature"));

        let record: TieDecision = serde_json::from_str(&write.record_json).unwrap();
        assert_eq!(record.position_id, 7);
        assert_eq!(record.position_session_id, 21);
        assert_eq!(record.winner.nominee_id, 2);
        assert_eq!(record.winner.display_name, "Candidate 2");
        assert_eq!(
            record
                .tied
                .iter()
                .map(|c| c.nominee_id)
                .collect::<Vec<_>>(),
            vec![1, 2]
        );
    }
}
