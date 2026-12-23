//! SQLite access, migrations, the single writer task and the ballot spool.
//!
//! See `docs/software-plan.md` sections 8 and 9. Starts in milestone M0.
//!
//! Two databases, `main.db` and `ballots.db`, never reference each other. Every
//! write goes through one writer task that owns the write connection; reads use a
//! separate read-only pool. Migrations are embedded in the binary.

mod error;
mod sessions;
mod spool;
mod writer;

use std::path::{Path, PathBuf};

use election_core::audit::{self, AuditRecord};
use sqlx::{
    ConnectOptions, SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous},
};

pub use error::StoreError;
use roll::{ReferenceData, Voter};
pub use sessions::{
    ApprovalWrite, CloseTrigger, EvidenceFacts, PrintFacts, PrintPositionFacts, PrintVacancy,
    PublishCheck, PublishDecision, PublishResult, PublishedBallots, PublishedResult,
    R5_NOTE_MAX_CHARS, ReconciliationReport, SealedBallot, SealedSession, SessionFacts,
    SessionRecord, SpoolState, StartedSession, StartupReport, StoredApproval, StoredTally,
    StoredTieDecision, TallyOverviewRow, TallyWrite, TieDecisionWrite, VacancyRecord,
};
pub use spool::{DiskSpool, SpoolBatch, SpoolFiles};
use writer::{WriteOnceKey, WriterHandle};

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
    pub has_public_key: bool,
}

/// Counts behind the setup wizard's step completion for one election, read
/// in a single query for the elections list's next-step column.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SetupProgress {
    pub election_id: i64,
    pub positions: u64,
    pub voters: u64,
    pub enrolled: u64,
}

/// Stored operator credentials.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OperatorRecord {
    pub id: i64,
    pub username: String,
    pub password_hash: String,
}

/// One ballot submitted by an eligible voter, as the writer receives it
/// (M6.4). The inclusion hash and the sealed payload go to the spool; only the
/// voter and session go to `participation`. The two are never stored together.
pub struct SubmitItem {
    pub voter_id: i64,
    pub position_session_id: i64,
    pub inclusion_hash: [u8; 32],
    pub sealed_payload: [u8; election_core::ballot::SEALED_LEN],
    /// Asked once, when the group starts: false means the grace has ended or
    /// the session was voided, so nothing is spooled and no receipt is issued
    /// (M6 decision 7). The server moves its `SubmitPermit` in here, so the
    /// permit is held until the writer is done with the item.
    pub may_commit: Box<dyn Fn() -> bool + Send + Sync>,
}

/// What became of a [`SubmitItem`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SubmitOutcome {
    /// Spooled and recorded, both durable. The stamp is the receipt's.
    Receipt { receipt_stamp: String },
    /// The voter already has a participation row for this session, but the
    /// supplied inclusion hash is not one of its existing session ballots.
    AlreadyVoted,
    /// The permit no longer allowed a commit; nothing was spooled.
    Closed,
    /// The code is already a counted or spooled ballot of this session, the
    /// voter has no participation row, and no unreceipted ballot is left for
    /// them to claim (`D = 0`, plan 9.2 retry rule 4). Nothing was written.
    CodeRefused,
}

impl std::fmt::Debug for SubmitItem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print the ballot or the voter.
        f.debug_struct("SubmitItem").finish_non_exhaustive()
    }
}

/// One voter taking part in one position session, as the submit path hands it
/// to the writer (M6.4). Carries no ballot data and no time.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ParticipationEntry {
    pub voter_id: i64,
    pub position_session_id: i64,
}

/// The audit chain status for the viewer banner (M7.6-A).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AuditStatus {
    /// The whole chain verifies; `entries` checked, `head_hash` is the newest.
    Verified { entries: u64, head_hash: String },
    /// Verification failed at the first bad entry.
    Broken { first_bad_id: i64 },
}

/// The result for one [`ParticipationEntry`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParticipationOutcome {
    /// The receipt stamp, the same every time for the same voter and session.
    pub receipt_stamp: String,
    /// False when the voter already had a row, so a retry gets the same stamp
    /// and nothing new is written (M6 decision 8, rule 2).
    pub newly_recorded: bool,
}

/// How many participation rows and ballots a session has: counts only, never a
/// voter and never a ballot (plan 9.2).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BallotTotals {
    /// `P`: participation rows.
    pub participation: i64,
    /// `B`: ballots in `ballots.db` plus spooled ballots not yet moved there.
    pub ballots: i64,
}

impl BallotTotals {
    /// `D = B - P`: ballots whose voter never got a receipt. Above zero at close
    /// it fails reconciliation R1.
    #[must_use]
    pub const fn unreceipted(&self) -> i64 {
        self.ballots - self.participation
    }
}

/// What replay did for one session at start-up (M6 decision 15). Counts only.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReplayedSession {
    pub position_session_id: i64,
    /// Spool records inserted into `ballots.db`.
    pub moved: usize,
    /// Spool records already in `ballots.db`, dropped.
    pub dropped: usize,
    /// `P` and `B` after the replay; `D` is [`BallotTotals::unreceipted`].
    pub totals: BallotTotals,
}

/// Operator-configurable defaults stored in `settings`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AdminSettings {
    pub s1_default_seconds: i64,
    pub s2_default_seconds: i64,
    pub approve_enrollments: bool,
}

/// A roll voter record with its database ID and election ID.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VoterRecord {
    pub id: i64,
    pub election_id: i64,
    pub voter: Voter,
}

/// A staged field correction collected during enrollment before the PIN commit.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StagedCorrection {
    pub field: String,
    pub old_value: Option<String>,
    pub new_value: Option<String>,
}

/// A stored voter device credential record.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeviceRecord {
    pub id: i64,
    pub election_id: i64,
    pub voter_id: i64,
    pub token_hash: String,
    pub pin_hash: String,
    pub failed_attempts: i64,
    pub locked_at: Option<String>,
    pub enrolled_at: String,
    pub status: String,
    pub revoked_reason: Option<String>,
    pub label: String,
}

/// Outcome of recording a PIN verification attempt on a device.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PinAttemptResult {
    Unlocked,
    WrongPin { failed_attempts: i64, locked: bool },
}

/// One row in the operator's enrollment list.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EnrollmentListRow {
    pub device_id: i64,
    pub voter_id: i64,
    pub voter_name: String,
    pub section: String,
    pub enrolled_at: String,
    pub label: String,
    pub status: String,
    pub failed_attempts: i64,
    pub locked_at: Option<String>,
    pub revoked_reason: Option<String>,
}

/// Summary and rows for `/operator/elections/{id}/enrollments`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EnrollmentListSummary {
    pub enrolled_count: usize,
    pub roll_count: usize,
    pub rows: Vec<EnrollmentListRow>,
}

/// A voter-reported roll correction in the operator queue.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CorrectionRecord {
    pub id: i64,
    pub voter_id: i64,
    pub election_id: i64,
    pub election_status: String,
    pub voter_name: String,
    pub field: String,
    pub old_value: Option<String>,
    pub new_value: Option<String>,
    pub status: String,
    pub decided_at: Option<String>,
    pub high_risk: bool,
    pub post_opening_r_warning: bool,
}

/// Input for creating or editing a position.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PositionInput {
    pub title: String,
    pub scope: ElectionScope,
    pub min_license_rank: Option<i64>,
    pub min_age: Option<i64>,
    pub max_age: Option<i64>,
    pub sex_rule: String,
    pub s1_seconds: i64,
    pub s2_seconds: i64,
}

/// Everything the launch step needs in one read: the counts behind the readiness
/// checklist and the inputs of the session plan. The page only renders it.
#[derive(Clone, Debug)]
pub struct LaunchData {
    /// The election's status (`draft`, `registration`, `open`, ...).
    pub status: String,
    pub roll_voters: u64,
    /// Voters with an active device.
    pub enrolled_voters: u64,
    /// Devices waiting for operator approval.
    pub pending_approvals: u64,
    pub has_public_key: bool,
    pub has_signing_key: bool,
    pub has_backup_recipient: bool,
    /// Positions in running order.
    pub positions: Vec<election_core::setup::PlanPosition>,
    /// Voters with an active device, with the attributes scope matching needs.
    pub enrolled_attributes: Vec<election_core::domain::VoterAttributes>,
    pub geography: election_core::domain::Geography,
    /// The one duration, in seconds, when every position has the same stage 1 and
    /// stage 2 duration; `None` when they differ or there are no positions.
    pub common_stage_seconds: Option<u32>,
}

