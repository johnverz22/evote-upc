//! Publishing a tallied session (`docs/implementation-tasks.md` M7 decision 13,
//! M7.4). The operator types a reason; the stage rule runs in `election-core`
//! (decision 10) and the store applies its outcome in one transaction after it
//! has run R1 to R4 again. No rule is written here: this file reads the stored
//! counts, calls `Stage1Tally`, and maps the answer to what the store applies.

use std::collections::BTreeMap;

use axum::{
    Form,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Redirect, Response},
};
use election_core::domain::NomineeId;
use election_core::rules::{Stage1Decision, Stage1Tally, Stage2Decision, Stage2Tally, TallyError};
use election_core::session::Stage;
use serde::Deserialize;
use store::{PublishCheck, PublishDecision, PublishResult, Store, StoreError};

use crate::{AppState, escape_html, operator_error_response, require_reason, web};

/// Why a session could not be published.
#[derive(Debug, thiserror::Error)]
pub enum PublishError {
    /// The session, its tally or its position is not in a publishable state.
    #[error("{0}")]
    NotReady(String),
    /// No vote can be ranked, so there is nothing to publish.
    #[error("no vote can be ranked in this session: void the position and run it again")]
    NothingToRank,
    /// First place is tied: the operator must choose with a recorded reason.
    #[error("first place is tied: the operator must decide the tie and record a reason")]
    TieDecisionNeeded,
    /// R1 to R4 did not allow publication.
    #[error("reconciliation does not allow publishing yet")]
    Blocked(Box<PublishCheck>),
    #[error("the stored tally is not readable: {0}")]
    BadTally(String),
    #[error(transparent)]
    Rule(#[from] TallyError),
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// The stored counts of one tally: votes by nominee, abstentions, invalid.
pub(crate) struct Counts {
    pub(crate) votes: BTreeMap<NomineeId, u64>,
    pub(crate) abstain: u64,
    pub(crate) invalid: u64,
}

pub(crate) fn parse_counts(json: &str) -> Result<Counts, PublishError> {
    let bad = |what: &str| PublishError::BadTally(what.to_owned());
    let value: serde_json::Value = serde_json::from_str(json).map_err(|_| bad("not JSON"))?;
    let object = value.as_object().ok_or_else(|| bad("not an object"))?;
    let mut counts = Counts {
        votes: BTreeMap::new(),
        abstain: 0,
        invalid: 0,
    };
    for (key, number) in object {
        let number = number
            .as_u64()
            .ok_or_else(|| bad("a count is not a number"))?;
        match key.as_str() {
            "abstain" => counts.abstain = number,
            "invalid" => counts.invalid = number,
            id => {
                let id: u64 = id.parse().map_err(|_| bad("a key is not a nominee id"))?;
                counts.votes.insert(NomineeId(id), number);
            }
        }
    }
    Ok(counts)
}

/// The stage 2 rule over the stored counts: a single leader wins, a tie for
/// first needs the operator's decision, and all-abstain or no valid vote is
/// void-and-re-run. The rule is `Stage2Tally::decision` in `election-core`.
fn stage2_outcome(
    counts_json: &str,
    registered_count: u64,
    approved_ids: &[i64],
    tie_decision: Option<(i64, &str)>,
) -> Result<PublishDecision, PublishError> {
    let counts = parse_counts(counts_json)?;
    let ids: Vec<NomineeId> = approved_ids
        .iter()
        .filter_map(|id| u64::try_from(*id).ok().map(NomineeId))
        .collect();
    let tally = Stage2Tally::new(
        registered_count,
        ids,
        counts.votes,
        counts.abstain,
        counts.invalid,
    )?;
    match tally.decision() {
        Stage2Decision::Winner(winner) => Ok(PublishDecision::Elected {
            nominee_id: i64::try_from(winner.0)
                .map_err(|_| PublishError::BadTally("nominee id out of range".into()))?,
            reason: "stage2_plurality",
        }),
        Stage2Decision::Tie(_) => {
            let (winner, reason) = tie_decision.ok_or(PublishError::TieDecisionNeeded)?;
            let winner = u64::try_from(winner)
                .map(NomineeId)
                .map_err(|_| PublishError::BadTally("nominee id out of range".into()))?;
            let resolved = tally.resolve_tie(winner, reason)?;
            Ok(PublishDecision::Elected {
                nominee_id: i64::try_from(resolved.winner().0)
                    .map_err(|_| PublishError::BadTally("nominee id out of range".into()))?,
                reason: "stage2_tie_decision",
            })
        }
        Stage2Decision::AllAbstain | Stage2Decision::NoValidVotes => {
            Err(PublishError::NothingToRank)
        }
        Stage2Decision::NoCandidates => Err(PublishError::NotReady(
            "the position has no approved stage 2 candidates".into(),
        )),
    }
}

fn stage1_outcome(
    counts_json: &str,
    registered_count: u64,
    nominee_ids: &[i64],
) -> Result<PublishDecision, PublishError> {
    let counts = parse_counts(counts_json)?;
    let ids: Vec<NomineeId> = nominee_ids
        .iter()
        .filter_map(|id| u64::try_from(*id).ok().map(NomineeId))
        .collect();
    let tally = Stage1Tally::new(
        registered_count,
        ids.iter().copied(),
        counts.votes,
        counts.abstain,
        counts.invalid,
    )?;
    match tally.decision(&ids)? {
        Stage1Decision::Elected(winner) => Ok(PublishDecision::Elected {
            nominee_id: i64::try_from(winner.0)
                .map_err(|_| PublishError::BadTally("nominee id out of range".into()))?,
            reason: "stage1_two_thirds",
        }),
        Stage1Decision::RunoffRequired => Ok(PublishDecision::Top3Review),
        Stage1Decision::NoVotes => Err(PublishError::NothingToRank),
        Stage1Decision::Unopposed(_) | Stage1Decision::NoNominees => Err(PublishError::NotReady(
            "a position without a contest has no tally to publish".into(),
        )),
    }
}

/// Publishes one tallied session.
///
/// # Errors
///
/// See [`PublishError`]. On any error nothing was published.
pub async fn publish(store: &Store, session_id: i64, reason: &str) -> Result<(), PublishError> {
    let not_ready = |error: StoreError| match error {
        StoreError::InvalidReference(reason) => PublishError::NotReady(reason),
        other => PublishError::Store(other),
    };
    let facts = store.session_facts(session_id).await.map_err(not_ready)?;
    let tally = store
        .stored_tally(session_id)
        .await?
        .ok_or_else(|| PublishError::NotReady("the session has not been tallied".into()))?;
    if tally.published {
        return Err(PublishError::NotReady(
            "the tally is already published".into(),
        ));
    }
    let registered = facts.registered_count.ok_or_else(|| {
        PublishError::NotReady("the position has no registered voter count".into())
    })?;
    let decision = match facts.stage {
        Stage::One => stage1_outcome(&tally.counts_json, registered, &facts.nominee_ids)?,
        Stage::Two => {
            let approved = store
                .stage2_candidates(facts.position_id)
                .await?
                .ok_or_else(|| {
                    PublishError::NotReady("the position has no signed top-3 approval".into())
                })?;
            let tie = store.tie_decision(session_id).await?;
            stage2_outcome(
                &tally.counts_json,
                registered,
                &approved,
                tie.as_ref().map(|t| (t.winner, t.reason.as_str())),
            )?
        }
    };
    let spool = store.spool_state(session_id, true).await?;
    match store
        .publish_session(session_id, reason, decision, spool)
        .await
        .map_err(not_ready)?
    {
        PublishResult::Published => Ok(()),
        PublishResult::Blocked(check) => Err(PublishError::Blocked(check)),
    }
}

#[derive(Deserialize)]
pub(crate) struct PublishForm {
    reason: String,
}

/// `POST /operator/elections/{id}/sessions/{session_id}/publish`.
pub(crate) async fn publish_submit(
    State(state): State<AppState>,
    Path((election_id, session_id)): Path<(i64, i64)>,
    Form(form): Form<PublishForm>,
) -> Response {
    let console = format!("/operator/elections/{election_id}/console");
    match state.store.session_election_id(session_id).await {
        Ok(Some(id)) if id == election_id => {}
        Ok(_) => {
            return (
                StatusCode::NOT_FOUND,
                web::page("Not found", "<h1>Not found</h1>"),
            )
                .into_response();
        }
        Err(error) => return operator_error_response(error, &console),
    }
    let reason = match require_reason(&form.reason) {
        Ok(reason) => reason,
        Err(response) => return response,
    };
    match publish(&state.store, session_id, reason).await {
        Ok(()) => {
            // The result is public from this moment: tell the display and the
            // polling endpoint. A failure here leaves the publish in place;
            // the next start-up reads the result again.
            if let Err(error) = state.controller.refresh_result().await {
                tracing::warn!(%error, "published, but the public state could not be refreshed");
            }
            // A published result is a restore point: one more backup (M7.7-D).
            state.controller.backup_now(session_id).await;
            Redirect::to(&console).into_response()
        }
        Err(PublishError::Blocked(_)) => {
            let here =
                format!("/operator/elections/{election_id}/sessions/{session_id}/reconciliation");
            (
                StatusCode::CONFLICT,
                web::page(
                    "Publishing blocked",
                    &format!(
                        "<h1>Publishing blocked</h1><p>Reconciliation does not allow publishing \
                         yet: an R1 to R3 check failed, or an R4 flag is not acknowledged.</p>\
                         <p><a href=\"{}\">Open the reconciliation page</a></p>",
                        escape_html(&here)
                    ),
                ),
            )
                .into_response()
        }
        Err(PublishError::TieDecisionNeeded) => {
            let here = format!("/operator/elections/{election_id}/sessions/{session_id}/tie");
            (
                StatusCode::CONFLICT,
                web::page(
                    "Tie for first place",
                    &format!(
                        "<h1>Tie for first place</h1><p>The operator decides a tie for first \
                         place and records a reason before this result can be published.</p>\
                         <p><a href=\"{}\">Decide the tie</a></p>",
                        escape_html(&here)
                    ),
                ),
            )
                .into_response()
        }
        Err(PublishError::Store(error)) => operator_error_response(error, &console),
        Err(error @ (PublishError::BadTally(_) | PublishError::Rule(_))) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            web::page(
                "Publish failed",
                &format!(
                    "<p>{}</p><a href=\"{}\">Back</a>",
                    escape_html(&error.to_string()),
                    escape_html(&console)
                ),
            ),
        )
            .into_response(),
        Err(error) => (
            StatusCode::CONFLICT,
            web::page(
                "Cannot publish",
                &format!(
                    "<p>{}</p><a href=\"{}\">Back</a>",
                    escape_html(&error.to_string()),
                    escape_html(&console)
                ),
            ),
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const N: [i64; 3] = [1, 2, 3];

    fn decide(counts: &str, registered: u64) -> Result<PublishDecision, PublishError> {
        stage1_outcome(counts, registered, &N)
    }

    #[test]
    fn exactly_two_thirds_of_the_roll_elects() {
        // 3N = 2R: 6 of 9 registered.
        let got = decide(r#"{"1":6,"2":1,"3":0,"abstain":2,"invalid":0}"#, 9).unwrap();
        assert_eq!(
            got,
            PublishDecision::Elected {
                nominee_id: 1,
                reason: "stage1_two_thirds"
            }
        );
    }

    #[test]
    fn one_vote_short_goes_to_top3_review() {
        let got = decide(r#"{"1":5,"2":2,"3":1,"abstain":1,"invalid":0}"#, 9).unwrap();
        assert_eq!(got, PublishDecision::Top3Review);
    }

    #[test]
    fn no_vote_for_any_nominee_is_nothing_to_rank() {
        let got = decide(r#"{"abstain":4,"invalid":1}"#, 9);
        assert!(matches!(got, Err(PublishError::NothingToRank)), "{got:?}");
    }

    fn decide2(counts: &str, registered: u64) -> Result<PublishDecision, PublishError> {
        stage2_outcome(counts, registered, &[1, 3], None)
    }

    #[test]
    fn the_stage_2_leader_wins_by_plurality() {
        let got = decide2(r#"{"1":2,"3":5,"abstain":1,"invalid":0}"#, 9).unwrap();
        assert_eq!(
            got,
            PublishDecision::Elected {
                nominee_id: 3,
                reason: "stage2_plurality"
            }
        );
    }

    #[test]
    fn a_tie_for_first_needs_the_operator() {
        let got = decide2(r#"{"1":4,"3":4,"abstain":1,"invalid":0}"#, 9);
        assert!(
            matches!(got, Err(PublishError::TieDecisionNeeded)),
            "{got:?}"
        );
    }

    #[test]
    fn a_recorded_tie_decision_elects_the_chosen_candidate() {
        let counts = r#"{"1":4,"3":4,"abstain":1,"invalid":0}"#;
        let got = stage2_outcome(counts, 9, &[1, 3], Some((3, "drew lots"))).unwrap();
        assert_eq!(
            got,
            PublishDecision::Elected {
                nominee_id: 3,
                reason: "stage2_tie_decision"
            }
        );
        // A decision for a candidate who is not tied, or without a reason, is refused.
        let counts = r#"{"1":4,"2":4,"3":1,"abstain":0,"invalid":0}"#;
        let got = stage2_outcome(counts, 9, &[1, 2, 3], Some((3, "drew lots")));
        assert!(
            matches!(got, Err(PublishError::Rule(TallyError::TieChoiceNotTied))),
            "{got:?}"
        );
        let got = stage2_outcome(counts, 9, &[1, 2, 3], Some((2, "  ")));
        assert!(
            matches!(got, Err(PublishError::Rule(TallyError::MissingTieReason))),
            "{got:?}"
        );
    }

    #[test]
    fn a_tie_decision_does_not_change_a_clear_winner() {
        let counts = r#"{"1":2,"3":5,"abstain":1,"invalid":0}"#;
        let got = stage2_outcome(counts, 9, &[1, 3], Some((1, "ignored"))).unwrap();
        assert_eq!(
            got,
            PublishDecision::Elected {
                nominee_id: 3,
                reason: "stage2_plurality"
            }
        );
    }

    #[test]
    fn stage_2_with_every_ballot_abstaining_is_void_and_re_run() {
        let got = decide2(r#"{"1":0,"3":0,"abstain":6,"invalid":0}"#, 9);
        assert!(matches!(got, Err(PublishError::NothingToRank)), "{got:?}");
        let got = decide2(r#"{"abstain":0,"invalid":0}"#, 9);
        assert!(matches!(got, Err(PublishError::NothingToRank)), "{got:?}");
    }

    #[test]
    fn stage_2_refuses_a_vote_for_a_nominee_off_the_approved_list() {
        let got = decide2(r#"{"2":1}"#, 9);
        assert!(
            matches!(got, Err(PublishError::Rule(TallyError::UnknownNominee))),
            "{got:?}"
        );
        let got = stage2_outcome(r#"{"abstain":1}"#, 9, &[], None);
        assert!(matches!(got, Err(PublishError::NotReady(_))), "{got:?}");
    }

    #[test]
    fn a_bad_or_oversized_tally_is_refused_by_the_rules() {
        assert!(matches!(decide("[]", 9), Err(PublishError::BadTally(_))));
        assert!(matches!(
            decide(r#"{"x":1}"#, 9),
            Err(PublishError::BadTally(_))
        ));
        assert!(matches!(
            decide(r#"{"1":9,"2":9}"#, 9),
            Err(PublishError::Rule(
                TallyError::BallotsExceedRegistered { .. }
            ))
        ));
        assert!(matches!(
            decide(r#"{"9":1}"#, 9),
            Err(PublishError::Rule(TallyError::UnknownNominee))
        ));
    }
}
