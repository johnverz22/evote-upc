//! SQLite access, migrations, the single writer task and the ballot spool.
//!
//! See `docs/software-plan.md` sections 8 and 9. Starts in milestone M0.
//!
//! Two databases, `main.db` and `ballots.db`, never reference each other. Every
//! write goes through one writer task that owns the write connection; reads use a
//! separate read-only pool. Migrations are embedded in the binary.

mod error;
mod writer;

use std::path::Path;

use election_core::audit::{self, AuditRecord};
use sqlx::{
    ConnectOptions, Connection, SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous},
};

pub use error::StoreError;
use writer::WriterHandle;

/// File name of the main database inside the data directory.
pub const MAIN_DB: &str = "main.db";
/// File name of the ballots database inside the data directory.
pub const BALLOTS_DB: &str = "ballots.db";

const READ_POOL_SIZE: u32 = 4;

/// Handle to the databases. Cheap to clone.
#[derive(Clone)]
pub struct Store {
    main_read: SqlitePool,
    writer: WriterHandle,
}

impl Store {
    /// Opens (creating if needed) both databases in `data_dir` and applies migrations.
    ///
    /// # Errors
    ///
    /// Fails if the directory cannot be created or a database cannot be opened
    /// or migrated.
    pub async fn open(data_dir: &Path) -> Result<Self, StoreError> {
        std::fs::create_dir_all(data_dir)?;

        let main_options = options(&data_dir.join(MAIN_DB), true);
        let mut main_conn = main_options.connect().await?;
        sqlx::migrate!("./migrations/main")
            .run(&mut main_conn)
            .await?;

        // ballots.db is only migrated here; ballot writes arrive in milestone M6.
        let mut ballots_conn = options(&data_dir.join(BALLOTS_DB), false).connect().await?;
        sqlx::migrate!("./migrations/ballots")
            .run(&mut ballots_conn)
            .await?;
        ballots_conn.close().await?;

        let main_read = SqlitePoolOptions::new()
            .max_connections(READ_POOL_SIZE)
            .connect_with(main_options.read_only(true))
            .await?;

        Ok(Self {
            main_read,
            writer: WriterHandle::spawn(main_conn),
        })
    }

    /// Appends an entry to the audit log and returns it as stored.
    ///
    /// # Errors
    ///
    /// [`StoreError::Busy`] when the writer queue is full, otherwise a database error.
    pub async fn append_audit(
        &self,
        actor: &str,
        action: &str,
        detail: &str,
    ) -> Result<AuditRecord, StoreError> {
        self.writer.append_audit(actor, action, detail).await
    }

    /// Reads the whole audit log in id order.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn audit_entries(&self) -> Result<Vec<AuditRecord>, StoreError> {
        let rows: Vec<(i64, String, String, String, String, String, String)> = sqlx::query_as(
            "SELECT id, at, actor, action, detail, prev_hash, hash FROM audit_log ORDER BY id",
        )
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

    /// Verifies the audit hash chain and returns how many entries were checked.
    ///
    /// # Errors
    ///
    /// [`StoreError::AuditChain`] if the chain is broken, otherwise a database error.
    pub async fn verify_audit_chain(&self) -> Result<usize, StoreError> {
        let entries = self.audit_entries().await?;
        audit::verify_chain(&entries)?;
        Ok(entries.len())
    }
}

/// Connection options shared by all connections: WAL, full fsync, and foreign
/// keys where the database has any.
fn options(path: &Path, foreign_keys: bool) -> SqliteConnectOptions {
    SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Full)
        .foreign_keys(foreign_keys)
        .disable_statement_logging()
}

#[cfg(test)]
mod tests;
