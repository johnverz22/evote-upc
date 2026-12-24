//! The start-up checks that need a person, and the gate they put on session
//! starts (`docs/implementation-tasks.md` M5, decisions 10 and 11).

use std::sync::Mutex;

use election_core::utc;
use store::{StartupReport, Store, StoreError};

use crate::clock::WallClock;

/// Why sessions may not start or resume.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum GateRefusal {
    #[error("the server clock is earlier than the last audit entry")]
    ClockBehind,
    #[error("the operator has not confirmed the clock since the server started")]
    ClockUnconfirmed,
}

/// The checks as they stand at one moment.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StartupStatus {
    /// `None` when the process-start checks were not run, as in most tests.
    pub report: Option<StartupReport>,
    pub now_utc: String,
    pub last_audit_at: Option<String>,
    pub clock_ok: bool,
    pub clock_confirmed: bool,
}

impl StartupStatus {
    /// The first thing that still blocks a session, if any.
    #[must_use]
    pub fn blocker(&self) -> Option<GateRefusal> {
        if !self.clock_ok {
            Some(GateRefusal::ClockBehind)
        } else if !self.clock_confirmed {
            Some(GateRefusal::ClockUnconfirmed)
        } else {
            None
        }
    }
}

#[derive(Default)]
struct Answers {
    clock_confirmed: bool,
}

/// Held in memory only, so every process start begins closed.
pub(crate) struct StartupGate {
    report: Option<StartupReport>,
    answers: Mutex<Answers>,
}

impl StartupGate {
    pub(crate) fn new(report: Option<StartupReport>) -> Self {
        Self {
            report,
            answers: Mutex::new(Answers::default()),
        }
    }

    pub(crate) fn set_confirmed(&self) {
        self.answers
            .lock()
            .expect("gate lock poisoned")
            .clock_confirmed = true;
    }

    pub(crate) async fn status(
        &self,
        store: &Store,
        wall: &dyn WallClock,
    ) -> Result<StartupStatus, StoreError> {
        let last_audit_at = store.last_audit_time().await?;
        let now_utc = utc::format_unix_ms(wall.unix_ms());
        // Both are fixed-width UTC text, so text order is time order.
        let clock_ok = last_audit_at.as_ref().is_none_or(|last| now_utc >= *last);
        let answers = self.answers.lock().expect("gate lock poisoned");
        Ok(StartupStatus {
            report: self.report,
            now_utc,
            last_audit_at,
            clock_ok,
            clock_confirmed: answers.clock_confirmed,
        })
    }
}