impl LaunchData {
    /// The readiness input. The start-up checks come from the server, not the store.
    #[must_use]
    pub fn readiness(&self, startup_checks_ok: bool) -> election_core::setup::ReadinessInput {
        election_core::setup::ReadinessInput {
            position_count: u64::try_from(self.positions.len()).unwrap_or(u64::MAX),
            roll_voters: self.roll_voters,
            enrolled_voters: self.enrolled_voters,
            pending_approvals: self.pending_approvals,
            has_public_key: self.has_public_key,
            has_signing_key: self.has_signing_key,
            has_backup_recipient: self.has_backup_recipient,
            startup_checks_ok,
        }
    }

    /// The items that still block opening, in checklist order.
    #[must_use]
    pub fn missing_items(&self, startup_checks_ok: bool) -> Vec<election_core::setup::MissingItem> {
        election_core::setup::missing_items(&self.readiness(startup_checks_ok))
    }

    /// The session plan for one uniform duration.
    ///
    /// # Errors
    ///
    /// [`election_core::setup::PlanError::DurationOutOfRange`] outside 10 to 3600 seconds.
    pub fn plan(
        &self,
        stage_seconds: u32,
    ) -> Result<Vec<election_core::setup::PlannedSession>, election_core::setup::PlanError> {
        election_core::setup::plan_sessions(
            &self.positions,
            &self.enrolled_attributes,
            &self.geography,
            stage_seconds,
        )
    }
}

/// A stored position for an election.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PositionRecord {
    pub id: i64,
    pub election_id: i64,
    pub title: String,
    pub sort_order: i64,
    pub scope_kind: String,
    pub scope_district: Option<String>,
    pub scope_section: Option<String>,
    pub scope_label: String,
    pub min_license_rank: Option<i64>,
    pub min_age: Option<i64>,
    pub max_age: Option<i64>,
    pub sex_rule: String,
    pub s1_seconds: i64,
    pub s2_seconds: i64,
    pub state: String,
    pub registered_count: Option<i64>,
    pub has_session: bool,
    pub nominee_count: i64,
    pub is_unopposed: bool,
}

/// A nominee for a position.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NomineeRecord {
    pub id: i64,
    pub position_id: i64,
    pub voter_id: Option<i64>,
    pub display_name: String,
    pub outside_person: bool,
    pub qualified: bool,
    pub qualification_reason: Option<String>,
    pub exception_reason: Option<String>,
    /// Picked automatically from the roll at a setup save; the operator can
    /// still remove it, which records an opt-out.
    pub auto: bool,
}

/// Public ballot metadata needed to seal a vote in the browser.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BallotPageInfo {
    pub election_public_key: Vec<u8>,
    pub position: PositionRecord,
    pub nominees: Vec<NomineeRecord>,
}

/// A roll voter within a position's scope, with their M1.4 qualification status.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EligibleRollVoter {
    pub id: i64,
    pub display_name: String,
    pub license_number: String,
    pub qualified: bool,
    pub qualification_reason: Option<String>,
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

/// Handle to the databases. Cheap to clone.
#[derive(Clone)]
pub struct Store {
    data_dir: PathBuf,
    main_read: SqlitePool,
    ballots_read: SqlitePool,
    writer: WriterHandle,
}

/// The two database files a snapshot wrote (M7.7-B).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SnapshotFiles {
    /// `dir/main.db`
    pub main_path: PathBuf,
    /// `dir/ballots.db`
    pub ballots_path: PathBuf,
}

impl Store {
    /// Opens (creating if needed) both databases in `data_dir` and applies migrations.
    ///
    /// # Errors
    ///
    /// Fails if the directory cannot be created or a database cannot be opened
    /// or migrated.
    pub async fn open(data_dir: &Path) -> Result<Self, StoreError> {
        Self::open_with_spool(data_dir, Box::new(DiskSpool::new(data_dir.join("spool")))).await
    }

    /// Like [`Store::open`] with the spool supplied by the caller. Tests use it
    /// to make the disk fail; production uses [`DiskSpool`].
    ///
    /// # Errors
    ///
    /// As [`Store::open`].
    pub async fn open_with_spool(
        data_dir: &Path,
        spool: Box<dyn SpoolFiles>,
    ) -> Result<Self, StoreError> {
        Self::open_with_spool_seeded(data_dir, spool, None).await
    }

    /// Like [`Store::open_with_spool`] with the batch shuffle driven by a fixed
    /// seed instead of the operating system. A test hook only: it makes the
    /// shuffled order repeatable so a test can show it differs from submit
    /// order. Production passes no seed (M6 decision 10).
    ///
    /// # Errors
    ///
    /// As [`Store::open`].
    pub async fn open_with_spool_seeded(
        data_dir: &Path,
        spool: Box<dyn SpoolFiles>,
        shuffle_seed: Option<u64>,
    ) -> Result<Self, StoreError> {
        std::fs::create_dir_all(data_dir)?;

        let main_options = options(&data_dir.join(MAIN_DB), true);
        let mut main_conn = main_options.connect().await?;
        sqlx::migrate!("./migrations/main")
            .run(&mut main_conn)
            .await?;

        // ballots.db is migrated here. The writer task keeps this connection and
        // is its only writer; the read pool below only counts.
        let ballots_options = options(&data_dir.join(BALLOTS_DB), false);
        let mut ballots_conn = ballots_options.connect().await?;
        sqlx::migrate!("./migrations/ballots")
            .run(&mut ballots_conn)
            .await?;

        let main_read = SqlitePoolOptions::new()
            .max_connections(READ_POOL_SIZE)
            .connect_with(main_options.read_only(true))
            .await?;

        // Read-only, for counts. It never joins `main.db` and holds no voter data.
        let ballots_read = SqlitePoolOptions::new()
            .max_connections(2)
            .connect_with(ballots_options.read_only(true))
            .await?;

        Ok(Self {
            data_dir: data_dir.to_path_buf(),
            main_read,
            ballots_read,
            writer: WriterHandle::spawn(main_conn, ballots_conn, spool, shuffle_seed),
        })
    }

    /// Writes consistent copies of both databases into `dir` with
    /// `VACUUM INTO` (M7.7-B). `dir` must be empty or not exist; the result
    /// holds exactly `main.db` and `ballots.db`, never a `-wal` or `-shm`.
    ///
    /// # Errors
    ///
    /// [`StoreError::BackupRefused`] with `unfinished_session` while a
    /// session is open or suspended, or `target_not_empty` when `dir` holds
    /// anything; otherwise a database or filesystem error.
    pub async fn snapshot_to(&self, dir: &Path) -> Result<SnapshotFiles, StoreError> {
        if self.unfinished_session().await?.is_some() {
            return Err(StoreError::BackupRefused("unfinished_session"));
        }
        if dir.exists() {
            if std::fs::read_dir(dir)?.next().is_some() {
                return Err(StoreError::BackupRefused("target_not_empty"));
            }
        } else {
            std::fs::create_dir_all(dir)?;
        }
        let main_path = dir.join(MAIN_DB);
        let ballots_path = dir.join(BALLOTS_DB);
        self.vacuum_into(MAIN_DB, true, &self.main_read, &main_path)
            .await?;
        self.vacuum_into(BALLOTS_DB, false, &self.ballots_read, &ballots_path)
            .await?;
        for side in ["-wal", "-shm"] {
            for path in [&main_path, &ballots_path] {
                let mut sidecar = path.clone().into_os_string();
                sidecar.push(side);
                if Path::new(&sidecar).exists() {
                    return Err(StoreError::BackupRefused("sidecar_file"));
                }
            }
        }
        Ok(SnapshotFiles {
            main_path,
            ballots_path,
        })
    }

