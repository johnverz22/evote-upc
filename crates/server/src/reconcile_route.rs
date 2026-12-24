//! Text for the reconciliation report the operator API returns.
//!
//! R1 to R4 are computed by `store` (`reconcile_session`, `reconciliation_report`)
//! and shown by the React console; these are the human-readable summaries it
//! prints. R4 names voters only by roll id — a voter id is never tied to a
//! ballot.

use election_core::reconcile::{R1, R2, R3, R4Reason};
use store::ReconciliationReport;

pub(crate) fn r1_text(report: &ReconciliationReport) -> String {
    match report.result.r1 {
        R1::Pass => format!(
            "pass: {} receipts and {} ballots",
            report.participation, report.ballots
        ),
        R1::UnreceiptedBallots {
            participation,
            ballots,
        } => format!(
            "FAIL: {ballots} ballots but only {participation} receipts; {} ballots have no receipt",
            ballots - participation
        ),
        R1::MissingBallots {
            participation,
            ballots,
        } => format!(
            "FAIL: {participation} receipts but only {ballots} ballots; {} receipts have no ballot",
            participation - ballots
        ),
    }
}

pub(crate) fn r2_text(r2: R2) -> String {
    match r2 {
        R2::Pass => "pass: the spool is empty".to_owned(),
        R2::Fail {
            segments_remaining,
            spooled_not_committed,
        } => format!(
            "FAIL: {segments_remaining} spool files remain and {spooled_not_committed} spooled \
             ballots are not committed"
        ),
    }
}

pub(crate) fn r3_text(r3: &R3) -> String {
    match r3 {
        R3::Pass => {
            "pass: the ballots match the sealed root and the audit chain verifies".to_owned()
        }
        R3::NoRecordedRoot => "FAIL: the session was never sealed".to_owned(),
        R3::RootMismatch { .. } => {
            "FAIL: the ballots no longer match the root recorded when the session was sealed"
                .to_owned()
        }
        R3::ChainBroken(error) => format!("FAIL: the audit chain is broken ({error})"),
    }
}

pub(crate) fn r4_reason_text(reason: R4Reason) -> &'static str {
    match reason {
        R4Reason::NotOnRoll => "not on the frozen roll",
        R4Reason::OutOfScope => "outside the position's scope",
        R4Reason::NoActiveDevice => "never had an active device",
    }
}
