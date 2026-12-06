//! Reconciliation checks R1 to R4, as pure functions.
//!
//! Spec section 10 and `docs/implementation-tasks.md` M7 decision 8. The
//! `store` and `server` crates gather the numbers and rows; this module only
//! decides. Nothing here reads a ballot choice, and the only voter data is the
//! id of a participant that R4 flags, which the operator needs in order to
//! review it. R5 is manual and has no function here.
//!
//! - **R1**: participation rows equal ballots committed. A receipt exists only
//!   after its participation row (M6.4), so receipts issued equals the
//!   participation count by construction.
//! - **R2**: the spool holds no segment and no spooled ballot is missing from
//!   `ballots.db`. The caller re-runs the batch writer once before failing.
//! - **R3**: the recomputed Merkle root equals the one the audit log recorded
//!   at close, and the audit chain verifies.
//! - **R4**: every participant is a roll voter, inside the position's scope,
//!   with a device that was active.
//!
//! R1 to R3 failures block both the tally and publication. An R4 flag does not
//! block the tally; it blocks publication until the operator acknowledges it.

use crate::audit::ChainError;
use crate::domain::VoterId;
use crate::merkle::Hash;

/// Outcome of R1.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum R1 {
    Pass,
    /// More ballots than participation rows: `ballots - participation` ballots
    /// have no receipt (the `D` of plan 9.2).
    UnreceiptedBallots {
        participation: u64,
        ballots: u64,
    },
    /// More participation rows than ballots: receipts exist without a ballot.
    MissingBallots {
        participation: u64,
        ballots: u64,
    },
}

/// R1 over the two counts of one session.
#[must_use]
pub fn check_r1(participation: u64, ballots: u64) -> R1 {
    match participation.cmp(&ballots) {
        std::cmp::Ordering::Equal => R1::Pass,
        std::cmp::Ordering::Less => R1::UnreceiptedBallots {
            participation,
            ballots,
        },
        std::cmp::Ordering::Greater => R1::MissingBallots {
            participation,
            ballots,
        },
    }
}

/// Outcome of R2.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum R2 {
    Pass,
    Fail {
        /// Spool segment files still present for the session.
        segments_remaining: u64,
        /// Spooled records whose inclusion hash is not in `ballots.db`.
        spooled_not_committed: u64,
    },
}

/// R2 over the spool state of one session.
#[must_use]
pub fn check_r2(segments_remaining: u64, spooled_not_committed: u64) -> R2 {
    if segments_remaining == 0 && spooled_not_committed == 0 {
        R2::Pass
    } else {
        R2::Fail {
            segments_remaining,
            spooled_not_committed,
        }
    }
}

/// Outcome of R3.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum R3 {
    Pass,
    /// The audit log has no `ballots_sealed` entry for the session.
    NoRecordedRoot,
    RootMismatch {
        recorded: Hash,
        recomputed: Hash,
    },
    ChainBroken(ChainError),
}

/// R3. `recorded_root` is the root from the session's `ballots_sealed` audit
/// entry; `recomputed_root` is built from `ballots.db` now; `chain` is the
/// result of verifying the audit chain. A broken chain is reported first,
/// because a recorded root in a broken chain proves nothing.
#[must_use]
pub fn check_r3(
    recorded_root: Option<Hash>,
    recomputed_root: Hash,
    chain: Result<(), ChainError>,
) -> R3 {
    if let Err(error) = chain {
        return R3::ChainBroken(error);
    }
    match recorded_root {
        None => R3::NoRecordedRoot,
        Some(recorded) if recorded == recomputed_root => R3::Pass,
        Some(recorded) => R3::RootMismatch {
            recorded,
            recomputed: recomputed_root,
        },
    }
}

/// What the caller knows about one participation row.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Participant {
    pub voter: VoterId,
    /// The voter exists on the frozen roll of this election.
    pub on_roll: bool,
    /// The voter is inside the position's scope, evaluated on the roll as it
    /// was at opening (M7 decision 9).
    pub in_scope: bool,
    /// The voter has, or had, a device that was `active`. A later revoke does
    /// not count against the voter.
    pub had_active_device: bool,
}

/// Why a participant is flagged.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum R4Reason {
    NotOnRoll,
    OutOfScope,
    NoActiveDevice,
}