    /// `VACUUM INTO` one database. Tries the read pool first — the command
    /// does not modify the source — and falls back to a short-lived
    /// connection with the same options when the pool refuses it.
    async fn vacuum_into(
        &self,
        name: &str,
        foreign_keys: bool,
        pool: &SqlitePool,
        target: &Path,
    ) -> Result<(), StoreError> {
        let target_text = target.to_string_lossy().into_owned();
        let mut conn = pool.acquire().await?;
        if sqlx::query("VACUUM INTO ?")
            .bind(&target_text)
            .execute(&mut *conn)
            .await
            .is_ok()
        {
            return Ok(());
        }
        drop(conn);
        let mut dedicated = options(&self.data_dir.join(name), foreign_keys)
            .connect()
            .await?;
        sqlx::query("VACUUM INTO ?")
            .bind(&target_text)
            .execute(&mut dedicated)
            .await?;
        Ok(())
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

    /// Records one export audit entry (M7.6-C): `evidence_exported` or
    /// `audit_exported`. `detail` names the session or the chain head; it
    /// never carries exported content.
    ///
    /// # Errors
    ///
    /// [`StoreError::InvalidReference`] for any other kind; otherwise a
    /// database error.
    pub async fn record_export(
        &self,
        actor: &str,
        kind: &str,
        detail: &str,
    ) -> Result<(), StoreError> {
        if !matches!(kind, "evidence_exported" | "audit_exported") {
            return Err(StoreError::InvalidReference(format!(
                "unknown export kind {kind}"
            )));
        }
        self.writer.append_audit(actor, kind, detail).await?;
        Ok(())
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

    /// Changes an election's name, date or scope while it is in `draft` or
    /// `registration` (the wizard's editable step 1). The scope may change only
    /// while the election has no positions. An unchanged save writes nothing;
    /// each real change is audited as `election_details_changed`.
    ///
    /// # Errors
    ///
    /// [`StoreError::InvalidReference`] for an empty name, an invalid date or an
    /// unknown district or section, and [`StoreError::ElectionState`] when the
    /// election does not exist or has opened.
    pub async fn update_election_details(
        &self,
        election_id: i64,
        name: &str,
        date: &str,
        scope: ElectionScope,
    ) -> Result<(), StoreError> {
        self.writer
            .update_election_details(election_id, name, date, scope)
            .await
    }

    /// The operator-confirmed voter address the enrollment QR opens, or `None`
    /// when it has not been set and the address is derived from the operator's
    /// own request instead.
    pub async fn voter_address(&self) -> Result<Option<String>, StoreError> {
        self.write_once_setting(writer::VOTER_ADDRESS_KEY).await
    }

    /// Stores (or, when empty, clears) the operator-confirmed voter address.
    /// An unchanged save writes nothing; each real change is audited as
    /// `voter_address_set` with the new value.
    ///
    /// # Errors
    ///
    /// [`StoreError::InvalidReference`] for anything that is not empty or a
    /// plain `http://` or `https://` base address without whitespace.
    pub async fn set_voter_address(&self, value: &str) -> Result<(), StoreError> {
        self.writer.set_voter_address(value).await
    }

    /// List events in creation order for the operator setup page.
    pub async fn elections(&self) -> Result<Vec<ElectionSummary>, StoreError> {
        #[derive(sqlx::FromRow)]
        struct Row {
            id: i64,
            name: String,
            date: String,
            scope_kind: String,
            district: Option<String>,
            section: Option<String>,
            status: String,
            has_public_key: i64,
        }
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT e.id, e.name, e.date, e.scope_kind, d.name AS district, s.name AS section,
                    e.status, (e.public_key IS NOT NULL) AS has_public_key
             FROM elections e
             LEFT JOIN districts d ON d.id = e.scope_district_id
             LEFT JOIN sections s ON s.id = e.scope_section_id
             ORDER BY e.id",
        )
        .fetch_all(&self.main_read)
        .await?;
        Ok(rows
            .into_iter()
            .map(|r| {
                let scope = match (r.scope_kind.as_str(), r.district, r.section) {
                    ("district", Some(d), _) => format!("District: {d}"),
                    ("section", Some(d), Some(s)) => format!("Section: {d} / {s}"),
                    _ => "National".to_owned(),
                };
                ElectionSummary {
                    id: r.id,
                    name: r.name,
                    date: r.date,
                    scope,
                    status: r.status,
                    has_public_key: r.has_public_key != 0,
                }
            })
            .collect())
    }

    /// Position, roll and enrolled-device counts for every election in one
    /// query. The server turns these into the wizard's step progress; the
    /// store only counts.
    pub async fn setup_progress(&self) -> Result<Vec<SetupProgress>, StoreError> {
        let rows: Vec<(i64, i64, i64, i64)> = sqlx::query_as(
            "SELECT e.id,
                    (SELECT count(*) FROM positions p WHERE p.election_id = e.id),
                    (SELECT count(*) FROM voters v WHERE v.election_id = e.id),
                    (SELECT count(DISTINCT d.voter_id) FROM devices d
                      WHERE d.election_id = e.id AND d.status = 'active')
             FROM elections e",
        )
        .fetch_all(&self.main_read)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(election_id, positions, voters, enrolled)| SetupProgress {
                election_id,
                positions: u64::try_from(positions).unwrap_or(0),
                voters: u64::try_from(voters).unwrap_or(0),
                enrolled: u64::try_from(enrolled).unwrap_or(0),
            })
            .collect())
    }

    /// Returns the one live election (`registration` or `open`) served to voters, if any.
    pub async fn voter_election(&self) -> Result<Option<ElectionSummary>, StoreError> {
        let elections = self.elections().await?;
        Ok(elections
            .into_iter()
            .find(|e| e.status == "registration" || e.status == "open"))
    }

    /// Creates the one operator account. The password hash is an Argon2id PHC
    /// string. The account and its audit entry commit together. `totp_secret`
    /// is left empty while TOTP is deferred (migration 0005).
    ///
    /// # Errors
    ///
    /// [`StoreError::OperatorExists`] when an operator is already stored.
    pub async fn create_operator(
        &self,
        username: &str,
        password_hash: &str,
    ) -> Result<i64, StoreError> {
        self.writer.create_operator(username, password_hash).await
    }

    /// Replaces the username and password hash of the one operator account.
    /// Only the offline `operator-init` command calls this; there is no
    /// in-app password reset.
    ///
    /// # Errors
    ///
    /// [`StoreError::OperatorMissing`] when no operator account is stored.
    pub async fn reset_operator(
        &self,
        username: &str,
        password_hash: &str,
    ) -> Result<(), StoreError> {
        self.writer.reset_operator(username, password_hash).await
    }

    /// Reads the single operator account, if one has been initialized.
    pub async fn operator(&self) -> Result<Option<OperatorRecord>, StoreError> {
        let row: Option<(i64, String, String)> =
            sqlx::query_as("SELECT id, username, password_hash FROM operator LIMIT 1")
                .fetch_optional(&self.main_read)
                .await?;
        Ok(row.map(|(id, username, password_hash)| OperatorRecord {
            id,
            username,
            password_hash,
        }))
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

    /// One page of the audit log for the viewer (M7.6-A): newest first,
    /// `limit` capped at 200, optionally only one exact `action`, and only
    /// entries with `id < before_id` for the next page.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn audit_page(
        &self,
        action: Option<&str>,
        before_id: Option<i64>,
        limit: u32,
    ) -> Result<Vec<AuditRecord>, StoreError> {
        let limit = i64::from(limit.min(200));
        let mut query = sqlx::QueryBuilder::new(
            "SELECT id, at, actor, action, detail, prev_hash, hash FROM audit_log WHERE 1 = 1",
        );
        if let Some(action) = action {
            query.push(" AND action = ").push_bind(action.to_owned());
        }
        if let Some(before_id) = before_id {
            query.push(" AND id < ").push_bind(before_id);
        }
        query.push(" ORDER BY id DESC LIMIT ").push_bind(limit);
        let rows: Vec<(i64, String, String, String, String, String, String)> =
            query.build_query_as().fetch_all(&self.main_read).await?;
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

    /// The distinct audit actions, sorted, for the viewer's filter list.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn audit_actions(&self) -> Result<Vec<String>, StoreError> {
        let rows: Vec<(String,)> =
            sqlx::query_as("SELECT DISTINCT action FROM audit_log ORDER BY action")
                .fetch_all(&self.main_read)
                .await?;
        Ok(rows.into_iter().map(|(action,)| action).collect())
    }

    /// The chain status for the viewer banner (M7.6-A): verified with the
    /// entry count and head hash, or broken at the first bad id.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn audit_status(&self) -> Result<AuditStatus, StoreError> {
        let entries = self.audit_entries().await?;
        match audit::verify_chain(&entries) {
            Ok(()) => Ok(AuditStatus::Verified {
                entries: entries.len() as u64,
                head_hash: entries
                    .last()
                    .map_or_else(|| audit::GENESIS_HASH.to_owned(), |e| e.hash.clone()),
            }),
            Err(error) => Ok(AuditStatus::Broken {
                first_bad_id: match error {
                    audit::ChainError::BrokenLink { id } | audit::ChainError::BadHash { id } => id,
                },
            }),
        }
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

    pub async fn default_stage_durations(&self) -> Result<(i64, i64), StoreError> {
        let s = self.admin_settings().await?;
        Ok((s.s1_default_seconds, s.s2_default_seconds))
    }

    pub async fn admin_settings(&self) -> Result<AdminSettings, StoreError> {
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT key, value FROM settings
             WHERE key IN ('s1_default_seconds', 's2_default_seconds', 'approve_enrollments')",
        )
        .fetch_all(&self.main_read)
        .await?;
        let mut s1 = 60;
        let mut s2 = 60;
        let mut approve = false;
        for (k, v) in rows {
            match k.as_str() {
                "s1_default_seconds" => {
                    if let Ok(n) = v.parse::<i64>() {
                        s1 = n;
                    }
                }
                "s2_default_seconds" => {
                    if let Ok(n) = v.parse::<i64>() {
                        s2 = n;
                    }
                }
                "approve_enrollments" => {
                    approve = v == "true";
                }
                _ => {}
            }
        }
        Ok(AdminSettings {
            s1_default_seconds: s1,
            s2_default_seconds: s2,
            approve_enrollments: approve,
        })
    }

    pub async fn update_admin_settings(&self, settings: AdminSettings) -> Result<(), StoreError> {
        self.writer.update_admin_settings(settings).await
    }

    /// The two stage display names of an election, or `None` when it does not
    /// exist. They are labels only: stage numbers stay the identity everywhere
    /// that is signed, stored or counted.
    pub async fn stage_names(
        &self,
        election_id: i64,
    ) -> Result<Option<election_core::setup::StageNames>, StoreError> {
        let row: Option<(String, String)> =
            sqlx::query_as("SELECT stage1_name, stage2_name FROM elections WHERE id = ?")
                .bind(election_id)
                .fetch_optional(&self.main_read)
                .await?;
        row.map(|(stage1, stage2)| {
            election_core::setup::StageNames::new(&stage1, &stage2)
                .map_err(StoreError::InvalidStageName)
        })
        .transpose()
    }

    /// Changes the two stage display names. Allowed in `draft` and `registration`;
    /// locked once voting opens. Each change is audited with old and new values.
    ///
    /// # Errors
    ///
    /// [`StoreError::InvalidStageName`] for an empty, over-long or control-character
    /// name, [`StoreError::StageNamesLocked`] once voting has opened, and
    /// [`StoreError::ElectionState`] when the election does not exist.
    pub async fn set_stage_names(
        &self,
        election_id: i64,
        stage1: &str,
        stage2: &str,
    ) -> Result<(), StoreError> {
        self.writer
            .set_stage_names(election_id, stage1, stage2)
            .await
    }

    pub async fn positions(&self, election_id: i64) -> Result<Vec<PositionRecord>, StoreError> {
        #[derive(sqlx::FromRow)]
        struct PositionRow {
            id: i64,
            election_id: i64,
            title: String,
            sort_order: i64,
            scope_kind: String,
            scope_district: Option<String>,
            scope_section: Option<String>,
            min_license_rank: Option<i64>,
            min_age: Option<i64>,
            max_age: Option<i64>,
            sex_rule: String,
            s1_seconds: i64,
            s2_seconds: i64,
            state: String,
            registered_count: Option<i64>,
            has_session: i64,
            nominee_count: i64,
        }

        let rows: Vec<PositionRow> = sqlx::query_as(
            "SELECT p.id, p.election_id,
                    p.title, p.sort_order, p.scope_kind,
                    d.name AS scope_district, s.name AS scope_section,
                    p.min_license_rank, p.min_age, p.max_age, p.sex_rule,
                    p.s1_seconds, p.s2_seconds, p.state, p.registered_count,
                    EXISTS(SELECT 1 FROM position_sessions ps WHERE ps.position_id = p.id) AS has_session,
                    (SELECT count(*) FROM nominees n WHERE n.position_id = p.id) AS nominee_count
             FROM positions p
             LEFT JOIN districts d ON d.id = p.scope_district_id
             LEFT JOIN sections s ON s.id = p.scope_section_id
             WHERE p.election_id = ?
             ORDER BY p.sort_order, p.id",
        )
        .bind(election_id)
        .fetch_all(&self.main_read)
        .await?;

        Ok(rows
            .into_iter()
            .map(|r| {
                let scope_label = match r.scope_kind.as_str() {
                    "national" => "National".to_owned(),
                    "district" => r.scope_district.clone().unwrap_or_default(),
                    "section" => match (&r.scope_district, &r.scope_section) {
                        (Some(d), Some(s)) => format!("{d} / {s}"),
                        (_, Some(s)) => s.clone(),
                        _ => String::new(),
                    },
                    other => other.to_owned(),
                };
                PositionRecord {
                    id: r.id,
                    election_id: r.election_id,
                    title: r.title,
                    sort_order: r.sort_order,
                    scope_kind: r.scope_kind,
                    scope_district: r.scope_district,
                    scope_section: r.scope_section,
                    scope_label,
                    min_license_rank: r.min_license_rank,
                    min_age: r.min_age,
                    max_age: r.max_age,
                    sex_rule: r.sex_rule,
                    s1_seconds: r.s1_seconds,
                    s2_seconds: r.s2_seconds,
                    state: r.state,
                    registered_count: r.registered_count,
                    has_session: r.has_session != 0,
                    nominee_count: r.nominee_count,
                    is_unopposed: r.nominee_count == 1,
                }
            })
            .collect())
    }

    pub async fn create_position(
        &self,
        election_id: i64,
        input: PositionInput,
    ) -> Result<i64, StoreError> {
        self.writer.create_position(election_id, input).await
    }

    pub async fn update_position(
        &self,
        position_id: i64,
        input: PositionInput,
    ) -> Result<(), StoreError> {
        self.writer.update_position(position_id, input).await
    }

    pub async fn reorder_positions(
        &self,
        election_id: i64,
        ids: Vec<i64>,
    ) -> Result<(), StoreError> {
        self.writer.reorder_positions(election_id, ids).await
    }

    /// Removes a position and its nominees while the election is in `draft` or
    /// `registration`, with an audit entry.
    ///
    /// # Errors
    ///
    /// [`StoreError::PositionState`] for an unknown position,
    /// [`StoreError::PositionSessionStarted`] once a session exists and
    /// [`StoreError::ElectionState`] after voting opens.
    pub async fn remove_position(&self, position_id: i64) -> Result<(), StoreError> {
        self.writer.remove_position(position_id).await
    }

    /// Sets one duration on both stages of every position of an election
    /// (decision 14). Allowed in `draft` and `registration`; positions keep their
    /// own `s1_seconds` and `s2_seconds`, so the Positions page can still change one
    /// afterwards. An unchanged save writes nothing.
    ///
    /// # Errors
    ///
    /// [`StoreError::InvalidPositionRule`] outside 10 to 3600 seconds and
    /// [`StoreError::ElectionState`] when the election does not exist or has opened.
    pub async fn set_all_stage_durations(
        &self,
        election_id: i64,
        seconds: u32,
    ) -> Result<(), StoreError> {
        self.writer
            .set_all_stage_durations(election_id, seconds)
            .await
    }

    /// Reads what the launch step shows: readiness counts, the positions in running
    /// order and the voters with an active device. `None` when the election does
    /// not exist.
    pub async fn launch_data(&self, election_id: i64) -> Result<Option<LaunchData>, StoreError> {
        let status: Option<(String,)> = sqlx::query_as("SELECT status FROM elections WHERE id = ?")
            .bind(election_id)
            .fetch_optional(&self.main_read)
            .await?;
        let Some((status,)) = status else {
            return Ok(None);
        };
        let count = |value: i64| u64::try_from(value).unwrap_or(0);
        let (roll_voters,): (i64,) =
            sqlx::query_as("SELECT count(*) FROM voters WHERE election_id = ?")
                .bind(election_id)
                .fetch_one(&self.main_read)
                .await?;
        let (enrolled_voters,): (i64,) = sqlx::query_as(
            "SELECT count(DISTINCT voter_id) FROM devices WHERE election_id = ? AND status = 'active'",
        )
        .bind(election_id)
        .fetch_one(&self.main_read)
        .await?;
        let (pending_approvals,): (i64,) = sqlx::query_as(
            "SELECT count(*) FROM devices WHERE election_id = ? AND status = 'pending_approval'",
        )
        .bind(election_id)
        .fetch_one(&self.main_read)
        .await?;
        let has_public_key = self.election_public_key(election_id).await?.is_some();
        let has_signing_key = self.signing_public_key_hex(election_id).await?.is_some();
        let has_backup_recipient = self.backup_recipient(election_id).await?.is_some();

        type PositionRow = (i64, String, i64, String, Option<i64>, Option<i64>, i64, i64);
        let position_rows: Vec<PositionRow> = sqlx::query_as(
            "SELECT id, title, sort_order, scope_kind, scope_district_id, scope_section_id,
                    s1_seconds, s2_seconds
             FROM positions WHERE election_id = ? ORDER BY sort_order, id",
        )
        .bind(election_id)
        .fetch_all(&self.main_read)
        .await?;
        let mut positions = Vec::with_capacity(position_rows.len());
        let mut durations = std::collections::BTreeSet::new();
        for (id, title, sort_order, kind, district_id, section_id, s1, s2) in position_rows {
            positions.push(election_core::setup::PlanPosition {
                id: election_core::domain::PositionId(u64::try_from(id).unwrap_or(0)),
                title,
                scope: writer::to_core_scope(&kind, district_id, section_id)?,
                sort_order,
            });
            durations.insert(s1);
            durations.insert(s2);
        }
        let common_stage_seconds = if durations.len() == 1 {
            durations
                .iter()
                .next()
                .and_then(|seconds| u32::try_from(*seconds).ok())
        } else {
            None
        };

        type AttrRow = (i64, String, String, i64, i64, Option<i64>);
        let attr_rows: Vec<AttrRow> = sqlx::query_as(
            "SELECT v.id, v.birth_date, v.sex, v.district_id, v.section_id, ll.rank
             FROM voters v
             LEFT JOIN license_levels ll ON ll.id = v.license_level_id
             WHERE v.election_id = ?
               AND EXISTS (SELECT 1 FROM devices dv WHERE dv.voter_id = v.id AND dv.status = 'active')
             ORDER BY v.id",
        )
        .bind(election_id)
        .fetch_all(&self.main_read)
        .await?;
        let mut enrolled_attributes = Vec::with_capacity(attr_rows.len());
        for (id, birth_date, sex, district_id, section_id, rank) in attr_rows {
            enrolled_attributes.push(build_voter_attrs(
                id,
                &birth_date,
                &sex,
                district_id,
                section_id,
                rank,
            )?);
        }
        let mut connection = self.main_read.acquire().await?;
        let geography = writer::load_geography(&mut connection).await?;

        Ok(Some(LaunchData {
            status,
            roll_voters: count(roll_voters),
            enrolled_voters: count(enrolled_voters),
            pending_approvals: count(pending_approvals),
            has_public_key,
            has_signing_key,
            has_backup_recipient,
            positions,
            enrolled_attributes,
            geography,
            common_stage_seconds,
        }))
    }

    /// Creates a position from a preset through [`Store::create_position`], so there
    /// is no second way to make a position. `title` is the operator's text (for
    /// example the prefilled "Section Alpha Presbyter"); a blank one falls back to
    /// the preset's title. The minimum license level is looked up by name in the
    /// managed list and left blank when it is not there. Both stage durations come
    /// from the settings defaults.
    ///
    /// # Errors
    ///
    /// Whatever [`Store::create_position`] returns.
    pub async fn create_position_from_preset(
        &self,
        election_id: i64,
        preset: &election_core::setup::PositionPreset,
        title: &str,
        scope: ElectionScope,
    ) -> Result<i64, StoreError> {
        let min_license_rank = match preset.min_license_level {
            Some(name) => {
                let row: Option<(i64,)> =
                    sqlx::query_as("SELECT rank FROM license_levels WHERE name = ? COLLATE NOCASE")
                        .bind(name)
                        .fetch_optional(&self.main_read)
                        .await?;
                row.map(|(rank,)| rank)
            }
            None => None,
        };
        let (s1_seconds, s2_seconds) = self.default_stage_durations().await?;
        let title = if title.trim().is_empty() {
            preset.title
        } else {
            title
        };
        self.create_position(
            election_id,
            PositionInput {
                title: title.to_owned(),
                scope,
                min_license_rank,
                min_age: preset.min_age.map(i64::from),
                max_age: preset.max_age.map(i64::from),
                sex_rule: preset.sex_rule_code().to_owned(),
                s1_seconds,
                s2_seconds,
            },
        )
        .await
    }

    /// Loads [`election_core::setup::COMMON_LICENSE_LEVELS`] into the managed list
    /// when that list is empty (a fresh install), lowest first (decision 16). Does
    /// nothing when the list already has entries, so renames, reordering and
    /// removals made on the settings page are never undone. Returns how many levels
    /// were added.
    ///
    /// # Errors
    ///
    /// Whatever [`Store::create_license_level`] returns.
    pub async fn seed_common_license_levels(&self) -> Result<usize, StoreError> {
        let (existing,): (i64,) = sqlx::query_as("SELECT count(*) FROM license_levels")
            .fetch_one(&self.main_read)
            .await?;
        if existing > 0 {
            return Ok(0);
        }
        for name in election_core::setup::COMMON_LICENSE_LEVELS {
            self.create_license_level(name).await?;
        }
        Ok(election_core::setup::COMMON_LICENSE_LEVELS.len())
    }

    pub async fn nominees(&self, position_id: i64) -> Result<Vec<NomineeRecord>, StoreError> {
        #[derive(sqlx::FromRow)]
        struct NomineeRow {
            id: i64,
            position_id: i64,
            voter_id: Option<i64>,
            display_name: String,
            outside_person: i64,
            qualified: i64,
            qualification_reason: Option<String>,
            exception_reason: Option<String>,
            auto: i64,
        }
        let rows: Vec<NomineeRow> = sqlx::query_as(
            "SELECT id, position_id, voter_id, display_name, outside_person, qualified,
                    qualification_reason, exception_reason, auto
             FROM nominees
             WHERE position_id = ?
             ORDER BY id",
        )
        .bind(position_id)
        .fetch_all(&self.main_read)
        .await?;
        Ok(rows
            .into_iter()
            .map(|r| NomineeRecord {
                id: r.id,
                position_id: r.position_id,
                voter_id: r.voter_id,
                display_name: r.display_name,
                outside_person: r.outside_person != 0,
                qualified: r.qualified != 0,
                qualification_reason: r.qualification_reason,
                exception_reason: r.exception_reason,
                auto: r.auto != 0,
            })
            .collect())
    }

    /// Loads the public position details and nominees for a ballot page.
    pub async fn ballot_page_info(
        &self,
        position_id: i64,
    ) -> Result<Option<BallotPageInfo>, StoreError> {
        let election: Option<(i64,)> =
            sqlx::query_as("SELECT election_id FROM positions WHERE id = ?")
                .bind(position_id)
                .fetch_optional(&self.main_read)
                .await?;
        let Some((election_id,)) = election else {
            return Ok(None);
        };
        let Some(position) = self
            .positions(election_id)
            .await?
            .into_iter()
            .find(|p| p.id == position_id)
        else {
            return Ok(None);
        };
        let key: Option<(Vec<u8>,)> = sqlx::query_as(
            "SELECT public_key FROM elections WHERE id = ? AND public_key IS NOT NULL",
        )
        .bind(position.election_id)
        .fetch_optional(&self.main_read)
        .await?;
        let Some((election_public_key,)) = key else {
            return Ok(None);
        };
        let nominees = self.nominees(position_id).await?;
        Ok(Some(BallotPageInfo {
            election_public_key,
            position,
            nominees,
        }))
    }

    pub async fn eligible_roll_voters_for_position(
        &self,
        position_id: i64,
    ) -> Result<Vec<EligibleRollVoter>, StoreError> {
        #[derive(sqlx::FromRow)]
        struct PosMeta {
            election_id: i64,
            election_date: String,
            scope_kind: String,
            scope_district_id: Option<i64>,
            scope_section_id: Option<i64>,
            min_license_rank: Option<i64>,
            min_age: Option<i64>,
            max_age: Option<i64>,
            sex_rule: String,
        }
        let pos: Option<PosMeta> = sqlx::query_as(
            "SELECT p.election_id, e.date AS election_date,
                    p.scope_kind, p.scope_district_id, p.scope_section_id,
                    p.min_license_rank, p.min_age, p.max_age, p.sex_rule
             FROM positions p
             JOIN elections e ON e.id = p.election_id
             WHERE p.id = ?",
        )
        .bind(position_id)
        .fetch_optional(&self.main_read)
        .await?;
        let Some(pos) = pos else {
            return Err(StoreError::InvalidPositionRule("position not found".into()));
        };

        let mut conn = self.main_read.acquire().await?;
        let geography = writer::load_geography(&mut conn).await?;
        let pos_scope =
            writer::to_core_scope(&pos.scope_kind, pos.scope_district_id, pos.scope_section_id)?;
        let election_date = parse_civil_date(&pos.election_date)?;
        let rules = build_nominee_rules(
            pos.min_license_rank,
            pos.min_age,
            pos.max_age,
            &pos.sex_rule,
        )?;

        #[derive(sqlx::FromRow)]
        struct VoterRow {
            id: i64,
            first_name: String,
            middle_name: Option<String>,
            last_name: String,
            license_number: String,
            birth_date: String,
            sex: String,
            district_id: i64,
            section_id: i64,
            license_rank: Option<i64>,
        }
        let voters: Vec<VoterRow> = sqlx::query_as(
            "SELECT v.id, v.first_name, v.middle_name, v.last_name, v.license_number,
                    v.birth_date, v.sex, v.district_id, v.section_id, ll.rank AS license_rank
             FROM voters v
             LEFT JOIN license_levels ll ON ll.id = v.license_level_id
             WHERE v.election_id = ?
             ORDER BY v.last_name, v.first_name, v.id",
        )
        .bind(pos.election_id)
        .fetch_all(&self.main_read)
        .await?;

        let mut out = Vec::new();
        for v in voters {
            let attrs = build_voter_attrs(
                v.id,
                &v.birth_date,
                &v.sex,
                v.district_id,
                v.section_id,
                v.license_rank,
            )?;
            if !pos_scope.contains_voter(&attrs, &geography) {
                continue;
            }
            let qual = election_core::domain::qualify_voter(&attrs, rules, election_date);
            let reason = format_qualification_reasons(&qual.reasons);
            out.push(EligibleRollVoter {
                id: v.id,
                display_name: format_voter_name(
                    &v.first_name,
                    v.middle_name.as_deref(),
                    &v.last_name,
                ),
                license_number: v.license_number,
                qualified: qual.qualified,
                qualification_reason: reason,
            });
        }
        Ok(out)
    }

    /// Whether one voter is on the roll of the position's election and inside
    /// the position's scope (plan 6.1). This is the same containment rule as
    /// `eligible_roll_voters_for_position`, but it reads one voter row instead
    /// of the whole roll, so the ballot page and the submit path (M6.4) stay
    /// cheap under load.
    pub async fn voter_in_position_scope(
        &self,
        position_id: i64,
        voter_id: i64,
    ) -> Result<bool, StoreError> {
        #[derive(sqlx::FromRow)]
        struct ScopeRow {
            election_id: i64,
            scope_kind: String,
            scope_district_id: Option<i64>,
            scope_section_id: Option<i64>,
        }
        let pos: Option<ScopeRow> = sqlx::query_as(
            "SELECT election_id, scope_kind, scope_district_id, scope_section_id
             FROM positions WHERE id = ?",
        )
        .bind(position_id)
        .fetch_optional(&self.main_read)
        .await?;
        let Some(pos) = pos else {
            return Err(StoreError::InvalidPositionRule("position not found".into()));
        };

        #[derive(sqlx::FromRow)]
        struct VoterRow {
            birth_date: String,
            sex: String,
            district_id: i64,
            section_id: i64,
            license_rank: Option<i64>,
        }
        let voter: Option<VoterRow> = sqlx::query_as(
            "SELECT v.birth_date, v.sex, v.district_id, v.section_id, ll.rank AS license_rank
             FROM voters v
             LEFT JOIN license_levels ll ON ll.id = v.license_level_id
             WHERE v.id = ? AND v.election_id = ?",
        )
        .bind(voter_id)
        .bind(pos.election_id)
        .fetch_optional(&self.main_read)
        .await?;
        let Some(voter) = voter else {
            return Ok(false);
        };

        let mut conn = self.main_read.acquire().await?;
        let geography = writer::load_geography(&mut conn).await?;
        let scope =
            writer::to_core_scope(&pos.scope_kind, pos.scope_district_id, pos.scope_section_id)?;
        let attrs = build_voter_attrs(
            voter_id,
            &voter.birth_date,
            &voter.sex,
            voter.district_id,
            voter.section_id,
            voter.license_rank,
        )?;
        Ok(scope.contains_voter(&attrs, &geography))
    }

    pub async fn add_roll_nominee(
        &self,
        position_id: i64,
        voter_id: i64,
        exception_reason: Option<&str>,
    ) -> Result<i64, StoreError> {
        self.writer
            .add_roll_nominee(position_id, voter_id, exception_reason)
            .await
    }

    pub async fn add_outside_nominee(
        &self,
        position_id: i64,
        name: &str,
        note: Option<&str>,
        exception_reason: &str,
    ) -> Result<i64, StoreError> {
        self.writer
            .add_outside_nominee(position_id, name, note, exception_reason)
            .await
    }

    pub async fn remove_nominee(&self, nominee_id: i64) -> Result<(), StoreError> {
        self.writer.remove_nominee(nominee_id).await
    }

    pub async fn mark_position_ready(&self, position_id: i64) -> Result<(), StoreError> {
        self.writer.mark_position_ready(position_id).await
    }

    pub async fn open_election(
        &self,
        election_id: i64,
        reason: &str,
    ) -> Result<String, StoreError> {
        self.writer.open_election(election_id, reason).await
    }

    pub async fn close_election(&self, election_id: i64, reason: &str) -> Result<(), StoreError> {
        self.writer.close_election(election_id, reason).await
    }

    pub async fn corrections(&self, election_id: i64) -> Result<Vec<CorrectionRecord>, StoreError> {
        #[derive(sqlx::FromRow)]
        struct Row {
            id: i64,
            voter_id: i64,
            election_id: i64,
            election_status: String,
            first_name: String,
            middle_name: Option<String>,
            last_name: String,
            field: String,
            old_value: Option<String>,
            new_value: Option<String>,
            status: String,
            decided_at: Option<String>,
        }
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT vc.id, vc.voter_id, v.election_id, e.status AS election_status,
                    v.first_name, v.middle_name, v.last_name,
                    vc.field, vc.old_value, vc.new_value, vc.status, vc.decided_at
             FROM voter_corrections vc
             JOIN voters v ON v.id = vc.voter_id
             JOIN elections e ON e.id = v.election_id
             WHERE v.election_id = ?
             ORDER BY CASE WHEN vc.status = 'pending' THEN 0 ELSE 1 END, vc.id",
        )
        .bind(election_id)
        .fetch_all(&self.main_read)
        .await?;
        Ok(rows
            .into_iter()
            .map(|r| {
                let high_risk = matches!(r.field.as_str(), "license_number" | "birth_date");
                let post_opening_r_warning = r.election_status == "open"
                    && matches!(r.field.as_str(), "district" | "section");
                CorrectionRecord {
                    id: r.id,
                    voter_id: r.voter_id,
                    election_id: r.election_id,
                    election_status: r.election_status,
                    voter_name: format_voter_name(
                        &r.first_name,
                        r.middle_name.as_deref(),
                        &r.last_name,
                    ),
                    field: r.field,
                    old_value: r.old_value,
                    new_value: r.new_value,
                    status: r.status,
                    decided_at: r.decided_at,
                    high_risk,
                    post_opening_r_warning,
                }
            })
            .collect())
    }

    pub async fn decide_correction(
        &self,
        correction_id: i64,
        approve: bool,
        reason: &str,
    ) -> Result<(), StoreError> {
        self.writer
            .decide_correction(correction_id, approve, reason)
            .await
    }

    pub async fn import_election_public_key(
        &self,
        election_id: i64,
        public_key: &[u8],
    ) -> Result<String, StoreError> {
        self.writer
            .import_election_public_key(election_id, public_key)
            .await
    }

    /// Imports the Ed25519 signing public key (32 bytes) once per election,
    /// while the election is in draft, registration or open. A repeat of the
    /// same key is accepted; a different one is refused. Returns the SHA-256
    /// fingerprint of the key, as `server keygen` prints it. The audit entry
    /// holds the fingerprint only.
    pub async fn import_signing_public_key(
        &self,
        election_id: i64,
        public_key: &[u8],
    ) -> Result<String, StoreError> {
        if public_key.len() != 32 {
            return Err(StoreError::InvalidReference(
                "signing public key must be 32 bytes".into(),
            ));
        }
        use std::fmt::Write as _;
        let hex = public_key
            .iter()
            .fold(String::with_capacity(64), |mut out, byte| {
                let _ = write!(out, "{byte:02x}");
                out
            });
        self.writer
            .import_write_once_key(election_id, WriteOnceKey::SigningPublicKey, &hex)
            .await
    }

    /// Imports the `age` backup recipient (`age1...`) once per election, with
    /// the same rules as [`Store::import_signing_public_key`]. Returns the
    /// SHA-256 fingerprint of the recipient string.
    pub async fn import_backup_recipient(
        &self,
        election_id: i64,
        recipient: &str,
    ) -> Result<String, StoreError> {
        self.writer
            .import_write_once_key(election_id, WriteOnceKey::BackupRecipient, recipient)
            .await
    }

    /// The imported election public key bytes, if any.
    pub async fn election_public_key(
        &self,
        election_id: i64,
    ) -> Result<Option<Vec<u8>>, StoreError> {
        let row: Option<(Vec<u8>,)> = sqlx::query_as(
            "SELECT public_key FROM elections WHERE id = ? AND public_key IS NOT NULL",
        )
        .bind(election_id)
        .fetch_optional(&self.main_read)
        .await?;
        Ok(row.map(|(key,)| key))
    }

    /// The imported signing public key as 64 hex characters, if any.
    pub async fn signing_public_key_hex(
        &self,
        election_id: i64,
    ) -> Result<Option<String>, StoreError> {
        self.write_once_setting(&format!("signing_public_key_{election_id}"))
            .await
    }

    /// The imported backup recipient (`age1...`), if any.
    pub async fn backup_recipient(&self, election_id: i64) -> Result<Option<String>, StoreError> {
        self.write_once_setting(&format!("backup_recipient_{election_id}"))
            .await
    }

    async fn write_once_setting(&self, key: &str) -> Result<Option<String>, StoreError> {
        let row: Option<(String,)> = sqlx::query_as("SELECT value FROM settings WHERE key = ?")
            .bind(key)
            .fetch_optional(&self.main_read)
            .await?;
        Ok(row.map(|r| r.0))
    }

    /// Finds a voter in `election_id` by license number. Dashes, spaces and case are
    /// ignored on both sides (`roll::license_match_key`), so a voter can type the
    /// number without dashes. Stored values are not changed.
    pub async fn find_voter_by_license(
        &self,
        election_id: i64,
        normalized_license: &str,
    ) -> Result<Option<VoterRecord>, StoreError> {
        let key = roll::license_match_key(normalized_license);
        self.query_voter(
            "SELECT v.id, v.election_id, v.first_name, v.middle_name, v.last_name,
                    v.license_number, v.birth_date, v.sex, d.name AS district, s.name AS section,
                    l.name AS license_level
             FROM voters v
             JOIN districts d ON d.id = v.district_id
             JOIN sections s ON s.id = v.section_id
             LEFT JOIN license_levels l ON l.id = v.license_level_id
             WHERE v.election_id = ?
               AND upper(replace(replace(v.license_number, '-', ''), ' ', '')) = ?",
            election_id,
            Some(key.as_str()),
        )
        .await
    }

    /// Loads a voter by primary key.
    pub async fn voter_by_id(&self, voter_id: i64) -> Result<Option<VoterRecord>, StoreError> {
        self.query_voter(
            "SELECT v.id, v.election_id, v.first_name, v.middle_name, v.last_name,
                    v.license_number, v.birth_date, v.sex, d.name AS district, s.name AS section,
                    l.name AS license_level
             FROM voters v
             JOIN districts d ON d.id = v.district_id
             JOIN sections s ON s.id = v.section_id
             LEFT JOIN license_levels l ON l.id = v.license_level_id
             WHERE v.id = ?",
            voter_id,
            None,
        )
        .await
    }

    async fn query_voter(
        &self,
        sql: &'static str,
        first_bind: i64,
        second_bind: Option<&str>,
    ) -> Result<Option<VoterRecord>, StoreError> {
        #[derive(sqlx::FromRow)]
        struct Row {
            id: i64,
            election_id: i64,
            first_name: String,
            middle_name: Option<String>,
            last_name: String,
            license_number: String,
            birth_date: String,
            sex: String,
            district: String,
            section: String,
            license_level: Option<String>,
        }
        let q = sqlx::query_as::<_, Row>(sql).bind(first_bind);
        let q = if let Some(lic) = second_bind {
            q.bind(lic)
        } else {
            q
        };
        let row = q.fetch_optional(&self.main_read).await?;
        Ok(row.map(|r| VoterRecord {
            id: r.id,
            election_id: r.election_id,
            voter: Voter {
                first_name: r.first_name,
                middle_name: r.middle_name,
                last_name: r.last_name,
                license_number: r.license_number,
                birth_date: r.birth_date,
                sex: r.sex,
                district: r.district,
                section: r.section,
                license_level: r.license_level,
            },
        }))
    }

    /// Lists field names that currently have a pending correction for `voter_id`.
    pub async fn pending_correction_fields(
        &self,
        voter_id: i64,
    ) -> Result<Vec<String>, StoreError> {
        let rows: Vec<(String,)> = sqlx::query_as(
            "SELECT field FROM voter_corrections WHERE voter_id = ? AND status = 'pending'",
        )
        .bind(voter_id)
        .fetch_all(&self.main_read)
        .await?;
        Ok(rows.into_iter().map(|(f,)| f).collect())
    }

    /// Returns true if `voter_id` already has a live (`active` or `pending_approval`) device.
    pub async fn has_live_device(&self, voter_id: i64) -> Result<bool, StoreError> {
        let row: Option<(i64,)> = sqlx::query_as(
            "SELECT id FROM devices WHERE voter_id = ? AND status IN ('active', 'pending_approval') LIMIT 1",
        )
        .bind(voter_id)
        .fetch_optional(&self.main_read)
        .await?;
        Ok(row.is_some())
    }

    /// Returns true if `normalized_license` is already used by another voter in `election_id`.
    pub async fn license_exists_in_election(
        &self,
        election_id: i64,
        normalized_license: &str,
        exclude_voter_id: i64,
    ) -> Result<bool, StoreError> {
        let row: Option<(i64,)> = sqlx::query_as(
            "SELECT id FROM voters WHERE election_id = ? AND license_number = ? AND id <> ? LIMIT 1",
        )
        .bind(election_id)
        .bind(normalized_license)
        .bind(exclude_voter_id)
        .fetch_optional(&self.main_read)
        .await?;
        Ok(row.is_some())
    }

    /// Looks up a device by its SHA-256 token hash.
    pub async fn device_by_token_hash(
        &self,
        token_hash: &str,
    ) -> Result<Option<DeviceRecord>, StoreError> {
        self.query_device(
            "SELECT id, election_id, voter_id, token_hash, pin_hash, failed_attempts,
                    locked_at, enrolled_at, status, revoked_reason, label
             FROM devices WHERE token_hash = ?",
            None,
            Some(token_hash),
        )
        .await
    }

    /// Looks up a device by primary key.
    pub async fn device_by_id(&self, device_id: i64) -> Result<Option<DeviceRecord>, StoreError> {
        self.query_device(
            "SELECT id, election_id, voter_id, token_hash, pin_hash, failed_attempts,
                    locked_at, enrolled_at, status, revoked_reason, label
             FROM devices WHERE id = ?",
            Some(device_id),
            None,
        )
        .await
    }

    async fn query_device(
        &self,
        sql: &'static str,
        id_bind: Option<i64>,
        hash_bind: Option<&str>,
    ) -> Result<Option<DeviceRecord>, StoreError> {
        #[derive(sqlx::FromRow)]
        struct Row {
            id: i64,
            election_id: i64,
            voter_id: i64,
            token_hash: String,
            pin_hash: String,
            failed_attempts: i64,
            locked_at: Option<String>,
            enrolled_at: String,
            status: String,
            revoked_reason: Option<String>,
            label: String,
        }
        let q = sqlx::query_as::<_, Row>(sql);
        let q = match (id_bind, hash_bind) {
            (Some(id), _) => q.bind(id),
            (None, Some(h)) => q.bind(h),
            (None, None) => unreachable!("query_device requires one bind"),
        };
        let row = q.fetch_optional(&self.main_read).await?;
        Ok(row.map(|r| DeviceRecord {
            id: r.id,
            election_id: r.election_id,
            voter_id: r.voter_id,
            token_hash: r.token_hash,
            pin_hash: r.pin_hash,
            failed_attempts: r.failed_attempts,
            locked_at: r.locked_at,
            enrolled_at: r.enrolled_at,
            status: r.status,
            revoked_reason: r.revoked_reason,
            label: r.label,
        }))
    }

    /// Commits a voter's device enrollment and any staged corrections in one writer transaction.
    /// Returns the assigned device status (`"active"` or `"pending_approval"`).
    pub async fn enroll_device(
        &self,
        election_id: i64,
        voter_id: i64,
        token_hash: &str,
        pin_hash: &str,
        label: &str,
        corrections: Vec<StagedCorrection>,
    ) -> Result<String, StoreError> {
        self.writer
            .enroll_device(
                election_id,
                voter_id,
                token_hash,
                pin_hash,
                label,
                corrections,
            )
            .await
    }

    /// Records the result of a PIN verification attempt on an active, unlocked device.
    pub async fn record_pin_attempt(
        &self,
        device_id: i64,
        success: bool,
    ) -> Result<PinAttemptResult, StoreError> {
        self.writer.record_pin_attempt(device_id, success).await
    }

    /// Lists all enrolled devices and counts for the operator enrollments page.
    pub async fn list_enrollments(
        &self,
        election_id: i64,
    ) -> Result<EnrollmentListSummary, StoreError> {
        #[derive(sqlx::FromRow)]
        struct Row {
            device_id: i64,
            voter_id: i64,
            first_name: String,
            middle_name: Option<String>,
            last_name: String,
            section: String,
            enrolled_at: String,
            label: String,
            status: String,
            failed_attempts: i64,
            locked_at: Option<String>,
            revoked_reason: Option<String>,
        }
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT d.id AS device_id, d.voter_id, v.first_name, v.middle_name, v.last_name,
                    s.name AS section, d.enrolled_at, d.label, d.status,
                    d.failed_attempts, d.locked_at, d.revoked_reason
             FROM devices d
             JOIN voters v ON v.id = d.voter_id
             JOIN sections s ON s.id = v.section_id
             WHERE d.election_id = ?
             ORDER BY d.id DESC",
        )
        .bind(election_id)
        .fetch_all(&self.main_read)
        .await?;

        let (roll_count,): (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM voters WHERE election_id = ?")
                .bind(election_id)
                .fetch_one(&self.main_read)
                .await?;
        let (enrolled_count,): (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM devices
             WHERE election_id = ? AND status IN ('active', 'pending_approval')",
        )
        .bind(election_id)
        .fetch_one(&self.main_read)
        .await?;

        let rows = rows
            .into_iter()
            .map(|r| {
                let voter_name = match r.middle_name.as_deref().filter(|m| !m.trim().is_empty()) {
                    Some(mid) => format!("{} {} {}", r.first_name, mid, r.last_name),
                    None => format!("{} {}", r.first_name, r.last_name),
                };
                EnrollmentListRow {
                    device_id: r.device_id,
                    voter_id: r.voter_id,
                    voter_name,
                    section: r.section,
                    enrolled_at: r.enrolled_at,
                    label: r.label,
                    status: r.status,
                    failed_attempts: r.failed_attempts,
                    locked_at: r.locked_at,
                    revoked_reason: r.revoked_reason,
                }
            })
            .collect();

        Ok(EnrollmentListSummary {
            enrolled_count: usize::try_from(enrolled_count).unwrap_or(0),
            roll_count: usize::try_from(roll_count).unwrap_or(0),
            rows,
        })
    }

    /// Approves a `pending_approval` device.
    pub async fn approve_device(&self, device_id: i64) -> Result<(), StoreError> {
        self.writer.approve_device(device_id).await
    }

    /// Revokes a device with a typed reason.
    pub async fn revoke_device(&self, device_id: i64, reason: &str) -> Result<(), StoreError> {
        self.writer.revoke_device(device_id, reason).await
    }

    /// Clears PIN lockout and failed attempt count on a non-revoked device.
    pub async fn clear_device_lockout(&self, device_id: i64) -> Result<(), StoreError> {
        self.writer.clear_device_lockout(device_id).await
    }
}

