//! The console's shared facts: why a position's start is blocked and how a
//! position's state reads (`docs/implementation-tasks.md` M5.1).
//!
//! Counts and states only. No voter or ballot field is read here.

use election_core::rules::PositionState;
use election_core::session::Stage;
use election_core::setup::StageNames;
use store::PositionRecord;

use crate::startup::GateRefusal;

/// Why a position's start is blocked, in the order the reasons are checked.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum StartBlock {
    ElectionNotOpen,
    ChecksIncomplete,
    PositionNotReady,
    Unopposed,
    AnotherUnfinished,
}

impl StartBlock {
    pub(crate) fn text(self) -> &'static str {
        match self {
            Self::ElectionNotOpen => "election not open",
            Self::ChecksIncomplete => "start-up checks incomplete",
            Self::PositionNotReady => "this position is not ready to start",
            Self::Unopposed => "unopposed: elect unopposed instead",
            Self::AnotherUnfinished => "another position is unfinished",
        }
    }
}

/// The reason a position's start is blocked, or `None` if it could start.
pub(crate) fn start_block(
    election_open: bool,
    gate: Option<GateRefusal>,
    position: &PositionRecord,
    all: &[PositionRecord],
) -> Option<StartBlock> {
    if !election_open {
        return Some(StartBlock::ElectionNotOpen);
    }
    let state = PositionState::parse(&position.state)?;
    let startable = matches!(
        state,
        PositionState::Draft | PositionState::Ready | PositionState::Stage2Ready
    );
    if !startable {
        return Some(StartBlock::PositionNotReady);
    }
    let others_unfinished = all.iter().any(|other| {
        other.id != position.id
            && PositionState::parse(&other.state).is_some_and(election_core::session::is_unfinished)
    });
    if others_unfinished {
        return Some(StartBlock::AnotherUnfinished);
    }
    if state == PositionState::Ready && position.is_unopposed {
        return Some(StartBlock::Unopposed);
    }
    if gate.is_some() {
        return Some(StartBlock::ChecksIncomplete);
    }
    None
}

/// A position's state in words. A state that belongs to a stage names it with its
/// label ("Stage 1: Nomination (open)").
pub(crate) fn state_label(state: &str, names: &StageNames) -> String {
    let one = names.label_for(Stage::One);
    let two = names.label_for(Stage::Two);
    match state {
        "draft" => "draft".to_owned(),
        "ready" => "ready".to_owned(),
        "s1_open" => format!("{one} (open)"),
        "s1_closed" => format!("{one} (closed)"),
        "top3_review" => "top-3 review".to_owned(),
        "s2_ready" => format!("{two} (ready)"),
        "s2_open" => format!("{two} (open)"),
        "s2_closed" => format!("{two} (closed)"),
        "elected" => "elected".to_owned(),
        "voided" => "voided".to_owned(),
        "vacated" => "vacated".to_owned(),
        _ => "unknown".to_owned(),
    }
}
