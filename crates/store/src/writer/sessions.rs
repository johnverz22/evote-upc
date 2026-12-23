//! Position session transitions. Each command is one transaction with its
//! state change and its audit entry.

use crypto_box::SecretKey;
use election_core::domain::{CivilDate, NomineeRules, Position as CorePosition, PositionId};
use election_core::rules::{PositionAction, PositionState, VacancyError, create_vacancy};
use election_core::session::{self, Stage};
use sqlx::{Connection, SqliteConnection};
use tokio::sync::oneshot;
use zeroize::Zeroizing;

use super::{Command, WriterHandle, append_audit_in_tx, map_send_error};
use crate::{
    ApprovalWrite, CloseTrigger, PublishDecision, StartedSession, StoreError, TallyWrite,
    TieDecisionWrite,
};

type Reply<T> = oneshot::Sender<Result<T, StoreError>>;

pub(crate) enum SessionCommand {
    Start {
        position_id: i64,
        stage: Stage,
        seconds: i64,
        reply: Reply<StartedSession>,
    },
    Close {
        session_id: i64,
        trigger: CloseTrigger,
        reply: Reply<()>,
    },
    Extend {
        session_id: i64,
        seconds: i64,
        reason: String,
        reply: Reply<()>,
    },
    Void {
        position_id: i64,
        reason: String,
        reply: Reply<()>,
    },
    Resume {
        session_id: i64,
        seconds: i64,
        reason: String,
        reply: Reply<()>,
    },
    SuspendAll {
        reply: Reply<usize>,
    },
    ElectUnopposed {
        position_id: i64,
        reply: Reply<i64>,
    },
    RecordTally {
        session_id: i64,
        tally: TallyWrite,
        reply: Reply<()>,
    },
    PublishSession {
        session_id: i64,
        reason: String,
        decision: PublishDecision,
        reply: Reply<()>,
    },
    ApproveTop3 {
        session_id: i64,
        approval: ApprovalWrite,
        reply: Reply<()>,
    },
    DecideTie {
        session_id: i64,
        decision: TieDecisionWrite,
        reply: Reply<()>,
    },
    Vacate {
        position_id: i64,
        reason: String,
        allow_previous_holder: bool,
        reply: Reply<i64>,
    },
}

impl WriterHandle {
    pub(crate) async fn session_command<T>(
        &self,
        command: impl FnOnce(Reply<T>) -> SessionCommand,
    ) -> Result<T, StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .try_send(Command::Session(command(reply)))
            .map_err(map_send_error)?;
        response.await.map_err(|_| StoreError::WriterStopped)?
    }
}

/// Runs one command. A caller that has gone away does not undo the write.
pub(super) async fn handle(conn: &mut SqliteConnection, command: SessionCommand) {
    match command {
        SessionCommand::Start {
            position_id,
            stage,
            seconds,
            reply,
        } => {
            let _ = reply.send(start(conn, position_id, stage, seconds).await);
        }
        SessionCommand::Close {
            session_id,
            trigger,
            reply,
        } => {
            let _ = reply.send(close(conn, session_id, trigger).await);
        }
        SessionCommand::Extend {
            session_id,
            seconds,
            reason,
            reply,
        } => {
            let _ = reply.send(extend(conn, session_id, seconds, &reason).await);
        }
        SessionCommand::Void {
            position_id,
            reason,
            reply,
        } => {
            let _ = reply.send(void(conn, position_id, &reason).await);
        }
        SessionCommand::Resume {
            session_id,
            seconds,
            reason,
            reply,
        } => {
            let _ = reply.send(resume(conn, session_id, seconds, &reason).await);
        }
        SessionCommand::SuspendAll { reply } => {
            let _ = reply.send(suspend_all(conn).await);
        }
        SessionCommand::ElectUnopposed { position_id, reply } => {
            let _ = reply.send(elect_unopposed(conn, position_id).await);
        }
        SessionCommand::RecordTally {
            session_id,
            tally,
            reply,
        } => {
            let _ = reply.send(record_tally(conn, session_id, &tally).await);
        }
        SessionCommand::PublishSession {
            session_id,
            reason,
            decision,
            reply,
        } => {
            let _ = reply.send(publish_session(conn, session_id, &reason, decision).await);
        }
        SessionCommand::ApproveTop3 {
            session_id,
            approval,
            reply,
        } => {
            let _ = reply.send(approve_top3(conn, session_id, &approval).await);
        }
        SessionCommand::DecideTie {
            session_id,
            decision,
            reply,
        } => {
            let _ = reply.send(decide_tie(conn, session_id, &decision).await);
        }
        SessionCommand::Vacate {
            position_id,
            reason,
            allow_previous_holder,
            reply,
        } => {
            let _ = reply.send(vacate(conn, position_id, &reason, allow_previous_holder).await);
        }
    }
}

