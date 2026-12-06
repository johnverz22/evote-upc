//! Session reads, session transitions and the process-start database checks.

use std::path::Path;

use election_core::audit::AuditRecord;
use election_core::session::Stage;
use sqlx::{ConnectOptions, Connection, SqliteConnection};

use crate::writer::SessionCommand;
use crate::{BALLOTS_DB, MAIN_DB, Store, StoreError, options};

/// Why a session closed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CloseTrigger {
    /// The deadline passed.
    Deadline,
    /// The operator chose **Close now**.
    Operator,
}

/// A session that has just been opened.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StartedSession {
    pub session_id: i64,
    pub position_id: i64,
    pub stage: Stage,
    pub seconds: u32,
}

/// The open or suspended session. All times are informational wall-clock text.
#[derive(Clone, Debug, Eq, PartialEq, sqlx::FromRow)]
pub struct SessionRecord {
    pub id: i64,
    pub position_id: i64,
    pub election_id: i64,
    pub stage: i64,
    pub opened_at: String,
    pub deadline: String,
    pub duration_seconds: i64,
    pub extended_seconds: i64,
    pub suspended_at: Option<String>,
}

/// What the process-start checks found. It exists only if all of them passed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StartupReport {
    pub audit_entries: usize,
}

fn failed(check: &'static str, detail: impl ToString) -> StoreError {
    StoreError::StartupCheck {
        check,
        detail: detail.to_string(),
    }
}

async fn existing(path: &Path, check: &'static str) -> Result<SqliteConnection, StoreError> {
    options(path, false)
        .create_if_missing(false)
        .connect()
        .await
        .map_err(|error| failed(check, error))
}

async fn integrity(conn: &mut SqliteConnection, check: &'static str) -> Result<(), StoreError> {
    let rows: Vec<(String,)> = sqlx::query_as("PRAGMA integrity_check")
        .fetch_all(conn)
        .await
        .map_err(|error| failed(check, error))?;
    match rows.as_slice() {
        [(only,)] if only == "ok" => Ok(()),
        _ => Err(failed(
            check,
            rows.first().map_or("no result", |(first,)| first.as_str()),
        )),
    }
}

/// Checks the database files that already exist, before anything is migrated.
async fn check_files(data_dir: &Path) -> Result<(), StoreError> {
    let main = data_dir.join(MAIN_DB);
    if main.exists() {
        const CHECK: &str = "integrity_check of main.db";
        let mut conn = existing(&main, CHECK).await?;
        integrity(&mut conn, CHECK).await?;
        const KEYS: &str = "foreign_key_check of main.db";
        let violations: Vec<(String,)> =
            sqlx::query_as("SELECT \"table\" FROM pragma_foreign_key_check")
                .fetch_all(&mut conn)
                .await
                .map_err(|error| failed(KEYS, error))?;
        if let Some((table,)) = violations.first() {
            return Err(failed(KEYS, format!("violation in table {table}")));
        }
        conn.close().await?;
    }
    let ballots = data_dir.join(BALLOTS_DB);
    if ballots.exists() {
        const CHECK: &str = "integrity_check of ballots.db";
        let mut conn = existing(&ballots, CHECK).await?;
        integrity(&mut conn, CHECK).await?;
        conn.close().await?;
    }
    Ok(())
}

impl Store {
    /// Runs the process-start checks (decision 10) and opens the store.
    ///
    /// # Errors
    ///
    /// [`StoreError::StartupCheck`] names the check that failed; other errors
    /// come from [`Store::open`].
    pub async fn open_checked(data_dir: &Path) -> Result<(Self, StartupReport), StoreError> {
        check_files(data_dir).await?;
        let store = Self::open(data_dir).await?;
        let audit_entries = store
            .verify_audit_chain()
            .await
            .map_err(|error| failed("audit chain verification", error))?;
        Ok((store, StartupReport { audit_entries }))
    }

