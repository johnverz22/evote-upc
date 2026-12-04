//! The single writer task. Handlers send typed commands and await a reply; they
//! never hold a write connection or open a transaction themselves.

use election_core::audit::{self, AuditRecord, GENESIS_HASH};
use sqlx::{Connection, SqliteConnection};
use tokio::sync::{mpsc, oneshot};

use crate::StoreError;

const QUEUE_CAPACITY: usize = 256;

enum Command {
    AppendAudit {
        actor: String,
        action: String,
        detail: String,
        reply: oneshot::Sender<Result<AuditRecord, StoreError>>,
    },
}

#[derive(Clone)]
pub(crate) struct WriterHandle {
    tx: mpsc::Sender<Command>,
}

impl WriterHandle {
    /// Starts the writer task, which owns `conn` until every handle is dropped.
    pub(crate) fn spawn(conn: SqliteConnection) -> Self {
        let (tx, rx) = mpsc::channel(QUEUE_CAPACITY);
        tokio::spawn(run(conn, rx));
        Self { tx }
    }

    pub(crate) async fn append_audit(
        &self,
        actor: &str,
        action: &str,
        detail: &str,
    ) -> Result<AuditRecord, StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .try_send(Command::AppendAudit {
                actor: actor.to_owned(),
                action: action.to_owned(),
                detail: detail.to_owned(),
                reply,
            })
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => StoreError::Busy,
                mpsc::error::TrySendError::Closed(_) => StoreError::WriterStopped,
            })?;
        response.await.map_err(|_| StoreError::WriterStopped)?
    }
}

async fn run(mut conn: SqliteConnection, mut rx: mpsc::Receiver<Command>) {
    while let Some(command) = rx.recv().await {
        match command {
            Command::AppendAudit {
                actor,
                action,
                detail,
                reply,
            } => {
                let result = append_audit(&mut conn, &actor, &action, &detail).await;
                // The caller may have gone away; the write has already happened.
                let _ = reply.send(result);
            }
        }
    }
}

async fn append_audit(
    conn: &mut SqliteConnection,
    actor: &str,
    action: &str,
    detail: &str,
) -> Result<AuditRecord, StoreError> {
    let mut tx = conn.begin().await?;
    let prev_hash: Option<(String,)> =
        sqlx::query_as("SELECT hash FROM audit_log ORDER BY id DESC LIMIT 1")
            .fetch_optional(&mut *tx)
            .await?;
    let prev_hash = prev_hash.map_or_else(|| GENESIS_HASH.to_owned(), |(hash,)| hash);
    // The time comes from SQLite inside the same transaction, so entries are
    // stamped in chain order with one clock.
    let (at,): (String,) = sqlx::query_as("SELECT strftime('%Y-%m-%dT%H:%M:%fZ', 'now')")
        .fetch_one(&mut *tx)
        .await?;
    let hash = audit::entry_hash(&prev_hash, &at, actor, action, detail);
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO audit_log (at, actor, action, detail, prev_hash, hash) VALUES (?, ?, ?, ?, ?, ?) RETURNING id",
    )
    .bind(&at)
    .bind(actor)
    .bind(action)
    .bind(detail)
    .bind(&prev_hash)
    .bind(&hash)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(AuditRecord {
        id,
        at,
        actor: actor.to_owned(),
        action: action.to_owned(),
        detail: detail.to_owned(),
        prev_hash,
        hash,
    })
}
