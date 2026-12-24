//! The top-3 review rules (`docs/implementation-tasks.md` M7.4, decisions
//! 10 and 11).
//!
//! After a stage 1 tally is published without a two-thirds winner, the
//! operator proposes the list that advances. `election-core`
//! (`Stage1Tally::top3_proposal` and `Top3Proposal::finalize`) decides what is
//! a legal list; this file collects the operator's choice, runs those two
//! calls and hands the result to the store. The operator API calls
//! [`run_approval`].

use std::collections::{BTreeMap, HashMap};

use election_core::domain::NomineeId;
use election_core::rules::{Stage1Tally, TallyError, Top3Error, Top3Review};
use election_core::session::Stage;
use evidence_format::{Approval, Candidate, Disqualification};
use store::{ApprovalWrite, Store, StoreError};

use crate::publish::parse_counts;

/// The rules record why a nominee was disqualified or how a tie was settled.
/// The operator confirms instead of typing, so these fixed words are stored.
pub(crate) const DISQUALIFIED: &str = "disqualified by the operator";
const TIE_CHOSEN: &str = "third place chosen by the operator";

/// What the operator chose on the form.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Selection {
    /// Nominees that advance, in id order.
    pub advance: Vec<NomineeId>,
    /// Disqualified nominees with the recorded wording.
    pub disqualifications: BTreeMap<NomineeId, String>,
    /// The reason for a third-place tie decision.
    pub tie_break_reason: Option<String>,
}

/// Reads the form: `advance_<id>` and `dq_<id>`.
/// A nominee is disqualified when `dq_<id>` is present.
#[must_use]
pub fn parse_selection(form: &HashMap<String, String>) -> Selection {
    let mut selection = Selection::default();
    for key in form.keys() {
        if let Some(id) = key.strip_prefix("advance_").and_then(|n| n.parse().ok()) {
            selection.advance.push(NomineeId(id));
        }
        if let Some(id) = key.strip_prefix("dq_").and_then(|n| n.parse::<u64>().ok()) {
            selection
                .disqualifications
                .insert(NomineeId(id), DISQUALIFIED.to_owned());
        }
    }
    selection.advance.sort();
    selection
}

/// Why an approval did not happen.
#[derive(Debug, thiserror::Error)]
pub enum ApproveError {
    #[error("{0}")]
    NotReady(String),
    #[error("the stored tally is not readable: {0}")]
    BadTally(String),
    #[error(transparent)]
    Rule(#[from] TallyError),
    #[error(transparent)]
    Top3(#[from] Top3Error),
    #[error(transparent)]
    Store(StoreError),
}

/// Runs the two `election-core` calls over the stored counts: no store,
/// nothing written.
///
/// # Errors
///
/// The counts are unreadable, or `finalize` refuses the list.
pub fn review_of(
    counts_json: &str,
    registered_count: u64,
    nominee_ids: &[i64],
    selection: &Selection,
) -> Result<Top3Review, ApproveError> {
    let counts =
        parse_counts(counts_json).map_err(|error| ApproveError::BadTally(error.to_string()))?;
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
    let proposal = tally.top3_proposal(&ids)?;
    let review = proposal.finalize(
        &selection.advance,
        &selection.disqualifications,
        selection.tie_break_reason.as_deref(),
    );
    match review {
        // Submitting the list is the operator's decision on the tie.
        Err(Top3Error::MissingTieBreakReason) => Ok(proposal.finalize(
            &selection.advance,
            &selection.disqualifications,
            Some(TIE_CHOSEN),
        )?),
        other => Ok(other?),
    }
}

/// What the approval record holds besides the review.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ApprovalFacts {
    pub position_id: i64,
    pub session_id: i64,
    /// `(nominee id, display name)` of the position's nominees.
    pub names: Vec<(i64, String)>,
}

pub(crate) fn id_i64(id: NomineeId) -> Result<i64, ApproveError> {
    i64::try_from(id.0).map_err(|_| ApproveError::BadTally("nominee id out of range".into()))
}

/// Builds the record of an approval and what the store writes for it.
///
/// # Errors
///
/// A listed nominee has no name, or a number is out of range.
pub fn compute_approval(
    facts: &ApprovalFacts,
    review: &Top3Review,
) -> Result<ApprovalWrite, ApproveError> {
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
            .ok_or_else(|| ApproveError::BadTally("a listed nominee has no name".into()))
    };
    let approved = review
        .advancing()
        .iter()
        .map(|id| name_of(*id))
        .collect::<Result<Vec<_>, _>>()?;
    let record = Approval {
        format_version: evidence_format::FORMAT_VERSION,
        position_id: u64::try_from(facts.position_id)
            .map_err(|_| ApproveError::BadTally("position id out of range".into()))?,
        position_session_id: u64::try_from(facts.session_id)
            .map_err(|_| ApproveError::BadTally("session id out of range".into()))?,
        approved,
        disqualifications: review
            .disqualifications()
            .iter()
            .map(|(id, reason)| Disqualification {
                nominee_id: id.0,
                reason: reason.clone(),
            })
            .collect(),
        tie_break_reason: review.tie_break_reason().map(str::to_owned),
    };
    let record_json = serde_json::to_string(&record)
        .map_err(|_| ApproveError::BadTally("the approval could not be encoded".into()))?;
    Ok(ApprovalWrite {
        approved: review
            .advancing()
            .iter()
            .map(|id| id_i64(*id))
            .collect::<Result<_, _>>()?,
        disqualifications: review
            .disqualifications()
            .iter()
            .map(|(id, reason)| Ok((id_i64(*id)?, reason.clone())))
            .collect::<Result<_, ApproveError>>()?,
        tie_break_reason: review.tie_break_reason().map(str::to_owned),
        record_json,
    })
}

