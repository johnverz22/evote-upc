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

/// Where a receipted ballot is, for the operator's receipt check. It says
/// nothing about the choice or the voter.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BallotLocation {
    pub election_id: i64,
    pub position_title: String,
    pub stage: Stage,
    /// The session's result is published.
    pub counted: bool,
}

/// A session that has just been opened.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StartedSession {
    pub session_id: i64,
    pub position_id: i64,
    pub stage: Stage,
    pub seconds: u32,
}

/// One committed ballot as stored: the hash the voter holds a receipt code for
/// and the sealed payload. It carries no voter, no time and no choice.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SealedBallot {
    pub inclusion_hash: election_core::merkle::Hash,
    pub sealed_payload: Vec<u8>,
}

/// What sealing a session recorded: the ballot count and the Merkle root that
/// `ballots_sealed` holds in the audit log (M7 decision 5).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SealedSession {
    pub count: u64,
    pub root: election_core::merkle::Hash,
}

/// Everything the evidence package needs from the databases, read for one
/// closed session (M7.3 and M7.1). Plain data: the signer in `server` turns it
/// into a package without touching a database. It holds no voter and no
/// per-ballot choice.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EvidenceFacts {
    pub election_id: i64,
    pub election_name: String,
    /// The public half of this session's ballot key (32 bytes).
    pub ballot_public_key: Vec<u8>,
    pub position_id: i64,
    pub position_title: String,
    pub session_id: i64,
    pub stage: Stage,
    pub roll_hash: String,
    /// `R`, fixed when the election opened.
    pub registered_count: u64,
    /// `(nominee id, display name)` of this stage, by id.
    pub candidates: Vec<(i64, String)>,
    pub participation: u64,
    /// Sorted by inclusion hash.
    pub ballots: Vec<SealedBallot>,
    /// The root that `ballots_sealed` recorded, if the session was sealed.
    pub recorded_root: Option<election_core::merkle::Hash>,
    /// The whole audit chain up to now, in id order.
    pub audit: Vec<AuditRecord>,
}

/// What a tally writes. Counts only: no ballot, no voter (M7 decision 7).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TallyWrite {
    /// JSON object keyed by nominee id with `abstain` and `invalid` entries.
    pub counts_json: String,
    pub votes_total: u64,
    pub abstain: u64,
    pub invalid: u64,
    /// The session's Merkle root, lowercase hex.
    pub merkle_root: String,
    /// The evidence package as exported JSON.
    pub package: Vec<u8>,
}

/// A stored tally and its evidence package.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredTally {
    pub counts_json: String,
    pub invalid: u64,
    pub merkle_root: String,
    pub package: Vec<u8>,
    pub published: bool,
}

/// The published ballot list of one session (M7.5-B): the recorded Merkle
/// root, the sealed count and every inclusion hash in sorted order. The
/// sealed payloads are read and dropped inside the store; nothing here can
/// return a ballot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PublishedBallots {
    pub root: election_core::merkle::Hash,
    pub count: u64,
    pub hashes: Vec<election_core::merkle::Hash>,
}

/// One published tally with the names a results page needs (M7.5, decision
/// 13). Only published, unvoided sessions appear. Counts, never a ballot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PublishedResult {
    pub session_id: i64,
    pub position_id: i64,
    pub election_id: i64,
    pub election_name: String,
    pub position_title: String,
    pub stage: Stage,
    /// The stored counts: nominee id to votes, plus `abstain` and `invalid`.
    pub counts_json: String,
    /// The Merkle root of this session's sealed ballots.
    pub merkle_root: String,
    pub published_at: String,
    /// The position's nominees in id order, as `(id, display name)`.
    pub nominees: Vec<(i64, String)>,
    /// The winner this session decided, if it did: stage 1 at two thirds or a
    /// stage 2 plurality or tie decision. `(nominee id, name, rule)`.
    pub winner: Option<(i64, String, String)>,
}

/// One vacancy line of the printed results page (M7.5-F): names and the
/// typed reason only.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PrintVacancy {
    /// The vacated seat's holder, when the winner was recorded by name.
    pub holder_name: Option<String>,
    pub reason: String,
    /// Title of the position that took the seat's next round.
    pub replacement_title: String,
}

/// One position of the printed results page: every position of the election
/// appears, published or not.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PrintPositionFacts {
    pub position_id: i64,
    pub title: String,
    /// Published, unvoided tallies of this position, oldest first.
    pub results: Vec<PublishedResult>,
    /// `(session_id, ballot count)` for each entry of `results`, same order.
    pub ballot_counts: Vec<(i64, u64)>,
    /// Vacancy lines of this position, oldest first.
    pub vacancies: Vec<PrintVacancy>,
    /// R5 notes of this position's published sessions, oldest first.
    pub r5_notes: Vec<String>,
}

/// Everything the printed results page needs (M7.5-F), as plain data: names,
/// counts, hashes and the audit head. Never a ballot, a voter or a key.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PrintFacts {
    pub election_name: String,
    pub positions: Vec<PrintPositionFacts>,
    /// Hash of the newest audit entry, hex; empty when the log is empty.
    pub audit_head_hash: String,
}

/// One session row of the operator results overview (M7.5-A): status words
/// only. Counts and ballots never appear here.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TallyOverviewRow {
    pub session_id: i64,
    pub position_id: i64,
    pub position_title: String,
    pub stage: Stage,
    pub closed: bool,
    pub voided: bool,
    pub tallied: bool,
    pub published: bool,
}

/// What the spool holds for a session at close. Until the batch writer and
/// spool exist (M6.6) callers pass [`SpoolState::EMPTY`]; R2 then passes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SpoolState {
    /// Spooled records still in the session's spool files (the empty segment
    /// the batch writer leaves behind does not count).
    pub segments_remaining: u64,
    /// Spooled records whose inclusion hash is not in `ballots.db`.
    pub spooled_not_committed: u64,
}

impl SpoolState {
    /// No segment and no uncommitted record.
    pub const EMPTY: Self = Self {
        segments_remaining: 0,
        spooled_not_committed: 0,
    };
}

/// One reconciliation run with the two counts R1 compares.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReconciliationReport {
    pub result: election_core::reconcile::Reconciliation,
    /// Participation rows of the session (`P`).
    pub participation: u64,
    /// Ballots of the session (`B`).
    pub ballots: u64,
}

/// What the rules need to publish one closed session (M7.4).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionFacts {
    pub position_id: i64,
    pub election_id: i64,
    pub stage: election_core::session::Stage,
    pub position_state: election_core::rules::PositionState,
    /// `positions.registered_count`, frozen when the election opened.
    pub registered_count: Option<u64>,
    /// The position's nominees in id order (the stage 1 candidate list).
    pub nominee_ids: Vec<i64>,
}

/// What publishing a tally does to its position. The rules that choose it
/// live in `election-core`; the store only checks the transition is legal.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PublishDecision {
    /// A winner: `elected_reason` is `reason` (`stage1_two_thirds` and so on).
    Elected {
        nominee_id: i64,
        reason: &'static str,
    },
    /// Stage 1 produced no winner: the position goes to top-3 review.
    Top3Review,
}

/// The result of a publish command.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PublishResult {
    Published,
    /// R1 to R4 did not allow it; nothing was published.
    Blocked(Box<PublishCheck>),
}