struct Position {
    election_id: i64,
    election_status: String,
    state: PositionState,
    nominees: i64,
}

async fn load_position(
    tx: &mut SqliteConnection,
    position_id: i64,
) -> Result<Position, StoreError> {
    let row: Option<(i64, String, String, i64)> = sqlx::query_as(
        "SELECT p.election_id, e.status, p.state,
                (SELECT count(*) FROM nominees n WHERE n.position_id = p.id)
         FROM positions p JOIN elections e ON e.id = p.election_id
         WHERE p.id = ?",
    )
    .bind(position_id)
    .fetch_optional(&mut *tx)
    .await?;
    let (election_id, election_status, state, nominees) = row.ok_or(StoreError::PositionState)?;
    Ok(Position {
        election_id,
        election_status,
        state: PositionState::parse(&state).ok_or(StoreError::PositionState)?,
        nominees,
    })
}

async fn set_state(
    tx: &mut SqliteConnection,
    position_id: i64,
    from: PositionState,
    action: PositionAction,
) -> Result<(), StoreError> {
    let next = from
        .transition(action)
        .map_err(|_| StoreError::PositionState)?;
    sqlx::query("UPDATE positions SET state = ? WHERE id = ?")
        .bind(next.as_str())
        .bind(position_id)
        .execute(&mut *tx)
        .await?;
    Ok(())
}

/// The current UTC time and that time plus `seconds`, both as stored text.
async fn wall_window(
    tx: &mut SqliteConnection,
    seconds: u32,
) -> Result<(String, String), StoreError> {
    Ok(sqlx::query_as(
        "SELECT strftime('%Y-%m-%dT%H:%M:%fZ', 'now'),
                strftime('%Y-%m-%dT%H:%M:%fZ', 'now', ?)",
    )
    .bind(format!("+{seconds} seconds"))
    .fetch_one(&mut *tx)
    .await?)
}

/// The position, stage and suspension of a session that is neither closed nor voided.
async fn unfinished_session(
    tx: &mut SqliteConnection,
    session_id: i64,
) -> Result<(i64, Stage, bool), StoreError> {
    let row: Option<(i64, i64, Option<String>)> = sqlx::query_as(
        "SELECT position_id, stage, suspended_at FROM position_sessions
         WHERE id = ? AND closed_at IS NULL AND voided_at IS NULL",
    )
    .bind(session_id)
    .fetch_optional(&mut *tx)
    .await?;
    let (position_id, stage, suspended_at) = row.ok_or(StoreError::SessionNotFound)?;
    let stage = Stage::from_number(stage).ok_or(StoreError::SessionNotFound)?;
    Ok((position_id, stage, suspended_at.is_some()))
}

fn required_reason(reason: &str) -> Result<&str, StoreError> {
    let reason = reason.trim();
    if reason.is_empty() {
        return Err(StoreError::ReasonRequired);
    }
    Ok(reason)
}

async fn start(
    conn: &mut SqliteConnection,
    position_id: i64,
    stage: Stage,
    seconds: i64,
) -> Result<StartedSession, StoreError> {
    let seconds = session::validate_duration(seconds)?;
    let mut tx = conn.begin().await?;
    let position = load_position(&mut tx, position_id).await?;
    if position.election_status != "open" {
        return Err(StoreError::ElectionNotOpen);
    }
    if position.state != stage.startable_state() {
        return Err(StoreError::PositionState);
    }
    let rows: Vec<(i64, String)> =
        sqlx::query_as("SELECT id, state FROM positions WHERE election_id = ? ORDER BY id")
            .bind(position.election_id)
            .fetch_all(&mut *tx)
            .await?;
    let mut states = Vec::with_capacity(rows.len());
    let mut requested = None;
    for (index, (id, state)) in rows.iter().enumerate() {
        states.push(PositionState::parse(state).ok_or(StoreError::PositionState)?);
        if *id == position_id {
            requested = Some(index);
        }
    }
    let requested = requested.ok_or(StoreError::PositionState)?;
    let (open,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM position_sessions WHERE closed_at IS NULL AND voided_at IS NULL",
    )
    .fetch_one(&mut *tx)
    .await?;
    if open > 0 || !session::can_start(stage, requested, &states) {
        return Err(StoreError::AnotherPositionUnfinished);
    }
    if position.nominees < 2 {
        return Err(StoreError::NotEnoughNominees);
    }
    let action = match stage {
        Stage::One => PositionAction::StartStage1,
        Stage::Two => PositionAction::StartStage2,
    };
    set_state(&mut tx, position_id, position.state, action).await?;
    let (opened_at, deadline) = wall_window(&mut tx, seconds).await?;
    let (session_id,): (i64,) = sqlx::query_as(
        "INSERT INTO position_sessions (position_id, stage, opened_at, deadline, duration_seconds)
         VALUES (?, ?, ?, ?, ?) RETURNING id",
    )
    .bind(position_id)
    .bind(stage.number())
    .bind(&opened_at)
    .bind(&deadline)
    .bind(i64::from(seconds))
    .fetch_one(&mut *tx)
    .await?;
    create_ballot_key(&mut tx, session_id).await?;
    append_audit_in_tx(
        &mut tx,
        "operator",
        "session_started",
        &format!(
            "session_id={session_id}; position_id={position_id}; stage={}; seconds={seconds}",
            stage.number()
        ),
    )
    .await?;
    tx.commit().await?;
    Ok(StartedSession {
        session_id,
        position_id,
        stage,
        seconds,
    })
}