/// Approves the top-3 list of a stage 1 session.
///
/// # Errors
///
/// See [`ApproveError`]. On any error nothing was stored.
pub async fn run_approval(
    store: &Store,
    session_id: i64,
    selection: &Selection,
) -> Result<(), ApproveError> {
    let not_ready = |error: StoreError| match error {
        StoreError::InvalidReference(reason) => ApproveError::NotReady(reason),
        other => ApproveError::Store(other),
    };
    let facts = store.session_facts(session_id).await.map_err(not_ready)?;
    if facts.stage != Stage::One
        || facts.position_state != election_core::rules::PositionState::Top3Review
    {
        return Err(ApproveError::NotReady(
            "the position is not waiting for a top-3 review".into(),
        ));
    }
    let tally = store
        .stored_tally(session_id)
        .await
        .map_err(ApproveError::Store)?
        .filter(|tally| tally.published)
        .ok_or_else(|| ApproveError::NotReady("the stage 1 tally is not published".into()))?;
    let registered = facts
        .registered_count
        .ok_or_else(|| ApproveError::NotReady("the position has no registered count".into()))?;
    let review = review_of(
        &tally.counts_json,
        registered,
        &facts.nominee_ids,
        selection,
    )?;

    let names = store
        .nominees(facts.position_id)
        .await
        .map_err(ApproveError::Store)?
        .into_iter()
        .map(|nominee| (nominee.id, nominee.display_name))
        .collect();
    let approval_facts = ApprovalFacts {
        position_id: facts.position_id,
        session_id,
        names,
    };

    let write = compute_approval(&approval_facts, &review)?;
    store
        .approve_top3(session_id, write)
        .await
        .map_err(not_ready)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn selection(advance: &[u64], dq: &[(u64, &str)], tie: Option<&str>) -> Selection {
        Selection {
            advance: advance.iter().map(|id| NomineeId(*id)).collect(),
            disqualifications: dq
                .iter()
                .map(|(id, reason)| (NomineeId(*id), (*reason).to_owned()))
                .collect(),
            tie_break_reason: tie.map(str::to_owned),
        }
    }

    fn review(
        counts: &str,
        nominees: &[i64],
        pick: &Selection,
    ) -> Result<Top3Review, ApproveError> {
        review_of(counts, 20, nominees, pick)
    }

    const FOUR: [i64; 4] = [1, 2, 3, 4];

    #[test]
    fn the_form_is_read_into_a_selection() {
        let form: HashMap<String, String> = [
            ("advance_3", "on"),
            ("advance_1", "on"),
            ("dq_2", "on"),
            ("dq_4", "on"),
            ("unrelated", "x"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
        let got = parse_selection(&form);
        assert_eq!(got.advance, vec![NomineeId(1), NomineeId(3)]);
        assert_eq!(
            got.disqualifications.get(&NomineeId(2)).unwrap(),
            DISQUALIFIED
        );
        assert_eq!(
            got.disqualifications.get(&NomineeId(4)).unwrap(),
            DISQUALIFIED
        );
        assert_eq!(got.tie_break_reason, None);
        assert_eq!(parse_selection(&HashMap::new()), Selection::default());
    }

    #[test]
    fn the_top_three_advance_when_nothing_is_tied() {
        let counts = r#"{"1":4,"2":3,"3":2,"4":1,"abstain":0,"invalid":0}"#;
        let got = review(counts, &FOUR, &selection(&[1, 2, 3], &[], None)).unwrap();
        assert_eq!(got.advancing(), &[NomineeId(1), NomineeId(2), NomineeId(3)]);
        // Skipping a higher rank without disqualifying it is refused.
        assert!(matches!(
            review(counts, &FOUR, &selection(&[1, 2, 4], &[], None)),
            Err(ApproveError::Top3(Top3Error::LowerRankSelected))
        ));
        assert!(matches!(
            review(counts, &FOUR, &selection(&[1, 2], &[], None)),
            Err(ApproveError::Top3(Top3Error::WrongAdvancingCount { .. }))
        ));
    }

    #[test]
    fn a_third_place_tie_is_settled_by_the_submitted_list() {
        let counts = r#"{"1":4,"2":3,"3":2,"4":2,"abstain":0,"invalid":0}"#;
        let got = review(counts, &FOUR, &selection(&[1, 2, 4], &[], None)).unwrap();
        assert_eq!(got.tie_break_reason(), Some(TIE_CHOSEN));
    }

    #[test]
    fn a_disqualification_needs_a_reason_and_the_next_rank_takes_the_seat() {
        let counts = r#"{"1":4,"2":3,"3":2,"4":1,"abstain":0,"invalid":0}"#;
        let got = review(
            counts,
            &FOUR,
            &selection(&[1, 3, 4], &[(2, "not a member")], None),
        )
        .unwrap();
        assert_eq!(got.advancing(), &[NomineeId(1), NomineeId(3), NomineeId(4)]);
        assert_eq!(got.disqualifications().len(), 1);
        assert!(matches!(
            review(counts, &FOUR, &selection(&[1, 3, 4], &[(2, "  ")], None)),
            Err(ApproveError::Top3(Top3Error::MissingDisqualificationReason))
        ));
        assert!(matches!(
            review(counts, &FOUR, &selection(&[1, 2, 3], &[(2, "x")], None)),
            Err(ApproveError::Top3(Top3Error::DisqualifiedNomineeSelected))
        ));
    }

    #[test]
    fn fewer_than_three_nominees_all_advance_and_no_votes_cannot_be_ranked() {
        let counts = r#"{"1":2,"2":1,"abstain":0,"invalid":0}"#;
        let got = review(counts, &[1, 2], &selection(&[1, 2], &[], None)).unwrap();
        assert_eq!(got.advancing().len(), 2);
        assert!(matches!(
            review(counts, &[1, 2], &selection(&[1], &[], None)),
            Err(ApproveError::Top3(Top3Error::WrongAdvancingCount { .. }))
        ));
        assert!(matches!(
            review(r#"{"abstain":3}"#, &[1, 2], &selection(&[1, 2], &[], None)),
            Err(ApproveError::Rule(TallyError::NoVotesToRank))
        ));
    }

    fn facts() -> ApprovalFacts {
        ApprovalFacts {
            position_id: 7,
            session_id: 11,
            names: FOUR
                .iter()
                .map(|id| (*id, format!("Nominee {id}")))
                .collect(),
        }
    }

    fn sample_review() -> Top3Review {
        review(
            r#"{"1":4,"2":3,"3":2,"4":1,"abstain":0,"invalid":0}"#,
            &FOUR,
            &selection(&[1, 3, 4], &[(2, "not a member")], None),
        )
        .unwrap()
    }

    #[test]
    fn the_approval_record_holds_the_reviewed_list_and_no_signature() {
        let write = compute_approval(&facts(), &sample_review()).unwrap();
        assert_eq!(write.approved, vec![1, 3, 4]);
        assert_eq!(
            write.disqualifications,
            vec![(2, "not a member".to_owned())]
        );
        assert!(!write.record_json.contains("signature"));

        let record: Approval = serde_json::from_str(&write.record_json).unwrap();
        assert_eq!(record.position_id, 7);
        assert_eq!(record.position_session_id, 11);
        assert_eq!(
            record
                .approved
                .iter()
                .map(|c| c.nominee_id)
                .collect::<Vec<_>>(),
            vec![1, 3, 4]
        );
        assert_eq!(record.approved[0].display_name, "Nominee 1");
    }
}