/// A top-3 approval to store (M7.4, decision 11). The record JSON is made by
/// the server; the store checks only that the
/// transition is legal and that the list holds nominees of the position.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ApprovalWrite {
    /// Nominee ids that advance to stage 2, in the order approved.
    pub approved: Vec<i64>,
    /// Disqualified nominees with their typed reasons.
    pub disqualifications: Vec<(i64, String)>,
    /// The reason for a third-place tie decision, when there was one.
    pub tie_break_reason: Option<String>,
    /// The whole approval record (`evidence_format::Approval`) as JSON.
    pub record_json: String,
}

impl ApprovalWrite {
    /// A disqualification without a typed reason.
    pub(crate) fn reasons_missing(&self) -> bool {
        self.disqualifications
            .iter()
            .any(|(_, reason)| reason.trim().is_empty())
    }
}

/// A stage 2 first-place tie decision to store (M7.4, decision 11).
/// The server chose the winner through `Stage2Tally::resolve_tie` and built
/// the record; the store checks the transition and that the names are
/// approved candidates.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TieDecisionWrite {
    /// The candidates tied for first place (at least two).
    pub tied: Vec<i64>,
    /// The candidate the operator chose; one of `tied`.
    pub winner: i64,
    /// The typed reason, not empty.
    pub reason: String,
    /// The whole decision record (`evidence_format::TieDecision`) as JSON.
    pub record_json: String,
}

/// A stored tie decision.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredTieDecision {
    pub winner: i64,
    pub reason: String,
    pub record_json: String,
}

/// A stored approval.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredApproval {
    pub approved: Vec<i64>,
    pub record_json: String,
}

/// One recorded vacancy: an elected position that was vacated and the
/// position that replaced it (M7.4, decision 12).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VacancyRecord {
    pub id: i64,
    /// The position that was vacated; it keeps its result.
    pub position_id: i64,
    /// The next round, created in the same transaction.
    pub replacement_id: i64,
    /// The nominee who held the seat, as recorded when the winner was stored.
    pub holder_nominee_id: Option<i64>,
    pub reason: String,
    pub created_at: String,
}

/// The longest R5 note, in characters.
pub const R5_NOTE_MAX_CHARS: usize = 500;