/// Makes the ballot key of one new session, inside the transaction that starts
/// it, so no session exists without a key.
async fn create_ballot_key(tx: &mut SqliteConnection, session_id: i64) -> Result<(), StoreError> {
    let mut seed = Zeroizing::new([0_u8; 32]);
    getrandom::fill(seed.as_mut_slice()).map_err(|_| StoreError::KeyGeneration)?;
    let secret = SecretKey::from_bytes(*seed);
    let private = Zeroizing::new(secret.to_bytes());
    sqlx::query("INSERT INTO session_ballot_keys (position_session_id, public_key) VALUES (?, ?)")
        .bind(session_id)
        .bind(secret.public_key().as_bytes().as_slice())
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO session_private_keys (position_session_id, private_key) VALUES (?, ?)",
    )
    .bind(session_id)
    .bind(private.as_slice())
    .execute(&mut *tx)
    .await?;
    Ok(())
}

async fn close(
    conn: &mut SqliteConnection,
    session_id: i64,
    trigger: CloseTrigger,
) -> Result<(), StoreError> {
    let mut tx = conn.begin().await?;
    let (position_id, stage, suspended) = unfinished_session(&mut tx, session_id).await?;
    if suspended {
        return Err(StoreError::SessionSuspended);
    }
    let position = load_position(&mut tx, position_id).await?;
    let action = match stage {
        Stage::One => PositionAction::CloseStage1,
        Stage::Two => PositionAction::CloseStage2,
    };
    set_state(&mut tx, position_id, position.state, action).await?;
    sqlx::query(
        "UPDATE position_sessions SET closed_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
         WHERE id = ?",
    )
    .bind(session_id)
    .execute(&mut *tx)
    .await?;
    let (actor, name) = match trigger {
        CloseTrigger::Deadline => ("system", "deadline"),
        CloseTrigger::Operator => ("operator", "close_now"),
    };
    append_audit_in_tx(
        &mut tx,
        actor,
        "session_closed",
        &format!("session_id={session_id}; position_id={position_id}; trigger={name}"),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn extend(
    conn: &mut SqliteConnection,
    session_id: i64,
    seconds: i64,
    reason: &str,
) -> Result<(), StoreError> {
    let reason = required_reason(reason)?;
    let seconds = session::validate_extension(seconds)?;
    let mut tx = conn.begin().await?;
    let (position_id, _, suspended) = unfinished_session(&mut tx, session_id).await?;
    if suspended {
        return Err(StoreError::SessionSuspended);
    }
    sqlx::query(
        "UPDATE position_sessions
         SET extended_seconds = extended_seconds + ?,
             deadline = strftime('%Y-%m-%dT%H:%M:%fZ', deadline, ?)
         WHERE id = ?",
    )
    .bind(i64::from(seconds))
    .bind(format!("+{seconds} seconds"))
    .bind(session_id)
    .execute(&mut *tx)
    .await?;
    append_audit_in_tx(
        &mut tx,
        "operator",
        "session_extended",
        &format!(
            "session_id={session_id}; position_id={position_id}; seconds={seconds}; reason={reason}"
        ),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn void(
    conn: &mut SqliteConnection,
    position_id: i64,
    reason: &str,
) -> Result<(), StoreError> {
    let reason = required_reason(reason)?;
    let mut tx = conn.begin().await?;
    let position = load_position(&mut tx, position_id).await?;
    // Draft and ready have nothing to void; elected and vacated are not offered.
    if !session::is_unfinished(position.state) {
        return Err(StoreError::PositionState);
    }
    // Every session of the position that is not already voided belongs to the round
    // being voided: voided rounds were flagged when they were voided, and an elected
    // position cannot be voided. Spool, participation and ballot rows stay (S4).
    let (flagged,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM position_sessions WHERE position_id = ? AND voided_at IS NULL",
    )
    .bind(position_id)
    .fetch_one(&mut *tx)
    .await?;
    // A voided round is never counted, so its ballots can never be opened
    // again; the private halves go with the flag, before it hides them.
    sqlx::query(
        "DELETE FROM session_private_keys
         WHERE position_session_id IN (
             SELECT id FROM position_sessions
             WHERE position_id = ? AND voided_at IS NULL)",
    )
    .bind(position_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE position_sessions
         SET voided_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now'), void_reason = ?
         WHERE position_id = ? AND voided_at IS NULL",
    )
    .bind(reason)
    .bind(position_id)
    .execute(&mut *tx)
    .await?;
    set_state(&mut tx, position_id, position.state, PositionAction::Void).await?;
    append_audit_in_tx(
        &mut tx,
        "operator",
        "session_voided",
        &format!(
            "position_id={position_id}; sessions_flagged={flagged}; from={}; reason={reason}",
            position.state.as_str()
        ),
    )
    .await?;
    tx.commit().await?;
    // Older page images in the write-ahead log still hold the private keys.
    // The void is already saved, so a failed checkpoint must not report it.
    let _ = super::checkpoint_truncate(conn).await;
    Ok(())
}

async fn resume(
    conn: &mut SqliteConnection,
    session_id: i64,
    seconds: i64,
    reason: &str,
) -> Result<(), StoreError> {
    let reason = required_reason(reason)?;
    let seconds = session::validate_duration(seconds)?;
    let mut tx = conn.begin().await?;
    let (position_id, _, suspended) = unfinished_session(&mut tx, session_id).await?;
    if !suspended {
        return Err(StoreError::SessionNotSuspended);
    }
    if load_position(&mut tx, position_id).await?.election_status != "open" {
        return Err(StoreError::ElectionNotOpen);
    }
    let (_, deadline) = wall_window(&mut tx, seconds).await?;
    sqlx::query("UPDATE position_sessions SET suspended_at = NULL, deadline = ? WHERE id = ?")
        .bind(deadline)
        .bind(session_id)
        .execute(&mut *tx)
        .await?;
    append_audit_in_tx(
        &mut tx,
        "operator",
        "session_resumed",
        &format!(
            "session_id={session_id}; position_id={position_id}; seconds={seconds}; reason={reason}"
        ),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn suspend_all(conn: &mut SqliteConnection) -> Result<usize, StoreError> {
    let mut tx = conn.begin().await?;
    let sessions: Vec<(i64,)> = sqlx::query_as(
        "SELECT id FROM position_sessions
         WHERE closed_at IS NULL AND voided_at IS NULL AND suspended_at IS NULL",
    )
    .fetch_all(&mut *tx)
    .await?;
    for (session_id,) in &sessions {
        sqlx::query(
            "UPDATE position_sessions SET suspended_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
             WHERE id = ?",
        )
        .bind(session_id)
        .execute(&mut *tx)
        .await?;
        append_audit_in_tx(
            &mut tx,
            "system",
            "session_suspended",
            &format!("session_id={session_id}; reason=restart"),
        )
        .await?;
    }
    tx.commit().await?;
    Ok(sessions.len())
}

async fn elect_unopposed(conn: &mut SqliteConnection, position_id: i64) -> Result<i64, StoreError> {
    let mut tx = conn.begin().await?;
    let position = load_position(&mut tx, position_id).await?;
    if position.election_status != "open" {
        return Err(StoreError::ElectionNotOpen);
    }
    if position.state != PositionState::Ready {
        return Err(StoreError::PositionState);
    }
    if position.nominees != 1 {
        return Err(StoreError::NotUnopposed);
    }
    let (nominee_id,): (i64,) = sqlx::query_as("SELECT id FROM nominees WHERE position_id = ?")
        .bind(position_id)
        .fetch_one(&mut *tx)
        .await?;
    set_state(
        &mut tx,
        position_id,
        position.state,
        PositionAction::Stage1WinnerRecorded,
    )
    .await?;
    sqlx::query(
        "UPDATE positions SET elected_nominee_id = ?, elected_reason = 'unopposed' WHERE id = ?",
    )
    .bind(nominee_id)
    .bind(position_id)
    .execute(&mut *tx)
    .await?;
    append_audit_in_tx(
        &mut tx,
        "operator",
        "position_elected",
        &format!("position_id={position_id}; nominee_id={nominee_id}; reason=unopposed"),
    )
    .await?;
    tx.commit().await?;
    Ok(nominee_id)
}

/// Writes the tally, the signed evidence package and one counts-only audit
/// entry, and deletes the session's private ballot key, in one transaction
/// (M7.1, T1.3). Write-once: a second tally of the same
/// session is refused, and the triggers of migration 0007 enforce it again.
async fn record_tally(
    conn: &mut SqliteConnection,
    session_id: i64,
    tally: &TallyWrite,
) -> Result<(), StoreError> {
    let mut tx = conn.begin().await?;
    let row: Option<(Option<String>, Option<String>)> =
        sqlx::query_as("SELECT closed_at, voided_at FROM position_sessions WHERE id = ?")
            .bind(session_id)
            .fetch_optional(&mut *tx)
            .await?;
    match row {
        None => return Err(StoreError::InvalidReference("unknown session".into())),
        Some((Some(_), None)) => {}
        Some(_) => {
            return Err(StoreError::InvalidReference(
                "only a closed session that was not voided can be tallied".into(),
            ));
        }
    }
    let existing: Option<(i64,)> =
        sqlx::query_as("SELECT position_session_id FROM tallies WHERE position_session_id = ?")
            .bind(session_id)
            .fetch_optional(&mut *tx)
            .await?;
    if existing.is_some() {
        return Err(StoreError::InvalidReference(
            "the session is already tallied".into(),
        ));
    }
    sqlx::query(
        "INSERT INTO tallies (position_session_id, counts, invalid_count, merkle_root, signature)
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(session_id)
    .bind(&tally.counts_json)
    .bind(i64::try_from(tally.invalid).unwrap_or(i64::MAX))
    .bind(&tally.merkle_root)
    .bind(&tally.signature)
    .execute(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO evidence_packages (position_session_id, package) VALUES (?, ?)")
        .bind(session_id)
        .bind(&tally.package)
        .execute(&mut *tx)
        .await?;
    // The count is saved, so nothing needs to open these ballots again.
    sqlx::query("DELETE FROM session_private_keys WHERE position_session_id = ?")
        .bind(session_id)
        .execute(&mut *tx)
        .await?;
    append_audit_in_tx(
        &mut tx,
        "operator",
        "tally_computed",
        &format!(
            "session_id={session_id}; votes={}; abstain={}; invalid={}",
            tally.votes_total, tally.abstain, tally.invalid
        ),
    )
    .await?;
    tx.commit().await?;
    // Older page images in the write-ahead log still hold the private key. The
    // count is already saved, so a failed checkpoint must not report it as lost.
    let _ = super::checkpoint_truncate(conn).await;
    Ok(())
}

/// Publishes a tally and applies its decision to the position in one
/// transaction (M7.4). The rule that chose `decision` ran in `election-core`;
/// this checks only that the session, the tally and the position allow it.
async fn publish_session(
    conn: &mut SqliteConnection,
    session_id: i64,
    reason: &str,
    decision: PublishDecision,
) -> Result<(), StoreError> {
    let mut tx = conn.begin().await?;
    let row: Option<(i64, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT position_id, closed_at, voided_at FROM position_sessions WHERE id = ?",
    )
    .bind(session_id)
    .fetch_optional(&mut *tx)
    .await?;
    let position_id = match row {
        Some((position_id, Some(_), None)) => position_id,
        _ => {
            return Err(StoreError::InvalidReference(
                "only a closed session that was not voided can be published".into(),
            ));
        }
    };
    let tally: Option<(Option<String>,)> =
        sqlx::query_as("SELECT published_at FROM tallies WHERE position_session_id = ?")
            .bind(session_id)
            .fetch_optional(&mut *tx)
            .await?;
    match tally {
        None => {
            return Err(StoreError::InvalidReference(
                "the session has no tally to publish".into(),
            ));
        }
        Some((Some(_),)) => {
            return Err(StoreError::InvalidReference(
                "the tally is already published".into(),
            ));
        }
        Some((None,)) => {}
    }
    let position = load_position(&mut tx, position_id).await?;
    let (action, outcome) = match (position.state, decision) {
        (PositionState::Stage1Closed, PublishDecision::Elected { .. }) => {
            (PositionAction::Stage1WinnerRecorded, "elected")
        }
        (PositionState::Stage1Closed, PublishDecision::Top3Review) => {
            (PositionAction::RequireTop3Review, "top3_review")
        }
        (PositionState::Stage2Closed, PublishDecision::Elected { .. }) => {
            (PositionAction::WinnerRecorded, "elected")
        }
        _ => return Err(StoreError::PositionState),
    };
    sqlx::query(
        "UPDATE tallies SET published_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now'),
                publish_reason = ?
         WHERE position_session_id = ?",
    )
    .bind(reason)
    .bind(session_id)
    .execute(&mut *tx)
    .await?;
    set_state(&mut tx, position_id, position.state, action).await?;
    let mut detail =
        format!("session_id={session_id}; position_id={position_id}; outcome={outcome}");
    if let PublishDecision::Elected {
        nominee_id,
        reason: code,
    } = decision
    {
        let belongs: Option<(i64,)> =
            sqlx::query_as("SELECT id FROM nominees WHERE id = ? AND position_id = ?")
                .bind(nominee_id)
                .bind(position_id)
                .fetch_optional(&mut *tx)
                .await?;
        if belongs.is_none() {
            return Err(StoreError::InvalidReference(
                "the winner is not a nominee of this position".into(),
            ));
        }
        sqlx::query("UPDATE positions SET elected_nominee_id = ?, elected_reason = ? WHERE id = ?")
            .bind(nominee_id)
            .bind(code)
            .bind(position_id)
            .execute(&mut *tx)
            .await?;
        detail.push_str(&format!("; nominee_id={nominee_id}; rule={code}"));
    }
    detail.push_str(&format!("; reason={reason}"));
    append_audit_in_tx(&mut tx, "operator", "result_published", &detail).await?;
    tx.commit().await?;
    Ok(())
}

/// Stores the signed top-3 approval and moves the position to `s2_ready`, in
/// one transaction with one audit entry (M7.4). The rules that chose the list
/// ran in `election-core`; this checks the session, the published tally, the
/// position state and that every listed nominee belongs to the position.
async fn approve_top3(
    conn: &mut SqliteConnection,
    session_id: i64,
    approval: &ApprovalWrite,
) -> Result<(), StoreError> {
    let mut tx = conn.begin().await?;
    let row: Option<(i64, i64, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT position_id, stage, closed_at, voided_at FROM position_sessions WHERE id = ?",
    )
    .bind(session_id)
    .fetch_optional(&mut *tx)
    .await?;
    let position_id = match row {
        Some((position_id, 1, Some(_), None)) => position_id,
        _ => {
            return Err(StoreError::InvalidReference(
                "only a closed, unvoided stage 1 session can be approved".into(),
            ));
        }
    };
    let tally: Option<(Option<String>,)> =
        sqlx::query_as("SELECT published_at FROM tallies WHERE position_session_id = ?")
            .bind(session_id)
            .fetch_optional(&mut *tx)
            .await?;
    if !matches!(tally, Some((Some(_),))) {
        return Err(StoreError::InvalidReference(
            "the stage 1 tally is not published".into(),
        ));
    }
    let existing: Option<(i64,)> =
        sqlx::query_as("SELECT position_session_id FROM approvals WHERE position_session_id = ?")
            .bind(session_id)
            .fetch_optional(&mut *tx)
            .await?;
    if existing.is_some() {
        return Err(StoreError::InvalidReference(
            "the session is already approved".into(),
        ));
    }
    if approval.approved.is_empty() || approval.approved.len() > 3 || approval.reasons_missing() {
        return Err(StoreError::InvalidReference(
            "an approval lists 1 to 3 nominees and a reason for every disqualification".into(),
        ));
    }
    for nominee_id in approval
        .approved
        .iter()
        .chain(approval.disqualifications.iter().map(|(id, _)| id))
    {
        let belongs: Option<(i64,)> =
            sqlx::query_as("SELECT id FROM nominees WHERE id = ? AND position_id = ?")
                .bind(nominee_id)
                .bind(position_id)
                .fetch_optional(&mut *tx)
                .await?;
        if belongs.is_none() {
            return Err(StoreError::InvalidReference(
                "the approval names a nominee that is not on this position".into(),
            ));
        }
    }
    let position = load_position(&mut tx, position_id).await?;
    set_state(
        &mut tx,
        position_id,
        position.state,
        PositionAction::ApproveTop3,
    )
    .await?;
    let list = format!(
        "[{}]",
        approval
            .approved
            .iter()
            .map(i64::to_string)
            .collect::<Vec<_>>()
            .join(",")
    );
    sqlx::query(
        "INSERT INTO approvals (position_session_id, approved_list, tie_decisions, reasons, signature)
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(session_id)
    .bind(&list)
    .bind(approval.tie_break_reason.as_deref())
    .bind(&approval.signed_json)
    .bind(&approval.signature)
    .execute(&mut *tx)
    .await?;
    let mut detail = format!(
        "session_id={session_id}; position_id={position_id}; approved={}",
        list.trim_matches(['[', ']'])
    );
    for (nominee_id, reason) in &approval.disqualifications {
        detail.push_str(&format!("; disqualified={nominee_id} reason={reason}"));
    }
    if let Some(reason) = &approval.tie_break_reason {
        detail.push_str(&format!("; tie_break_reason={reason}"));
    }
    append_audit_in_tx(&mut tx, "operator", "top3_approved", &detail).await?;
    tx.commit().await?;
    Ok(())
}

/// Stores the signed first-place tie decision of a stage 2 session in one
/// transaction with one audit entry (M7.4). The rule that picked the winner ran
/// in `election-core`; this checks the session, the tally, the position state
/// and that every name is an approved candidate of the position.
async fn decide_tie(
    conn: &mut SqliteConnection,
    session_id: i64,
    decision: &TieDecisionWrite,
) -> Result<(), StoreError> {
    let mut tx = conn.begin().await?;
    let row: Option<(i64, i64, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT position_id, stage, closed_at, voided_at FROM position_sessions WHERE id = ?",
    )
    .bind(session_id)
    .fetch_optional(&mut *tx)
    .await?;
    let position_id = match row {
        Some((position_id, 2, Some(_), None)) => position_id,
        _ => {
            return Err(StoreError::InvalidReference(
                "only a closed, unvoided stage 2 session can have a tie decision".into(),
            ));
        }
    };
    let tally: Option<(Option<String>,)> =
        sqlx::query_as("SELECT published_at FROM tallies WHERE position_session_id = ?")
            .bind(session_id)
            .fetch_optional(&mut *tx)
            .await?;
    if !matches!(tally, Some((None,))) {
        return Err(StoreError::InvalidReference(
            "a tie decision needs a stage 2 tally that is not published yet".into(),
        ));
    }
    let existing: Option<(i64,)> =
        sqlx::query_as("SELECT position_session_id FROM approvals WHERE position_session_id = ?")
            .bind(session_id)
            .fetch_optional(&mut *tx)
            .await?;
    if existing.is_some() {
        return Err(StoreError::InvalidReference(
            "the tie is already decided".into(),
        ));
    }
    let reason = decision.reason.trim();
    if reason.is_empty() {
        return Err(StoreError::ReasonRequired);
    }
    let approved: Option<(String,)> = sqlx::query_as(
        "SELECT a.approved_list FROM approvals a
         JOIN position_sessions s ON s.id = a.position_session_id
         WHERE s.position_id = ? AND s.stage = 1 AND s.voided_at IS NULL
         ORDER BY s.id DESC LIMIT 1",
    )
    .bind(position_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((approved_list,)) = approved else {
        return Err(StoreError::InvalidReference(
            "the position has no signed top-3 approval".into(),
        ));
    };
    let approved_ids = crate::sessions::parse_id_list(&approved_list)?;
    if decision.tied.len() < 2
        || !decision.tied.contains(&decision.winner)
        || decision.tied.iter().any(|id| !approved_ids.contains(id))
    {
        return Err(StoreError::InvalidReference(
            "a tie decision names at least two approved candidates and a winner among them".into(),
        ));
    }
    let position = load_position(&mut tx, position_id).await?;
    if position.state != PositionState::Stage2Closed {
        return Err(StoreError::PositionState);
    }
    sqlx::query(
        "INSERT INTO approvals (position_session_id, approved_list, tie_decisions, reasons, signature)
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(session_id)
    .bind(&approved_list)
    .bind(format!("winner={}; reason={reason}", decision.winner))
    .bind(&decision.signed_json)
    .bind(&decision.signature)
    .execute(&mut *tx)
    .await?;
    let tied = decision
        .tied
        .iter()
        .map(i64::to_string)
        .collect::<Vec<_>>()
        .join(",");
    append_audit_in_tx(
        &mut tx,
        "operator",
        "tie_decided",
        &format!(
            "session_id={session_id}; position_id={position_id}; tied={tied}; \
             winner={}; reason={reason}",
            decision.winner
        ),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// The columns of an elected position that a vacancy reads.
#[derive(sqlx::FromRow)]
struct VacatedRow {
    election_id: i64,
    election_status: String,
    election_date: String,
    title: String,
    scope_kind: String,
    scope_district_id: Option<i64>,
    scope_section_id: Option<i64>,
    state: String,
    round: i64,
    sort_order: i64,
    elected_nominee_id: Option<i64>,
}

/// Reads `YYYY-MM-DD` as stored by the election and by SQLite's `date('now')`.
fn civil_date(text: &str) -> Result<CivilDate, StoreError> {
    let bad = || StoreError::InvalidReference("a stored date is not valid".into());
    let mut parts = text.splitn(3, '-');
    let year = parts.next().and_then(|v| v.parse().ok());
    let month = parts.next().and_then(|v| v.parse().ok());
    let day = parts.next().and_then(|v| v.parse().ok());
    match (year, month, day) {
        (Some(y), Some(m), Some(d)) => CivilDate::new(y, m, d).ok_or_else(bad),
        _ => Err(bad()),
    }
}

/// Vacates an elected position and creates its linked next round (M7.4,
/// decision 12), in one transaction with one audit entry.
///
/// The rule lives in `election_core::rules::create_vacancy`: only an elected
/// position, a typed reason, the next round number, the round suffix of the
/// title and who is excluded. This copies what the rule leaves to the store:
/// the department, scope, nominee rules and stage lengths as stored, `R` as it
/// was fixed at opening (never recomputed), and the nominee list in id order
/// without the previous holder unless the operator allows them. The original
/// keeps its result and becomes `vacated`. The new position is `ready`, or
/// `draft` when no nominee is left to copy, so the operator can add some.
async fn vacate(
    conn: &mut SqliteConnection,
    position_id: i64,
    reason: &str,
    allow_previous_holder: bool,
) -> Result<i64, StoreError> {
    let reason = required_reason(reason)?;
    let mut tx = conn.begin().await?;
    let row: Option<VacatedRow> = sqlx::query_as(
        "SELECT p.election_id, e.status AS election_status, e.date AS election_date,
                p.title, p.scope_kind, p.scope_district_id,
                p.scope_section_id, p.state, p.round, p.sort_order, p.elected_nominee_id
         FROM positions p JOIN elections e ON e.id = p.election_id
         WHERE p.id = ?",
    )
    .bind(position_id)
    .fetch_optional(&mut *tx)
    .await?;
    let row = row.ok_or(StoreError::PositionState)?;
    if row.election_status != "open" {
        return Err(StoreError::ElectionNotOpen);
    }
    let state = PositionState::parse(&row.state).ok_or(StoreError::PositionState)?;
    if state != PositionState::Elected {
        return Err(StoreError::PositionState);
    }
    let holder = row.elected_nominee_id.ok_or_else(|| {
        StoreError::InvalidReference("the position has no recorded winner".into())
    })?;
    let id_of = |value: i64| {
        u64::try_from(value)
            .map_err(|_| StoreError::InvalidReference("a stored id is invalid".into()))
    };
    let original = CorePosition {
        id: PositionId(id_of(position_id)?),
        title: row.title.clone(),
        scope: super::to_core_scope(&row.scope_kind, row.scope_district_id, row.scope_section_id)?,
        election_date: civil_date(&row.election_date)?,
        // The rule columns are copied as stored below, so the defaults here
        // only stand in for them.
        nominee_rules: NomineeRules::default(),
        round: u32::try_from(row.round)
            .map_err(|_| StoreError::InvalidReference("a stored round is invalid".into()))?,
        vacated_from: None,
        excluded_previous_holder: None,
    };
    let (today,): (String,) = sqlx::query_as("SELECT date('now')")
        .fetch_one(&mut *tx)
        .await?;
    // The real id is assigned by the insert below; 0 is never a stored id.
    let vacancy = create_vacancy(
        &original,
        state,
        election_core::domain::NomineeId(id_of(holder)?),
        civil_date(&today)?,
        reason,
        PositionId(0),
        allow_previous_holder,
    )
    .map_err(|error| match error {
        VacancyError::PositionNotElected => StoreError::PositionState,
        VacancyError::MissingReason => StoreError::ReasonRequired,
        other => StoreError::InvalidReference(other.to_string()),
    })?;
    let excluded = vacancy.replacement.excluded_previous_holder.map(|_| holder);
    let (copyable,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM nominees WHERE position_id = ?1 AND (?2 IS NULL OR id <> ?2)",
    )
    .bind(position_id)
    .bind(excluded)
    .fetch_one(&mut *tx)
    .await?;
    let new_state = if copyable > 0 { "ready" } else { "draft" };
    let round = i64::from(vacancy.replacement.round);
    // The new round sits right after the one it replaces on the console.
    sqlx::query(
        "UPDATE positions SET sort_order = sort_order + 1 WHERE election_id = ? AND sort_order > ?",
    )
    .bind(row.election_id)
    .bind(row.sort_order)
    .execute(&mut *tx)
    .await?;
    let (replacement_id,): (i64,) = sqlx::query_as(
        "INSERT INTO positions (
            election_id, title, sort_order,
            scope_kind, scope_district_id, scope_section_id,
            min_license_rank, min_age, max_age, sex_rule,
            s1_seconds, s2_seconds, state, registered_count,
            vacated_from_id, round
         )
         SELECT election_id, ?, ?,
                scope_kind, scope_district_id, scope_section_id,
                min_license_rank, min_age, max_age, sex_rule,
                s1_seconds, s2_seconds, ?, registered_count,
                id, ?
         FROM positions WHERE id = ?
         RETURNING id",
    )
    .bind(&vacancy.replacement.title)
    .bind(row.sort_order + 1)
    .bind(new_state)
    .bind(round)
    .bind(position_id)
    .fetch_one(&mut *tx)
    .await?;
    let copied = sqlx::query(
        "INSERT INTO nominees (
            position_id, voter_id, display_name, outside_person,
            qualified, qualification_reason, exception_reason
         )
         SELECT ?1, voter_id, display_name, outside_person,
                qualified, qualification_reason, exception_reason
         FROM nominees WHERE position_id = ?2 AND (?3 IS NULL OR id <> ?3)
         ORDER BY id",
    )
    .bind(replacement_id)
    .bind(position_id)
    .bind(excluded)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    sqlx::query(
        "INSERT INTO vacancies (position_id, holder_nominee_id, reason, created_at)
         VALUES (?, ?, ?, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))",
    )
    .bind(position_id)
    .bind(holder)
    .bind(&vacancy.reason)
    .execute(&mut *tx)
    .await?;
    set_state(&mut tx, position_id, state, PositionAction::Vacate).await?;
    append_audit_in_tx(
        &mut tx,
        "operator",
        "position_vacated",
        &format!(
            "position_id={position_id}; replacement_id={replacement_id}; \
             holder_nominee_id={holder}; round={round}; \
             previous_holder_excluded={}; nominees_copied={copied}; state={new_state}; \
             reason={}",
            excluded.is_some(),
            vacancy.reason
        ),
    )
    .await?;
    tx.commit().await?;
    Ok(replacement_id)
}