    /// The largest random ballot delay in seconds (decision 14); 20 if unset.
    pub async fn ballot_delay_max_seconds(&self) -> Result<i64, StoreError> {
        let value: Option<(String,)> =
            sqlx::query_as("SELECT value FROM settings WHERE key = 'ballot_delay_max_seconds'")
                .fetch_optional(&self.main_read)
                .await?;
        Ok(value.and_then(|(v,)| v.parse().ok()).unwrap_or(20))
    }

    /// The one open or suspended session, if any.
    pub async fn unfinished_session(&self) -> Result<Option<SessionRecord>, StoreError> {
        Ok(sqlx::query_as(
            "SELECT s.id, s.position_id, p.election_id, s.stage, s.opened_at, s.deadline,
                    s.duration_seconds, s.extended_seconds, s.suspended_at
             FROM position_sessions s JOIN positions p ON p.id = s.position_id
             WHERE s.closed_at IS NULL AND s.voided_at IS NULL",
        )
        .fetch_optional(&self.main_read)
        .await?)
    }

    /// How many voters have taken part in a session. A count only.
    pub async fn turnout(&self, session_id: i64) -> Result<i64, StoreError> {
        self.participation_count(session_id).await
    }

    /// The number of participation rows of a session (`P` in plan 9.2). A
    /// count only; it never returns a voter.
    pub async fn participation_count(&self, session_id: i64) -> Result<i64, StoreError> {
        let (count,): (i64,) =
            sqlx::query_as("SELECT count(*) FROM participation WHERE position_session_id = ?")
                .bind(session_id)
                .fetch_one(&self.main_read)
                .await?;
        Ok(count)
    }

    /// The number of ballots committed for a session (`B` in plan 9.2). A
    /// count only; the two files are never joined.
    pub async fn ballot_count(&self, session_id: i64) -> Result<i64, StoreError> {
        let (count,): (i64,) =
            sqlx::query_as("SELECT count(*) FROM ballots WHERE position_session_id = ?")
                .bind(session_id)
                .fetch_one(&self.ballots_read)
                .await?;
        Ok(count)
    }

    /// Records participation for a group of submits in one transaction and
    /// returns one outcome per entry, in order (M6.4 group commit). Idempotent:
    /// an entry whose voter already has a row for the session is not written
    /// again and comes back with `newly_recorded = false` and the same stamp.
    ///
    /// # Errors
    ///
    /// Fails, writing nothing, if a session or voter does not exist or the
    /// election has no stamp key (it is made when the election opens).
    pub async fn record_participation(
        &self,
        entries: Vec<crate::ParticipationEntry>,
    ) -> Result<Vec<crate::ParticipationOutcome>, StoreError> {
        self.writer.record_participation(entries).await
    }

    /// Submits one ballot (M6.4): the writer checks the permit, appends the
    /// record to the spool with one `fdatasync` shared by the whole group, then
    /// inserts the participation rows of the group in one transaction. The
    /// outcome is returned only after both are durable.
    ///
    /// # Errors
    ///
    /// [`StoreError::Busy`] when the writer queue is full (answer 503), and
    /// [`StoreError::SubmitFailed`] when the spool or the transaction failed
    /// (also 503: nothing was recorded, no receipt was issued).
    pub async fn submit_ballot(
        &self,
        item: crate::SubmitItem,
    ) -> Result<crate::SubmitOutcome, StoreError> {
        self.writer.submit_ballot(item).await
    }

    /// The final step of a closed session (M6.6): moves every ballot still in
    /// the spool into `ballots.db`, writes one audit entry with the counts, and
    /// checkpoints both write-ahead logs with `TRUNCATE`. Call it once the
    /// session's permits have drained and it is closed. Safe to repeat.
    ///
    /// # Errors
    ///
    /// [`StoreError::Busy`] when the writer queue is full, otherwise a spool or
    /// database error. The ballots stay safe in the spool and the next replay
    /// or call moves them.
    pub async fn finish_session_ballots(
        &self,
        session_id: i64,
    ) -> Result<crate::BallotTotals, StoreError> {
        self.writer.finish_ballots(session_id).await
    }

