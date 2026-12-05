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
use roll::{ReferenceData, Voter};
use writer::WriterHandle;

/// File name of the main database inside the data directory.
pub const MAIN_DB: &str = "main.db";
/// File name of the ballots database inside the data directory.
pub const BALLOTS_DB: &str = "ballots.db";

/// Scope selected for an election event.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ElectionScope {
    National,
    District(String),
    Section { district: String, section: String },
}

/// Operator-facing summary of an election event.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ElectionSummary {
    pub id: i64,
    pub name: String,
    pub date: String,
    pub scope: String,
    pub status: String,
}

const READ_POOL_SIZE: u32 = 4;
pub(crate) type StoredVoter = (
    String,
    Option<String>,
    String,
    String,
    String,
    String,
    String,
    String,
    Option<String>,
);
type StoredElection = (
    i64,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    String,
);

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

    /// Create a draft event with a scope validated against managed geography.
    pub async fn create_election(
        &self,
        name: &str,
        date: &str,
        scope: ElectionScope,
    ) -> Result<i64, StoreError> {
        self.writer.create_election(name, date, scope).await
    }

    /// List events in creation order for the operator setup page.
    pub async fn elections(&self) -> Result<Vec<ElectionSummary>, StoreError> {
        let rows: Vec<StoredElection> =
            sqlx::query_as("SELECT e.id, e.name, e.date, e.scope_kind, d.name, s.name, e.status FROM elections e LEFT JOIN districts d ON d.id=e.scope_district_id LEFT JOIN sections s ON s.id=e.scope_section_id ORDER BY e.id")
                .fetch_all(&self.main_read).await?;
        Ok(rows
            .into_iter()
            .map(|(id, name, date, kind, district, section, status)| {
                let scope = match (kind.as_str(), district, section) {
                    ("district", Some(d), _) => format!("District: {d}"),
                    ("section", Some(d), Some(s)) => format!("Section: {d} / {s}"),
                    _ => "National".to_owned(),
                };
                ElectionSummary {
                    id,
                    name,
                    date,
                    scope,
                    status,
                }
            })
            .collect())
    }

    /// Creates the one operator account. The password hash is an Argon2id PHC
    /// string and the TOTP secret is stored as raw bytes. The account and its
    /// audit entry commit together.
    ///
    /// # Errors
    ///
    /// [`StoreError::OperatorExists`] when an operator is already stored.
    pub async fn create_operator(
        &self,
        username: &str,
        password_hash: &str,
        totp_secret: &[u8],
    ) -> Result<i64, StoreError> {
        self.writer
            .create_operator(username, password_hash, totp_secret)
            .await
    }

    /// Move a draft event into registration. Opening remains the roll-freeze operation.
    pub async fn start_registration(&self, election_id: i64) -> Result<(), StoreError> {
        self.writer.start_registration(election_id).await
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

    /// Atomically inserts or updates a batch of roll rows for a draft election.
    /// New district and section names are created only after explicit confirmation.
    pub async fn commit_roll(
        &self,
        election_id: i64,
        rows: Vec<Voter>,
        update_matches: bool,
        confirm_new_references: bool,
    ) -> Result<(usize, usize), StoreError> {
        self.writer
            .commit_roll(election_id, rows, update_matches, confirm_new_references)
            .await
    }

    /// Add one voter through the same atomic path used by import. Existing
    /// license numbers are rejected so the reception form cannot overwrite by accident.
    pub async fn add_roll_voter(&self, election_id: i64, voter: Voter) -> Result<(), StoreError> {
        self.writer
            .commit_roll(election_id, vec![voter], false, false)
            .await?;
        Ok(())
    }

    /// Read the current roll as human-readable records for preview and export.
    pub async fn roll_voters(&self, election_id: i64) -> Result<Vec<Voter>, StoreError> {
        let rows: Vec<StoredVoter> =
            sqlx::query_as("SELECT v.first_name, v.middle_name, v.last_name, v.license_number, v.birth_date, v.sex, d.name, s.name, l.name FROM voters v JOIN districts d ON d.id=v.district_id JOIN sections s ON s.id=v.section_id LEFT JOIN license_levels l ON l.id=v.license_level_id WHERE v.election_id=? ORDER BY lower(v.last_name), lower(v.first_name), v.license_number")
                .bind(election_id).fetch_all(&self.main_read).await?;
        Ok(rows
            .into_iter()
            .map(|row| Voter {
                first_name: row.0,
                middle_name: row.1,
                last_name: row.2,
                license_number: row.3,
                birth_date: row.4,
                sex: row.5,
                district: row.6,
                section: row.7,
                license_level: row.8,
            })
            .collect())
    }

    /// Read the reference names used by shared import and reception validation.
    pub async fn roll_reference_data(&self) -> Result<ReferenceData, StoreError> {
        let districts: Vec<(String,)> = sqlx::query_as("SELECT name FROM districts ORDER BY name")
            .fetch_all(&self.main_read)
            .await?;
        let sections: Vec<(String, String)> = sqlx::query_as(
            "SELECT d.name, s.name FROM sections s JOIN districts d ON d.id=s.district_id ORDER BY d.name, s.name")
            .fetch_all(&self.main_read).await?;
        let levels: Vec<(String,)> =
            sqlx::query_as("SELECT name FROM license_levels ORDER BY rank")
                .fetch_all(&self.main_read)
                .await?;
        Ok(ReferenceData {
            districts: districts.into_iter().map(|r| r.0).collect(),
            sections,
            license_levels: levels.into_iter().map(|r| r.0).collect(),
        })
    }

    /// Freeze a draft election's roll and atomically store its canonical hash.
    pub async fn freeze_roll(&self, election_id: i64) -> Result<String, StoreError> {
        self.writer.freeze_roll(election_id).await
    }

    /// Remove a license level only when no voter or position refers to its rank.
    pub async fn remove_license_level(&self, name: &str) -> Result<(), StoreError> {
        self.writer.remove_license_level(name).await
    }

    /// Create managed district, section and license-level entries.
    pub async fn create_district(&self, name: &str) -> Result<(), StoreError> {
        self.writer.create_district(name).await
    }
    pub async fn create_section(&self, district: &str, name: &str) -> Result<(), StoreError> {
        self.writer.create_section(district, name).await
    }
    pub async fn create_license_level(&self, name: &str) -> Result<(), StoreError> {
        self.writer.create_license_level(name).await
    }
    pub async fn rename_district(&self, old_name: &str, new_name: &str) -> Result<(), StoreError> {
        self.writer.rename_district(old_name, new_name).await
    }
    pub async fn rename_section(
        &self,
        district: &str,
        old_name: &str,
        new_name: &str,
    ) -> Result<(), StoreError> {
        self.writer
            .rename_section(district, old_name, new_name)
            .await
    }
    pub async fn rename_license_level(
        &self,
        old_name: &str,
        new_name: &str,
    ) -> Result<(), StoreError> {
        self.writer.rename_license_level(old_name, new_name).await
    }
    pub async fn reorder_license_levels(&self, names: Vec<String>) -> Result<(), StoreError> {
        self.writer.reorder_license_levels(names).await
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