pub fn parse_civil_date(raw: &str) -> Result<election_core::domain::CivilDate, StoreError> {
    let parts: Vec<&str> = raw.split('-').collect();
    if parts.len() != 3 {
        return Err(StoreError::InvalidReference(
            "invalid YYYY-MM-DD date".into(),
        ));
    }
    let year = parts[0]
        .parse::<u16>()
        .map_err(|_| StoreError::InvalidReference("invalid year".into()))?;
    let month = parts[1]
        .parse::<u8>()
        .map_err(|_| StoreError::InvalidReference("invalid month".into()))?;
    let day = parts[2]
        .parse::<u8>()
        .map_err(|_| StoreError::InvalidReference("invalid day".into()))?;
    election_core::domain::CivilDate::new(year, month, day)
        .ok_or_else(|| StoreError::InvalidReference("invalid calendar date".into()))
}

pub(crate) fn build_nominee_rules(
    min_license_rank: Option<i64>,
    min_age: Option<i64>,
    max_age: Option<i64>,
    sex_rule: &str,
) -> Result<election_core::domain::NomineeRules, StoreError> {
    use election_core::domain::{NomineeRules, SexRule};
    let sex = match sex_rule {
        "any" => SexRule::Any,
        "M" => SexRule::MaleOnly,
        "F" => SexRule::FemaleOnly,
        _ => return Err(StoreError::InvalidPositionRule("invalid sex rule".into())),
    };
    Ok(NomineeRules {
        minimum_license_rank: min_license_rank.and_then(|v| u32::try_from(v).ok()),
        minimum_age: min_age.and_then(|v| u16::try_from(v).ok()),
        maximum_age: max_age.and_then(|v| u16::try_from(v).ok()),
        sex,
    })
}

