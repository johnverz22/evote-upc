//! Pure election decisions and position/session state transitions.

use std::collections::{BTreeMap, BTreeSet};
use std::marker::PhantomData;

use thiserror::Error;

use crate::domain::{
    CivilDate, DepartmentId, NomineeId, NomineeRules, Position, PositionId, Scope, VoterAttributes,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Stage1Tally {
    registered_count: u64,
    votes: BTreeMap<NomineeId, u64>,
    abstentions: u64,
    invalid_ballots: u64,
    nominee_ids: BTreeSet<NomineeId>,
}

impl Stage1Tally {
    pub fn registered_count(&self) -> u64 {
        self.registered_count
    }

    pub fn votes(&self) -> &BTreeMap<NomineeId, u64> {
        &self.votes
    }

    pub fn abstentions(&self) -> u64 {
        self.abstentions
    }

    pub fn invalid_ballots(&self) -> u64 {
        self.invalid_ballots
    }

    pub fn new(
        registered_count: u64,
        nominee_ids: impl IntoIterator<Item = NomineeId>,
        votes: BTreeMap<NomineeId, u64>,
        abstentions: u64,
        invalid_ballots: u64,
    ) -> Result<Self, TallyError> {
        let nominee_ids: Vec<_> = nominee_ids.into_iter().collect();
        let valid_nominees: BTreeSet<_> = nominee_ids.iter().copied().collect();
        if valid_nominees.len() != nominee_ids.len() {
            return Err(TallyError::DuplicateNominee);
        }
        if votes.keys().any(|id| !valid_nominees.contains(id)) {
            return Err(TallyError::UnknownNominee);
        }
        ensure_within_roll(
            registered_count,
            votes.values().copied(),
            abstentions,
            invalid_ballots,
        )?;
        Ok(Self {
            registered_count,
            votes,
            abstentions,
            invalid_ballots,
            nominee_ids: valid_nominees,
        })
    }

    pub fn decision(&self, nominee_ids: &[NomineeId]) -> Result<Stage1Decision, TallyError> {
        if nominee_ids.iter().copied().collect::<BTreeSet<_>>() != self.nominee_ids
            || nominee_ids.len() != self.nominee_ids.len()
        {
            return Err(TallyError::CandidateListMismatch);
        }
        match nominee_ids {
            [] => Ok(Stage1Decision::NoNominees),
            [only] => Ok(Stage1Decision::Unopposed(*only)),
            nominees => {
                if self.registered_count == 0 {
                    return Ok(Stage1Decision::NoVotes);
                }
                if let Some(winner) = nominees.iter().copied().find(|id| {
                    let votes = self.votes.get(id).copied().unwrap_or_default() as u128;
                    3 * votes >= 2 * self.registered_count as u128
                }) {
                    Ok(Stage1Decision::Elected(winner))
                } else if nominees
                    .iter()
                    .all(|id| self.votes.get(id).copied().unwrap_or_default() == 0)
                {
                    Ok(Stage1Decision::NoVotes)
                } else {
                    Ok(Stage1Decision::RunoffRequired)
                }
            }
        }
    }

    pub fn top3_proposal(&self, nominee_ids: &[NomineeId]) -> Result<Top3Proposal, TallyError> {
        if nominee_ids.iter().copied().collect::<BTreeSet<_>>() != self.nominee_ids
            || nominee_ids.len() != self.nominee_ids.len()
        {
            return Err(TallyError::CandidateListMismatch);
        }
        if nominee_ids.is_empty() {
            return Err(TallyError::NoNominees);
        }
        if nominee_ids
            .iter()
            .all(|id| self.votes.get(id).copied().unwrap_or_default() == 0)
        {
            return Err(TallyError::NoVotesToRank);
        }

        let mut ranked: Vec<_> = nominee_ids
            .iter()
            .copied()
            .map(|id| (id, self.votes.get(&id).copied().unwrap_or_default()))
            .collect();
        ranked.sort_by(|(left_id, left_votes), (right_id, right_votes)| {
            right_votes
                .cmp(left_votes)
                .then_with(|| left_id.cmp(right_id))
        });

        if ranked.len() <= 3 {
            return Ok(Top3Proposal {
                ranked,
                initial_slots: nominee_ids.len().min(3),
                boundary_tie: Vec::new(),
            });
        }
        let boundary_votes = ranked[2].1;
        let guaranteed_count = ranked
            .iter()
            .take_while(|(_, votes)| *votes > boundary_votes)
            .count();
        let boundary_tie = ranked
            .iter()
            .filter(|(_, votes)| *votes == boundary_votes)
            .map(|(id, _)| *id)
            .collect();
        Ok(Top3Proposal {
            ranked,
            initial_slots: 3 - guaranteed_count,
            boundary_tie,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stage1Decision {
    Elected(NomineeId),
    Unopposed(NomineeId),
    RunoffRequired,
    NoVotes,
    NoNominees,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Top3Proposal {
    /// Ranked by votes descending; nominee ID makes display order deterministic.
    ranked: Vec<(NomineeId, u64)>,
    /// Number of seats in the proposed advancing list (at most three).
    initial_slots: usize,
    /// Candidates tied at the third-place boundary, when that boundary is tied.
    boundary_tie: Vec<NomineeId>,
}

impl Top3Proposal {
    pub fn ranked(&self) -> &[(NomineeId, u64)] {
        &self.ranked
    }

    pub fn initial_slots(&self) -> usize {
        self.initial_slots
    }

    pub fn boundary_tie(&self) -> &[NomineeId] {
        &self.boundary_tie
    }

    /// Apply the operator's final list and recorded disqualifications. The
    /// selected list must contain the highest remaining vote ranks; a tie at
    /// the cutoff is the operator's decision.
    pub fn finalize(
        &self,
        selected: &[NomineeId],
        disqualifications: &BTreeMap<NomineeId, String>,
        tie_break_reason: Option<&str>,
    ) -> Result<Top3Review, Top3Error> {
        if disqualifications
            .values()
            .any(|reason| reason.trim().is_empty())
        {
            return Err(Top3Error::MissingDisqualificationReason);
        }
        let all: BTreeSet<_> = self.ranked.iter().map(|(id, _)| *id).collect();
        if disqualifications.keys().any(|id| !all.contains(id))
            || selected.iter().any(|id| !all.contains(id))
        {
            return Err(Top3Error::UnknownNominee);
        }
        let selected_set: BTreeSet<_> = selected.iter().copied().collect();
        if selected_set.len() != selected.len() {
            return Err(Top3Error::DuplicateSelection);
        }
        if selected.iter().any(|id| disqualifications.contains_key(id)) {
            return Err(Top3Error::DisqualifiedNomineeSelected);
        }
        let target = (all.len() - disqualifications.len()).min(3);
        if selected.len() != target {
            return Err(Top3Error::WrongAdvancingCount {
                expected: target,
                actual: selected.len(),
            });
        }
        let cutoff = selected
            .iter()
            .filter_map(|id| {
                self.ranked
                    .iter()
                    .find(|(candidate, _)| candidate == id)
                    .map(|(_, votes)| *votes)
            })
            .min();
        let tie_was_decided = cutoff.is_some_and(|cutoff| {
            let tied_at_cutoff = self
                .ranked
                .iter()
                .filter(|(id, votes)| *votes == cutoff && !disqualifications.contains_key(id))
                .count();
            let selected_at_cutoff = selected
                .iter()
                .filter(|id| {
                    self.ranked
                        .iter()
                        .any(|(ranked_id, votes)| ranked_id == *id && *votes == cutoff)
                })
                .count();
            selected_at_cutoff < tied_at_cutoff
        });
        let tie_break_reason = match (tie_was_decided, tie_break_reason) {
            (true, Some(reason)) if !reason.trim().is_empty() => Some(reason.trim().to_owned()),
            (true, _) => return Err(Top3Error::MissingTieBreakReason),
            (false, Some(reason)) if !reason.trim().is_empty() => Some(reason.trim().to_owned()),
            (false, _) => None,
        };
        if let Some(cutoff) = cutoff
            && self.ranked.iter().any(|(id, votes)| {
                !disqualifications.contains_key(id) && !selected_set.contains(id) && *votes > cutoff
            })
        {
            return Err(Top3Error::LowerRankSelected);
        }
        Ok(Top3Review {
            advancing: selected.to_vec(),
            disqualifications: disqualifications.clone(),
            tie_break_reason,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Top3Review {
    advancing: Vec<NomineeId>,
    disqualifications: BTreeMap<NomineeId, String>,
    tie_break_reason: Option<String>,
}

impl Top3Review {
    pub fn advancing(&self) -> &[NomineeId] {
        &self.advancing
    }

    pub fn disqualifications(&self) -> &BTreeMap<NomineeId, String> {
        &self.disqualifications
    }

    pub fn tie_break_reason(&self) -> Option<&str> {
        self.tie_break_reason.as_deref()
    }
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum Top3Error {
    #[error("a disqualification requires a reason")]
    MissingDisqualificationReason,
    #[error("the review references an unknown nominee")]
    UnknownNominee,
    #[error("the advancing list contains a nominee more than once")]
    DuplicateSelection,
    #[error("a disqualified nominee cannot advance")]
    DisqualifiedNomineeSelected,
    #[error("expected {expected} nominees to advance, got {actual}")]
    WrongAdvancingCount { expected: usize, actual: usize },
    #[error("a lower-ranked nominee cannot replace an available higher-ranked nominee")]
    LowerRankSelected,
    #[error("a top-3 cutoff tie requires a reason")]
    MissingTieBreakReason,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Stage2Tally {
    registered_count: u64,
    approved_nominees: BTreeSet<NomineeId>,
    votes: BTreeMap<NomineeId, u64>,
    abstentions: u64,
    invalid_ballots: u64,
}

impl Stage2Tally {
    pub fn registered_count(&self) -> u64 {
        self.registered_count
    }

    pub fn approved_nominees(&self) -> &BTreeSet<NomineeId> {
        &self.approved_nominees
    }

    pub fn votes(&self) -> &BTreeMap<NomineeId, u64> {
        &self.votes
    }

    pub fn abstentions(&self) -> u64 {
        self.abstentions
    }

    pub fn invalid_ballots(&self) -> u64 {
        self.invalid_ballots
    }

    pub fn new(
        registered_count: u64,
        approved_nominees: impl IntoIterator<Item = NomineeId>,
        votes: BTreeMap<NomineeId, u64>,
        abstentions: u64,
        invalid_ballots: u64,
    ) -> Result<Self, TallyError> {
        let approved_nominees: Vec<_> = approved_nominees.into_iter().collect();
        let unique_approved: BTreeSet<_> = approved_nominees.iter().copied().collect();
        if unique_approved.len() != approved_nominees.len() {
            return Err(TallyError::DuplicateNominee);
        }
        let approved_nominees = unique_approved;
        if votes.keys().any(|id| !approved_nominees.contains(id)) {
            return Err(TallyError::UnknownNominee);
        }
        ensure_within_roll(
            registered_count,
            votes.values().copied(),
            abstentions,
            invalid_ballots,
        )?;
        Ok(Self {
            registered_count,
            approved_nominees,
            votes,
            abstentions,
            invalid_ballots,
        })
    }

    pub fn decision(&self) -> Stage2Decision {
        if self.approved_nominees.is_empty() {
            return Stage2Decision::NoCandidates;
        }
        let highest = self.votes.values().copied().max().unwrap_or_default();
        if highest == 0 {
            let ballots = self.abstentions + self.invalid_ballots;
            return if self.abstentions > 0 && self.invalid_ballots == 0 && ballots > 0 {
                Stage2Decision::AllAbstain
            } else {
                Stage2Decision::NoValidVotes
            };
        }
        let leaders: Vec<_> = self
            .votes
            .iter()
            .filter(|(_, votes)| **votes == highest)
            .map(|(id, _)| *id)
            .collect();
        match leaders.as_slice() {
            [winner] => Stage2Decision::Winner(*winner),
            tied => Stage2Decision::Tie(tied.to_vec()),
        }
    }

    pub fn resolve_tie(
        &self,
        candidate: NomineeId,
        reason: &str,
    ) -> Result<TieResolution, TallyError> {
        match self.decision() {
            Stage2Decision::Tie(tied) if tied.contains(&candidate) && !reason.trim().is_empty() => {
                Ok(TieResolution {
                    winner: candidate,
                    reason: reason.trim().to_owned(),
                })
            }
            Stage2Decision::Tie(tied) if tied.contains(&candidate) => {
                Err(TallyError::MissingTieReason)
            }
            Stage2Decision::Tie(_) => Err(TallyError::TieChoiceNotTied),
            _ => Err(TallyError::NoTieToResolve),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TieResolution {
    winner: NomineeId,
    reason: String,
}

impl TieResolution {
    pub fn winner(&self) -> NomineeId {
        self.winner
    }
    pub fn reason(&self) -> &str {
        &self.reason
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Stage2Decision {
    Winner(NomineeId),
    Tie(Vec<NomineeId>),
    AllAbstain,
    NoValidVotes,
    NoCandidates,
}

fn ensure_within_roll(
    registered_count: u64,
    votes: impl Iterator<Item = u64>,
    abstentions: u64,
    invalid_ballots: u64,
) -> Result<(), TallyError> {
    let cast = votes.fold(0u128, |sum, count| sum + count as u128)
        + abstentions as u128
        + invalid_ballots as u128;
    if cast > registered_count as u128 {
        return Err(TallyError::BallotsExceedRegistered {
            registered: registered_count,
        });
    }
    Ok(())
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum TallyError {
    #[error("a tally contains a nominee outside its candidate list")]
    UnknownNominee,
    #[error("the candidate list contains a nominee more than once")]
    DuplicateNominee,
    #[error("the candidate list does not match the list used to create the tally")]
    CandidateListMismatch,
    #[error("ballot counts exceed the registered voter count ({registered})")]
    BallotsExceedRegistered { registered: u64 },
    #[error("no nominees were supplied")]
    NoNominees,
    #[error("no nominee received a vote, so the result cannot be ranked")]
    NoVotesToRank,
    #[error("the selected nominee was not tied for first place")]
    TieChoiceNotTied,
    #[error("there is no first-place tie to resolve")]
    NoTieToResolve,
    #[error("a tie decision requires a non-empty reason")]
    MissingTieReason,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PositionState {
    Draft,
    Ready,
    Stage1Open,
    Stage1Closed,
    Top3Review,
    Stage2Ready,
    Stage2Open,
    Stage2Closed,
    Elected,
    Vacated,
}

/// Compile-time phase marker for a position flow. Only methods implemented
/// for the current phase can be called on a `PositionFlow<S>`.
pub trait PositionPhase {
    const STATE: PositionState;
}

pub struct Draft;
pub struct Ready;
pub struct Stage1Open;
pub struct Stage1Closed;
pub struct Top3ReviewPhase;
pub struct Stage2Ready;
pub struct Stage2Open;
pub struct Stage2Closed;
pub struct Elected;
pub struct Vacated;

macro_rules! impl_phase {
    ($marker:ty, $state:ident) => {
        impl PositionPhase for $marker {
            const STATE: PositionState = PositionState::$state;
        }
    };
}

impl_phase!(Draft, Draft);
impl_phase!(Ready, Ready);
impl_phase!(Stage1Open, Stage1Open);
impl_phase!(Stage1Closed, Stage1Closed);
impl_phase!(Top3ReviewPhase, Top3Review);
impl_phase!(Stage2Ready, Stage2Ready);
impl_phase!(Stage2Open, Stage2Open);
impl_phase!(Stage2Closed, Stage2Closed);
impl_phase!(Elected, Elected);
impl_phase!(Vacated, Vacated);

pub struct PositionFlow<S: PositionPhase> {
    marker: PhantomData<S>,
}

impl<S: PositionPhase> PositionFlow<S> {
    pub fn state(&self) -> PositionState {
        S::STATE
    }
}

impl PositionFlow<Draft> {
    pub fn new() -> Self {
        Self {
            marker: PhantomData,
        }
    }

    pub fn prepare(self) -> PositionFlow<Ready> {
        PositionFlow {
            marker: PhantomData,
        }
    }
}

impl Default for PositionFlow<Draft> {
    fn default() -> Self {
        Self::new()
    }
}

impl PositionFlow<Ready> {
    pub fn start_stage1(self) -> PositionFlow<Stage1Open> {
        PositionFlow {
            marker: PhantomData,
        }
    }

    pub fn record_unopposed_winner(self) -> PositionFlow<Elected> {
        PositionFlow {
            marker: PhantomData,
        }
    }
}

impl PositionFlow<Stage1Open> {
    pub fn close_stage1(self) -> PositionFlow<Stage1Closed> {
        PositionFlow {
            marker: PhantomData,
        }
    }
}

impl PositionFlow<Stage1Closed> {
    pub fn record_stage1_winner(self) -> PositionFlow<Elected> {
        PositionFlow {
            marker: PhantomData,
        }
    }

    pub fn require_top3_review(self) -> PositionFlow<Top3ReviewPhase> {
        PositionFlow {
            marker: PhantomData,
        }
    }
}

impl PositionFlow<Top3ReviewPhase> {
    pub fn approve_top3(self) -> PositionFlow<Stage2Ready> {
        PositionFlow {
            marker: PhantomData,
        }
    }
}

impl PositionFlow<Stage2Ready> {
    pub fn start_stage2(self) -> PositionFlow<Stage2Open> {
        PositionFlow {
            marker: PhantomData,
        }
    }
}

impl PositionFlow<Stage2Open> {
    pub fn close_stage2(self) -> PositionFlow<Stage2Closed> {
        PositionFlow {
            marker: PhantomData,
        }
    }
}

impl PositionFlow<Stage2Closed> {
    pub fn record_winner(self) -> PositionFlow<Elected> {
        PositionFlow {
            marker: PhantomData,
        }
    }
}

impl PositionFlow<Elected> {
    pub fn vacate(self) -> PositionFlow<Vacated> {
        PositionFlow {
            marker: PhantomData,
        }
    }
}

pub trait CanVoid: PositionPhase {}

impl CanVoid for Draft {}
impl CanVoid for Ready {}
impl CanVoid for Stage1Open {}
impl CanVoid for Stage1Closed {}
impl CanVoid for Top3ReviewPhase {}
impl CanVoid for Stage2Ready {}
impl CanVoid for Stage2Open {}
impl CanVoid for Stage2Closed {}
impl CanVoid for Elected {}

impl<S: CanVoid> PositionFlow<S> {
    pub fn void(self) -> PositionFlow<Ready> {
        PositionFlow {
            marker: PhantomData,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PositionAction {
    Prepare,
    StartStage1,
    CloseStage1,
    Stage1WinnerRecorded,
    RequireTop3Review,
    ApproveTop3,
    StartStage2,
    CloseStage2,
    WinnerRecorded,
    Void,
    Vacate,
}

impl PositionState {
    /// Every state, in lifecycle order.
    pub const ALL: [Self; 10] = [
        Self::Draft,
        Self::Ready,
        Self::Stage1Open,
        Self::Stage1Closed,
        Self::Top3Review,
        Self::Stage2Ready,
        Self::Stage2Open,
        Self::Stage2Closed,
        Self::Elected,
        Self::Vacated,
    ];

    /// The name stored in `positions.state` (plan 7.4).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Ready => "ready",
            Self::Stage1Open => "s1_open",
            Self::Stage1Closed => "s1_closed",
            Self::Top3Review => "top3_review",
            Self::Stage2Ready => "s2_ready",
            Self::Stage2Open => "s2_open",
            Self::Stage2Closed => "s2_closed",
            Self::Elected => "elected",
            Self::Vacated => "vacated",
        }
    }

    /// Reads a stored name; `None` for anything else.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|state| state.as_str() == raw)
    }

    pub fn transition(self, action: PositionAction) -> Result<Self, StateTransitionError> {
        use PositionAction as A;
        use PositionState as S;
        let next = match (self, action) {
            (S::Draft, A::Prepare) => S::Ready,
            (S::Ready, A::StartStage1) => S::Stage1Open,
            (S::Ready, A::Stage1WinnerRecorded) => S::Elected, // unopposed default
            (S::Stage1Open, A::CloseStage1) => S::Stage1Closed,
            (S::Stage1Closed, A::Stage1WinnerRecorded) => S::Elected,
            (S::Stage1Closed, A::RequireTop3Review) => S::Top3Review,
            (S::Top3Review, A::ApproveTop3) => S::Stage2Ready,
            (S::Stage2Ready, A::StartStage2) => S::Stage2Open,
            (S::Stage2Open, A::CloseStage2) => S::Stage2Closed,
            (S::Stage2Closed, A::WinnerRecorded) => S::Elected,
            (S::Elected, A::Vacate) => S::Vacated,
            (S::Vacated, _) => return Err(StateTransitionError::VacatedPosition),
            (_, A::Void) => S::Ready,
            _ => {
                return Err(StateTransitionError::Illegal {
                    state: self,
                    action,
                });
            }
        };
        Ok(next)
    }
}

#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub enum StateTransitionError {
    #[error("cannot apply {action:?} while position is in state {state:?}")]
    Illegal {
        state: PositionState,
        action: PositionAction,
    },
    #[error("a vacated position cannot be changed")]
    VacatedPosition,
}

/// A position is not startable when any position still has an unfinished
/// session or is waiting for a review/decision from its last session.
pub fn can_start_session(requested: PositionState, all_positions: &[PositionState]) -> bool {
    requested == PositionState::Ready
        && !all_positions.iter().any(|state| {
            matches!(
                state,
                PositionState::Stage1Open
                    | PositionState::Stage1Closed
                    | PositionState::Top3Review
                    | PositionState::Stage2Ready
                    | PositionState::Stage2Open
                    | PositionState::Stage2Closed
            )
        })
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum VacancyError {
    #[error("only an elected position can be vacated")]
    PositionNotElected,
    #[error("vacancy requires a non-empty reason")]
    MissingReason,
    #[error("vacancy round number is out of range")]
    RoundOverflow,
    #[error("replacement position ID must be different from its parent")]
    DuplicatePositionId,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Vacancy {
    pub original_position_id: PositionId,
    pub previous_holder: NomineeId,
    pub vacated_on: CivilDate,
    pub reason: String,
    pub replacement: Position,
}

pub fn create_vacancy(
    position: &Position,
    state: PositionState,
    previous_holder: NomineeId,
    vacated_on: CivilDate,
    reason: &str,
    replacement_id: PositionId,
    allow_previous_holder: bool,
) -> Result<Vacancy, VacancyError> {
    if state != PositionState::Elected {
        return Err(VacancyError::PositionNotElected);
    }
    if replacement_id == position.id {
        return Err(VacancyError::DuplicatePositionId);
    }
    let reason = reason.trim();
    if reason.is_empty() {
        return Err(VacancyError::MissingReason);
    }
    let round = position
        .round
        .checked_add(1)
        .ok_or(VacancyError::RoundOverflow)?;
    let base_title = position
        .title
        .strip_suffix(&format!(", round {}", position.round))
        .unwrap_or(&position.title);
    let replacement = Position {
        id: replacement_id,
        department_id: position.department_id,
        title: format!("{base_title}, round {round}"),
        scope: position.scope,
        election_date: position.election_date,
        nominee_rules: position.nominee_rules,
        round,
        vacated_from: Some(position.id),
        excluded_previous_holder: (!allow_previous_holder).then_some(previous_holder),
    };
    Ok(Vacancy {
        original_position_id: position.id,
        previous_holder,
        vacated_on,
        reason: reason.to_owned(),
        replacement,
    })
}

pub fn position_is_in_event_scope(
    position: &Position,
    event_scope: Scope,
    geography: &crate::domain::Geography,
) -> bool {
    event_scope.contains_scope(position.scope, geography)
}

pub fn eligible_to_vote(
    scope: Scope,
    voter: &VoterAttributes,
    geography: &crate::domain::Geography,
) -> bool {
    scope.contains_voter(voter, geography)
}

pub fn replacement_position(
    id: PositionId,
    department_id: DepartmentId,
    title: String,
    scope: Scope,
    nominee_rules: NomineeRules,
    election_date: crate::domain::CivilDate,
) -> Position {
    Position {
        id,
        department_id,
        title,
        scope,
        election_date,
        nominee_rules,
        round: 1,
        vacated_from: None,
        excluded_previous_holder: None,
    }
}

/// Reachable event lifecycle statuses (`archived` is intentionally excluded).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EventStatus {
    Draft,
    Registration,
    Open,
    Closed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IllegalEventTransition;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EventAction {
    StartRegistration,
    Open,
    Close,
}

impl EventStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Registration => "registration",
            Self::Open => "open",
            Self::Closed => "closed",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "draft" => Some(Self::Draft),
            "registration" => Some(Self::Registration),
            "open" => Some(Self::Open),
            "closed" => Some(Self::Closed),
            _ => None,
        }
    }

    pub fn transition(self, action: EventAction) -> Result<Self, IllegalEventTransition> {
        match (self, action) {
            (Self::Draft, EventAction::StartRegistration) => Ok(Self::Registration),
            (Self::Registration, EventAction::Open) => Ok(Self::Open),
            (Self::Open, EventAction::Close) => Ok(Self::Closed),
            _ => Err(IllegalEventTransition),
        }
    }
}

/// Compile-time phase marker for an election event. Only legal transitions
/// exist on `EventFlow<S>`, and `archived` is unreachable.
pub trait EventPhase {
    const STATUS: EventStatus;
}

pub struct EventDraft;
pub struct EventRegistration;
pub struct EventOpen;
pub struct EventClosed;

impl EventPhase for EventDraft {
    const STATUS: EventStatus = EventStatus::Draft;
}
impl EventPhase for EventRegistration {
    const STATUS: EventStatus = EventStatus::Registration;
}
impl EventPhase for EventOpen {
    const STATUS: EventStatus = EventStatus::Open;
}
impl EventPhase for EventClosed {
    const STATUS: EventStatus = EventStatus::Closed;
}

pub struct EventFlow<S: EventPhase> {
    marker: PhantomData<S>,
}

impl<S: EventPhase> EventFlow<S> {
    pub fn status(&self) -> EventStatus {
        S::STATUS
    }
}

impl EventFlow<EventDraft> {
    pub fn new() -> Self {
        Self {
            marker: PhantomData,
        }
    }

    pub fn start_registration(self) -> EventFlow<EventRegistration> {
        EventFlow {
            marker: PhantomData,
        }
    }
}

impl Default for EventFlow<EventDraft> {
    fn default() -> Self {
        Self::new()
    }
}

impl EventFlow<EventRegistration> {
    pub fn open(self) -> EventFlow<EventOpen> {
        EventFlow {
            marker: PhantomData,
        }
    }
}

impl EventFlow<EventOpen> {
    pub fn close(self) -> EventFlow<EventClosed> {
        EventFlow {
            marker: PhantomData,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{CivilDate, DepartmentId, DistrictId, NomineeId, PositionId};
    use proptest::prelude::*;

    fn id(raw: u64) -> NomineeId {
        NomineeId(raw)
    }

    fn position() -> Position {
        Position {
            id: PositionId(1),
            department_id: DepartmentId(7),
            title: "President".into(),
            scope: Scope::District(DistrictId(3)),
            election_date: CivilDate::new(2026, 12, 4).unwrap(),
            nominee_rules: NomineeRules::default(),
            round: 1,
            vacated_from: None,
            excluded_previous_holder: None,
        }
    }

    proptest! {
        #[test]
        fn stage1_passes_exact_two_thirds_boundary_with_abstainers_in_r(
            registered in 1u64..1_000_000,
            extra_abstainers in 0u64..1_000_000,
        ) {
            let n = registered * 2 / 3 + u64::from((registered * 2) % 3 != 0);
            let r = registered + extra_abstainers;
            let counts = BTreeMap::from([(id(1), n)]);
            let result = Stage1Tally::new(r, [id(1), id(2)], counts, r - n, 0).unwrap();
            prop_assert_eq!(result.decision(&[id(1), id(2)]).unwrap(), if 3u128 * n as u128 >= 2u128 * r as u128 { Stage1Decision::Elected(id(1)) } else { Stage1Decision::RunoffRequired });
        }

        #[test]
        fn third_place_ties_always_allow_each_tied_candidate(
            top_votes in 4u64..100,
            third_votes in 1u64..3,
        ) {
            let tally = Stage1Tally::new(300, [id(1), id(2), id(3), id(4)],
                BTreeMap::from([(id(1), top_votes), (id(2), top_votes - 1),
                    (id(3), third_votes), (id(4), third_votes)]), 0, 0).unwrap();
            let proposal = tally.top3_proposal(&[id(1), id(2), id(3), id(4)]).unwrap();
            prop_assert_eq!(proposal.boundary_tie().len(), 2);
            prop_assert_eq!(proposal.initial_slots(), 1);
            for selected_tie in [id(3), id(4)] {
                let review = proposal.finalize(
                    &[id(1), id(2), selected_tie],
                    &BTreeMap::new(),
                    Some("operator tie decision"),
                );
                prop_assert!(review.is_ok());
            }
        }

        #[test]
        fn vacancy_chains_preserve_scope_rules_and_holder_exclusion(rounds in 1u32..50) {
            let mut current = position();
            let mut holder = id(100);
            for round in 1..=rounds {
                let vacancy = create_vacancy(&current, PositionState::Elected, holder,
                    CivilDate::new(2026, 12, 4).unwrap(), "recorded vacancy",
                    PositionId(round as u64 + 1), false).unwrap();
                prop_assert_eq!(vacancy.replacement.round, round + 1);
                prop_assert_eq!(vacancy.replacement.vacated_from, Some(current.id));
                prop_assert_eq!(vacancy.replacement.scope, current.scope);
                prop_assert_eq!(vacancy.replacement.excluded_previous_holder, Some(holder));
                current = vacancy.replacement;
                holder = id(holder.0 + 1);
            }
        }
    }

    #[test]
    fn stage1_rule_uses_registered_count_and_integer_boundary() {
        let just_below =
            Stage1Tally::new(10, [id(1), id(2)], BTreeMap::from([(id(1), 6)]), 4, 0).unwrap();
        let exact =
            Stage1Tally::new(9, [id(1), id(2)], BTreeMap::from([(id(1), 6)]), 3, 0).unwrap();
        assert_eq!(
            just_below.decision(&[id(1), id(2)]),
            Ok(Stage1Decision::RunoffRequired)
        );
        assert_eq!(
            exact.decision(&[id(1), id(2)]),
            Ok(Stage1Decision::Elected(id(1)))
        );
        assert_eq!(
            Stage1Tally::new(0, [id(1), id(2)], BTreeMap::new(), 0, 0)
                .unwrap()
                .decision(&[id(1), id(2)]),
            Ok(Stage1Decision::NoVotes)
        );
    }

    #[test]
    fn stage1_handles_unopposed_empty_and_no_vote_cases() {
        let empty = Stage1Tally::new(3, [], BTreeMap::new(), 0, 0).unwrap();
        let one = Stage1Tally::new(3, [id(5)], BTreeMap::new(), 0, 0).unwrap();
        let no_votes = Stage1Tally::new(3, [id(5), id(6)], BTreeMap::new(), 2, 0).unwrap();
        assert_eq!(empty.decision(&[]), Ok(Stage1Decision::NoNominees));
        assert_eq!(one.decision(&[id(5)]), Ok(Stage1Decision::Unopposed(id(5))));
        assert_eq!(
            no_votes.decision(&[id(5), id(6)]),
            Ok(Stage1Decision::NoVotes)
        );
        assert_eq!(
            no_votes.top3_proposal(&[id(5), id(6)]),
            Err(TallyError::NoVotesToRank)
        );
    }

    #[test]
    fn top3_proposes_ranked_candidates_and_exposes_third_place_tie() {
        let tally = Stage1Tally::new(
            30,
            [id(1), id(2), id(3), id(4), id(5)],
            BTreeMap::from([(id(1), 8), (id(2), 6), (id(3), 4), (id(4), 4), (id(5), 1)]),
            0,
            0,
        )
        .unwrap();
        let proposal = tally
            .top3_proposal(&[id(1), id(2), id(3), id(4), id(5)])
            .unwrap();
        assert_eq!(proposal.initial_slots(), 1);
        assert_eq!(proposal.boundary_tie(), vec![id(3), id(4)]);
        let review = proposal
            .finalize(
                &[id(1), id(2), id(4)],
                &BTreeMap::new(),
                Some("selected the nominee after review"),
            )
            .unwrap();
        assert_eq!(review.advancing(), &[id(1), id(2), id(4)]);
        let invalid = proposal.finalize(&[id(1), id(3), id(5)], &BTreeMap::new(), None);
        assert_eq!(invalid, Err(Top3Error::LowerRankSelected));
        assert_eq!(
            proposal.finalize(&[id(1), id(2), id(3)], &BTreeMap::new(), None),
            Err(Top3Error::MissingTieBreakReason)
        );
    }

    #[test]
    fn top3_disqualification_requires_reason_and_replacement_comes_from_next_rank() {
        let tally = Stage1Tally::new(
            20,
            [id(1), id(2), id(3), id(4)],
            BTreeMap::from([(id(1), 8), (id(2), 6), (id(3), 4), (id(4), 2)]),
            0,
            0,
        )
        .unwrap();
        let proposal = tally.top3_proposal(&[id(1), id(2), id(3), id(4)]).unwrap();
        let missing_reason = proposal.finalize(
            &[id(2), id(3), id(4)],
            &BTreeMap::from([(id(1), " ".into())]),
            None,
        );
        assert_eq!(
            missing_reason,
            Err(Top3Error::MissingDisqualificationReason)
        );
        let review = proposal
            .finalize(
                &[id(2), id(3), id(4)],
                &BTreeMap::from([(id(1), "ineligible".into())]),
                None,
            )
            .unwrap();
        assert_eq!(review.advancing(), &[id(2), id(3), id(4)]);
    }

    #[test]
    fn stage2_handles_winner_tie_and_all_abstain() {
        let tally = Stage2Tally::new(
            12,
            [id(1), id(2), id(3)],
            BTreeMap::from([(id(1), 4), (id(2), 4), (id(3), 1)]),
            2,
            1,
        )
        .unwrap();
        assert_eq!(tally.decision(), Stage2Decision::Tie(vec![id(1), id(2)]));
        assert_eq!(
            tally
                .resolve_tie(id(2), "operator decision")
                .unwrap()
                .winner(),
            id(2)
        );
        assert_eq!(
            tally.resolve_tie(id(3), "operator decision"),
            Err(TallyError::TieChoiceNotTied)
        );
        assert_eq!(
            tally.resolve_tie(id(2), " "),
            Err(TallyError::MissingTieReason)
        );
        let abstain = Stage2Tally::new(3, [id(1), id(2)], BTreeMap::new(), 3, 0).unwrap();
        assert_eq!(abstain.decision(), Stage2Decision::AllAbstain);
        let no_ballots = Stage2Tally::new(3, [id(1), id(2)], BTreeMap::new(), 0, 0).unwrap();
        assert_eq!(no_ballots.decision(), Stage2Decision::NoValidVotes);
    }

    #[test]
    fn tallies_reject_unknown_candidates_and_more_ballots_than_r() {
        assert_eq!(
            Stage1Tally::new(2, [id(1)], BTreeMap::from([(id(2), 1)]), 0, 0),
            Err(TallyError::UnknownNominee)
        );
        assert_eq!(
            Stage2Tally::new(2, [id(1)], BTreeMap::new(), 2, 1),
            Err(TallyError::BallotsExceedRegistered { registered: 2 })
        );
    }

    #[test]
    fn state_machine_rejects_out_of_order_actions_and_supports_voiding() {
        assert!(
            PositionState::Ready
                .transition(PositionAction::StartStage2)
                .is_err()
        );
        assert_eq!(
            PositionState::Draft.transition(PositionAction::Prepare),
            Ok(PositionState::Ready)
        );
        assert_eq!(
            PositionState::Ready.transition(PositionAction::Stage1WinnerRecorded),
            Ok(PositionState::Elected)
        );
        assert_eq!(
            PositionState::Stage1Open.transition(PositionAction::Void),
            Ok(PositionState::Ready)
        );
        assert!(
            PositionState::Vacated
                .transition(PositionAction::Void)
                .is_err()
        );
    }

    #[test]
    fn typed_position_flow_exposes_only_legal_phase_methods() {
        let completed = PositionFlow::<Draft>::new()
            .prepare()
            .start_stage1()
            .close_stage1()
            .require_top3_review()
            .approve_top3()
            .start_stage2()
            .close_stage2()
            .record_winner()
            .vacate();
        assert_eq!(completed.state(), PositionState::Vacated);

        let unopposed = PositionFlow::<Draft>::new()
            .prepare()
            .record_unopposed_winner();
        assert_eq!(unopposed.state(), PositionState::Elected);

        let voided = PositionFlow::<Draft>::new().prepare().start_stage1().void();
        assert_eq!(voided.state(), PositionState::Ready);
    }

    #[test]
    fn sequential_sessions_block_until_position_is_finished_or_voided() {
        let ready = [PositionState::Ready, PositionState::Ready];
        assert!(can_start_session(ready[0], &ready));
        let review = [PositionState::Top3Review, PositionState::Ready];
        assert!(!can_start_session(review[1], &review));
        let two_open = [PositionState::Stage1Open, PositionState::Stage1Open];
        assert!(!can_start_session(two_open[1], &two_open));
        let complete = [PositionState::Elected, PositionState::Ready];
        assert!(can_start_session(complete[1], &complete));
    }

    #[test]
    fn vacancy_creates_linked_round_and_excludes_previous_holder_by_default() {
        let original = position();
        let vacancy = create_vacancy(
            &original,
            PositionState::Elected,
            id(9),
            CivilDate::new(2026, 12, 4).unwrap(),
            "resigned",
            PositionId(2),
            false,
        )
        .unwrap();
        assert_eq!(vacancy.replacement.round, 2);
        assert_eq!(vacancy.vacated_on, CivilDate::new(2026, 12, 4).unwrap());
        assert_eq!(vacancy.replacement.vacated_from, Some(original.id));
        assert_eq!(vacancy.replacement.scope, original.scope);
        assert_eq!(vacancy.replacement.nominee_rules, original.nominee_rules);
        assert_eq!(vacancy.replacement.excluded_previous_holder, Some(id(9)));
        assert!(!vacancy.replacement.allows_nominee(id(9)));
        assert!(vacancy.replacement.allows_nominee(id(8)));
        let next = create_vacancy(
            &vacancy.replacement,
            PositionState::Elected,
            id(10),
            CivilDate::new(2026, 12, 5).unwrap(),
            "second vacancy",
            PositionId(3),
            true,
        )
        .unwrap();
        assert_eq!(next.replacement.round, 3);
        assert_eq!(next.replacement.vacated_from, Some(PositionId(2)));
        assert_eq!(next.replacement.excluded_previous_holder, None);
        assert!(next.replacement.allows_nominee(id(10)));
    }

    #[test]
    fn vacancy_requires_elected_state_and_reason() {
        let original = position();
        assert_eq!(
            create_vacancy(
                &original,
                PositionState::Ready,
                id(1),
                CivilDate::new(2026, 12, 4).unwrap(),
                "reason",
                PositionId(2),
                false
            ),
            Err(VacancyError::PositionNotElected)
        );
        assert_eq!(
            create_vacancy(
                &original,
                PositionState::Elected,
                id(1),
                CivilDate::new(2026, 12, 4).unwrap(),
                " ",
                PositionId(2),
                false
            ),
            Err(VacancyError::MissingReason)
        );
        assert_eq!(
            create_vacancy(
                &original,
                PositionState::Elected,
                id(1),
                CivilDate::new(2026, 12, 4).unwrap(),
                "reason",
                original.id,
                false,
            ),
            Err(VacancyError::DuplicatePositionId)
        );
    }

    #[test]
    fn event_status_flow_enforces_legal_transitions_and_excludes_archived() {
        let flow = EventFlow::new();
        assert_eq!(flow.status(), EventStatus::Draft);
        let flow = flow.start_registration();
        assert_eq!(flow.status(), EventStatus::Registration);
        let flow = flow.open();
        assert_eq!(flow.status(), EventStatus::Open);
        let flow = flow.close();
        assert_eq!(flow.status(), EventStatus::Closed);

        assert_eq!(EventStatus::parse("archived"), None);
        assert_eq!(
            EventStatus::Draft.transition(EventAction::Open),
            Err(IllegalEventTransition)
        );
        assert_eq!(
            EventStatus::Registration.transition(EventAction::Close),
            Err(IllegalEventTransition)
        );
        assert_eq!(
            EventStatus::Closed.transition(EventAction::Open),
            Err(IllegalEventTransition)
        );
    }

    proptest! {
        #[test]
        fn registered_voter_count_matches_brute_force(
            voter_sections in proptest::collection::vec(1u64..=4, 0..30),
            scope_choice in 0u8..6,
        ) {
            use crate::domain::{Geography, SectionId, Sex, VoterId};
            let geography = Geography::new([
                crate::domain::Section { id: SectionId(1), district_id: DistrictId(1) },
                crate::domain::Section { id: SectionId(2), district_id: DistrictId(1) },
                crate::domain::Section { id: SectionId(3), district_id: DistrictId(2) },
                crate::domain::Section { id: SectionId(4), district_id: DistrictId(2) },
            ]).unwrap();
            let voters: Vec<VoterAttributes> = voter_sections
                .iter()
                .enumerate()
                .map(|(i, &sec)| {
                    let dist = if sec <= 2 { 1 } else { 2 };
                    VoterAttributes {
                        id: VoterId(u64::try_from(i + 1).unwrap()),
                        birth_date: CivilDate::new(1990, 1, 1).unwrap(),
                        sex: Sex::Male,
                        district_id: DistrictId(dist),
                        section_id: SectionId(sec),
                        license_rank: Some(1),
                    }
                })
                .collect();
            let scope = match scope_choice {
                0 => Scope::National,
                1 => Scope::District(DistrictId(1)),
                2 => Scope::District(DistrictId(2)),
                3 => Scope::Section(SectionId(1)),
                4 => Scope::Section(SectionId(3)),
                _ => Scope::Section(SectionId(4)),
            };
            let brute_force: u64 = voters
                .iter()
                .filter(|v| match scope {
                    Scope::National => true,
                    Scope::District(d) => v.district_id == d,
                    Scope::Section(s) => v.section_id == s,
                })
                .count()
                .try_into()
                .unwrap();
            prop_assert_eq!(crate::domain::registered_voter_count(scope, &voters, &geography), brute_force);
        }
    }
}