/// The result of the check made inside publish (M7 decision 13).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PublishCheck {
    /// The run made just now.
    pub reconciliation: election_core::reconcile::Reconciliation,
    /// An R4 flag exists and an acknowledgement was given for this flag count.
    pub r4_acknowledged: bool,
    /// Publication may proceed.
    pub allowed: bool,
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

    /// Every ballot of a session ordered by inclusion hash, ascending and
    /// byte-wise (plan 8). This is the only way ballot rows are read (M7
    /// seam 3), so the order never depends on storage order.
    ///
    /// # Errors
    ///
    /// Fails if the database cannot be read or a stored hash is not 32 bytes.
    pub async fn ballots_sorted(&self, session_id: i64) -> Result<Vec<SealedBallot>, StoreError> {
        let rows: Vec<(Vec<u8>, Vec<u8>)> = sqlx::query_as(
            "SELECT inclusion_hash, sealed_payload FROM ballots
             WHERE position_session_id = ? ORDER BY inclusion_hash",
        )
        .bind(session_id)
        .fetch_all(&self.ballots_read)
        .await?;
        rows.into_iter()
            .map(|(hash, sealed_payload)| {
                let inclusion_hash = election_core::merkle::Hash::try_from(hash.as_slice())
                    .map_err(|_| {
                        StoreError::InvalidReference(
                            "a stored inclusion hash is not 32 bytes".into(),
                        )
                    })?;
                Ok(SealedBallot {
                    inclusion_hash,
                    sealed_payload,
                })
            })
            .collect()
    }

    /// Computes the Merkle root of a session's ballots and records it once in
    /// the audit log as `ballots_sealed` (`session`, `count`, `root`). Called
    /// by the close sequence after the final batch and the WAL checkpoint.
    /// Idempotent: a second call changes nothing and returns the recorded
    /// root, so a retry after a crash is safe.
    ///
    /// # Errors
    ///
    /// Fails if the session does not exist or is not closed, a ballot cannot be
    /// read, or the audit entry cannot be written. A recorded root that no longer matches
    /// the ballots is returned as `StoreError::InvalidReference`, never
    /// overwritten (R3 reports it).
    pub async fn seal_session_ballots(&self, session_id: i64) -> Result<SealedSession, StoreError> {
        let closed: Option<(Option<String>,)> =
            sqlx::query_as("SELECT closed_at FROM position_sessions WHERE id = ?")
                .bind(session_id)
                .fetch_optional(&self.main_read)
                .await?;
        match closed {
            None => return Err(StoreError::InvalidReference("unknown session".into())),
            Some((None,)) => {
                return Err(StoreError::InvalidReference(
                    "the session is not closed".into(),
                ));
            }
            Some((Some(_),)) => {}
        }
        let ballots = self.ballots_sorted(session_id).await?;
        let root = election_core::merkle::root_of_ballots(
            ballots
                .iter()
                .map(|b| (&b.inclusion_hash, b.sealed_payload.as_slice())),
        );
        let count = u64::try_from(ballots.len()).unwrap_or(u64::MAX);
        let prefix = format!("session={session_id}; ");
        let existing: Option<(String,)> = sqlx::query_as(
            "SELECT detail FROM audit_log
             WHERE action = 'ballots_sealed' AND substr(detail, 1, ?) = ?
             ORDER BY id LIMIT 1",
        )
        .bind(i64::try_from(prefix.len()).unwrap_or(i64::MAX))
        .bind(&prefix)
        .fetch_optional(&self.main_read)
        .await?;
        let detail = format!(
            "{prefix}count={count}; root={}",
            election_core::merkle::to_hex(&root)
        );
        match existing {
            Some((recorded,)) if recorded == detail => {}
            Some(_) => {
                return Err(StoreError::InvalidReference(
                    "the ballots no longer match the sealed root".into(),
                ));
            }
            None => {
                self.writer
                    .append_audit("system", "ballots_sealed", &detail)
                    .await?;
            }
        }
        Ok(SealedSession { count, root })
    }

    /// One [`Participant`] per participation row of a session, ordered by voter
    /// id, for reconciliation check R4. Reads `main.db` only; ballots are never
    /// involved, so nothing here can link a voter to a ballot.
    ///
    /// Scope is evaluated on the voter's roll values as stored at opening
    /// (M7 decision 9): district and section corrections approved after
    /// opening are un-applied by [`district_section_at_opening`] before the
    /// check, so a voter corrected to another district after opening is not
    /// flagged.
    ///
    /// # Errors
    ///
    /// Fails if the session or its position cannot be read, or a stored
    /// voter row is malformed.
    pub async fn participation_for_reconcile(
        &self,
        session_id: i64,
    ) -> Result<Vec<election_core::reconcile::Participant>, StoreError> {
        #[derive(sqlx::FromRow)]
        struct Row {
            voter_id: i64,
            voter_election_id: i64,
            birth_date: String,
            sex: String,
            district_id: i64,
            section_id: i64,
            position_election_id: i64,
            scope_kind: String,
            scope_district_id: Option<i64>,
            scope_section_id: Option<i64>,
            had_active_device: bool,
        }
        let (opened_at,): (String,) =
            sqlx::query_as("SELECT opened_at FROM position_sessions WHERE id = ?")
                .bind(session_id)
                .fetch_optional(&self.main_read)
                .await?
                .ok_or_else(|| StoreError::InvalidReference("unknown session".into()))?;
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT pa.voter_id AS voter_id,
                    v.election_id AS voter_election_id,
                    v.birth_date AS birth_date,
                    v.sex AS sex,
                    v.district_id AS district_id,
                    v.section_id AS section_id,
                    p.election_id AS position_election_id,
                    p.scope_kind AS scope_kind,
                    p.scope_district_id AS scope_district_id,
                    p.scope_section_id AS scope_section_id,
                    EXISTS (SELECT 1 FROM devices d
                            WHERE d.voter_id = pa.voter_id
                              AND d.status IN ('active', 'revoked')) AS had_active_device
             FROM participation pa
             JOIN voters v ON v.id = pa.voter_id
             JOIN position_sessions s ON s.id = pa.position_session_id
             JOIN positions p ON p.id = s.position_id
             WHERE pa.position_session_id = ?
             ORDER BY pa.voter_id",
        )
        .bind(session_id)
        .fetch_all(&self.main_read)
        .await?;
        let mut conn = self.main_read.acquire().await?;
        let geography = crate::writer::load_geography(&mut conn).await?;
        let mut participants = Vec::with_capacity(rows.len());
        for row in rows {
            let scope = crate::writer::to_core_scope(
                &row.scope_kind,
                row.scope_district_id,
                row.scope_section_id,
            )?;
            // Scope follows the roll as it was at opening (M7 decision 9):
            // a district or section correction approved after opening is
            // un-applied before the scope check.
            let (district_id, section_id) = district_section_at_opening(
                &mut conn,
                row.voter_id,
                row.district_id,
                row.section_id,
                &opened_at,
            )
            .await;
            let attrs = crate::build_voter_attrs(
                row.voter_id,
                &row.birth_date,
                &row.sex,
                district_id,
                section_id,
                None,
            )?;
            participants.push(election_core::reconcile::Participant {
                voter: attrs.id,
                on_roll: row.voter_election_id == row.position_election_id,
                in_scope: election_core::rules::eligible_to_vote(scope, &attrs, &geography),
                had_active_device: row.had_active_device,
            });
        }
        Ok(participants)
    }

    /// The `count` and `root` the session's `ballots_sealed` audit entry
    /// recorded, if the session was sealed.
    ///
    /// # Errors
    ///
    /// Fails if the database cannot be read or the entry is malformed.
    async fn recorded_seal(&self, session_id: i64) -> Result<Option<SealedSession>, StoreError> {
        let prefix = format!("session={session_id}; ");
        let row: Option<(String,)> = sqlx::query_as(
            "SELECT detail FROM audit_log
             WHERE action = 'ballots_sealed' AND substr(detail, 1, ?) = ?
             ORDER BY id LIMIT 1",
        )
        .bind(i64::try_from(prefix.len()).unwrap_or(i64::MAX))
        .bind(&prefix)
        .fetch_optional(&self.main_read)
        .await?;
        let Some((detail,)) = row else {
            return Ok(None);
        };
        let malformed =
            || StoreError::InvalidReference("a ballots_sealed entry is malformed".into());
        let body = detail.strip_prefix(&prefix).ok_or_else(malformed)?;
        let (count, root) = body.split_once("; root=").ok_or_else(malformed)?;
        let count = count
            .strip_prefix("count=")
            .and_then(|v| v.parse::<u64>().ok())
            .ok_or_else(malformed)?;
        let root = election_core::merkle::from_hex(root).ok_or_else(malformed)?;
        Ok(Some(SealedSession { count, root }))
    }

    /// The Merkle root that the session's `ballots_sealed` audit entry
    /// recorded, if the session was sealed.
    ///
    /// # Errors
    ///
    /// Fails if the database cannot be read or the entry holds no valid root.
    pub async fn recorded_sealed_root(
        &self,
        session_id: i64,
    ) -> Result<Option<election_core::merkle::Hash>, StoreError> {
        Ok(self
            .recorded_seal(session_id)
            .await?
            .map(|sealed| sealed.root))
    }

    /// Whether the session's tally is published and the session is not
    /// voided: the gate every public results read shares (M7.5). `false` for
    /// an unknown session too.
    ///
    /// # Errors
    ///
    /// Fails if the database cannot be read.
    pub async fn published_unvoided(&self, session_id: i64) -> Result<bool, StoreError> {
        let gate: Option<(bool, bool)> = sqlx::query_as(
            "SELECT t.published_at IS NOT NULL, s.voided_at IS NULL
             FROM position_sessions s
             LEFT JOIN tallies t ON t.position_session_id = s.id
             WHERE s.id = ?",
        )
        .bind(session_id)
        .fetch_optional(&self.main_read)
        .await?;
        Ok(matches!(gate, Some((true, true))))
    }

    /// Finds the ballot with this inclusion hash in any session, whether it
    /// is still in the spool or already in `ballots.db`. `None` when there is
    /// no such ballot, or its session is voided. Writes nothing.
    ///
    /// # Errors
    ///
    /// [`StoreError::Busy`] when the writer queue is full, a spool error, or a
    /// database error.
    pub async fn find_ballot(&self, hash: &[u8; 32]) -> Result<Option<BallotLocation>, StoreError> {
        // The spool first: the writer moves a ballot to `ballots.db` before it
        // deletes the segment, so a batch between the two reads cannot hide it.
        let mut session_id = self.writer.spooled_session(*hash).await?;
        if session_id.is_none() {
            let row: Option<(i64,)> =
                sqlx::query_as("SELECT position_session_id FROM ballots WHERE inclusion_hash = ?")
                    .bind(hash.as_slice())
                    .fetch_optional(&self.ballots_read)
                    .await?;
            session_id = row.map(|(id,)| id);
        }
        let Some(session_id) = session_id else {
            return Ok(None);
        };
        let row: Option<(i64, String, i64, bool, bool)> = sqlx::query_as(
            "SELECT p.election_id, p.title, s.stage,
                    t.published_at IS NOT NULL, s.voided_at IS NOT NULL
             FROM position_sessions s
             JOIN positions p ON p.id = s.position_id
             LEFT JOIN tallies t ON t.position_session_id = s.id
             WHERE s.id = ?",
        )
        .bind(session_id)
        .fetch_optional(&self.main_read)
        .await?;
        Ok(
            row.and_then(|(election_id, position_title, stage, counted, voided)| {
                let stage = Stage::from_number(stage)?;
                (!voided).then_some(BallotLocation {
                    election_id,
                    position_title,
                    stage,
                    counted,
                })
            }),
        )
    }

    /// The published ballot list of one session (M7.5-B): `None` unless the
    /// session's tally is published and the session is not voided. Reads
    /// `ballots.db` for the hashes and `main.db` for the seal record; the
    /// sealed payloads are dropped as soon as the hashes are taken.
    ///
    /// # Errors
    ///
    /// Fails if a database cannot be read, the session was never sealed, or
    /// the ballot count differs from the count `ballots_sealed` recorded.
    pub async fn published_ballots(
        &self,
        session_id: i64,
    ) -> Result<Option<PublishedBallots>, StoreError> {
        if !self.published_unvoided(session_id).await? {
            return Ok(None);
        }
        let Some(sealed) = self.recorded_seal(session_id).await? else {
            return Err(StoreError::InvalidReference(
                "a published session was never sealed".into(),
            ));
        };
        let ballots = self.ballots_sorted(session_id).await?;
        let count = u64::try_from(ballots.len()).unwrap_or(u64::MAX);
        if count != sealed.count {
            return Err(StoreError::InvalidReference(
                "the ballot count differs from the sealed count".into(),
            ));
        }
        Ok(Some(PublishedBallots {
            root: sealed.root,
            count,
            hashes: ballots.into_iter().map(|b| b.inclusion_hash).collect(),
        }))
    }

    /// Whether a published, unvoided session's ballot list holds this
    /// inclusion hash (M7.5-C, decision 14). Reads `ballots.db` only; it
    /// never touches `participation`, so a hit reveals nothing about who
    /// voted. `false` for an unpublished, voided or unknown session.
    ///
    /// # Errors
    ///
    /// Fails if a database cannot be read.
    pub async fn ballot_included(
        &self,
        session_id: i64,
        hash: &[u8; 32],
    ) -> Result<bool, StoreError> {
        if !self.published_unvoided(session_id).await? {
            return Ok(false);
        }
        let (count,): (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM ballots
             WHERE position_session_id = ? AND inclusion_hash = ?",
        )
        .bind(session_id)
        .bind(hash.as_slice())
        .fetch_one(&self.ballots_read)
        .await?;
        Ok(count > 0)
    }

    /// Runs R1 to R4 for a session without writing anything: the state the
    /// console shows. A run that must be on the record is
    /// [`Store::reconcile_session`].
    ///
    /// # Errors
    ///
    /// Fails if the session does not exist or a read fails. A failed check is
    /// a result, not an error.
    pub async fn reconciliation_report(
        &self,
        session_id: i64,
        spool: SpoolState,
    ) -> Result<ReconciliationReport, StoreError> {
        use election_core::reconcile::{Reconciliation, check_r1, check_r2, check_r3, check_r4};
        let participants = self.participation_for_reconcile(session_id).await?;
        let participation = u64::try_from(self.participation_count(session_id).await?)
            .map_err(|_| StoreError::InvalidReference("negative participation count".into()))?;
        let ballots = self.ballots_sorted(session_id).await?;
        let ballot_count = u64::try_from(ballots.len()).unwrap_or(u64::MAX);
        let recomputed = election_core::merkle::root_of_ballots(
            ballots
                .iter()
                .map(|b| (&b.inclusion_hash, b.sealed_payload.as_slice())),
        );
        let recorded = self.recorded_sealed_root(session_id).await?;
        let chain = election_core::audit::verify_chain(self.audit_entries().await?.iter());
        Ok(ReconciliationReport {
            result: Reconciliation {
                r1: check_r1(participation, ballot_count),
                r2: check_r2(spool.segments_remaining, spool.spooled_not_committed),
                r3: check_r3(recorded, recomputed, chain),
                r4: check_r4(participants),
            },
            participation,
            ballots: ballot_count,
        })
    }

    /// Runs reconciliation R1 to R4 for a session and records one
    /// `reconciliation` audit entry with a pass or fail per check and the
    /// counts, never a voter or a ballot. Safe to repeat: each run adds one
    /// entry. R2 takes the spool state from the caller (M7 decision 8).
    ///
    /// # Errors
    ///
    /// Fails if the session does not exist or a read or the audit write fails.
    /// A failed check is a result, not an error.
    pub async fn reconcile_session(
        &self,
        session_id: i64,
        spool: SpoolState,
    ) -> Result<election_core::reconcile::Reconciliation, StoreError> {
        use election_core::reconcile::{R1, R2, R3, R4};
        let ReconciliationReport {
            result,
            participation,
            ballots: ballot_count,
        } = self.reconciliation_report(session_id, spool).await?;
        let word = |pass: bool| if pass { "pass" } else { "fail" };
        let flags = result.audit_counts().1;
        let detail = format!(
            "session={session_id}; r1={}; r2={}; r3={}; r4={}; participation={participation}; \
             ballots={ballot_count}; r4_flags={flags}",
            word(result.r1 == R1::Pass),
            word(result.r2 == R2::Pass),
            word(result.r3 == R3::Pass),
            word(result.r4 == R4::Pass),
        );
        self.writer
            .append_audit("system", "reconciliation", &detail)
            .await?;
        Ok(result)
    }

    /// What the spool still holds for a session. With `rerun`, the batch
    /// writer runs once more first when records are left over (R2, M7
    /// decision 8); without it nothing is written, which is what a page that
    /// only displays the state uses.
    ///
    /// # Errors
    ///
    /// [`StoreError::Busy`] when the writer queue is full, a spool error, or a
    /// database error.
    pub async fn spool_state(
        &self,
        session_id: i64,
        rerun: bool,
    ) -> Result<SpoolState, StoreError> {
        self.writer.spool_state(session_id, rerun).await
    }

    /// The step that follows a close, after the final batch (M7 decision 2):
    /// reads the spool state (re-running the batch writer once if records are
    /// left), seals the ballots when the spool is empty, and runs R1 to R4,
    /// leaving one `ballots_sealed` entry (unless the spool was not empty) and
    /// one `reconciliation` entry. Safe to repeat.
    ///
    /// # Errors
    ///
    /// As [`Store::spool_state`], [`Store::seal_session_ballots`] and
    /// [`Store::reconcile_session`].
    pub async fn close_reconciliation(
        &self,
        session_id: i64,
    ) -> Result<election_core::reconcile::Reconciliation, StoreError> {
        let spool = self.spool_state(session_id, true).await?;
        if spool == SpoolState::EMPTY {
            self.seal_session_ballots(session_id).await?;
        }
        self.reconcile_session(session_id, spool).await
    }

    /// Closed, unvoided sessions that have no stored tally, oldest first.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn uncounted_sessions(&self) -> Result<Vec<i64>, StoreError> {
        let rows: Vec<(i64,)> = sqlx::query_as(
            "SELECT s.id FROM position_sessions s
             WHERE s.closed_at IS NOT NULL AND s.voided_at IS NULL
               AND NOT EXISTS (SELECT 1 FROM tallies t WHERE t.position_session_id = s.id)
             ORDER BY s.id",
        )
        .fetch_all(&self.main_read)
        .await?;
        Ok(rows.into_iter().map(|(id,)| id).collect())
    }

    /// The facts the stage rules need for a closed, unvoided session.
    ///
    /// # Errors
    ///
    /// [`StoreError::InvalidReference`] for an unknown, open or voided
    /// session; otherwise a database error.
    pub async fn session_facts(&self, session_id: i64) -> Result<SessionFacts, StoreError> {
        self.require_closed_session(session_id).await?;
        let row: (i64, i64, i64, String, Option<i64>) = sqlx::query_as(
            "SELECT s.position_id, p.election_id, s.stage, p.state, p.registered_count
             FROM position_sessions s JOIN positions p ON p.id = s.position_id
             WHERE s.id = ?",
        )
        .bind(session_id)
        .fetch_one(&self.main_read)
        .await?;
        let (position_id, election_id, stage, state, registered) = row;
        let nominee_ids: Vec<(i64,)> =
            sqlx::query_as("SELECT id FROM nominees WHERE position_id = ? ORDER BY id")
                .bind(position_id)
                .fetch_all(&self.main_read)
                .await?;
        Ok(SessionFacts {
            position_id,
            election_id,
            stage: election_core::session::Stage::from_number(stage)
                .ok_or_else(|| StoreError::InvalidReference("bad stage".into()))?,
            position_state: election_core::rules::PositionState::parse(&state)
                .ok_or(StoreError::PositionState)?,
            registered_count: registered.and_then(|n| u64::try_from(n).ok()),
            nominee_ids: nominee_ids.into_iter().map(|(id,)| id).collect(),
        })
    }

    /// Publishes a tally (M7 decision 13): re-runs R1 to R4 now, and only if
    /// they allow it, in one transaction sets `published_at` and
    /// `publish_reason` and applies `decision` to the position, with one
    /// `result_published` audit entry. A published tally never changes.
    ///
    /// # Errors
    ///
    /// [`StoreError::ReasonRequired`] for an empty reason;
    /// [`StoreError::InvalidReference`] when the session is not closed, was
    /// voided, has no tally or is already published;
    /// [`StoreError::PositionState`] when the position is not where the
    /// decision can apply; otherwise a database error.
    pub async fn publish_session(
        &self,
        session_id: i64,
        reason: &str,
        decision: PublishDecision,
        spool: SpoolState,
    ) -> Result<PublishResult, StoreError> {
        let reason = reason.trim();
        if reason.is_empty() {
            return Err(StoreError::ReasonRequired);
        }
        let check = self.publish_check(session_id, spool).await?;
        if !check.allowed {
            return Ok(PublishResult::Blocked(Box::new(check)));
        }
        self.writer
            .session_command(|reply| crate::writer::SessionCommand::PublishSession {
                session_id,
                reason: reason.to_owned(),
                decision,
                reply,
            })
            .await?;
        Ok(PublishResult::Published)
    }

    /// Stores the top-3 approval of a stage 1 session and moves its
    /// position from `top3_review` to `s2_ready`, with one `top3_approved`
    /// audit entry that carries every disqualification reason (M7.4).
    ///
    /// # Errors
    ///
    /// [`StoreError::InvalidReference`] when the session is not a closed,
    /// unvoided stage 1 session with a published tally, was already
    /// approved, or the list has a non-nominee or a wrong length;
    /// [`StoreError::PositionState`] when the position is not in review.
    pub async fn approve_top3(
        &self,
        session_id: i64,
        approval: ApprovalWrite,
    ) -> Result<(), StoreError> {
        self.writer
            .session_command(|reply| crate::writer::SessionCommand::ApproveTop3 {
                session_id,
                approval,
                reply,
            })
            .await
    }

    /// The stored approval of a stage 1 session, if any.
    ///
    /// # Errors
    ///
    /// Fails on a database error or an unreadable stored list.
    pub async fn approval(&self, session_id: i64) -> Result<Option<StoredApproval>, StoreError> {
        let row: Option<(String, Option<String>)> = sqlx::query_as(
            "SELECT approved_list, reasons FROM approvals
             WHERE position_session_id = ?",
        )
        .bind(session_id)
        .fetch_optional(&self.main_read)
        .await?;
        let Some((list, record)) = row else {
            return Ok(None);
        };
        let approved = parse_id_list(&list)?;
        Ok(Some(StoredApproval {
            approved,
            record_json: record.unwrap_or_default(),
        }))
    }

    /// Stores the first-place tie decision of a closed stage 2 session
    /// in that session's `approvals` row (the approved list copied,
    /// `tie_decisions` and `reasons` set), with one `tie_decided` audit entry.
    /// The position stays `s2_closed`; publishing applies the winner.
    ///
    /// # Errors
    ///
    /// [`StoreError::InvalidReference`] when the session is not a closed,
    /// unvoided stage 2 session with an unpublished tally and no earlier
    /// decision, the reason is empty, fewer than two candidates are tied, the
    /// winner is not among them or a name is not an approved candidate;
    /// [`StoreError::PositionState`] when the position is not `s2_closed`.
    pub async fn decide_tie(
        &self,
        session_id: i64,
        decision: TieDecisionWrite,
    ) -> Result<(), StoreError> {
        self.writer
            .session_command(|reply| crate::writer::SessionCommand::DecideTie {
                session_id,
                decision,
                reply,
            })
            .await
    }

    /// The stored tie decision of a stage 2 session, if any.
    ///
    /// # Errors
    ///
    /// Fails on a database error or an unreadable stored decision.
    pub async fn tie_decision(
        &self,
        session_id: i64,
    ) -> Result<Option<StoredTieDecision>, StoreError> {
        type TieDecisionRow = (Option<String>, Option<String>);
        let row: Option<TieDecisionRow> = sqlx::query_as(
            "SELECT a.tie_decisions, a.reasons FROM approvals a
             JOIN position_sessions s ON s.id = a.position_session_id
             WHERE a.position_session_id = ? AND s.stage = 2",
        )
        .bind(session_id)
        .fetch_optional(&self.main_read)
        .await?;
        let Some((Some(recorded), record)) = row else {
            return Ok(None);
        };
        let unreadable =
            || StoreError::InvalidReference("the stored tie decision is unreadable".into());
        let (winner, reason) = recorded
            .strip_prefix("winner=")
            .and_then(|rest| rest.split_once("; reason="))
            .ok_or_else(unreadable)?;
        Ok(Some(StoredTieDecision {
            winner: winner.parse().map_err(|_| unreadable())?,
            reason: reason.to_owned(),
            record_json: record.unwrap_or_default(),
        }))
    }

    /// The approved stage 2 candidates of a position (M7.4): the list of the
    /// latest unvoided stage 1 session that has an approval, in nominee
    /// id order. `None` until such an approval exists.
    ///
    /// # Errors
    ///
    /// Fails on a database error or an unreadable stored list.
    pub async fn stage2_candidates(
        &self,
        position_id: i64,
    ) -> Result<Option<Vec<i64>>, StoreError> {
        let row: Option<(String,)> = sqlx::query_as(
            "SELECT a.approved_list FROM approvals a
             JOIN position_sessions s ON s.id = a.position_session_id
             WHERE s.position_id = ? AND s.stage = 1 AND s.voided_at IS NULL
             ORDER BY s.id DESC LIMIT 1",
        )
        .bind(position_id)
        .fetch_optional(&self.main_read)
        .await?;
        let Some((list,)) = row else {
            return Ok(None);
        };
        let mut ids = parse_id_list(&list)?;
        ids.sort_unstable();
        Ok(Some(ids))
    }

    /// The candidate call of the ballot page (M6.3, M7.4): stage 1 lists every
    /// nominee, stage 2 only the approved list. Both are in `nominees.id`
    /// order, the same for everyone. Stage 2 without an approval is empty.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn ballot_candidates(
        &self,
        position_id: i64,
        stage: election_core::session::Stage,
    ) -> Result<Vec<crate::NomineeRecord>, StoreError> {
        let nominees = self.nominees(position_id).await?;
        match stage {
            Stage::One => Ok(nominees),
            Stage::Two => {
                let approved = self
                    .stage2_candidates(position_id)
                    .await?
                    .unwrap_or_default();
                Ok(nominees
                    .into_iter()
                    .filter(|nominee| approved.contains(&nominee.id))
                    .collect())
            }
        }
    }

    /// The election a session belongs to, if the session exists.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn session_election_id(&self, session_id: i64) -> Result<Option<i64>, StoreError> {
        let row: Option<(i64,)> = sqlx::query_as(
            "SELECT p.election_id FROM position_sessions s
             JOIN positions p ON p.id = s.position_id WHERE s.id = ?",
        )
        .bind(session_id)
        .fetch_optional(&self.main_read)
        .await?;
        Ok(row.map(|(id,)| id))
    }

    /// The newest closed, unvoided session of a position, if any.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn latest_closed_session(&self, position_id: i64) -> Result<Option<i64>, StoreError> {
        let row: Option<(i64,)> = sqlx::query_as(
            "SELECT id FROM position_sessions
             WHERE position_id = ? AND closed_at IS NOT NULL AND voided_at IS NULL
             ORDER BY id DESC LIMIT 1",
        )
        .bind(position_id)
        .fetch_optional(&self.main_read)
        .await?;
        Ok(row.map(|(id,)| id))
    }

    /// Records the operator's typed acknowledgement of an R4 flag (M7 decision
    /// 8). It re-runs R1 to R4 first and refuses unless R4 is flagged now, so
    /// an acknowledgement always names the flag count it was given for
    /// (`flags=N` in the `r4_acknowledged` entry). If the count later changes,
    /// the acknowledgement no longer counts and a new one is needed. The entry
    /// holds the count and the reason only, never a voter.
    ///
    /// # Errors
    ///
    /// [`StoreError::InvalidReference`] for an unknown, open or voided session,
    /// an empty reason, or an R4 that does not flag anything; otherwise a
    /// database error.
    pub async fn acknowledge_r4(
        &self,
        session_id: i64,
        actor: &str,
        reason: &str,
        spool: SpoolState,
    ) -> Result<usize, StoreError> {
        let reason = reason.trim();
        if reason.is_empty() {
            return Err(StoreError::InvalidReference(
                "an acknowledgement needs a reason".into(),
            ));
        }
        self.require_closed_session(session_id).await?;
        let run = self.reconcile_session(session_id, spool).await?;
        let flags = run.audit_counts().1;
        if flags == 0 {
            return Err(StoreError::InvalidReference(
                "reconciliation R4 flags nothing, so there is nothing to acknowledge".into(),
            ));
        }
        self.writer
            .append_audit(
                actor,
                "r4_acknowledged",
                &format!("session={session_id}; flags={flags}; reason={reason}"),
            )
            .await?;
        Ok(flags)
    }

    /// Whether an `r4_acknowledged` entry exists for this session that was
    /// given for exactly `flags` flags.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn r4_acknowledged(&self, session_id: i64, flags: usize) -> Result<bool, StoreError> {
        let prefix = format!("session={session_id}; flags={flags}; ");
        let row: Option<(i64,)> = sqlx::query_as(
            "SELECT id FROM audit_log
             WHERE action = 'r4_acknowledged' AND substr(detail, 1, ?) = ?
             LIMIT 1",
        )
        .bind(i64::try_from(prefix.len()).unwrap_or(i64::MAX))
        .bind(&prefix)
        .fetch_optional(&self.main_read)
        .await?;
        Ok(row.is_some())
    }

    /// The publish check (M7 decision 13): runs R1 to R4 again now, never
    /// trusting an earlier run, and says whether publication may proceed. The
    /// run writes its one `reconciliation` entry like any other.
    ///
    /// # Errors
    ///
    /// Fails if the session does not exist or a read or the audit write fails.
    /// A failed check is a result, not an error.
    pub async fn publish_check(
        &self,
        session_id: i64,
        spool: SpoolState,
    ) -> Result<PublishCheck, StoreError> {
        let reconciliation = self.reconcile_session(session_id, spool).await?;
        let flags = reconciliation.audit_counts().1;
        let r4_acknowledged = flags > 0 && self.r4_acknowledged(session_id, flags).await?;
        let allowed = reconciliation.allows_publish(r4_acknowledged);
        Ok(PublishCheck {
            reconciliation,
            r4_acknowledged,
            allowed,
        })
    }

    /// Records the optional R5 note typed after the event (the manual
    /// check of the printed report). It does not gate anything.
    ///
    /// # Errors
    ///
    /// [`StoreError::InvalidReference`] for an unknown or open session or a
    /// note that is empty or longer than [`R5_NOTE_MAX_CHARS`]; otherwise a
    /// database error.
    pub async fn record_r5_note(
        &self,
        session_id: i64,
        actor: &str,
        note: &str,
    ) -> Result<(), StoreError> {
        let note = note.trim();
        if note.is_empty() || note.chars().count() > R5_NOTE_MAX_CHARS {
            return Err(StoreError::InvalidReference(format!(
                "an R5 note is 1 to {R5_NOTE_MAX_CHARS} characters"
            )));
        }
        self.require_closed_session(session_id).await?;
        self.writer
            .append_audit(
                actor,
                "r5_recorded",
                &format!("session={session_id}; note={note}"),
            )
            .await?;
        Ok(())
    }

    /// The R5 notes recorded for a session, oldest first.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn r5_notes(&self, session_id: i64) -> Result<Vec<String>, StoreError> {
        let prefix = format!("session={session_id}; note=");
        let rows: Vec<(String,)> = sqlx::query_as(
            "SELECT detail FROM audit_log
             WHERE action = 'r5_recorded' AND substr(detail, 1, ?) = ?
             ORDER BY id",
        )
        .bind(i64::try_from(prefix.len()).unwrap_or(i64::MAX))
        .bind(&prefix)
        .fetch_all(&self.main_read)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(detail,)| detail[prefix.len()..].to_owned())
            .collect())
    }

    /// Refuses a session that does not exist, is still open or was voided.
    async fn require_closed_session(&self, session_id: i64) -> Result<(), StoreError> {
        let row: Option<(Option<String>, Option<String>)> =
            sqlx::query_as("SELECT closed_at, voided_at FROM position_sessions WHERE id = ?")
                .bind(session_id)
                .fetch_optional(&self.main_read)
                .await?;
        match row {
            None => Err(StoreError::InvalidReference("unknown session".into())),
            Some((None, _)) => Err(StoreError::InvalidReference(
                "the session is not closed".into(),
            )),
            Some((_, Some(_))) => Err(StoreError::InvalidReference(
                "the session was voided".into(),
            )),
            Some((Some(_), None)) => Ok(()),
        }
    }

    /// Reads what the evidence package of a closed session is built from.
    ///
    /// Stage 2 candidates come from the top-3 approval; a stage 2
    /// session without one is refused.
    ///
    /// # Errors
    ///
    /// Fails if the session is unknown, open or voided, the election has no
    /// key or no frozen roll, the position has no `R`, the session is stage 2
    /// without an approval, or a read fails.
    pub async fn evidence_facts(&self, session_id: i64) -> Result<EvidenceFacts, StoreError> {
        let bad = |what: &str| StoreError::InvalidReference(what.to_owned());
        // election id, election name, public key, position id, title, stage,
        // roll hash, registered count, closed_at, voided_at
        type FactsRow = (
            i64,
            String,
            Option<Vec<u8>>,
            i64,
            String,
            i64,
            Option<String>,
            Option<i64>,
            Option<String>,
            Option<String>,
        );
        let row: Option<FactsRow> = sqlx::query_as(
            "SELECT e.id, e.name, k.public_key, p.id, p.title, s.stage, e.roll_hash,
                    p.registered_count, s.closed_at, s.voided_at
             FROM position_sessions s
             JOIN positions p ON p.id = s.position_id
             JOIN elections e ON e.id = p.election_id
             LEFT JOIN session_ballot_keys k ON k.position_session_id = s.id
             WHERE s.id = ?",
        )
        .bind(session_id)
        .fetch_optional(&self.main_read)
        .await?;
        let Some((
            election_id,
            election_name,
            public_key,
            position_id,
            position_title,
            stage,
            roll_hash,
            registered,
            closed_at,
            voided_at,
        )) = row
        else {
            return Err(bad("unknown session"));
        };
        if closed_at.is_none() {
            return Err(bad("the session is not closed"));
        }
        if voided_at.is_some() {
            return Err(bad("the session was voided"));
        }
        let stage = Stage::from_number(stage).ok_or_else(|| bad("bad stage"))?;
        let ballot_public_key = public_key.ok_or_else(|| bad("the session has no ballot key"))?;
        let roll_hash = roll_hash.ok_or_else(|| bad("the election roll is not frozen"))?;
        let registered_count = registered
            .and_then(|r| u64::try_from(r).ok())
            .ok_or_else(|| bad("the position has no registered count"))?;
        let candidates = self
            .ballot_candidates(position_id, stage)
            .await?
            .into_iter()
            .map(|n| (n.id, n.display_name))
            .collect::<Vec<_>>();
        if stage == Stage::Two && candidates.is_empty() {
            return Err(bad("stage 2 evidence needs the top-3 approval"));
        }
        let participation = u64::try_from(self.participation_count(session_id).await?)
            .map_err(|_| bad("negative participation count"))?;
        Ok(EvidenceFacts {
            election_id,
            election_name,
            ballot_public_key,
            position_id,
            position_title,
            session_id,
            stage,
            roll_hash,
            registered_count,
            candidates,
            participation,
            ballots: self.ballots_sorted(session_id).await?,
            recorded_root: self.recorded_sealed_root(session_id).await?,
            audit: self.audit_entries().await?,
        })
    }

    /// Writes the tally, the evidence package and one `tally_computed`
    /// audit entry in one transaction. Write-once per session.
    ///
    /// # Errors
    ///
    /// Fails, writing nothing, if the session is unknown, open, voided or
    /// already tallied.
    pub async fn record_tally(&self, session_id: i64, tally: TallyWrite) -> Result<(), StoreError> {
        self.writer
            .session_command(|reply| SessionCommand::RecordTally {
                session_id,
                tally,
                reply,
            })
            .await
    }

    /// The stored tally of a session, if it was tallied. A repeat tally
    /// request returns this and counts nothing again.
    ///
    /// # Errors
    ///
    /// Fails if the database cannot be read.
    pub async fn stored_tally(&self, session_id: i64) -> Result<Option<StoredTally>, StoreError> {
        // counts_json, invalid_count, merkle_root, package, published_at
        type TallyRow = (String, i64, String, Vec<u8>, Option<String>);
        let row: Option<TallyRow> = sqlx::query_as(
            "SELECT t.counts, t.invalid_count, t.merkle_root, e.package,
                        t.published_at
                 FROM tallies t
                 JOIN evidence_packages e ON e.position_session_id = t.position_session_id
                 WHERE t.position_session_id = ?",
        )
        .bind(session_id)
        .fetch_optional(&self.main_read)
        .await?;
        Ok(row.map(
            |(counts_json, invalid, merkle_root, package, published_at)| StoredTally {
                counts_json,
                invalid: u64::try_from(invalid).unwrap_or(0),
                merkle_root,
                package,
                published: published_at.is_some(),
            },
        ))
    }

    /// Every published tally, oldest first (publication time, then session id).
    /// A tally that is not published, or whose session was voided, is never
    /// listed: this is the only read behind the public results.
    ///
    /// # Errors
    ///
    /// Fails if the database cannot be read.
    pub async fn published_results(&self) -> Result<Vec<PublishedResult>, StoreError> {
        // session, position, election, stage, counts, root, published_at,
        // position title, election name, elected nominee, reason
        type Row = (
            i64,
            i64,
            i64,
            i64,
            String,
            String,
            String,
            String,
            String,
            Option<i64>,
            Option<String>,
        );
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT s.id, s.position_id, p.election_id, s.stage, t.counts, t.merkle_root,
                    t.published_at, p.title, e.name, p.elected_nominee_id, p.elected_reason
             FROM tallies t
             JOIN position_sessions s ON s.id = t.position_session_id
             JOIN positions p ON p.id = s.position_id
             JOIN elections e ON e.id = p.election_id
             WHERE t.published_at IS NOT NULL AND s.voided_at IS NULL
             ORDER BY t.published_at, s.id",
        )
        .fetch_all(&self.main_read)
        .await?;
        let mut out = Vec::with_capacity(rows.len());
        for (
            session_id,
            position_id,
            election_id,
            stage,
            counts_json,
            merkle_root,
            published_at,
            position_title,
            election_name,
            elected,
            reason,
        ) in rows
        {
            let stage = Stage::from_number(stage).ok_or_else(|| StoreError::StartupCheck {
                check: "published results",
                detail: format!("session {session_id} has stage {stage}"),
            })?;
            let nominees: Vec<(i64, String)> = sqlx::query_as(
                "SELECT id, display_name FROM nominees WHERE position_id = ? ORDER BY id",
            )
            .bind(position_id)
            .fetch_all(&self.main_read)
            .await?;
            // The position holds one winner. It belongs to this session only
            // when the rule that recorded it is this stage's own.
            let winner = match (elected, reason) {
                (Some(id), Some(rule))
                    if (stage == Stage::One && rule == "stage1_two_thirds")
                        || (stage == Stage::Two && rule.starts_with("stage2_")) =>
                {
                    nominees
                        .iter()
                        .find(|(nominee, _)| *nominee == id)
                        .map(|(_, name)| (id, name.clone(), rule))
                }
                _ => None,
            };
            out.push(PublishedResult {
                session_id,
                position_id,
                election_id,
                election_name,
                position_title,
                stage,
                counts_json,
                merkle_root,
                published_at,
                nominees,
                winner,
            });
        }
        Ok(out)
    }

    /// Everything the printed results page shows for one election (M7.5-F):
    /// every position, its published tallies with ballot counts, vacancy
    /// lines, R5 notes and the audit head. `None` for an unknown election.
    ///
    /// # Errors
    ///
    /// Fails on a database error or an invalid stored stage.
    pub async fn print_facts(&self, election_id: i64) -> Result<Option<PrintFacts>, StoreError> {
        let name: Option<(String,)> = sqlx::query_as("SELECT name FROM elections WHERE id = ?")
            .bind(election_id)
            .fetch_optional(&self.main_read)
            .await?;
        let Some((election_name,)) = name else {
            return Ok(None);
        };
        let positions = self.positions(election_id).await?;
        let published: Vec<PublishedResult> = self
            .published_results()
            .await?
            .into_iter()
            .filter(|result| result.election_id == election_id)
            .collect();
        let vacancies = self.vacancies(election_id).await?;
        let title_of = |position_id: i64| {
            positions
                .iter()
                .find(|p| p.id == position_id)
                .map_or_else(String::new, |p| p.title.clone())
        };
        let audit_head_hash = self
            .recent_audit(1)
            .await?
            .into_iter()
            .next()
            .map_or_else(String::new, |entry| entry.hash);
        let mut out = Vec::with_capacity(positions.len());
        for position in &positions {
            let results: Vec<PublishedResult> = published
                .iter()
                .filter(|result| result.position_id == position.id)
                .cloned()
                .collect();
            let mut ballot_counts = Vec::with_capacity(results.len());
            let mut r5_notes = Vec::new();
            for result in &results {
                let count = self.ballot_count(result.session_id).await?;
                ballot_counts.push((result.session_id, u64::try_from(count).unwrap_or(u64::MAX)));
                r5_notes.extend(self.r5_notes(result.session_id).await?);
            }
            let own_vacancies: Vec<&VacancyRecord> = vacancies
                .iter()
                .filter(|v| v.position_id == position.id)
                .collect();
            let nominee_names = if own_vacancies.is_empty() {
                Vec::new()
            } else {
                self.nominees(position.id).await?
            };
            let vacancy_lines = own_vacancies
                .iter()
                .map(|v| PrintVacancy {
                    holder_name: v.holder_nominee_id.and_then(|id| {
                        nominee_names
                            .iter()
                            .find(|n| n.id == id)
                            .map(|n| n.display_name.clone())
                    }),
                    reason: v.reason.clone(),
                    replacement_title: title_of(v.replacement_id),
                })
                .collect();
            out.push(PrintPositionFacts {
                position_id: position.id,
                title: position.title.clone(),
                results,
                ballot_counts,
                vacancies: vacancy_lines,
                r5_notes,
            });
        }
        Ok(Some(PrintFacts {
            election_name,
            positions: out,
            audit_head_hash,
        }))
    }

    /// Every session of an election's positions, oldest first, for the
    /// operator results overview (M7.5-A). Status words only: no counts, no
    /// ballot, no voter.
    ///
    /// # Errors
    ///
    /// Fails if the database cannot be read or a stored stage is invalid.
    pub async fn tally_overview(
        &self,
        election_id: i64,
    ) -> Result<Vec<TallyOverviewRow>, StoreError> {
        // session, position, title, stage, closed, voided, tallied, published
        type Row = (i64, i64, String, i64, bool, bool, bool, bool);
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT s.id, s.position_id, p.title, s.stage,
                    s.closed_at IS NOT NULL, s.voided_at IS NOT NULL,
                    t.position_session_id IS NOT NULL, t.published_at IS NOT NULL
             FROM position_sessions s
             JOIN positions p ON p.id = s.position_id
             LEFT JOIN tallies t ON t.position_session_id = s.id
             WHERE p.election_id = ?
             ORDER BY s.id",
        )
        .bind(election_id)
        .fetch_all(&self.main_read)
        .await?;
        rows.into_iter()
            .map(
                |(
                    session_id,
                    position_id,
                    position_title,
                    stage,
                    closed,
                    voided,
                    tallied,
                    published,
                )| {
                    Ok(TallyOverviewRow {
                        session_id,
                        position_id,
                        position_title,
                        stage: Stage::from_number(stage).ok_or_else(|| {
                            StoreError::StartupCheck {
                                check: "results overview",
                                detail: format!("session {session_id} has stage {stage}"),
                            }
                        })?,
                        closed,
                        voided,
                        tallied,
                        published,
                    })
                },
            )
            .collect()
    }

    /// Records participation for a group of submits in one transaction and
    /// returns one outcome per entry, in order (M6.4 group commit). Idempotent:
    /// an entry whose voter already has a row for the session is not written
    /// again and comes back with `newly_recorded = false`.
    ///
    /// # Errors
    ///
    /// Fails, writing nothing, if a session or voter does not exist or the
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

    /// Vacates an elected position and creates its linked next round, in one
    /// transaction with one `position_vacated` audit entry (M7.4, decision
    /// 12). The original becomes `vacated` and keeps its result; the new
    /// position has the same title, scope, rules, stage lengths and
    /// `registered_count` (never recomputed), a round number in its title and
    /// the nominee list copied in id order without the previous holder unless
    /// `allow_previous_holder`. It is `ready`, or `draft` when no nominee is
    /// left to copy. Returns the new position's id.
    ///
    /// # Errors
    ///
    /// [`StoreError::ReasonRequired`] for an empty reason;
    /// [`StoreError::ElectionNotOpen`] unless the election is open;
    /// [`StoreError::PositionState`] unless the position is `elected`;
    /// otherwise a database error.
    pub async fn vacate_position(
        &self,
        position_id: i64,
        reason: &str,
        allow_previous_holder: bool,
    ) -> Result<i64, StoreError> {
        let reason = reason.to_owned();
        self.writer
            .session_command(|reply| SessionCommand::Vacate {
                position_id,
                reason,
                allow_previous_holder,
                reply,
            })
            .await
    }

    /// Every vacancy of an election, oldest first, each with the position
    /// that replaced the vacated one.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn vacancies(&self, election_id: i64) -> Result<Vec<VacancyRecord>, StoreError> {
        let rows: Vec<(i64, i64, i64, Option<i64>, String, String)> = sqlx::query_as(
            "SELECT v.id, v.position_id, r.id, v.holder_nominee_id, v.reason, v.created_at
             FROM vacancies v
             JOIN positions o ON o.id = v.position_id
             JOIN positions r ON r.vacated_from_id = o.id
             WHERE o.election_id = ?
             ORDER BY v.id",
        )
        .bind(election_id)
        .fetch_all(&self.main_read)
        .await?;
        Ok(rows
            .into_iter()
            .map(
                |(id, position_id, replacement_id, holder_nominee_id, reason, created_at)| {
                    VacancyRecord {
                        id,
                        position_id,
                        replacement_id,
                        holder_nominee_id,
                        reason,
                        created_at,
                    }
                },
            )
            .collect())
    }
}