    /// Replays the spool before the listener binds (M6 decision 15): for every
    /// session with spool files, moves the records that are not in `ballots.db`
    /// there, drops those that are, and writes one audit entry per session with
    /// counts only. Returns what it did.
    ///
    /// # Errors
    ///
    /// A spool or database error. Nothing is lost: records leave the spool only
    /// after their ballots are committed.
    pub async fn replay_spool(&self) -> Result<Vec<crate::ReplayedSession>, StoreError> {
        self.writer.replay_spool().await
    }

    /// The time of the newest audit entry.
    pub async fn last_audit_time(&self) -> Result<Option<String>, StoreError> {
        let row: Option<(String,)> =
            sqlx::query_as("SELECT at FROM audit_log ORDER BY id DESC LIMIT 1")
                .fetch_optional(&self.main_read)
                .await?;
        Ok(row.map(|(at,)| at))
    }

    /// The newest `limit` audit entries, newest first.
    pub async fn recent_audit(&self, limit: u32) -> Result<Vec<AuditRecord>, StoreError> {
        let rows: Vec<(i64, String, String, String, String, String, String)> = sqlx::query_as(
            "SELECT id, at, actor, action, detail, prev_hash, hash FROM audit_log
             ORDER BY id DESC LIMIT ?",
        )
        .bind(i64::from(limit))
        .fetch_all(&self.main_read)
        .await?;
        Ok(rows
            .into_iter()
            .map(
                |(id, at, actor, action, detail, prev_hash, hash)| AuditRecord {
                    id,
                    at,
                    actor,
                    action,
                    detail,
                    prev_hash,
                    hash,
                },
            )
            .collect())
    }

    /// Opens a session for one stage of a position (decision 5).
    pub async fn start_session(
        &self,
        position_id: i64,
        stage: Stage,
        seconds: i64,
    ) -> Result<StartedSession, StoreError> {
        self.writer
            .session_command(|reply| SessionCommand::Start {
                position_id,
                stage,
                seconds,
                reply,
            })
            .await
    }

    /// Records an open session as closed.
    pub async fn close_session(
        &self,
        session_id: i64,
        trigger: CloseTrigger,
    ) -> Result<(), StoreError> {
        self.writer
            .session_command(|reply| SessionCommand::Close {
                session_id,
                trigger,
                reply,
            })
            .await
    }

    /// Adds time to an open session.
    pub async fn extend_session(
        &self,
        session_id: i64,
        seconds: i64,
        reason: &str,
    ) -> Result<(), StoreError> {
        let reason = reason.to_owned();
        self.writer
            .session_command(|reply| SessionCommand::Extend {
                session_id,
                seconds,
                reason,
                reply,
            })
            .await
    }

    /// Voids a position's unfinished work and returns it to `ready` (decision 7).
    pub async fn void_position(&self, position_id: i64, reason: &str) -> Result<(), StoreError> {
        let reason = reason.to_owned();
        self.writer
            .session_command(|reply| SessionCommand::Void {
                position_id,
                reason,
                reply,
            })
            .await
    }

    /// Reopens a suspended session with a new wall-clock deadline.
    pub async fn resume_session(
        &self,
        session_id: i64,
        seconds: i64,
        reason: &str,
    ) -> Result<(), StoreError> {
        let reason = reason.to_owned();
        self.writer
            .session_command(|reply| SessionCommand::Resume {
                session_id,
                seconds,
                reason,
                reply,
            })
            .await
    }

    /// Suspends every running session and returns how many there were.
    pub async fn suspend_all_sessions(&self) -> Result<usize, StoreError> {
        self.writer
            .session_command(|reply| SessionCommand::SuspendAll { reply })
            .await
    }

    /// Elects the only nominee of a ready position and returns the nominee id.
    pub async fn elect_unopposed(&self, position_id: i64) -> Result<i64, StoreError> {
        self.writer
            .session_command(|reply| SessionCommand::ElectUnopposed { position_id, reply })
            .await
    }
}