/// A flagged participant, for the operator's review.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct R4Flag {
    pub voter: VoterId,
    pub reason: R4Reason,
}

/// Outcome of R4.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum R4 {
    Pass,
    /// One flag per participant and failed condition, in input order.
    Flagged(Vec<R4Flag>),
}

/// R4 over the participants of one session.
#[must_use]
pub fn check_r4(participants: impl IntoIterator<Item = Participant>) -> R4 {
    let mut flags = Vec::new();
    for participant in participants {
        let voter = participant.voter;
        if !participant.on_roll {
            flags.push(R4Flag {
                voter,
                reason: R4Reason::NotOnRoll,
            });
        }
        if participant.on_roll && !participant.in_scope {
            flags.push(R4Flag {
                voter,
                reason: R4Reason::OutOfScope,
            });
        }
        if !participant.had_active_device {
            flags.push(R4Flag {
                voter,
                reason: R4Reason::NoActiveDevice,
            });
        }
    }
    if flags.is_empty() {
        R4::Pass
    } else {
        R4::Flagged(flags)
    }
}

/// The four automatic checks of one run.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Reconciliation {
    pub r1: R1,
    pub r2: R2,
    pub r3: R3,
    pub r4: R4,
}

impl Reconciliation {
    /// R1, R2 and R3 all pass. Opening ballots (the tally) needs this.
    #[must_use]
    pub fn integrity_ok(&self) -> bool {
        self.r1 == R1::Pass && self.r2 == R2::Pass && self.r3 == R3::Pass
    }

    /// Whether the tally may run: R1 to R3 pass. An R4 flag does not block it.
    #[must_use]
    pub fn allows_tally(&self) -> bool {
        self.integrity_ok()
    }

    /// Whether publication may proceed. R1 to R3 must pass, and an R4 flag
    /// needs the operator's typed acknowledgement (`r4_acknowledged`).
    #[must_use]
    pub fn allows_publish(&self, r4_acknowledged: bool) -> bool {
        self.integrity_ok() && (self.r4 == R4::Pass || r4_acknowledged)
    }

