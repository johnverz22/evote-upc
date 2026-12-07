//! Pure election rules with no I/O: stage machine, tally, qualification,
//! scope filtering, top-3, vacancy and the hash chain.
//!
//! See `docs/software-plan.md` sections 6 and 7.4. Built in milestones M0 and M1.

pub mod audit;
pub mod ballot;
pub mod domain;
pub mod merkle;
pub mod pin;
pub mod reconcile;
pub mod rules;
pub mod session;
pub mod setup;
pub mod spool;
pub mod utc;
