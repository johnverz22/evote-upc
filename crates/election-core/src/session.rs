//! Position session timer and start rules (`docs/implementation-tasks.md` M5,
//! decisions 3 to 5).
//!
//! Time is a plain monotonic number of milliseconds supplied by the caller.

use thiserror::Error;

use crate::rules::PositionState;

/// Shortest session duration, in seconds.
pub const MIN_DURATION_SECONDS: u32 = 10;
/// Longest session duration, in seconds.
pub const MAX_DURATION_SECONDS: u32 = 3600;
/// Smallest single extension, in seconds.
pub const MIN_EXTEND_SECONDS: u32 = 10;
/// Largest single extension, in seconds.
pub const MAX_EXTEND_SECONDS: u32 = 600;
/// How long submits admitted before the deadline may take to commit (S15).
pub const COMMIT_GRACE_MS: u64 = 10_000;

/// Which of the two voting stages a session runs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stage {
    One,
    Two,
}

impl Stage {
    /// The stored stage number.
    #[must_use]
    pub fn number(self) -> i64 {
        match self {
            Self::One => 1,
            Self::Two => 2,
        }
    }

    /// Reads a stored stage number.
    #[must_use]
    pub fn from_number(number: i64) -> Option<Self> {
        match number {
            1 => Some(Self::One),
            2 => Some(Self::Two),
            _ => None,
        }
    }

    /// The state a position must be in for this stage to start.
    #[must_use]
    pub fn startable_state(self) -> PositionState {
        match self {
            Self::One => PositionState::Ready,
            Self::Two => PositionState::Stage2Ready,
        }
    }
}

/// Where a session is relative to its deadline. Ordered: it only moves forward
/// as time passes and permits are released.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Phase {
    /// Accepting submits.
    Open,
    /// Past the deadline, waiting for admitted submits to commit.
    Draining,
    /// Ready to be recorded as closed.
    Closed,
}

#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub enum SessionError {
    #[error("the duration must be between 10 and 3600 seconds")]
    DurationOutOfRange,
    #[error("an extension must be between 10 and 600 seconds")]
    ExtensionOutOfRange,
    #[error("the deadline has already passed")]
    DeadlinePassed,
}

/// The phase at `now_ms`, given the number of submit permits still held.
#[must_use]
pub fn phase(now_ms: u64, deadline_ms: u64, permits: usize) -> Phase {
    if now_ms < deadline_ms {
        Phase::Open
    } else if permits > 0 && now_ms < grace_end(deadline_ms) {
        Phase::Draining
    } else {
        Phase::Closed
    }
}

/// The monotonic time at which the commit grace ends.
#[must_use]
pub fn grace_end(deadline_ms: u64) -> u64 {
    deadline_ms.saturating_add(COMMIT_GRACE_MS)
}

/// Whether a new submit may be admitted. Refused from the deadline on.
#[must_use]
pub fn admit_submit(now_ms: u64, deadline_ms: u64) -> bool {
    now_ms < deadline_ms
}

/// Checks a session duration.
///
/// # Errors
///
/// [`SessionError::DurationOutOfRange`] outside the allowed bounds.
pub fn validate_duration(seconds: i64) -> Result<u32, SessionError> {
    u32::try_from(seconds)
        .ok()
        .filter(|s| (MIN_DURATION_SECONDS..=MAX_DURATION_SECONDS).contains(s))
        .ok_or(SessionError::DurationOutOfRange)
}

/// Checks the length of one extension.
///
/// # Errors
///
/// [`SessionError::ExtensionOutOfRange`] outside the allowed bounds.
pub fn validate_extension(seconds: i64) -> Result<u32, SessionError> {
    u32::try_from(seconds)
        .ok()
        .filter(|s| (MIN_EXTEND_SECONDS..=MAX_EXTEND_SECONDS).contains(s))
        .ok_or(SessionError::ExtensionOutOfRange)
}

/// The new deadline after an extension.
///
/// # Errors
///
/// Refused from the deadline on, or for an out-of-range extension.
pub fn extend(now_ms: u64, deadline_ms: u64, seconds: i64) -> Result<u64, SessionError> {
    if now_ms >= deadline_ms {
        return Err(SessionError::DeadlinePassed);
    }
    let seconds = validate_extension(seconds)?;
    Ok(deadline_ms.saturating_add(u64::from(seconds) * 1000))
}