/// The district and section a voter had when a session opened (M7 decision 9).
///
/// `voter_corrections` is append-only and its decisions carry a `decided_at`,
/// so the opening values are rebuilt by un-applying every approved district
/// or section correction decided after `opened_at`, newest first — the exact
/// reverse of how the writer applies them. A district correction moves the
/// section to a same-named section of the new district, so the current
/// section name is also the old one. A name that no longer resolves keeps the
/// current value, so an unclear history flags the voter rather than hiding
/// one. A read error also keeps the current values; the scope check stays
/// fail-closed.
async fn district_section_at_opening(
    conn: &mut SqliteConnection,
    voter_id: i64,
    mut district_id: i64,
    mut section_id: i64,
    opened_at: &str,
) -> (i64, i64) {
    let rows: Vec<(String, Option<String>)> = match sqlx::query_as(
        "SELECT field, old_value FROM voter_corrections
         WHERE voter_id = ? AND status = 'approved'
           AND field IN ('district', 'section') AND decided_at > ?
         ORDER BY decided_at",
    )
    .bind(voter_id)
    .bind(opened_at)
    .fetch_all(&mut *conn)
    .await
    {
        Ok(rows) => rows,
        Err(_) => return (district_id, section_id),
    };
    for (field, old_value) in rows.iter().rev() {
        let Some(old) = old_value
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        match field.as_str() {
            "district" => {
                let old_district: Option<(i64,)> =
                    sqlx::query_as("SELECT id FROM districts WHERE name = ? COLLATE NOCASE")
                        .bind(old)
                        .fetch_optional(&mut *conn)
                        .await
                        .ok()
                        .flatten();
                let Some((old_district,)) = old_district else {
                    continue;
                };
                let section_name: Option<(String,)> =
                    sqlx::query_as("SELECT name FROM sections WHERE id = ?")
                        .bind(section_id)
                        .fetch_optional(&mut *conn)
                        .await
                        .ok()
                        .flatten();
                let Some((section_name,)) = section_name else {
                    continue;
                };
                let old_section: Option<(i64,)> = sqlx::query_as(
                    "SELECT id FROM sections WHERE district_id = ? AND name = ? COLLATE NOCASE",
                )
                .bind(old_district)
                .bind(&section_name)
                .fetch_optional(&mut *conn)
                .await
                .ok()
                .flatten();
                if let Some((old_section,)) = old_section {
                    district_id = old_district;
                    section_id = old_section;
                }
            }
            "section" => {
                let old_section: Option<(i64,)> = sqlx::query_as(
                    "SELECT id FROM sections WHERE district_id = ? AND name = ? COLLATE NOCASE",
                )
                .bind(district_id)
                .bind(old)
                .fetch_optional(&mut *conn)
                .await
                .ok()
                .flatten();
                if let Some((old_section,)) = old_section {
                    section_id = old_section;
                }
            }
            _ => {}
        }
    }
    (district_id, section_id)
}

/// Parses a stored `[1,2,3]` nominee list.
pub(crate) fn parse_id_list(list: &str) -> Result<Vec<i64>, StoreError> {
    list.trim_matches(['[', ']'])
        .split(',')
        .filter(|part| !part.trim().is_empty())
        .map(|part| part.trim().parse::<i64>())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| StoreError::InvalidReference("the stored approval list is unreadable".into()))
}