pub(crate) fn build_voter_attrs(
    id: i64,
    birth_date: &str,
    sex: &str,
    district_id: i64,
    section_id: i64,
    license_rank: Option<i64>,
) -> Result<election_core::domain::VoterAttributes, StoreError> {
    use election_core::domain::{DistrictId, SectionId, Sex, VoterAttributes, VoterId};
    let sex = match sex {
        "M" => Sex::Male,
        "F" => Sex::Female,
        _ => return Err(StoreError::InvalidReference("invalid voter sex".into())),
    };
    Ok(VoterAttributes {
        id: VoterId(u64::try_from(id).unwrap_or(0)),
        birth_date: parse_civil_date(birth_date)?,
        sex,
        district_id: DistrictId(u64::try_from(district_id).unwrap_or(0)),
        section_id: SectionId(u64::try_from(section_id).unwrap_or(0)),
        license_rank: license_rank.and_then(|v| u32::try_from(v).ok()),
    })
}

pub(crate) fn format_voter_name(first: &str, middle: Option<&str>, last: &str) -> String {
    match middle.map(str::trim).filter(|m| !m.is_empty()) {
        Some(m) => format!("{first} {m} {last}"),
        None => format!("{first} {last}"),
    }
}

pub(crate) fn format_qualification_reasons(
    reasons: &[election_core::domain::QualificationReason],
) -> Option<String> {
    use election_core::domain::QualificationReason as R;
    if reasons.is_empty() {
        return None;
    }
    let parts: Vec<String> = reasons
        .iter()
        .map(|r| match r {
            R::InvalidAgeRange { minimum, maximum } => {
                format!("invalid age range ({minimum}-{maximum})")
            }
            R::MissingLicenseLevel => "missing license level".to_owned(),
            R::LicenseRankTooLow { required, actual } => {
                format!("license rank {actual} is below required {required}")
            }
            R::BirthDateAfterElection => "birth date is after election date".to_owned(),
            R::YoungerThanMinimum { required, actual } => {
                format!("age {actual} is below minimum {required}")
            }
            R::OlderThanMaximum { maximum, actual } => {
                format!("age {actual} exceeds maximum {maximum}")
            }
            R::SexDoesNotMatch => "sex does not match position rule".to_owned(),
        })
        .collect();
    Some(parts.join("; "))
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
mod session_tests;
#[cfg(test)]
mod tests;