/// Whether a position in this state has a session or decision still pending.
#[must_use]
pub fn is_unfinished(state: PositionState) -> bool {
    matches!(
        state,
        PositionState::Stage1Open
            | PositionState::Stage1Closed
            | PositionState::Top3Review
            | PositionState::Stage2Ready
            | PositionState::Stage2Open
            | PositionState::Stage2Closed
    )
}

/// Whether `stage` of the position at index `requested` may start, given the
/// states of all positions of the election (decision 5). No other position may
/// be unfinished.
#[must_use]
pub fn can_start(stage: Stage, requested: usize, positions: &[PositionState]) -> bool {
    positions.get(requested) == Some(&stage.startable_state())
        && positions
            .iter()
            .enumerate()
            .all(|(index, state)| index == requested || !is_unfinished(*state))
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::rules::can_start_session;

    fn any_state() -> impl Strategy<Value = PositionState> {
        proptest::sample::select(PositionState::ALL.to_vec())
    }

    #[test]
    fn state_names_round_trip() {
        for state in PositionState::ALL {
            assert_eq!(PositionState::parse(state.as_str()), Some(state));
        }
        assert_eq!(PositionState::parse("open"), None);
    }

    #[test]
    fn bounds_are_inclusive() {
        assert!(validate_duration(9).is_err());
        assert_eq!(validate_duration(10), Ok(10));
        assert_eq!(validate_duration(3600), Ok(3600));
        assert!(validate_duration(3601).is_err());
        assert!(validate_extension(9).is_err());
        assert_eq!(validate_extension(600), Ok(600));
        assert!(validate_extension(601).is_err());
    }

    #[test]
    fn draining_lasts_at_most_the_grace() {
        assert_eq!(phase(999, 1000, 1), Phase::Open);
        assert_eq!(phase(1000, 1000, 1), Phase::Draining);
        assert_eq!(phase(1000, 1000, 0), Phase::Closed);
        assert_eq!(phase(10_999, 1000, 1), Phase::Draining);
        assert_eq!(phase(11_000, 1000, 1), Phase::Closed);
    }

    #[test]
    fn stage_two_ignores_only_the_requested_position() {
        use PositionState as S;
        assert!(can_start(Stage::Two, 0, &[S::Stage2Ready, S::Elected]));
        assert!(!can_start(Stage::Two, 0, &[S::Stage2Ready, S::Stage2Ready]));
        assert!(!can_start(Stage::Two, 0, &[S::Ready]));
        assert!(!can_start(Stage::One, 1, &[S::Ready]));
    }

    proptest! {
        #[test]
        fn extending_never_moves_the_deadline_earlier(
            now in 0u64..1_000_000, deadline in 0u64..1_000_000, seconds in -1000i64..1000,
        ) {
            match extend(now, deadline, seconds) {
                Ok(new) => prop_assert!(new > deadline && now < deadline),
                Err(error) => {
                    prop_assert!(now >= deadline || validate_extension(seconds).is_err());
                    if now >= deadline {
                        prop_assert_eq!(error, SessionError::DeadlinePassed);
                    }
                }
            }
        }

        #[test]
        fn phase_only_moves_forward(
            deadline in 0u64..100_000, now in 0u64..200_000, step in 0u64..50_000,
            permits in 0usize..5, released in 0usize..5,
        ) {
            let before = phase(now, deadline, permits);
            // After the deadline no permit is added, so the count can only fall.
            let after = phase(now + step, deadline, permits.saturating_sub(released));
            prop_assert!(after >= before);
        }

        #[test]
        fn submits_are_refused_exactly_from_the_deadline(now in any::<u64>(), deadline in any::<u64>()) {
            prop_assert_eq!(admit_submit(now, deadline), now < deadline);
        }

        #[test]
        fn stage_one_agrees_with_can_start_session(
            states in proptest::collection::vec(any_state(), 1..6), pick in any::<proptest::sample::Index>(),
        ) {
            let index = pick.index(states.len());
            prop_assert_eq!(
                can_start(Stage::One, index, &states),
                can_start_session(states[index], &states)
            );
        }
    }
}