    /// Counts for the audit entry, with no voter or ballot detail:
    /// `(failed integrity checks, r4 flags)`.
    #[must_use]
    pub fn audit_counts(&self) -> (u8, usize) {
        let failed = u8::from(self.r1 != R1::Pass)
            + u8::from(self.r2 != R2::Pass)
            + u8::from(self.r3 != R3::Pass);
        let flags = match &self.r4 {
            R4::Pass => 0,
            R4::Flagged(flags) => flags.len(),
        };
        (failed, flags)
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    const ROOT_A: Hash = [1; 32];
    const ROOT_B: Hash = [2; 32];

    fn good(id: u64) -> Participant {
        Participant {
            voter: VoterId(id),
            on_roll: true,
            in_scope: true,
            had_active_device: true,
        }
    }

    fn passing() -> Reconciliation {
        Reconciliation {
            r1: check_r1(5, 5),
            r2: check_r2(0, 0),
            r3: check_r3(Some(ROOT_A), ROOT_A, Ok(())),
            r4: check_r4([good(1), good(2)]),
        }
    }

    #[test]
    fn r1_passes_only_on_equal_counts() {
        assert_eq!(check_r1(0, 0), R1::Pass);
        assert_eq!(check_r1(20, 20), R1::Pass);
        assert_eq!(
            check_r1(19, 20),
            R1::UnreceiptedBallots {
                participation: 19,
                ballots: 20
            }
        );
        assert_eq!(
            check_r1(21, 20),
            R1::MissingBallots {
                participation: 21,
                ballots: 20
            }
        );
    }

    #[test]
    fn r2_fails_on_any_segment_or_uncommitted_record() {
        assert_eq!(check_r2(0, 0), R2::Pass);
        assert!(matches!(check_r2(1, 0), R2::Fail { .. }));
        assert!(matches!(check_r2(0, 3), R2::Fail { .. }));
    }

    #[test]
    fn r3_cases() {
        assert_eq!(check_r3(Some(ROOT_A), ROOT_A, Ok(())), R3::Pass);
        assert_eq!(check_r3(None, ROOT_A, Ok(())), R3::NoRecordedRoot);
        assert_eq!(
            check_r3(Some(ROOT_A), ROOT_B, Ok(())),
            R3::RootMismatch {
                recorded: ROOT_A,
                recomputed: ROOT_B
            }
        );
        let broken = ChainError::BadHash { id: 7 };
        assert_eq!(
            check_r3(Some(ROOT_A), ROOT_A, Err(broken.clone())),
            R3::ChainBroken(broken)
        );
    }

    #[test]
    fn broken_chain_is_reported_before_a_missing_root() {
        let broken = ChainError::BrokenLink { id: 3 };
        assert_eq!(
            check_r3(None, ROOT_A, Err(broken.clone())),
            R3::ChainBroken(broken)
        );
    }

    #[test]
    fn r4_flags_each_failed_condition() {
        let off_roll = Participant {
            voter: VoterId(1),
            on_roll: false,
            in_scope: false,
            had_active_device: true,
        };
        let out_of_scope = Participant {
            voter: VoterId(2),
            in_scope: false,
            ..good(2)
        };
        let no_device = Participant {
            voter: VoterId(3),
            had_active_device: false,
            ..good(3)
        };
        assert_eq!(check_r4([good(4)]), R4::Pass);
        assert_eq!(check_r4([]), R4::Pass);
        // Off the roll is one flag; scope is not judged for a stranger.
        assert_eq!(
            check_r4([off_roll]),
            R4::Flagged(vec![R4Flag {
                voter: VoterId(1),
                reason: R4Reason::NotOnRoll
            }])
        );
        assert_eq!(
            check_r4([out_of_scope, no_device]),
            R4::Flagged(vec![
                R4Flag {
                    voter: VoterId(2),
                    reason: R4Reason::OutOfScope
                },
                R4Flag {
                    voter: VoterId(3),
                    reason: R4Reason::NoActiveDevice
                },
            ])
        );
    }

    #[test]
    fn clean_run_allows_tally_and_publish() {
        let run = passing();
        assert!(run.allows_tally());
        assert!(run.allows_publish(false));
        assert_eq!(run.audit_counts(), (0, 0));
    }

    #[test]
    fn r4_flag_blocks_publish_until_acknowledged_but_not_the_tally() {
        let run = Reconciliation {
            r4: check_r4([Participant {
                in_scope: false,
                ..good(9)
            }]),
            ..passing()
        };
        assert!(run.allows_tally());
        assert!(!run.allows_publish(false));
        assert!(run.allows_publish(true));
        assert_eq!(run.audit_counts(), (0, 1));
    }

    #[test]
    fn integrity_failures_block_everything_even_when_acknowledged() {
        let r1_fail = Reconciliation {
            r1: check_r1(4, 5),
            ..passing()
        };
        let r2_fail = Reconciliation {
            r2: check_r2(1, 0),
            ..passing()
        };
        let r3_fail = Reconciliation {
            r3: check_r3(Some(ROOT_A), ROOT_B, Ok(())),
            ..passing()
        };
        for run in [r1_fail, r2_fail, r3_fail] {
            assert!(!run.allows_tally());
            assert!(!run.allows_publish(true));
            assert_eq!(run.audit_counts().0, 1);
        }
    }

    proptest! {
        #[test]
        fn r1_passes_exactly_when_counts_are_equal(p in 0_u64..2000, b in 0_u64..2000) {
            prop_assert_eq!(check_r1(p, b) == R1::Pass, p == b);
        }

        #[test]
        fn r4_passes_exactly_when_every_participant_is_clean(
            rows in prop::collection::vec((any::<bool>(), any::<bool>(), any::<bool>()), 0..30),
        ) {
            let participants: Vec<Participant> = rows
                .iter()
                .enumerate()
                .map(|(i, (on_roll, in_scope, device))| Participant {
                    voter: VoterId(i as u64),
                    on_roll: *on_roll,
                    in_scope: *in_scope,
                    had_active_device: *device,
                })
                .collect();
            let all_clean = rows.iter().all(|(a, b, c)| *a && *b && *c);
            prop_assert_eq!(check_r4(participants) == R4::Pass, all_clean);
        }
    }
}
