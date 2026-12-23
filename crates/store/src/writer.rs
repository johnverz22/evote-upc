//! The single writer task. Handlers send typed commands and await a reply; they
//! never hold a write connection or open a transaction themselves.

mod sessions;

pub(crate) use sessions::SessionCommand;

use election_core::audit::{self, AuditRecord, GENESIS_HASH};
use election_core::domain::{
    CivilDate, DistrictId, Geography, NomineeRules, Position as CorePosition, PositionId,
    Scope as CoreScope, Section as CoreSection, SectionId, VoterAttributes, registered_voter_count,
};
use election_core::rules::{EventAction, EventStatus, position_is_in_event_scope};
use roll::{ReferenceData, Voter, normalize_license, validate_voter};
use sqlx::{Connection, SqliteConnection};
use std::collections::{HashMap, HashSet};
use tokio::sync::{mpsc, oneshot};

use crate::{
    AdminSettings, BallotTotals, ElectionScope, ParticipationEntry, ParticipationOutcome,
    PinAttemptResult, PositionInput, ReplayedSession, SpoolFiles, StagedCorrection, StoreError,
    StoredVoter, SubmitItem, SubmitOutcome,
};

const QUEUE_CAPACITY: usize = 256;
/// The most submits one group commit takes: one `fdatasync` and one SQLite
/// transaction for up to this many voters (M6 decision 7).
const MAX_SUBMIT_GROUP: usize = 64;
/// A session's waiting ballots move into `ballots.db` once this many are in the
/// spool (M6 decision 10). Below it they wait for the close.
const BATCH_AT: usize = 20;

enum Command {
    Session(SessionCommand),
    Submit {
        item: SubmitItem,
        reply: oneshot::Sender<Result<SubmitOutcome, StoreError>>,
    },
    CreateElection {
        name: String,
        date: String,
        scope: ElectionScope,
        reply: oneshot::Sender<Result<i64, StoreError>>,
    },
    StartRegistration {
        election_id: i64,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    CreateOperator {
        username: String,
        password_hash: String,
        reply: oneshot::Sender<Result<i64, StoreError>>,
    },
    ResetOperator {
        username: String,
        password_hash: String,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    AppendAudit {
        actor: String,
        action: String,
        detail: String,
        reply: oneshot::Sender<Result<AuditRecord, StoreError>>,
    },
    CommitRoll {
        election_id: i64,
        rows: Vec<Voter>,
        update_matches: bool,
        confirm_new_references: bool,
        reply: oneshot::Sender<Result<(usize, usize), StoreError>>,
    },
    FreezeRoll {
        election_id: i64,
        reply: oneshot::Sender<Result<String, StoreError>>,
    },
    RemoveLicenseLevel {
        name: String,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    CreateDistrict {
        name: String,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    CreateSection {
        district: String,
        name: String,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    CreateLicenseLevel {
        name: String,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    RenameDistrict {
        old_name: String,
        new_name: String,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    RenameSection {
        district: String,
        old_name: String,
        new_name: String,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    RenameLicenseLevel {
        old_name: String,
        new_name: String,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    ReorderLicenseLevels {
        names: Vec<String>,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    CreatePosition {
        election_id: i64,
        input: PositionInput,
        reply: oneshot::Sender<Result<i64, StoreError>>,
    },
    UpdatePosition {
        position_id: i64,
        input: PositionInput,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    ReorderPositions {
        election_id: i64,
        ids: Vec<i64>,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    AddRollNominee {
        position_id: i64,
        voter_id: i64,
        exception_reason: Option<String>,
        reply: oneshot::Sender<Result<i64, StoreError>>,
    },
    AddOutsideNominee {
        position_id: i64,
        name: String,
        note: Option<String>,
        exception_reason: String,
        reply: oneshot::Sender<Result<i64, StoreError>>,
    },
    RemoveNominee {
        nominee_id: i64,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    MarkPositionReady {
        position_id: i64,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    OpenElection {
        election_id: i64,
        reason: String,
        reply: oneshot::Sender<Result<String, StoreError>>,
    },
    CloseElection {
        election_id: i64,
        reason: String,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    UpdateAdminSettings {
        settings: AdminSettings,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    SetStageNames {
        election_id: i64,
        stage1: String,
        stage2: String,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    SetAllStageDurations {
        election_id: i64,
        seconds: u32,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    UpdateElectionDetails {
        election_id: i64,
        name: String,
        date: String,
        scope: ElectionScope,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    SetVoterAddress {
        value: String,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    RemovePosition {
        position_id: i64,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    FinishBallots {
        position_session_id: i64,
        reply: oneshot::Sender<Result<BallotTotals, StoreError>>,
    },
    SpoolState {
        position_session_id: i64,
        rerun: bool,
        reply: oneshot::Sender<Result<crate::SpoolState, StoreError>>,
    },
    ReplaySpool {
        reply: oneshot::Sender<Result<Vec<ReplayedSession>, StoreError>>,
    },
    RecordParticipation {
        entries: Vec<ParticipationEntry>,
        reply: oneshot::Sender<Result<Vec<ParticipationOutcome>, StoreError>>,
    },
    DecideCorrection {
        correction_id: i64,
        approve: bool,
        reason: String,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    ImportElectionPublicKey {
        election_id: i64,
        public_key: Vec<u8>,
        reply: oneshot::Sender<Result<String, StoreError>>,
    },
    ImportWriteOnceKey {
        election_id: i64,
        kind: WriteOnceKey,
        value: String,
        reply: oneshot::Sender<Result<String, StoreError>>,
    },
    EnrollDevice {
        election_id: i64,
        voter_id: i64,
        token_hash: String,
        pin_hash: String,
        label: String,
        corrections: Vec<StagedCorrection>,
        reply: oneshot::Sender<Result<String, StoreError>>,
    },
    RecordPinAttempt {
        device_id: i64,
        success: bool,
        reply: oneshot::Sender<Result<PinAttemptResult, StoreError>>,
    },
    ApproveDevice {
        device_id: i64,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    RevokeDevice {
        device_id: i64,
        reason: String,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    ClearDeviceLockout {
        device_id: i64,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
}

#[derive(Clone)]
pub(crate) struct WriterHandle {
    tx: mpsc::Sender<Command>,
}

impl WriterHandle {
    /// Starts the writer task, which owns both write connections and the spool
    /// until every handle is dropped.
    pub(crate) fn spawn(
        conn: SqliteConnection,
        ballots_conn: SqliteConnection,
        spool: Box<dyn SpoolFiles>,
        shuffle_seed: Option<u64>,
    ) -> Self {
        let (tx, rx) = mpsc::channel(QUEUE_CAPACITY);
        let shuffle = shuffle_seed.map_or(Shuffle::Os, Shuffle::Seeded);
        tokio::spawn(run(conn, BallotSide::new(ballots_conn, spool, shuffle), rx));
        Self { tx }
    }

    pub(crate) async fn finish_ballots(
        &self,
        position_session_id: i64,
    ) -> Result<BallotTotals, StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .try_send(Command::FinishBallots {
                position_session_id,
                reply,
            })
            .map_err(map_send_error)?;
        response.await.map_err(|_| StoreError::WriterStopped)?
    }

    pub(crate) async fn spool_state(
        &self,
        position_session_id: i64,
        rerun: bool,
    ) -> Result<crate::SpoolState, StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .try_send(Command::SpoolState {
                position_session_id,
                rerun,
                reply,
            })
            .map_err(map_send_error)?;
        response.await.map_err(|_| StoreError::WriterStopped)?
    }

    pub(crate) async fn replay_spool(&self) -> Result<Vec<ReplayedSession>, StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .try_send(Command::ReplaySpool { reply })
            .map_err(map_send_error)?;
        response.await.map_err(|_| StoreError::WriterStopped)?
    }

    pub(crate) async fn submit_ballot(
        &self,
        item: SubmitItem,
    ) -> Result<SubmitOutcome, StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .try_send(Command::Submit { item, reply })
            .map_err(map_send_error)?;
        match tokio::time::timeout(std::time::Duration::from_secs(1), response).await {
            Ok(result) => result.map_err(|_| StoreError::WriterStopped)?,
            // The writer still owns the queued command and may complete it.
            // The browser retries with the same inclusion code, which the
            // writer recognizes from the durable spool.
            Err(_) => Err(StoreError::Busy),
        }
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

    pub(crate) async fn create_election(
        &self,
        name: &str,
        date: &str,
        scope: ElectionScope,
    ) -> Result<i64, StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .try_send(Command::CreateElection {
                name: name.to_owned(),
                date: date.to_owned(),
                scope,
                reply,
            })
            .map_err(map_send_error)?;
        response.await.map_err(|_| StoreError::WriterStopped)?
    }

    pub(crate) async fn start_registration(&self, election_id: i64) -> Result<(), StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .try_send(Command::StartRegistration { election_id, reply })
            .map_err(map_send_error)?;
        response.await.map_err(|_| StoreError::WriterStopped)?
    }

    pub(crate) async fn create_operator(
        &self,
        username: &str,
        password_hash: &str,
    ) -> Result<i64, StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .try_send(Command::CreateOperator {
                username: username.to_owned(),
                password_hash: password_hash.to_owned(),
                reply,
            })
            .map_err(map_send_error)?;
        response.await.map_err(|_| StoreError::WriterStopped)?
    }

    pub(crate) async fn reset_operator(
        &self,
        username: &str,
        password_hash: &str,
    ) -> Result<(), StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .try_send(Command::ResetOperator {
                username: username.to_owned(),
                password_hash: password_hash.to_owned(),
                reply,
            })
            .map_err(map_send_error)?;
        response.await.map_err(|_| StoreError::WriterStopped)?
    }

    pub(crate) async fn commit_roll(
        &self,
        election_id: i64,
        rows: Vec<Voter>,
        update_matches: bool,
        confirm_new_references: bool,
    ) -> Result<(usize, usize), StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .try_send(Command::CommitRoll {
                election_id,
                rows,
                update_matches,
                confirm_new_references,
                reply,
            })
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => StoreError::Busy,
                mpsc::error::TrySendError::Closed(_) => StoreError::WriterStopped,
            })?;
        response.await.map_err(|_| StoreError::WriterStopped)?
    }

    pub(crate) async fn freeze_roll(&self, election_id: i64) -> Result<String, StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .try_send(Command::FreezeRoll { election_id, reply })
            .map_err(map_send_error)?;
        response.await.map_err(|_| StoreError::WriterStopped)?
    }

    pub(crate) async fn remove_license_level(&self, name: &str) -> Result<(), StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .try_send(Command::RemoveLicenseLevel {
                name: name.to_owned(),
                reply,
            })
            .map_err(map_send_error)?;
        response.await.map_err(|_| StoreError::WriterStopped)?
    }

    pub(crate) async fn create_district(&self, name: &str) -> Result<(), StoreError> {
        self.reference_command(|reply| Command::CreateDistrict {
            name: name.to_owned(),
            reply,
        })
        .await
    }
    pub(crate) async fn create_section(
        &self,
        district: &str,
        name: &str,
    ) -> Result<(), StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .try_send(Command::CreateSection {
                district: district.to_owned(),
                name: name.to_owned(),
                reply,
            })
            .map_err(map_send_error)?;
        response.await.map_err(|_| StoreError::WriterStopped)?
    }
    pub(crate) async fn create_license_level(&self, name: &str) -> Result<(), StoreError> {
        self.reference_command(|reply| Command::CreateLicenseLevel {
            name: name.to_owned(),
            reply,
        })
        .await
    }
    pub(crate) async fn rename_district(
        &self,
        old_name: &str,
        new_name: &str,
    ) -> Result<(), StoreError> {
        self.reference_command(|reply| Command::RenameDistrict {
            old_name: old_name.to_owned(),
            new_name: new_name.to_owned(),
            reply,
        })
        .await
    }
    pub(crate) async fn rename_section(
        &self,
        district: &str,
        old_name: &str,
        new_name: &str,
    ) -> Result<(), StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .try_send(Command::RenameSection {
                district: district.to_owned(),
                old_name: old_name.to_owned(),
                new_name: new_name.to_owned(),
                reply,
            })
            .map_err(map_send_error)?;
        response.await.map_err(|_| StoreError::WriterStopped)?
    }
    pub(crate) async fn rename_license_level(
        &self,
        old_name: &str,
        new_name: &str,
    ) -> Result<(), StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .try_send(Command::RenameLicenseLevel {
                old_name: old_name.to_owned(),
                new_name: new_name.to_owned(),
                reply,
            })
            .map_err(map_send_error)?;
        response.await.map_err(|_| StoreError::WriterStopped)?
    }
    pub(crate) async fn reorder_license_levels(
        &self,
        names: Vec<String>,
    ) -> Result<(), StoreError> {
        self.reference_command(|reply| Command::ReorderLicenseLevels { names, reply })
            .await
    }
    pub(crate) async fn create_position(
        &self,
        election_id: i64,
        input: PositionInput,
    ) -> Result<i64, StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .try_send(Command::CreatePosition {
                election_id,
                input,
                reply,
            })
            .map_err(map_send_error)?;
        response.await.map_err(|_| StoreError::WriterStopped)?
    }
    pub(crate) async fn update_position(
        &self,
        position_id: i64,
        input: PositionInput,
    ) -> Result<(), StoreError> {
        self.reference_command(|reply| Command::UpdatePosition {
            position_id,
            input,
            reply,
        })
        .await
    }
    pub(crate) async fn reorder_positions(
        &self,
        election_id: i64,
        ids: Vec<i64>,
    ) -> Result<(), StoreError> {
        self.reference_command(|reply| Command::ReorderPositions {
            election_id,
            ids,
            reply,
        })
        .await
    }
    pub(crate) async fn add_roll_nominee(
        &self,
        position_id: i64,
        voter_id: i64,
        exception_reason: Option<&str>,
    ) -> Result<i64, StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .try_send(Command::AddRollNominee {
                position_id,
                voter_id,
                exception_reason: exception_reason.map(str::to_owned),
                reply,
            })
            .map_err(map_send_error)?;
        response.await.map_err(|_| StoreError::WriterStopped)?
    }
    pub(crate) async fn add_outside_nominee(
        &self,
        position_id: i64,
        name: &str,
        note: Option<&str>,
        exception_reason: &str,
    ) -> Result<i64, StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .try_send(Command::AddOutsideNominee {
                position_id,
                name: name.to_owned(),
                note: note.map(str::to_owned),
                exception_reason: exception_reason.to_owned(),
                reply,
            })
            .map_err(map_send_error)?;
        response.await.map_err(|_| StoreError::WriterStopped)?
    }
    pub(crate) async fn remove_nominee(&self, nominee_id: i64) -> Result<(), StoreError> {
        self.reference_command(|reply| Command::RemoveNominee { nominee_id, reply })
            .await
    }
    pub(crate) async fn mark_position_ready(&self, position_id: i64) -> Result<(), StoreError> {
        self.reference_command(|reply| Command::MarkPositionReady { position_id, reply })
            .await
    }
    pub(crate) async fn open_election(
        &self,
        election_id: i64,
        reason: &str,
    ) -> Result<String, StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .try_send(Command::OpenElection {
                election_id,
                reason: reason.to_owned(),
                reply,
            })
            .map_err(map_send_error)?;
        response.await.map_err(|_| StoreError::WriterStopped)?
    }
    pub(crate) async fn close_election(
        &self,
        election_id: i64,
        reason: &str,
    ) -> Result<(), StoreError> {
        self.reference_command(|reply| Command::CloseElection {
            election_id,
            reason: reason.to_owned(),
            reply,
        })
        .await
    }
    pub(crate) async fn update_admin_settings(
        &self,
        settings: AdminSettings,
    ) -> Result<(), StoreError> {
        self.reference_command(|reply| Command::UpdateAdminSettings { settings, reply })
            .await
    }
    pub(crate) async fn set_stage_names(
        &self,
        election_id: i64,
        stage1: &str,
        stage2: &str,
    ) -> Result<(), StoreError> {
        self.reference_command(|reply| Command::SetStageNames {
            election_id,
            stage1: stage1.to_owned(),
            stage2: stage2.to_owned(),
            reply,
        })
        .await
    }
    pub(crate) async fn set_all_stage_durations(
        &self,
        election_id: i64,
        seconds: u32,
    ) -> Result<(), StoreError> {
        self.reference_command(|reply| Command::SetAllStageDurations {
            election_id,
            seconds,
            reply,
        })
        .await
    }
    pub(crate) async fn update_election_details(
        &self,
        election_id: i64,
        name: &str,
        date: &str,
        scope: ElectionScope,
    ) -> Result<(), StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .try_send(Command::UpdateElectionDetails {
                election_id,
                name: name.to_owned(),
                date: date.to_owned(),
                scope,
                reply,
            })
            .map_err(map_send_error)?;
        response.await.map_err(|_| StoreError::WriterStopped)?
    }

    pub(crate) async fn set_voter_address(&self, value: &str) -> Result<(), StoreError> {
        self.reference_command(|reply| Command::SetVoterAddress {
            value: value.to_owned(),
            reply,
        })
        .await
    }

    pub(crate) async fn remove_position(&self, position_id: i64) -> Result<(), StoreError> {
        self.reference_command(|reply| Command::RemovePosition { position_id, reply })
            .await
    }
    pub(crate) async fn record_participation(
        &self,
        entries: Vec<ParticipationEntry>,
    ) -> Result<Vec<ParticipationOutcome>, StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .try_send(Command::RecordParticipation { entries, reply })
            .map_err(map_send_error)?;
        response.await.map_err(|_| StoreError::WriterStopped)?
    }
    pub(crate) async fn decide_correction(
        &self,
        correction_id: i64,
        approve: bool,
        reason: &str,
    ) -> Result<(), StoreError> {
        self.reference_command(|reply| Command::DecideCorrection {
            correction_id,
            approve,
            reason: reason.to_owned(),
            reply,
        })
        .await
    }
    pub(crate) async fn import_election_public_key(
        &self,
        election_id: i64,
        public_key: &[u8],
    ) -> Result<String, StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .try_send(Command::ImportElectionPublicKey {
                election_id,
                public_key: public_key.to_vec(),
                reply,
            })
            .map_err(map_send_error)?;
        response.await.map_err(|_| StoreError::WriterStopped)?
    }
    pub(crate) async fn import_write_once_key(
        &self,
        election_id: i64,
        kind: WriteOnceKey,
        value: &str,
    ) -> Result<String, StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .try_send(Command::ImportWriteOnceKey {
                election_id,
                kind,
                value: value.to_owned(),
                reply,
            })
            .map_err(map_send_error)?;
        response.await.map_err(|_| StoreError::WriterStopped)?
    }
    async fn reference_command(
        &self,
        command: impl FnOnce(oneshot::Sender<Result<(), StoreError>>) -> Command,
    ) -> Result<(), StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx.try_send(command(reply)).map_err(map_send_error)?;
        response.await.map_err(|_| StoreError::WriterStopped)?
    }
    pub(crate) async fn enroll_device(
        &self,
        election_id: i64,
        voter_id: i64,
        token_hash: &str,
        pin_hash: &str,
        label: &str,
        corrections: Vec<StagedCorrection>,
    ) -> Result<String, StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .try_send(Command::EnrollDevice {
                election_id,
                voter_id,
                token_hash: token_hash.to_owned(),
                pin_hash: pin_hash.to_owned(),
                label: label.to_owned(),
                corrections,
                reply,
            })
            .map_err(map_send_error)?;
        response.await.map_err(|_| StoreError::WriterStopped)?
    }
    pub(crate) async fn record_pin_attempt(
        &self,
        device_id: i64,
        success: bool,
    ) -> Result<PinAttemptResult, StoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .try_send(Command::RecordPinAttempt {
                device_id,
                success,
                reply,
            })
            .map_err(map_send_error)?;
        response.await.map_err(|_| StoreError::WriterStopped)?
    }
    pub(crate) async fn approve_device(&self, device_id: i64) -> Result<(), StoreError> {
        self.reference_command(|reply| Command::ApproveDevice { device_id, reply })
            .await
    }
    pub(crate) async fn revoke_device(
        &self,
        device_id: i64,
        reason: &str,
    ) -> Result<(), StoreError> {
        self.reference_command(|reply| Command::RevokeDevice {
            device_id,
            reason: reason.to_owned(),
            reply,
        })
        .await
    }
    pub(crate) async fn clear_device_lockout(&self, device_id: i64) -> Result<(), StoreError> {
        self.reference_command(|reply| Command::ClearDeviceLockout { device_id, reply })
            .await
    }
}

fn map_send_error(error: mpsc::error::TrySendError<Command>) -> StoreError {
    match error {
        mpsc::error::TrySendError::Full(_) => StoreError::Busy,
        mpsc::error::TrySendError::Closed(_) => StoreError::WriterStopped,
    }
}

async fn run(mut conn: SqliteConnection, mut side: BallotSide, mut rx: mpsc::Receiver<Command>) {
    // A command taken off the queue while a submit group was being gathered,
    // handled right after that group.
    let mut carried: Option<Command> = None;
    loop {
        let command = match carried.take() {
            Some(command) => command,
            None => match rx.recv().await {
                Some(command) => command,
                None => break,
            },
        };
        match command {
            Command::Session(command) => sessions::handle(&mut conn, command).await,
            Command::Submit { item, reply } => {
                // Group commit: take every submit already waiting, up to the
                // cap, so they share one fdatasync and one transaction.
                let mut group = vec![(item, reply)];
                while group.len() < MAX_SUBMIT_GROUP {
                    match rx.try_recv() {
                        Ok(Command::Submit { item, reply }) => group.push((item, reply)),
                        Ok(other) => {
                            carried = Some(other);
                            break;
                        }
                        Err(_) => break,
                    }
                }
                submit_group(&mut conn, &mut side, group).await;
            }
            Command::FinishBallots {
                position_session_id,
                reply,
            } => {
                let result = finish_ballots(&mut conn, &mut side, position_session_id).await;
                let _ = reply.send(result);
            }
            Command::SpoolState {
                position_session_id,
                rerun,
                reply,
            } => {
                let result = spool_state(&mut side, position_session_id, rerun).await;
                let _ = reply.send(result);
            }
            Command::ReplaySpool { reply } => {
                let result = replay_spool(&mut conn, &mut side).await;
                let _ = reply.send(result);
            }
            Command::CreateElection {
                name,
                date,
                scope,
                reply,
            } => {
                let result = create_election(&mut conn, &name, &date, scope).await;
                let _ = reply.send(result);
            }
            Command::StartRegistration { election_id, reply } => {
                let result = start_registration(&mut conn, election_id).await;
                let _ = reply.send(result);
            }
            Command::CreateOperator {
                username,
                password_hash,
                reply,
            } => {
                let result = create_operator(&mut conn, &username, &password_hash).await;
                let _ = reply.send(result);
            }
            Command::ResetOperator {
                username,
                password_hash,
                reply,
            } => {
                let result = reset_operator(&mut conn, &username, &password_hash).await;
                let _ = reply.send(result);
            }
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
            Command::CommitRoll {
                election_id,
                rows,
                update_matches,
                confirm_new_references,
                reply,
            } => {
                let result = commit_roll(
                    &mut conn,
                    election_id,
                    &rows,
                    update_matches,
                    confirm_new_references,
                )
                .await;
                let _ = reply.send(result);
            }
            Command::FreezeRoll { election_id, reply } => {
                let result = freeze_roll(&mut conn, election_id).await;
                let _ = reply.send(result);
            }
            Command::RemoveLicenseLevel { name, reply } => {
                let result = remove_license_level(&mut conn, &name).await;
                let _ = reply.send(result);
            }
            Command::CreateDistrict { name, reply } => {
                let result = create_reference(&mut conn, "districts", &name).await;
                let _ = reply.send(result);
            }
            Command::CreateSection {
                district,
                name,
                reply,
            } => {
                let result = create_section(&mut conn, &district, &name).await;
                let _ = reply.send(result);
            }
            Command::CreateLicenseLevel { name, reply } => {
                let result = create_license_level(&mut conn, &name).await;
                let _ = reply.send(result);
            }
            Command::RenameDistrict {
                old_name,
                new_name,
                reply,
            } => {
                let result = rename_name(&mut conn, "districts", &old_name, &new_name).await;
                let _ = reply.send(result);
            }
            Command::RenameSection {
                district,
                old_name,
                new_name,
                reply,
            } => {
                let result = rename_section(&mut conn, &district, &old_name, &new_name).await;
                let _ = reply.send(result);
            }
            Command::RenameLicenseLevel {
                old_name,
                new_name,
                reply,
            } => {
                let result = rename_name(&mut conn, "license_levels", &old_name, &new_name).await;
                let _ = reply.send(result);
            }
            Command::ReorderLicenseLevels { names, reply } => {
                let result = reorder_license_levels(&mut conn, &names).await;
                let _ = reply.send(result);
            }
            Command::CreatePosition {
                election_id,
                input,
                reply,
            } => {
                let result = create_position(&mut conn, election_id, input).await;
                let _ = reply.send(result);
            }
            Command::UpdatePosition {
                position_id,
                input,
                reply,
            } => {
                let result = update_position(&mut conn, position_id, input).await;
                let _ = reply.send(result);
            }
            Command::ReorderPositions {
                election_id,
                ids,
                reply,
            } => {
                let result = reorder_positions(&mut conn, election_id, &ids).await;
                let _ = reply.send(result);
            }
            Command::AddRollNominee {
                position_id,
                voter_id,
                exception_reason,
                reply,
            } => {
                let result = add_roll_nominee(
                    &mut conn,
                    position_id,
                    voter_id,
                    exception_reason.as_deref(),
                )
                .await;
                let _ = reply.send(result);
            }
            Command::AddOutsideNominee {
                position_id,
                name,
                note,
                exception_reason,
                reply,
            } => {
                let result = add_outside_nominee(
                    &mut conn,
                    position_id,
                    &name,
                    note.as_deref(),
                    &exception_reason,
                )
                .await;
                let _ = reply.send(result);
            }
            Command::RemoveNominee { nominee_id, reply } => {
                let result = remove_nominee(&mut conn, nominee_id).await;
                let _ = reply.send(result);
            }
            Command::MarkPositionReady { position_id, reply } => {
                let result = mark_position_ready(&mut conn, position_id).await;
                let _ = reply.send(result);
            }
            Command::OpenElection {
                election_id,
                reason,
                reply,
            } => {
                let result = open_election(&mut conn, election_id, &reason).await;
                let _ = reply.send(result);
            }
            Command::CloseElection {
                election_id,
                reason,
                reply,
            } => {
                let result = close_election(&mut conn, election_id, &reason).await;
                let _ = reply.send(result);
            }
            Command::UpdateAdminSettings { settings, reply } => {
                let result = update_admin_settings(&mut conn, settings).await;
                let _ = reply.send(result);
            }
            Command::SetStageNames {
                election_id,
                stage1,
                stage2,
                reply,
            } => {
                let result = set_stage_names(&mut conn, election_id, &stage1, &stage2).await;
                let _ = reply.send(result);
            }
            Command::SetAllStageDurations {
                election_id,
                seconds,
                reply,
            } => {
                let result = set_all_stage_durations(&mut conn, election_id, seconds).await;
                let _ = reply.send(result);
            }
            Command::UpdateElectionDetails {
                election_id,
                name,
                date,
                scope,
                reply,
            } => {
                let result =
                    update_election_details(&mut conn, election_id, &name, &date, scope).await;
                let _ = reply.send(result);
            }
            Command::SetVoterAddress { value, reply } => {
                let result = set_voter_address(&mut conn, &value).await;
                let _ = reply.send(result);
            }
            Command::RemovePosition { position_id, reply } => {
                let result = remove_position(&mut conn, position_id).await;
                let _ = reply.send(result);
            }
            Command::RecordParticipation { entries, reply } => {
                let result = record_participation(&mut conn, entries).await;
                let _ = reply.send(result);
            }
            Command::DecideCorrection {
                correction_id,
                approve,
                reason,
                reply,
            } => {
                let result = decide_correction(&mut conn, correction_id, approve, &reason).await;
                let _ = reply.send(result);
            }
            Command::ImportElectionPublicKey {
                election_id,
                public_key,
                reply,
            } => {
                let result = import_election_public_key(&mut conn, election_id, &public_key).await;
                let _ = reply.send(result);
            }
            Command::ImportWriteOnceKey {
                election_id,
                kind,
                value,
                reply,
            } => {
                let result = import_write_once_key(&mut conn, election_id, kind, &value).await;
                let _ = reply.send(result);
            }
            Command::EnrollDevice {
                election_id,
                voter_id,
                token_hash,
                pin_hash,
                label,
                corrections,
                reply,
            } => {
                let result = enroll_device(
                    &mut conn,
                    election_id,
                    voter_id,
                    &token_hash,
                    &pin_hash,
                    &label,
                    &corrections,
                )
                .await;
                let _ = reply.send(result);
            }
            Command::RecordPinAttempt {
                device_id,
                success,
                reply,
            } => {
                let result = record_pin_attempt(&mut conn, device_id, success).await;
                let _ = reply.send(result);
            }
            Command::ApproveDevice { device_id, reply } => {
                let result = approve_device(&mut conn, device_id).await;
                let _ = reply.send(result);
            }
            Command::RevokeDevice {
                device_id,
                reason,
                reply,
            } => {
                let result = revoke_device(&mut conn, device_id, &reason).await;
                let _ = reply.send(result);
            }
            Command::ClearDeviceLockout { device_id, reply } => {
                let result = clear_device_lockout(&mut conn, device_id).await;
                let _ = reply.send(result);
            }
        }
    }
}

async fn rename_name(
    conn: &mut SqliteConnection,
    table: &str,
    old: &str,
    new: &str,
) -> Result<(), StoreError> {
    if new.trim().is_empty() {
        return Err(StoreError::InvalidReference("name is required".into()));
    }
    // `name <> new` is a binary comparison: a rename onto the same letters in
    // different case still counts as the name being taken.
    let (matches,): (i64,) = match table {
        "districts" => {
            sqlx::query_as("SELECT count(*) FROM districts WHERE name=? COLLATE NOCASE AND name<>?")
                .bind(new.trim())
                .bind(new.trim())
                .fetch_one(&mut *conn)
                .await?
        }
        "license_levels" => {
            sqlx::query_as(
                "SELECT count(*) FROM license_levels WHERE name=? COLLATE NOCASE AND name<>?",
            )
            .bind(new.trim())
            .bind(new.trim())
            .fetch_one(&mut *conn)
            .await?
        }
        _ => unreachable!(),
    };
    if matches > 0 {
        return Err(StoreError::ReferenceExists);
    }
    let query = match table {
        "districts" => "UPDATE districts SET name=? WHERE name=? COLLATE NOCASE",
        "license_levels" => "UPDATE license_levels SET name=? WHERE name=? COLLATE NOCASE",
        _ => unreachable!(),
    };
    let result = sqlx::query(query)
        .bind(new.trim())
        .bind(old.trim())
        .execute(&mut *conn)
        .await
        .map_err(map_unique)?;
    if result.rows_affected() == 0 {
        return Err(StoreError::InvalidReference("entry does not exist".into()));
    }
    Ok(())
}

async fn rename_section(
    conn: &mut SqliteConnection,
    district: &str,
    old: &str,
    new: &str,
) -> Result<(), StoreError> {
    if new.trim().is_empty() {
        return Err(StoreError::InvalidReference("name is required".into()));
    }
    let (matches,): (i64,) = sqlx::query_as("SELECT count(*) FROM sections WHERE district_id=(SELECT id FROM districts WHERE name=? COLLATE NOCASE) AND name=? COLLATE NOCASE AND name<>?")
        .bind(district.trim()).bind(new.trim()).bind(new.trim()).fetch_one(&mut *conn).await?;
    if matches > 0 {
        return Err(StoreError::ReferenceExists);
    }
    let result = sqlx::query("UPDATE sections SET name=? WHERE district_id=(SELECT id FROM districts WHERE name=? COLLATE NOCASE) AND name=? COLLATE NOCASE")
        .bind(new.trim()).bind(district.trim()).bind(old.trim()).execute(&mut *conn).await.map_err(map_unique)?;
    if result.rows_affected() == 0 {
        return Err(StoreError::InvalidReference(
            "section does not exist".into(),
        ));
    }
    Ok(())
}

fn map_unique(error: sqlx::Error) -> StoreError {
    if error.to_string().contains("UNIQUE") {
        StoreError::ReferenceExists
    } else {
        StoreError::Database(error)
    }
}

async fn reorder_license_levels(
    conn: &mut SqliteConnection,
    names: &[String],
) -> Result<(), StoreError> {
    let mut tx = conn.begin().await?;
    let levels: Vec<(i64, String, i64)> =
        sqlx::query_as("SELECT id, name, rank FROM license_levels ORDER BY rank")
            .fetch_all(&mut *tx)
            .await?;
    if names.len() != levels.len()
        || names.iter().any(|name| {
            names
                .iter()
                .filter(|other| other.eq_ignore_ascii_case(name))
                .count()
                != 1
        })
        || levels
            .iter()
            .any(|(_, name, _)| !names.iter().any(|item| item.eq_ignore_ascii_case(name)))
    {
        return Err(StoreError::InvalidReference(
            "reorder must list every license level exactly once".into(),
        ));
    }
    sqlx::query("UPDATE license_levels SET rank = -rank")
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE positions SET min_license_rank = -min_license_rank WHERE min_license_rank IS NOT NULL").execute(&mut *tx).await?;
    for (index, name) in names.iter().enumerate() {
        let (id, old_rank): (i64, i64) = levels
            .iter()
            .find(|(_, current, _)| current.eq_ignore_ascii_case(name))
            .map(|(id, _, rank)| (*id, *rank))
            .unwrap();
        let new_rank = i64::try_from(index + 1)
            .map_err(|_| StoreError::InvalidReference("too many levels".into()))?;
        sqlx::query("UPDATE license_levels SET rank=? WHERE id=?")
            .bind(new_rank)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE positions SET min_license_rank=? WHERE min_license_rank=?")
            .bind(new_rank)
            .bind(-old_rank)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

async fn create_reference(
    conn: &mut SqliteConnection,
    table: &str,
    name: &str,
) -> Result<(), StoreError> {
    if name.trim().is_empty() {
        return Err(StoreError::InvalidReference("name is required".into()));
    }
    let (matches,): (i64,) =
        sqlx::query_as("SELECT count(*) FROM districts WHERE name=? COLLATE NOCASE")
            .bind(name.trim())
            .fetch_one(&mut *conn)
            .await?;
    if matches > 0 {
        return Err(StoreError::ReferenceExists);
    }
    // Table names are selected only by the internal enum-like call sites above.
    let query = match table {
        "districts" => "INSERT INTO districts (name) VALUES (?)",
        _ => unreachable!(),
    };
    sqlx::query(query)
        .bind(name.trim())
        .execute(&mut *conn)
        .await
        .map(|_| ())
        .map_err(|error| {
            if error.to_string().contains("UNIQUE") {
                StoreError::ReferenceExists
            } else {
                StoreError::Database(error)
            }
        })
}

async fn create_section(
    conn: &mut SqliteConnection,
    district: &str,
    name: &str,
) -> Result<(), StoreError> {
    if name.trim().is_empty() {
        return Err(StoreError::InvalidReference("name is required".into()));
    }
    let (matches,): (i64,) = sqlx::query_as("SELECT count(*) FROM sections WHERE district_id=(SELECT id FROM districts WHERE name=? COLLATE NOCASE) AND name=? COLLATE NOCASE")
        .bind(district.trim()).bind(name.trim()).fetch_one(&mut *conn).await?;
    if matches > 0 {
        return Err(StoreError::ReferenceExists);
    }
    let (district_id,): (i64,) =
        sqlx::query_as("SELECT id FROM districts WHERE name=? COLLATE NOCASE")
            .bind(district.trim())
            .fetch_optional(&mut *conn)
            .await?
            .ok_or_else(|| StoreError::InvalidReference("district does not exist".into()))?;
    sqlx::query("INSERT INTO sections (district_id, name) VALUES (?, ?)")
        .bind(district_id)
        .bind(name.trim())
        .execute(&mut *conn)
        .await
        .map(|_| ())
        .map_err(|error| {
            if error.to_string().contains("UNIQUE") {
                StoreError::ReferenceExists
            } else {
                StoreError::Database(error)
            }
        })
}

async fn create_license_level(conn: &mut SqliteConnection, name: &str) -> Result<(), StoreError> {
    if name.trim().is_empty() {
        return Err(StoreError::InvalidReference("name is required".into()));
    }
    let (matches,): (i64,) =
        sqlx::query_as("SELECT count(*) FROM license_levels WHERE name=? COLLATE NOCASE")
            .bind(name.trim())
            .fetch_one(&mut *conn)
            .await?;
    if matches > 0 {
        return Err(StoreError::ReferenceExists);
    }
    let (rank,): (i64,) = sqlx::query_as("SELECT coalesce(max(rank), 0) + 1 FROM license_levels")
        .fetch_one(&mut *conn)
        .await?;
    sqlx::query("INSERT INTO license_levels (name, rank) VALUES (?, ?)")
        .bind(name.trim())
        .bind(rank)
        .execute(&mut *conn)
        .await
        .map(|_| ())
        .map_err(|error| {
            if error.to_string().contains("UNIQUE") {
                StoreError::ReferenceExists
            } else {
                StoreError::Database(error)
            }
        })
}

async fn freeze_roll(conn: &mut SqliteConnection, election_id: i64) -> Result<String, StoreError> {
    let mut tx = conn.begin().await?;
    let status: Option<(String,)> = sqlx::query_as("SELECT status FROM elections WHERE id = ?")
        .bind(election_id)
        .fetch_optional(&mut *tx)
        .await?;
    if status.as_ref().map(|row| row.0.as_str()) != Some("registration") {
        return Err(StoreError::FrozenRoll);
    }
    let rows: Vec<StoredVoter> =
        sqlx::query_as("SELECT v.first_name, v.middle_name, v.last_name, v.license_number, v.birth_date, v.sex, d.name, s.name, l.name FROM voters v JOIN districts d ON d.id=v.district_id JOIN sections s ON s.id=v.section_id LEFT JOIN license_levels l ON l.id=v.license_level_id WHERE v.election_id=? ORDER BY v.id")
            .bind(election_id).fetch_all(&mut *tx).await?;
    let voters: Vec<Voter> = rows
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
        .collect();
    let hash = roll::roll_hash(&voters);
    let result = sqlx::query(
        "UPDATE elections SET status='open', roll_hash=? WHERE id=? AND status='registration'",
    )
    .bind(&hash)
    .bind(election_id)
    .execute(&mut *tx)
    .await?;
    if result.rows_affected() != 1 {
        return Err(StoreError::FrozenRoll);
    }
    tx.commit().await?;
    append_audit(
        conn,
        "operator",
        "election_opened",
        &format!("election_id={election_id}; roll_hash={hash}"),
    )
    .await?;
    Ok(hash)
}

async fn create_election(
    conn: &mut SqliteConnection,
    name: &str,
    date: &str,
    scope: ElectionScope,
) -> Result<i64, StoreError> {
    let name = name.trim();
    if name.is_empty()
        || date.len() != 10
        || date.as_bytes().get(4) != Some(&b'-')
        || date.as_bytes().get(7) != Some(&b'-')
    {
        return Err(StoreError::InvalidReference(
            "enter an event name and a valid YYYY-MM-DD date".into(),
        ));
    }
    let date_valid: (Option<String>,) = sqlx::query_as("SELECT date(?)")
        .bind(date)
        .fetch_one(&mut *conn)
        .await?;
    if date_valid.0.as_deref() != Some(date) {
        return Err(StoreError::InvalidReference(
            "enter a valid YYYY-MM-DD date".into(),
        ));
    }
    let (kind, district_id, section_id) = match scope {
        ElectionScope::National => ("national", None, None),
        ElectionScope::District(district) => {
            let id: Option<(i64,)> =
                sqlx::query_as("SELECT id FROM districts WHERE name=? COLLATE NOCASE")
                    .bind(district.trim())
                    .fetch_optional(&mut *conn)
                    .await?;
            (
                "district",
                Some(
                    id.ok_or_else(|| {
                        StoreError::InvalidReference("select a managed district".into())
                    })?
                    .0,
                ),
                None,
            )
        }
        ElectionScope::Section { district, section } => {
            let ids: Option<(i64, i64)> = sqlx::query_as("SELECT d.id, s.id FROM districts d JOIN sections s ON s.district_id=d.id WHERE d.name=? COLLATE NOCASE AND s.name=? COLLATE NOCASE")
                .bind(district.trim()).bind(section.trim()).fetch_optional(&mut *conn).await?;
            let (district_id, section_id) = ids.ok_or_else(|| {
                StoreError::InvalidReference("select a managed section and its district".into())
            })?;
            ("section", Some(district_id), Some(section_id))
        }
    };
    let id: (i64,) = sqlx::query_as("INSERT INTO elections (name, date, scope_kind, scope_district_id, scope_section_id) VALUES (?, ?, ?, ?, ?) RETURNING id")
        .bind(name).bind(date).bind(kind).bind(district_id).bind(section_id).fetch_one(&mut *conn).await?;
    append_audit(
        conn,
        "operator",
        "election_created",
        &format!("election_id={}; scope={kind}", id.0),
    )
    .await?;
    Ok(id.0)
}

async fn start_registration(
    conn: &mut SqliteConnection,
    election_id: i64,
) -> Result<(), StoreError> {
    let mut tx = conn.begin().await?;
    let current: Option<(String,)> = sqlx::query_as("SELECT status FROM elections WHERE id = ?")
        .bind(election_id)
        .fetch_optional(&mut *tx)
        .await?;
    let Some((raw_status,)) = current else {
        return Err(StoreError::ElectionState);
    };
    let next = EventStatus::parse(&raw_status)
        .ok_or(StoreError::ElectionState)?
        .transition(EventAction::StartRegistration)
        .map_err(|_| StoreError::ElectionState)?;
    let other_live: Option<(i64,)> = sqlx::query_as(
        "SELECT id FROM elections WHERE status IN ('registration', 'open') AND id <> ? LIMIT 1",
    )
    .bind(election_id)
    .fetch_optional(&mut *tx)
    .await?;
    if other_live.is_some() {
        return Err(StoreError::AnotherElectionLive);
    }
    sqlx::query("UPDATE elections SET status = ? WHERE id = ?")
        .bind(next.as_str())
        .bind(election_id)
        .execute(&mut *tx)
        .await?;
    append_audit_in_tx(
        &mut tx,
        "operator",
        "registration_started",
        &format!("election_id={election_id}"),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn create_operator(
    conn: &mut SqliteConnection,
    username: &str,
    password_hash: &str,
) -> Result<i64, StoreError> {
    let mut tx = conn.begin().await?;
    let (existing,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM operator")
        .fetch_one(&mut *tx)
        .await?;
    if existing != 0 {
        return Err(StoreError::OperatorExists);
    }
    let (id,): (i64,) =
        sqlx::query_as("INSERT INTO operator (username, password_hash) VALUES (?, ?) RETURNING id")
            .bind(username.trim())
            .bind(password_hash)
            .fetch_one(&mut *tx)
            .await?;
    append_audit(
        &mut tx,
        "system",
        "operator_created",
        &format!("operator_id={id}"),
    )
    .await?;
    tx.commit().await?;
    Ok(id)
}

/// Replaces the credentials of the one operator account. Only reachable from
/// the offline `operator-init` command; there is no in-app password reset.
async fn reset_operator(
    conn: &mut SqliteConnection,
    username: &str,
    password_hash: &str,
) -> Result<(), StoreError> {
    let mut tx = conn.begin().await?;
    let updated = sqlx::query("UPDATE operator SET username = ?, password_hash = ?")
        .bind(username.trim())
        .bind(password_hash)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if updated == 0 {
        return Err(StoreError::OperatorMissing);
    }
    append_audit_in_tx(&mut tx, "system", "operator_reset", "").await?;
    tx.commit().await?;
    Ok(())
}

async fn remove_license_level(conn: &mut SqliteConnection, name: &str) -> Result<(), StoreError> {
    let mut tx = conn.begin().await?;
    let level: Option<(i64, i64)> =
        sqlx::query_as("SELECT id, rank FROM license_levels WHERE name=? COLLATE NOCASE")
            .bind(name.trim())
            .fetch_optional(&mut *tx)
            .await?;
    if let Some((id, rank)) = level {
        let (voter_count, position_count): (i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM voters WHERE license_level_id=?), (SELECT count(*) FROM positions WHERE min_license_rank=?)")
            .bind(id).bind(rank).fetch_one(&mut *tx).await?;
        if voter_count + position_count > 0 {
            return Err(StoreError::LicenseLevelInUse);
        }
        sqlx::query("DELETE FROM license_levels WHERE id=?")
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

async fn commit_roll(
    conn: &mut SqliteConnection,
    election_id: i64,
    rows: &[Voter],
    update_matches: bool,
    confirm_new_references: bool,
) -> Result<(usize, usize), StoreError> {
    let mut tx = conn.begin().await?;
    let status: Option<(String,)> = sqlx::query_as("SELECT status FROM elections WHERE id = ?")
        .bind(election_id)
        .fetch_optional(&mut *tx)
        .await?;
    if !matches!(
        status.as_ref().map(|row| row.0.as_str()),
        Some("draft" | "registration")
    ) {
        return Err(StoreError::FrozenRoll);
    }

    let mut seen = std::collections::HashSet::new();
    let mut inserted = 0;
    let mut updated = 0;
    let district_names: Vec<(String,)> = sqlx::query_as("SELECT name FROM districts")
        .fetch_all(&mut *tx)
        .await?;
    let section_names: Vec<(String, String)> = sqlx::query_as(
        "SELECT d.name, s.name FROM sections s JOIN districts d ON d.id=s.district_id",
    )
    .fetch_all(&mut *tx)
    .await?;
    let level_names: Vec<(String,)> = sqlx::query_as("SELECT name FROM license_levels")
        .fetch_all(&mut *tx)
        .await?;
    let mut references = ReferenceData {
        districts: district_names.into_iter().map(|row| row.0).collect(),
        sections: section_names,
        license_levels: level_names.into_iter().map(|row| row.0).collect(),
    };
    for (offset, voter) in rows.iter().enumerate() {
        let row_number = offset + 2;
        let key = normalize_license(&voter.license_number);
        if !seen.insert(key.clone()) {
            return Err(StoreError::DuplicateImportLicense(key));
        }

        let district_missing = !references
            .districts
            .iter()
            .any(|name| name.eq_ignore_ascii_case(voter.district.trim()));
        let (district_id,): (i64,) = match sqlx::query_as::<_, (i64,)>(
            "SELECT id FROM districts WHERE name = ? COLLATE NOCASE",
        )
        .bind(voter.district.trim())
        .fetch_optional(&mut *tx)
        .await?
        {
            Some(value) => value,
            None if confirm_new_references => {
                sqlx::query_as::<_, (i64,)>("INSERT INTO districts (name) VALUES (?) RETURNING id")
                    .bind(voter.district.trim())
                    .fetch_one(&mut *tx)
                    .await?
            }
            None => return Err(StoreError::ReferencesUnconfirmed),
        };
        if district_missing {
            references.districts.push(voter.district.trim().to_owned());
        }

        let section_missing = !references.sections.iter().any(|(district, section)| {
            district.eq_ignore_ascii_case(voter.district.trim())
                && section.eq_ignore_ascii_case(voter.section.trim())
        });
        let (section_id,): (i64,) = match sqlx::query_as::<_, (i64,)>(
            "SELECT id FROM sections WHERE district_id = ? AND name = ? COLLATE NOCASE",
        )
        .bind(district_id)
        .bind(voter.section.trim())
        .fetch_optional(&mut *tx)
        .await?
        {
            Some(value) => value,
            None if confirm_new_references => {
                sqlx::query_as::<_, (i64,)>(
                    "INSERT INTO sections (district_id, name) VALUES (?, ?) RETURNING id",
                )
                .bind(district_id)
                .bind(voter.section.trim())
                .fetch_one(&mut *tx)
                .await?
            }
            None => return Err(StoreError::ReferencesUnconfirmed),
        };
        if section_missing {
            references.sections.push((
                voter.district.trim().to_owned(),
                voter.section.trim().to_owned(),
            ));
        }
        let errors = validate_voter(voter, &references);
        if !errors.is_empty() {
            let reason = errors
                .into_iter()
                .map(|error| format!("{}: {}", error.field, error.reason))
                .collect::<Vec<_>>()
                .join("; ");
            return Err(StoreError::InvalidRollRow {
                row: row_number,
                reason,
            });
        }

        let license_level_id: Option<i64> = match voter
            .license_level
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            Some(name) => Some(
                sqlx::query_as::<_, (i64,)>(
                    "SELECT id FROM license_levels WHERE name = ? COLLATE NOCASE",
                )
                .bind(name.trim())
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| StoreError::InvalidRollRow {
                    row: row_number,
                    reason: "unknown license level".into(),
                })?
                .0,
            ),
            None => None,
        };

        let matching: Option<(i64,)> = sqlx::query_as(
            "SELECT id FROM voters WHERE election_id = ? AND lower(trim(license_number)) = lower(trim(?))")
            .bind(election_id).bind(&voter.license_number).fetch_optional(&mut *tx).await?;
        if matching.is_some() && !update_matches {
            return Err(StoreError::MatchExists);
        }
        if let Some((voter_id,)) = matching {
            sqlx::query("UPDATE voters SET first_name=?, middle_name=?, last_name=?, license_number=?, birth_date=?, sex=?, district_id=?, section_id=?, license_level_id=? WHERE id=?")
                .bind(voter.first_name.trim()).bind(voter.middle_name.as_deref().map(str::trim))
                .bind(voter.last_name.trim()).bind(voter.license_number.trim()).bind(voter.birth_date.trim())
                .bind(voter.sex.trim()).bind(district_id).bind(section_id).bind(license_level_id).bind(voter_id)
                .execute(&mut *tx).await?;
            updated += 1;
        } else {
            sqlx::query("INSERT INTO voters (election_id, first_name, middle_name, last_name, license_number, birth_date, sex, district_id, section_id, license_level_id) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)")
                .bind(election_id).bind(voter.first_name.trim()).bind(voter.middle_name.as_deref().map(str::trim))
                .bind(voter.last_name.trim()).bind(voter.license_number.trim()).bind(voter.birth_date.trim())
                .bind(voter.sex.trim()).bind(district_id).bind(section_id).bind(license_level_id)
                .execute(&mut *tx).await?;
            inserted += 1;
        }
    }
    sync_auto_nominees_tx(&mut tx, election_id).await?;
    tx.commit().await?;
    Ok((inserted, updated))
}

async fn append_audit(
    conn: &mut SqliteConnection,
    actor: &str,
    action: &str,
    detail: &str,
) -> Result<AuditRecord, StoreError> {
    let mut tx = conn.begin().await?;
    let record = append_audit_in_tx(&mut tx, actor, action, detail).await?;
    tx.commit().await?;
    Ok(record)
}

async fn append_audit_in_tx(
    tx: &mut SqliteConnection,
    actor: &str,
    action: &str,
    detail: &str,
) -> Result<AuditRecord, StoreError> {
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

async fn resolve_scope(
    tx: &mut SqliteConnection,
    scope: ElectionScope,
) -> Result<(&'static str, Option<i64>, Option<i64>), StoreError> {
    match scope {
        ElectionScope::National => Ok(("national", None, None)),
        ElectionScope::District(district) => {
            let id: Option<(i64,)> =
                sqlx::query_as("SELECT id FROM districts WHERE name = ? COLLATE NOCASE")
                    .bind(district.trim())
                    .fetch_optional(&mut *tx)
                    .await?;
            Ok((
                "district",
                Some(
                    id.ok_or_else(|| {
                        StoreError::InvalidReference("select a managed district".into())
                    })?
                    .0,
                ),
                None,
            ))
        }
        ElectionScope::Section { district, section } => {
            let ids: Option<(i64, i64)> = sqlx::query_as(
                "SELECT d.id, s.id FROM districts d
                 JOIN sections s ON s.district_id = d.id
                 WHERE d.name = ? COLLATE NOCASE AND s.name = ? COLLATE NOCASE",
            )
            .bind(district.trim())
            .bind(section.trim())
            .fetch_optional(&mut *tx)
            .await?;
            let (district_id, section_id) = ids.ok_or_else(|| {
                StoreError::InvalidReference("select a managed section and its district".into())
            })?;
            Ok(("section", Some(district_id), Some(section_id)))
        }
    }
}

pub(crate) fn to_core_scope(
    kind: &str,
    district_id: Option<i64>,
    section_id: Option<i64>,
) -> Result<CoreScope, StoreError> {
    match kind {
        "national" => Ok(CoreScope::National),
        "district" => {
            let id = district_id
                .and_then(|v| u64::try_from(v).ok())
                .ok_or_else(|| StoreError::InvalidReference("invalid district scope".into()))?;
            Ok(CoreScope::District(DistrictId(id)))
        }
        "section" => {
            let id = section_id
                .and_then(|v| u64::try_from(v).ok())
                .ok_or_else(|| StoreError::InvalidReference("invalid section scope".into()))?;
            Ok(CoreScope::Section(SectionId(id)))
        }
        _ => Err(StoreError::InvalidReference("invalid scope kind".into())),
    }
}

pub(crate) async fn load_geography(tx: &mut SqliteConnection) -> Result<Geography, StoreError> {
    let rows: Vec<(i64, i64)> = sqlx::query_as("SELECT id, district_id FROM sections")
        .fetch_all(&mut *tx)
        .await?;
    let mut sections = Vec::with_capacity(rows.len());
    for (id, district_id) in rows {
        let sec_id = u64::try_from(id)
            .map_err(|_| StoreError::InvalidReference("invalid section id".into()))?;
        let dist_id = u64::try_from(district_id)
            .map_err(|_| StoreError::InvalidReference("invalid district id".into()))?;
        sections.push(CoreSection {
            id: SectionId(sec_id),
            district_id: DistrictId(dist_id),
        });
    }
    Geography::new(sections)
        .map_err(|_| StoreError::InvalidReference("duplicate section in geography".into()))
}

async fn validate_and_resolve_position(
    tx: &mut SqliteConnection,
    election_id: i64,
    input: &PositionInput,
) -> Result<(&'static str, Option<i64>, Option<i64>), StoreError> {
    let election: Option<(String, String, Option<i64>, Option<i64>)> = sqlx::query_as(
        "SELECT status, scope_kind, scope_district_id, scope_section_id FROM elections WHERE id = ?",
    )
    .bind(election_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((status, ev_kind, ev_district_id, ev_section_id)) = election else {
        return Err(StoreError::ElectionState);
    };
    if !matches!(status.as_str(), "draft" | "registration" | "open") {
        return Err(StoreError::ElectionState);
    }
    if input.title.trim().is_empty() {
        return Err(StoreError::InvalidPositionRule(
            "enter a position title".into(),
        ));
    }
    if input.s1_seconds <= 0 || input.s2_seconds <= 0 {
        return Err(StoreError::InvalidPositionRule(
            "stage durations must be positive".into(),
        ));
    }
    if !matches!(input.sex_rule.as_str(), "any" | "M" | "F") {
        return Err(StoreError::InvalidPositionRule("invalid sex rule".into()));
    }
    if input.min_age.is_some_and(|a| a < 0) || input.max_age.is_some_and(|a| a < 0) {
        return Err(StoreError::InvalidPositionRule(
            "age cannot be negative".into(),
        ));
    }
    if let (Some(min), Some(max)) = (input.min_age, input.max_age)
        && min > max
    {
        return Err(StoreError::InvalidPositionRule(
            "minimum age cannot exceed maximum age".into(),
        ));
    }
    if let Some(rank) = input.min_license_rank {
        let level_exists: Option<(i64,)> =
            sqlx::query_as("SELECT id FROM license_levels WHERE rank = ?")
                .bind(rank)
                .fetch_optional(&mut *tx)
                .await?;
        if level_exists.is_none() {
            return Err(StoreError::InvalidPositionRule(
                "select an existing minimum license level".into(),
            ));
        }
    }
    let (pos_kind, pos_district_id, pos_section_id) =
        resolve_scope(&mut *tx, input.scope.clone()).await?;
    let geography = load_geography(&mut *tx).await?;
    let event_scope = to_core_scope(&ev_kind, ev_district_id, ev_section_id)?;
    let pos_scope = to_core_scope(pos_kind, pos_district_id, pos_section_id)?;
    let core_pos = CorePosition {
        id: PositionId(0),
        title: input.title.trim().to_owned(),
        scope: pos_scope,
        election_date: CivilDate::new(2000, 1, 1).expect("valid date"),
        nominee_rules: NomineeRules::default(),
        round: 1,
        vacated_from: None,
        excluded_previous_holder: None,
    };
    if !position_is_in_event_scope(&core_pos, event_scope, &geography) {
        return Err(StoreError::PositionOutOfScope);
    }
    Ok((pos_kind, pos_district_id, pos_section_id))
}

async fn create_position(
    conn: &mut SqliteConnection,
    election_id: i64,
    input: PositionInput,
) -> Result<i64, StoreError> {
    let mut tx = conn.begin().await?;
    let (pos_kind, pos_district_id, pos_section_id) =
        validate_and_resolve_position(&mut tx, election_id, &input).await?;
    let (next_order,): (i64,) = sqlx::query_as(
        "SELECT COALESCE(MAX(sort_order), 0) + 1 FROM positions WHERE election_id = ?",
    )
    .bind(election_id)
    .fetch_one(&mut *tx)
    .await?;
    let title = input.title.trim();
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO positions (
            election_id, title, sort_order,
            scope_kind, scope_district_id, scope_section_id,
            min_license_rank, min_age, max_age, sex_rule,
            s1_seconds, s2_seconds, state
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'draft') RETURNING id",
    )
    .bind(election_id)
    .bind(title)
    .bind(next_order)
    .bind(pos_kind)
    .bind(pos_district_id)
    .bind(pos_section_id)
    .bind(input.min_license_rank)
    .bind(input.min_age)
    .bind(input.max_age)
    .bind(&input.sex_rule)
    .bind(input.s1_seconds)
    .bind(input.s2_seconds)
    .fetch_one(&mut *tx)
    .await?;
    append_audit_in_tx(
        &mut tx,
        "operator",
        "position_created",
        &format!("election_id={election_id}; position_id={id}; title={title}"),
    )
    .await?;
    tx.commit().await?;
    Ok(id)
}

async fn update_position(
    conn: &mut SqliteConnection,
    position_id: i64,
    input: PositionInput,
) -> Result<(), StoreError> {
    let mut tx = conn.begin().await?;
    let row: Option<(i64,)> = sqlx::query_as("SELECT election_id FROM positions WHERE id = ?")
        .bind(position_id)
        .fetch_optional(&mut *tx)
        .await?;
    let Some((election_id,)) = row else {
        return Err(StoreError::InvalidPositionRule("position not found".into()));
    };
    let (session_count,): (i64,) =
        sqlx::query_as("SELECT count(*) FROM position_sessions WHERE position_id = ?")
            .bind(position_id)
            .fetch_one(&mut *tx)
            .await?;
    if session_count > 0 {
        return Err(StoreError::PositionSessionStarted);
    }
    let (pos_kind, pos_district_id, pos_section_id) =
        validate_and_resolve_position(&mut tx, election_id, &input).await?;
    let title = input.title.trim();
    sqlx::query(
        "UPDATE positions
         SET title = ?,
             scope_kind = ?, scope_district_id = ?, scope_section_id = ?,
             min_license_rank = ?, min_age = ?, max_age = ?, sex_rule = ?,
             s1_seconds = ?, s2_seconds = ?
         WHERE id = ?",
    )
    .bind(title)
    .bind(pos_kind)
    .bind(pos_district_id)
    .bind(pos_section_id)
    .bind(input.min_license_rank)
    .bind(input.min_age)
    .bind(input.max_age)
    .bind(&input.sex_rule)
    .bind(input.s1_seconds)
    .bind(input.s2_seconds)
    .bind(position_id)
    .execute(&mut *tx)
    .await?;
    append_audit_in_tx(
        &mut tx,
        "operator",
        "position_updated",
        &format!("election_id={election_id}; position_id={position_id}; title={title}"),
    )
    .await?;
    sync_auto_nominees_tx(&mut tx, election_id).await?;
    tx.commit().await?;
    Ok(())
}

async fn reorder_positions(
    conn: &mut SqliteConnection,
    election_id: i64,
    ids: &[i64],
) -> Result<(), StoreError> {
    let mut tx = conn.begin().await?;
    let status: Option<(String,)> = sqlx::query_as("SELECT status FROM elections WHERE id = ?")
        .bind(election_id)
        .fetch_optional(&mut *tx)
        .await?;
    if !matches!(
        status.as_ref().map(|r| r.0.as_str()),
        Some("draft" | "registration" | "open")
    ) {
        return Err(StoreError::ElectionState);
    }
    let existing: Vec<(i64,)> =
        sqlx::query_as("SELECT id FROM positions WHERE election_id = ? ORDER BY sort_order, id")
            .bind(election_id)
            .fetch_all(&mut *tx)
            .await?;
    if ids.len() != existing.len()
        || existing
            .iter()
            .any(|(eid,)| ids.iter().filter(|id| *id == eid).count() != 1)
    {
        return Err(StoreError::InvalidPositionRule(
            "reorder must list every position in the election exactly once".into(),
        ));
    }
    for (index, id) in ids.iter().enumerate() {
        let sort_order = i64::try_from(index + 1)
            .map_err(|_| StoreError::InvalidPositionRule("too many positions".into()))?;
        sqlx::query("UPDATE positions SET sort_order = ? WHERE id = ? AND election_id = ?")
            .bind(sort_order)
            .bind(id)
            .bind(election_id)
            .execute(&mut *tx)
            .await?;
    }
    append_audit_in_tx(
        &mut tx,
        "operator",
        "positions_reordered",
        &format!("election_id={election_id}; count={}", ids.len()),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn ensure_position_editable_for_nominees(
    tx: &mut SqliteConnection,
    position_id: i64,
) -> Result<(), StoreError> {
    let row: Option<(String, String)> = sqlx::query_as(
        "SELECT p.state, e.status
         FROM positions p
         JOIN elections e ON e.id = p.election_id
         WHERE p.id = ?",
    )
    .bind(position_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((pos_state, ev_status)) = row else {
        return Err(StoreError::InvalidPositionRule("position not found".into()));
    };
    if !matches!(ev_status.as_str(), "draft" | "registration" | "open") {
        return Err(StoreError::ElectionState);
    }
    if !matches!(pos_state.as_str(), "draft" | "ready") {
        return Err(StoreError::PositionSessionStarted);
    }
    let (session_count,): (i64,) =
        sqlx::query_as("SELECT count(*) FROM position_sessions WHERE position_id = ?")
            .bind(position_id)
            .fetch_one(&mut *tx)
            .await?;
    if session_count > 0 {
        return Err(StoreError::PositionSessionStarted);
    }
    Ok(())
}

async fn add_roll_nominee(
    conn: &mut SqliteConnection,
    position_id: i64,
    voter_id: i64,
    exception_reason: Option<&str>,
) -> Result<i64, StoreError> {
    let mut tx = conn.begin().await?;
    ensure_position_editable_for_nominees(&mut tx, position_id).await?;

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
    let pos: PosMeta = sqlx::query_as(
        "SELECT p.election_id, e.date AS election_date,
                p.scope_kind, p.scope_district_id, p.scope_section_id,
                p.min_license_rank, p.min_age, p.max_age, p.sex_rule
         FROM positions p
         JOIN elections e ON e.id = p.election_id
         WHERE p.id = ?",
    )
    .bind(position_id)
    .fetch_one(&mut *tx)
    .await?;

    let duplicate: Option<(i64,)> =
        sqlx::query_as("SELECT id FROM nominees WHERE position_id = ? AND voter_id = ?")
            .bind(position_id)
            .bind(voter_id)
            .fetch_optional(&mut *tx)
            .await?;
    if duplicate.is_some() {
        return Err(StoreError::DuplicateNominee);
    }

    #[derive(sqlx::FromRow)]
    struct VoterRow {
        election_id: i64,
        first_name: String,
        middle_name: Option<String>,
        last_name: String,
        birth_date: String,
        sex: String,
        district_id: i64,
        section_id: i64,
        license_rank: Option<i64>,
    }
    let voter: Option<VoterRow> = sqlx::query_as(
        "SELECT v.election_id, v.first_name, v.middle_name, v.last_name,
                v.birth_date, v.sex, v.district_id, v.section_id, ll.rank AS license_rank
         FROM voters v
         LEFT JOIN license_levels ll ON ll.id = v.license_level_id
         WHERE v.id = ?",
    )
    .bind(voter_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(voter) = voter else {
        return Err(StoreError::InvalidReference("voter not found".into()));
    };
    if voter.election_id != pos.election_id {
        return Err(StoreError::InvalidReference(
            "voter belongs to a different election".into(),
        ));
    }

    let geography = load_geography(&mut tx).await?;
    let pos_scope = to_core_scope(&pos.scope_kind, pos.scope_district_id, pos.scope_section_id)?;
    let attrs = crate::build_voter_attrs(
        voter_id,
        &voter.birth_date,
        &voter.sex,
        voter.district_id,
        voter.section_id,
        voter.license_rank,
    )?;
    if !pos_scope.contains_voter(&attrs, &geography) {
        return Err(StoreError::PositionOutOfScope);
    }

    let election_date = crate::parse_civil_date(&pos.election_date)?;
    let rules = crate::build_nominee_rules(
        pos.min_license_rank,
        pos.min_age,
        pos.max_age,
        &pos.sex_rule,
    )?;
    let qual = election_core::domain::qualify_voter(&attrs, rules, election_date);
    let qual_reason = crate::format_qualification_reasons(&qual.reasons);

    let trimmed_exception = exception_reason
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if !qual.qualified && trimmed_exception.is_none() {
        return Err(StoreError::ExceptionReasonRequired);
    }

    let display_name = crate::format_voter_name(
        &voter.first_name,
        voter.middle_name.as_deref(),
        &voter.last_name,
    );
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO nominees (
            position_id, voter_id, display_name, outside_person,
            qualified, qualification_reason, exception_reason
         ) VALUES (?, ?, ?, 0, ?, ?, ?) RETURNING id",
    )
    .bind(position_id)
    .bind(voter_id)
    .bind(&display_name)
    .bind(i64::from(qual.qualified))
    .bind(qual_reason.as_deref())
    .bind(trimmed_exception.as_deref())
    .fetch_one(&mut *tx)
    .await?;

    let detail = match &trimmed_exception {
        Some(reason) => format!(
            "position_id={position_id}; nominee_id={id}; voter_id={voter_id}; qualified={}; exception_reason={reason}",
            qual.qualified
        ),
        None => format!(
            "position_id={position_id}; nominee_id={id}; voter_id={voter_id}; qualified={}",
            qual.qualified
        ),
    };
    append_audit_in_tx(&mut tx, "operator", "nominee_added", &detail).await?;
    tx.commit().await?;
    Ok(id)
}

/// Recomputes the auto-picked candidates of every editable position of a
/// draft election: each roll voter inside the position's scope who meets its
/// nominee rules becomes a candidate (`auto = 1`), auto rows whose voter no
/// longer qualifies are removed, and voters the operator removed stay out
/// (`auto_nominee_opt_outs`). Manual nominees are never touched. Runs inside
/// the caller's transaction on the setup saves that can change the answer
/// (the roll import and the position requirements), so a draft election's
/// candidate lists always match its roll and rules.
async fn sync_auto_nominees_tx(
    tx: &mut SqliteConnection,
    election_id: i64,
) -> Result<(), StoreError> {
    #[derive(sqlx::FromRow)]
    struct PosRow {
        id: i64,
        election_date: String,
        scope_kind: String,
        scope_district_id: Option<i64>,
        scope_section_id: Option<i64>,
        min_license_rank: Option<i64>,
        min_age: Option<i64>,
        max_age: Option<i64>,
        sex_rule: String,
    }
    let positions: Vec<PosRow> = sqlx::query_as(
        "SELECT p.id, e.date AS election_date,
                p.scope_kind, p.scope_district_id, p.scope_section_id,
                p.min_license_rank, p.min_age, p.max_age, p.sex_rule
         FROM positions p
         JOIN elections e ON e.id = p.election_id
         WHERE p.election_id = ?
           AND e.status = 'draft'
           AND p.state IN ('draft', 'ready')
           AND NOT EXISTS (SELECT 1 FROM position_sessions ps WHERE ps.position_id = p.id)
         ORDER BY p.sort_order, p.id",
    )
    .bind(election_id)
    .fetch_all(&mut *tx)
    .await?;
    if positions.is_empty() {
        return Ok(());
    }

    let geography = load_geography(tx).await?;
    #[derive(sqlx::FromRow)]
    struct VoterRow {
        id: i64,
        first_name: String,
        middle_name: Option<String>,
        last_name: String,
        birth_date: String,
        sex: String,
        district_id: i64,
        section_id: i64,
        license_rank: Option<i64>,
    }
    let voters: Vec<VoterRow> = sqlx::query_as(
        "SELECT v.id, v.first_name, v.middle_name, v.last_name, v.birth_date, v.sex,
                v.district_id, v.section_id, ll.rank AS license_rank
         FROM voters v
         LEFT JOIN license_levels ll ON ll.id = v.license_level_id
         WHERE v.election_id = ?
         ORDER BY v.id",
    )
    .bind(election_id)
    .fetch_all(&mut *tx)
    .await?;

    for pos in positions {
        let pos_scope =
            to_core_scope(&pos.scope_kind, pos.scope_district_id, pos.scope_section_id)?;
        let election_date = crate::parse_civil_date(&pos.election_date)?;
        let rules = crate::build_nominee_rules(
            pos.min_license_rank,
            pos.min_age,
            pos.max_age,
            &pos.sex_rule,
        )?;
        let mut qualified: Vec<(i64, String)> = Vec::new();
        for voter in &voters {
            let Ok(attrs) = crate::build_voter_attrs(
                voter.id,
                &voter.birth_date,
                &voter.sex,
                voter.district_id,
                voter.section_id,
                voter.license_rank,
            ) else {
                continue;
            };
            if !pos_scope.contains_voter(&attrs, &geography) {
                continue;
            }
            if election_core::domain::qualify_voter(&attrs, rules, election_date).qualified {
                qualified.push((
                    voter.id,
                    crate::format_voter_name(
                        &voter.first_name,
                        voter.middle_name.as_deref(),
                        &voter.last_name,
                    ),
                ));
            }
        }
        let qualified_ids: HashSet<i64> = qualified.iter().map(|(id, _)| *id).collect();

        let existing: Vec<(i64, Option<i64>, i64)> =
            sqlx::query_as("SELECT id, voter_id, auto FROM nominees WHERE position_id = ?")
                .bind(pos.id)
                .fetch_all(&mut *tx)
                .await?;
        let opted_out: HashSet<i64> = sqlx::query_as::<_, (i64,)>(
            "SELECT voter_id FROM auto_nominee_opt_outs WHERE position_id = ?",
        )
        .bind(pos.id)
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .map(|(id,)| id)
        .collect();
        let existing_voter_ids: HashSet<i64> =
            existing.iter().filter_map(|(_, voter, _)| *voter).collect();

        let mut added = 0_u32;
        let mut removed = 0_u32;
        for (nominee_id, voter_id, auto) in &existing {
            if *auto == 1 && voter_id.is_some_and(|id| !qualified_ids.contains(&id)) {
                sqlx::query("DELETE FROM nominees WHERE id = ?")
                    .bind(nominee_id)
                    .execute(&mut *tx)
                    .await?;
                removed += 1;
            }
        }
        for (voter_id, name) in &qualified {
            if existing_voter_ids.contains(voter_id) || opted_out.contains(voter_id) {
                continue;
            }
            sqlx::query(
                "INSERT INTO nominees (
                    position_id, voter_id, display_name, outside_person,
                    qualified, qualification_reason, auto
                 ) VALUES (?, ?, ?, 0, 1, NULL, 1)",
            )
            .bind(pos.id)
            .bind(voter_id)
            .bind(name)
            .execute(&mut *tx)
            .await?;
            added += 1;
        }
        if added > 0 || removed > 0 {
            append_audit_in_tx(
                tx,
                "operator",
                "auto_nominees_synced",
                &format!(
                    "election_id={election_id}; position_id={}; added={added}; removed={removed}",
                    pos.id
                ),
            )
            .await?;
        }
    }
    Ok(())
}

async fn add_outside_nominee(
    conn: &mut SqliteConnection,
    position_id: i64,
    name: &str,
    note: Option<&str>,
    exception_reason: &str,
) -> Result<i64, StoreError> {
    let trimmed_name = name.trim();
    if trimmed_name.is_empty() {
        return Err(StoreError::InvalidReference(
            "enter the outside nominee's name".into(),
        ));
    }
    let trimmed_reason = exception_reason.trim();
    if trimmed_reason.is_empty() {
        return Err(StoreError::ExceptionReasonRequired);
    }
    let trimmed_note = note.map(str::trim).filter(|s| !s.is_empty());
    let qual_reason = match trimmed_note {
        Some(n) => format!("outside person ({n})"),
        None => "outside person".to_owned(),
    };

    let mut tx = conn.begin().await?;
    ensure_position_editable_for_nominees(&mut tx, position_id).await?;
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO nominees (
            position_id, voter_id, display_name, outside_person,
            qualified, qualification_reason, exception_reason
         ) VALUES (?, NULL, ?, 1, 0, ?, ?) RETURNING id",
    )
    .bind(position_id)
    .bind(trimmed_name)
    .bind(&qual_reason)
    .bind(trimmed_reason)
    .fetch_one(&mut *tx)
    .await?;

    append_audit_in_tx(
        &mut tx,
        "operator",
        "nominee_added",
        &format!(
            "position_id={position_id}; nominee_id={id}; outside_person=true; exception_reason={trimmed_reason}"
        ),
    )
    .await?;
    tx.commit().await?;
    Ok(id)
}

async fn remove_nominee(conn: &mut SqliteConnection, nominee_id: i64) -> Result<(), StoreError> {
    let mut tx = conn.begin().await?;
    let row: Option<(i64, Option<i64>)> =
        sqlx::query_as("SELECT position_id, voter_id FROM nominees WHERE id = ?")
            .bind(nominee_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some((position_id, voter_id)) = row else {
        return Err(StoreError::InvalidReference("nominee not found".into()));
    };
    ensure_position_editable_for_nominees(&mut tx, position_id).await?;
    sqlx::query("DELETE FROM nominees WHERE id = ?")
        .bind(nominee_id)
        .execute(&mut *tx)
        .await?;
    if let Some(voter_id) = voter_id {
        sqlx::query(
            "INSERT OR IGNORE INTO auto_nominee_opt_outs (position_id, voter_id) VALUES (?, ?)",
        )
        .bind(position_id)
        .bind(voter_id)
        .execute(&mut *tx)
        .await?;
    }
    let (remaining,): (i64,) =
        sqlx::query_as("SELECT count(*) FROM nominees WHERE position_id = ?")
            .bind(position_id)
            .fetch_one(&mut *tx)
            .await?;
    if remaining == 0 {
        sqlx::query("UPDATE positions SET state = 'draft' WHERE id = ? AND state = 'ready'")
            .bind(position_id)
            .execute(&mut *tx)
            .await?;
    }
    append_audit_in_tx(
        &mut tx,
        "operator",
        "nominee_removed",
        &format!("position_id={position_id}; nominee_id={nominee_id}"),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn mark_position_ready(
    conn: &mut SqliteConnection,
    position_id: i64,
) -> Result<(), StoreError> {
    let mut tx = conn.begin().await?;
    ensure_position_editable_for_nominees(&mut tx, position_id).await?;
    let (count,): (i64,) = sqlx::query_as("SELECT count(*) FROM nominees WHERE position_id = ?")
        .bind(position_id)
        .fetch_one(&mut *tx)
        .await?;
    if count == 0 {
        return Err(StoreError::NoNominees);
    }
    sqlx::query("UPDATE positions SET state = 'ready' WHERE id = ?")
        .bind(position_id)
        .execute(&mut *tx)
        .await?;
    append_audit_in_tx(
        &mut tx,
        "operator",
        "position_ready",
        &format!("position_id={position_id}; nominee_count={count}"),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn open_election(
    conn: &mut SqliteConnection,
    election_id: i64,
    reason: &str,
) -> Result<String, StoreError> {
    let trimmed_reason = reason.trim();
    if trimmed_reason.is_empty() {
        return Err(StoreError::ReasonRequired);
    }
    let mut tx = conn.begin().await?;
    let current: Option<(String, Option<Vec<u8>>)> =
        sqlx::query_as("SELECT status, public_key FROM elections WHERE id = ?")
            .bind(election_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some((raw_status, public_key)) = current else {
        return Err(StoreError::ElectionState);
    };
    let next = EventStatus::parse(&raw_status)
        .ok_or(StoreError::ElectionState)?
        .transition(EventAction::Open)
        .map_err(|_| StoreError::ElectionState)?;
    if public_key.is_none() {
        return Err(StoreError::OpenRequirementsNotMet(
            "an election public key must be imported before opening".into(),
        ));
    }

    let (pos_count,): (i64,) =
        sqlx::query_as("SELECT count(*) FROM positions WHERE election_id = ?")
            .bind(election_id)
            .fetch_one(&mut *tx)
            .await?;
    if pos_count == 0 {
        return Err(StoreError::OpenRequirementsNotMet(
            "at least one position is required before opening".into(),
        ));
    }

    let rows: Vec<StoredVoter> = sqlx::query_as(
        "SELECT v.first_name, v.middle_name, v.last_name, v.license_number, v.birth_date, v.sex,
                d.name, s.name, l.name
         FROM voters v
         JOIN districts d ON d.id = v.district_id
         JOIN sections s ON s.id = v.section_id
         LEFT JOIN license_levels l ON l.id = v.license_level_id
         WHERE v.election_id = ?
         ORDER BY v.id",
    )
    .bind(election_id)
    .fetch_all(&mut *tx)
    .await?;
    if rows.is_empty() {
        return Err(StoreError::OpenRequirementsNotMet(
            "the voter roll must not be empty before opening".into(),
        ));
    }
    let (pending,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM devices WHERE election_id = ? AND status = 'pending_approval'",
    )
    .bind(election_id)
    .fetch_one(&mut *tx)
    .await?;
    if pending > 0 {
        return Err(StoreError::OpenRequirementsNotMet(format!(
            "{pending} enrollment(s) are waiting for approval; approve or revoke them before opening"
        )));
    }
    let (enrolled,): (i64,) = sqlx::query_as(
        "SELECT count(DISTINCT voter_id) FROM devices WHERE election_id = ? AND status = 'active'",
    )
    .bind(election_id)
    .fetch_one(&mut *tx)
    .await?;
    if enrolled == 0 {
        return Err(StoreError::OpenRequirementsNotMet(
            "at least one voter must be enrolled before opening".into(),
        ));
    }
    let voters: Vec<Voter> = rows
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
        .collect();
    let hash = roll::roll_hash(&voters);

    // M3.7: compute and store R (registered_count) once per position inside the opening transaction.
    // R counts only roll voters who enrolled a device (decision 13); the roll hash covers the whole roll.
    let geography = load_geography(&mut tx).await?;
    #[derive(sqlx::FromRow)]
    struct AttrRow {
        id: i64,
        birth_date: String,
        sex: String,
        district_id: i64,
        section_id: i64,
        license_rank: Option<i64>,
    }
    let attr_rows: Vec<AttrRow> = sqlx::query_as(
        "SELECT v.id, v.birth_date, v.sex, v.district_id, v.section_id, ll.rank AS license_rank
         FROM voters v
         LEFT JOIN license_levels ll ON ll.id = v.license_level_id
         WHERE v.election_id = ?
           AND EXISTS (SELECT 1 FROM devices dv WHERE dv.voter_id = v.id AND dv.status = 'active')",
    )
    .bind(election_id)
    .fetch_all(&mut *tx)
    .await?;
    let mut voter_attrs: Vec<VoterAttributes> = Vec::with_capacity(attr_rows.len());
    for r in attr_rows {
        voter_attrs.push(crate::build_voter_attrs(
            r.id,
            &r.birth_date,
            &r.sex,
            r.district_id,
            r.section_id,
            r.license_rank,
        )?);
    }

    let positions: Vec<(i64, String, Option<i64>, Option<i64>)> = sqlx::query_as(
        "SELECT id, scope_kind, scope_district_id, scope_section_id
         FROM positions WHERE election_id = ?",
    )
    .bind(election_id)
    .fetch_all(&mut *tx)
    .await?;
    for (pos_id, scope_kind, dist_id, sec_id) in positions {
        let pos_scope = to_core_scope(&scope_kind, dist_id, sec_id)?;
        let count = registered_voter_count(pos_scope, &voter_attrs, &geography);
        let count_i64 = i64::try_from(count)
            .map_err(|_| StoreError::InvalidReference("registered count overflow".into()))?;
        sqlx::query("UPDATE positions SET registered_count = ? WHERE id = ?")
            .bind(count_i64)
            .bind(pos_id)
            .execute(&mut *tx)
            .await?;
    }

    sqlx::query("UPDATE elections SET status = ?, roll_hash = ? WHERE id = ?")
        .bind(next.as_str())
        .bind(&hash)
        .bind(election_id)
        .execute(&mut *tx)
        .await?;

    // The receipt-stamp key (M6 decision 9): 32 random bytes made once, here,
    // kept in `settings` and never logged. It is not the signing key.
    let mut stamp_key = [0_u8; 32];
    getrandom::fill(&mut stamp_key).map_err(|_| {
        StoreError::Io(std::io::Error::other(
            "the operating system random source failed",
        ))
    })?;
    sqlx::query("INSERT INTO settings (key, value) VALUES (?, ?)")
        .bind(stamp_key_setting(election_id))
        .bind(key_to_hex(&stamp_key))
        .execute(&mut *tx)
        .await?;

    append_audit_in_tx(
        &mut tx,
        "operator",
        "election_opened",
        &format!(
            "election_id={election_id}; roll_hash={hash}; positions={pos_count}; reason={trimmed_reason}"
        ),
    )
    .await?;
    tx.commit().await?;
    Ok(hash)
}

/// The `settings` key that holds an election's receipt-stamp key.
fn stamp_key_setting(election_id: i64) -> String {
    format!("stamp_key_{election_id}")
}

fn key_to_hex(key: &[u8; 32]) -> String {
    use std::fmt::Write as _;
    key.iter().fold(String::with_capacity(64), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

fn key_from_hex(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 {
        return None;
    }
    let mut key = [0_u8; 32];
    for (slot, pair) in key.iter_mut().zip(text.as_bytes().chunks(2)) {
        *slot = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(key)
}

type SubmitReply = oneshot::Sender<Result<SubmitOutcome, StoreError>>;

/// The ballot side of the writer: the `ballots.db` write connection and the
/// spool. Both are touched only by the writer task, so neither needs a lock.
struct BallotSide {
    conn: SqliteConnection,
    spool: Box<dyn SpoolFiles>,
    shuffle: Shuffle,
    /// Spool records waiting per session, kept so a group commit does not have
    /// to read the spool to know whether a batch is due.
    waiting: HashMap<i64, usize>,
}

impl BallotSide {
    fn new(conn: SqliteConnection, spool: Box<dyn SpoolFiles>, shuffle: Shuffle) -> Self {
        Self {
            conn,
            spool,
            shuffle,
            waiting: HashMap::new(),
        }
    }
}

/// Where the batch writer gets its randomness (M6 decision 10).
pub(crate) enum Shuffle {
    /// The operating system's random source: production.
    Os,
    /// A fixed seed: the test hook of [`crate::Store::open_with_spool_seeded`].
    /// Not a security measure.
    Seeded(u64),
}

impl Shuffle {
    fn fill(&mut self, bytes: &mut [u8]) -> Result<(), StoreError> {
        match self {
            Self::Os => getrandom::fill(bytes)
                .map_err(|_| StoreError::SpoolFailed("no operating system randomness".into())),
            Self::Seeded(state) => {
                for chunk in bytes.chunks_mut(8) {
                    // SplitMix64: enough to make a test order repeatable.
                    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
                    let mut z = *state;
                    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
                    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
                    let word = (z ^ (z >> 31)).to_be_bytes();
                    chunk.copy_from_slice(&word[..chunk.len()]);
                }
                Ok(())
            }
        }
    }

    /// A uniform number below `bound` (`bound > 0`), without modulo bias.
    fn below(&mut self, bound: u64) -> Result<u64, StoreError> {
        let zone = u64::MAX - (u64::MAX % bound);
        loop {
            let mut word = [0_u8; 8];
            self.fill(&mut word)?;
            let value = u64::from_be_bytes(word);
            if value < zone {
                return Ok(value % bound);
            }
        }
    }

    /// Fisher-Yates.
    pub(crate) fn shuffle<T>(&mut self, items: &mut [T]) -> Result<(), StoreError> {
        for upper in (1..items.len()).rev() {
            let pick = self.below(upper as u64 + 1)?;
            items.swap(upper, usize::try_from(pick).unwrap_or(0));
        }
        Ok(())
    }

    /// A random 16-byte ballot id.
    pub(crate) fn ballot_id(&mut self) -> Result<[u8; 16], StoreError> {
        let mut id = [0_u8; 16];
        self.fill(&mut id)?;
        Ok(id)
    }
}

fn spool_error(error: &std::io::Error) -> StoreError {
    StoreError::SpoolFailed(error.kind().to_string())
}

/// What the retry rules (plan 9.2) decide for one submit.
enum Verdict {
    /// A new ballot: spool it and record participation.
    Admit,
    /// A retry that claims an unreceipted ballot already in the spool or in
    /// `ballots.db`: record participation only.
    Complete,
    /// Answered without writing anything.
    Done(SubmitOutcome),
}

/// Whether the session already holds a ballot with this inclusion hash, in the
/// spool or in `ballots.db`. It looks at hashes only, never at a voter.
async fn hash_known(
    side: &mut BallotSide,
    position_session_id: i64,
    inclusion_hash: &[u8; 32],
) -> Result<bool, StoreError> {
    if side
        .spool
        .contains_inclusion_hash(position_session_id, inclusion_hash)
        .map_err(|error| spool_error(&error))?
    {
        return Ok(true);
    }
    hash_in_ballots(&mut side.conn, position_session_id, inclusion_hash).await
}

async fn hash_in_ballots(
    conn: &mut SqliteConnection,
    position_session_id: i64,
    inclusion_hash: &[u8; 32],
) -> Result<bool, StoreError> {
    let row: Option<(i64,)> = sqlx::query_as(
        "SELECT 1 FROM ballots WHERE position_session_id = ? AND inclusion_hash = ?",
    )
    .bind(position_session_id)
    .bind(inclusion_hash.as_slice())
    .fetch_optional(&mut *conn)
    .await?;
    Ok(row.is_some())
}

/// `B` of plan 9.2 for a live session: ballots in `ballots.db` plus the distinct
/// spool records that are not there yet. A segment that a batch committed but
/// did not delete yet is not counted twice.
async fn ballot_total(side: &mut BallotSide, position_session_id: i64) -> Result<i64, StoreError> {
    let (in_database,): (i64,) =
        sqlx::query_as("SELECT count(*) FROM ballots WHERE position_session_id = ?")
            .bind(position_session_id)
            .fetch_one(&mut side.conn)
            .await?;
    let spooled = side
        .spool
        .hashes(position_session_id)
        .map_err(|error| spool_error(&error))?;
    let mut distinct: HashSet<[u8; 32]> = HashSet::new();
    let mut waiting = 0_i64;
    for hash in spooled {
        if distinct.insert(hash)
            && !hash_in_ballots(&mut side.conn, position_session_id, &hash).await?
        {
            waiting += 1;
        }
    }
    Ok(in_database + waiting)
}

/// `P` and `B` for one session. Counts only.
async fn session_totals(
    conn: &mut SqliteConnection,
    side: &mut BallotSide,
    position_session_id: i64,
) -> Result<BallotTotals, StoreError> {
    let (participation,): (i64,) =
        sqlx::query_as("SELECT count(*) FROM participation WHERE position_session_id = ?")
            .bind(position_session_id)
            .fetch_one(&mut *conn)
            .await?;
    let ballots = ballot_total(side, position_session_id).await?;
    Ok(BallotTotals {
        participation,
        ballots,
    })
}

/// Decides what one submit is, by the retry rules of plan 9.2 and M6 decision 8:
///
/// 1. the hash is unknown and the voter has no row: a new ballot;
/// 2. the hash exists and the voter has a row: the same receipt;
/// 3. the hash exists, the voter has no row and `D > 0`: complete the ballot,
///    record participation, write no second ballot, and `D` falls by one;
/// 4. the hash exists, the voter has no row and `D = 0`: refused;
/// 5. the voter has a row and the hash is another one: already voted.
async fn classify(
    conn: &mut SqliteConnection,
    side: &mut BallotSide,
    item: &SubmitItem,
    unreceipted_left: &mut HashMap<i64, i64>,
    admitted_hashes: &mut HashSet<(i64, [u8; 32])>,
) -> Result<Verdict, StoreError> {
    let session = item.position_session_id;
    let has_row = has_participation(conn, item.voter_id, session).await?;
    let known = hash_known(side, session, &item.inclusion_hash).await?;
    Ok(match (has_row, known) {
        (true, true) => match participation_stamp(conn, item.voter_id, session).await? {
            Some(receipt_stamp) => Verdict::Done(SubmitOutcome::Receipt { receipt_stamp }),
            None => Verdict::Done(SubmitOutcome::AlreadyVoted),
        },
        (true, false) => Verdict::Done(SubmitOutcome::AlreadyVoted),
        (false, true) => {
            let left = match unreceipted_left.get(&session) {
                Some(left) => *left,
                None => session_totals(conn, side, session).await?.unreceipted(),
            };
            if left > 0 {
                unreceipted_left.insert(session, left - 1);
                Verdict::Complete
            } else {
                unreceipted_left.insert(session, left);
                Verdict::Done(SubmitOutcome::CodeRefused)
            }
        }
        (false, false) => {
            // Two voters in one group with the same fresh code cannot both own it.
            if admitted_hashes.insert((session, item.inclusion_hash)) {
                Verdict::Admit
            } else {
                Verdict::Done(SubmitOutcome::CodeRefused)
            }
        }
    })
}

/// Commits one group of submits (M6 decision 7), in this order:
///
/// 1. a submit whose permit no longer allows a commit is answered `Closed`;
/// 2. each remaining submit is classified by the retry rules (`classify`);
///    a voter who already has a participation row (or appears twice in the
///    group) spools nothing;
/// 3. a retry that claims an unreceipted ballot gets its participation row;
/// 4. the spool records of the new ballots are appended and made durable
///    together;
/// 5. only then are their participation rows inserted, in one transaction;
/// 6. only then is any receipt returned.
///
/// If step 4 fails nothing is recorded. If step 5 fails the spooled ballots stay
/// in the spool unreceipted, which is the same state a crash between the two
/// steps leaves, and `D` counts them (decision 8). Either way no receipt is
/// issued and each submit gets an error the caller answers with 503.
async fn submit_group(
    conn: &mut SqliteConnection,
    side: &mut BallotSide,
    group: Vec<(SubmitItem, SubmitReply)>,
) {
    let mut results: Vec<Option<Result<SubmitOutcome, StoreError>>> =
        group.iter().map(|_| None).collect();
    let mut admitted: Vec<usize> = Vec::new();
    let mut completions: Vec<usize> = Vec::new();
    let mut seen: HashMap<(i64, i64), ([u8; 32], usize)> = HashMap::new();
    let mut same_request: Vec<Option<usize>> = vec![None; group.len()];
    let mut admitted_hashes: HashSet<(i64, [u8; 32])> = HashSet::new();
    let mut unreceipted_left: HashMap<i64, i64> = HashMap::new();

    for (index, (item, _)) in group.iter().enumerate() {
        if !(item.may_commit)() {
            results[index] = Some(Ok(SubmitOutcome::Closed));
            continue;
        }
        let key = (item.voter_id, item.position_session_id);
        if let Some((first_hash, first_index)) = seen.get(&key) {
            if first_hash == &item.inclusion_hash {
                same_request[index] = Some(*first_index);
            } else {
                results[index] = Some(Ok(SubmitOutcome::AlreadyVoted));
            }
            continue;
        }
        seen.insert(key, (item.inclusion_hash, index));
        match classify(
            conn,
            side,
            item,
            &mut unreceipted_left,
            &mut admitted_hashes,
        )
        .await
        {
            Ok(Verdict::Admit) => admitted.push(index),
            Ok(Verdict::Complete) => completions.push(index),
            Ok(Verdict::Done(outcome)) => results[index] = Some(Ok(outcome)),
            Err(error) => {
                results[index] = Some(Err(StoreError::SubmitFailed(error.to_string())));
                break;
            }
        }
    }

    if !completions.is_empty() {
        complete_orphans(conn, &group, &completions, &mut results).await;
    }
    if !admitted.is_empty() {
        commit_admitted(conn, side, &group, &admitted, &mut results).await;
    }

    for (index, first) in same_request.into_iter().enumerate() {
        let Some(first) = first else { continue };
        results[index] = Some(match results[first].as_ref() {
            Some(Ok(SubmitOutcome::Receipt { receipt_stamp })) => Ok(SubmitOutcome::Receipt {
                receipt_stamp: receipt_stamp.clone(),
            }),
            Some(Ok(SubmitOutcome::Closed)) => Ok(SubmitOutcome::Closed),
            Some(Ok(SubmitOutcome::AlreadyVoted)) => Ok(SubmitOutcome::AlreadyVoted),
            Some(Ok(SubmitOutcome::CodeRefused)) => Ok(SubmitOutcome::CodeRefused),
            Some(Err(_)) | None => Err(StoreError::SubmitFailed("submit group failed".into())),
        });
    }

    let touched: std::collections::BTreeSet<i64> = admitted
        .iter()
        .map(|&index| group[index].0.position_session_id)
        .collect();
    for ((_, reply), result) in group.into_iter().zip(results) {
        let result = result.unwrap_or_else(|| {
            Err(StoreError::SubmitFailed(
                "the submit was not processed".into(),
            ))
        });
        let _ = reply.send(result);
    }

    // The receipts are out. A due batch runs now; if it fails, the records stay
    // in the spool and the count stays above the threshold, so the next group
    // tries again, and the close and the replay run it as well.
    for session_id in touched {
        if waiting_count(side, session_id) >= BATCH_AT {
            let _ = run_batch(side, session_id).await;
        }
    }
}

/// How many records the session has waiting in the spool, read from disk once.
fn waiting_count(side: &mut BallotSide, position_session_id: i64) -> usize {
    if let Some(count) = side.waiting.get(&position_session_id) {
        return *count;
    }
    let count = side
        .spool
        .hashes(position_session_id)
        .map_or(0, |hashes| hashes.len());
    side.waiting.insert(position_session_id, count);
    count
}

/// What one batch did.
struct BatchOutcome {
    /// Records inserted into `ballots.db`.
    moved: usize,
    /// Records already there, dropped.
    dropped: usize,
    /// Bytes of a torn write that went with the deleted segments.
    torn_bytes: usize,
    /// Whether the spool had any segment to read.
    had_work: bool,
}

/// Moves a session's spooled ballots into `ballots.db` (M6 decision 10):
///
/// 1. the spool closes the current segment and opens the next, so submits keep
///    landing in the new one, and reads the closed segments;
/// 2. the records are shuffled with a CSPRNG and inserted with random 16-byte
///    ids in one `ballots.db` transaction (`inclusion_hash` is unique, so a
///    record that is already there is dropped, not duplicated);
/// 3. only after that commit are the segments deleted.
///
/// A failure before the commit leaves the spool as it was. A failure after it
/// leaves the segments, which the next batch or replay drops record by record.
async fn run_batch(
    side: &mut BallotSide,
    position_session_id: i64,
) -> Result<BatchOutcome, StoreError> {
    let batch = side
        .spool
        .begin_batch(position_session_id)
        .map_err(|error| spool_error(&error))?;
    let mut records = batch.records.clone();
    side.shuffle.shuffle(&mut records)?;
    let mut ids = Vec::with_capacity(records.len());
    for _ in &records {
        ids.push(side.shuffle.ballot_id()?);
    }
    let mut moved = 0_usize;
    if !records.is_empty() {
        let mut tx = side.conn.begin().await?;
        for (record, id) in records.iter().zip(&ids) {
            let inserted = sqlx::query(
                "INSERT INTO ballots (id, position_session_id, sealed_payload, inclusion_hash)
                 VALUES (?, ?, ?, ?)
                 ON CONFLICT (inclusion_hash) DO NOTHING",
            )
            .bind(id.as_slice())
            .bind(record.position_session_id)
            .bind(record.sealed_payload.as_slice())
            .bind(record.inclusion_hash.as_slice())
            .execute(&mut *tx)
            .await?;
            moved += usize::try_from(inserted.rows_affected()).unwrap_or(0);
        }
        tx.commit().await?;
    }
    side.spool
        .finish_batch(position_session_id, &batch)
        .map_err(|error| spool_error(&error))?;
    let remaining = side
        .spool
        .hashes(position_session_id)
        .map_err(|error| spool_error(&error))?
        .len();
    side.waiting.insert(position_session_id, remaining);
    Ok(BatchOutcome {
        moved,
        dropped: records.len() - moved,
        torn_bytes: batch.torn_bytes,
        had_work: batch.has_segments() || !records.is_empty(),
    })
}

/// Truncates a write-ahead log. A reader that is still open can keep it busy for
/// a moment; the writer waits a little and then leaves it, because SQLite
/// truncates it at a later checkpoint anyway.
async fn checkpoint_truncate(conn: &mut SqliteConnection) -> Result<(), StoreError> {
    for attempt in 1..=5_u64 {
        let (busy, _log, _checkpointed): (i64, i64, i64) =
            sqlx::query_as("PRAGMA wal_checkpoint(TRUNCATE)")
                .fetch_one(&mut *conn)
                .await?;
        if busy == 0 {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(50 * attempt)).await;
    }
    Ok(())
}

/// The close sequence of one session (M6.6), after its permits have drained:
/// the final batch, one audit entry with the counts, then `TRUNCATE`
/// checkpoints of both logs. The entry holds counts only.
async fn finish_ballots(
    conn: &mut SqliteConnection,
    side: &mut BallotSide,
    position_session_id: i64,
) -> Result<BallotTotals, StoreError> {
    run_batch(side, position_session_id).await?;
    let totals = session_totals(conn, side, position_session_id).await?;
    append_audit(
        conn,
        "system",
        "session_ballots_committed",
        &format!(
            "session_id={position_session_id}; participation={}; ballots={}; unreceipted={}",
            totals.participation,
            totals.ballots,
            totals.unreceipted()
        ),
    )
    .await?;
    checkpoint_truncate(conn).await?;
    checkpoint_truncate(&mut side.conn).await?;
    Ok(totals)
}

/// What the spool still holds for a session (M7.2, R2). With `rerun` and
/// records left over, the batch writer runs once more before the state is
/// read, so a failure that the next batch fixes does not fail R2.
async fn spool_state(
    side: &mut BallotSide,
    position_session_id: i64,
    rerun: bool,
) -> Result<crate::SpoolState, StoreError> {
    let mut left = side
        .spool
        .hashes(position_session_id)
        .map_err(|error| spool_error(&error))?;
    if rerun && !left.is_empty() {
        run_batch(side, position_session_id).await?;
        left = side
            .spool
            .hashes(position_session_id)
            .map_err(|error| spool_error(&error))?;
    }
    let mut not_committed = 0_u64;
    for hash in &left {
        let known = sqlx::query("SELECT 1 FROM ballots WHERE inclusion_hash = ?")
            .bind(hash.as_slice())
            .fetch_optional(&mut side.conn)
            .await?;
        if known.is_none() {
            not_committed += 1;
        }
    }
    Ok(crate::SpoolState {
        segments_remaining: u64::try_from(left.len()).unwrap_or(u64::MAX),
        spooled_not_committed: not_committed,
    })
}

/// Replay at start-up (M6 decision 15), after the sessions are suspended and
/// before the listener binds: every session with spool files is batched, so a
/// record that is not in `ballots.db` is moved there and one that is, is
/// dropped. Each session that had spool files gets one audit entry with `P`,
/// `B` and `D = B - P`, counts only.
async fn replay_spool(
    conn: &mut SqliteConnection,
    side: &mut BallotSide,
) -> Result<Vec<ReplayedSession>, StoreError> {
    let sessions = side.spool.sessions().map_err(|error| spool_error(&error))?;
    let mut replayed = Vec::new();
    for position_session_id in sessions {
        let outcome = run_batch(side, position_session_id).await?;
        if !outcome.had_work {
            continue;
        }
        let totals = session_totals(conn, side, position_session_id).await?;
        append_audit(
            conn,
            "system",
            "spool_replayed",
            &format!(
                "session_id={position_session_id}; moved={}; dropped={}; torn_bytes={}; \
                 participation={}; ballots={}; unreceipted={}",
                outcome.moved,
                outcome.dropped,
                outcome.torn_bytes,
                totals.participation,
                totals.ballots,
                totals.unreceipted()
            ),
        )
        .await?;
        replayed.push(ReplayedSession {
            position_session_id,
            moved: outcome.moved,
            dropped: outcome.dropped,
            totals,
        });
    }
    Ok(replayed)
}

/// Records participation for retries that claim an unreceipted ballot (rule 3).
/// The ballot is already durable, so only the participation row is written.
async fn complete_orphans(
    conn: &mut SqliteConnection,
    group: &[(SubmitItem, SubmitReply)],
    completions: &[usize],
    results: &mut [Option<Result<SubmitOutcome, StoreError>>],
) {
    let entries: Vec<ParticipationEntry> = completions
        .iter()
        .map(|&index| ParticipationEntry {
            voter_id: group[index].0.voter_id,
            position_session_id: group[index].0.position_session_id,
        })
        .collect();
    match record_participation(conn, entries).await {
        Ok(outcomes) => {
            for (&index, outcome) in completions.iter().zip(outcomes) {
                results[index] = Some(Ok(SubmitOutcome::Receipt {
                    receipt_stamp: outcome.receipt_stamp,
                }));
            }
        }
        Err(error) => fail_group(results, completions, &error.to_string()),
    }
}

async fn participation_stamp(
    conn: &mut SqliteConnection,
    voter_id: i64,
    position_session_id: i64,
) -> Result<Option<String>, StoreError> {
    let row: Option<(String,)> = sqlx::query_as(
        "SELECT receipt_stamp FROM participation WHERE voter_id = ? AND position_session_id = ?",
    )
    .bind(voter_id)
    .bind(position_session_id)
    .fetch_optional(&mut *conn)
    .await?;
    Ok(row.map(|(stamp,)| stamp))
}

fn fail_group(
    results: &mut [Option<Result<SubmitOutcome, StoreError>>],
    indexes: &[usize],
    reason: &str,
) {
    for &index in indexes {
        results[index] = Some(Err(StoreError::SubmitFailed(reason.to_owned())));
    }
}

async fn commit_admitted(
    conn: &mut SqliteConnection,
    side: &mut BallotSide,
    group: &[(SubmitItem, SubmitReply)],
    admitted: &[usize],
    results: &mut [Option<Result<SubmitOutcome, StoreError>>],
) {
    // A database failure above already answered the admitted submits.
    let admitted: Vec<usize> = admitted
        .iter()
        .copied()
        .filter(|&index| results[index].is_none())
        .collect();
    if admitted.is_empty() {
        return;
    }
    // Spool first, grouped by session, one durable append per session.
    let mut by_session: std::collections::BTreeMap<i64, Vec<Vec<u8>>> =
        std::collections::BTreeMap::new();
    for &index in &admitted {
        let item = &group[index].0;
        by_session
            .entry(item.position_session_id)
            .or_default()
            .push(election_core::spool::encode(
                item.position_session_id,
                &item.inclusion_hash,
                &item.sealed_payload,
            ));
    }
    for (session_id, records) in &by_session {
        let before = waiting_count(side, *session_id);
        if let Err(error) = side.spool.append_durable(*session_id, records) {
            // Sessions already appended stay in the spool unreceipted (the
            // crash-equivalent state); nobody gets a receipt.
            fail_group(results, &admitted, &format!("spool: {}", error.kind()));
            return;
        }
        side.waiting.insert(*session_id, before + records.len());
    }
    let entries: Vec<ParticipationEntry> = admitted
        .iter()
        .map(|&index| ParticipationEntry {
            voter_id: group[index].0.voter_id,
            position_session_id: group[index].0.position_session_id,
        })
        .collect();
    match record_participation(conn, entries).await {
        Ok(outcomes) => {
            for (&index, outcome) in admitted.iter().zip(outcomes) {
                results[index] = Some(Ok(SubmitOutcome::Receipt {
                    receipt_stamp: outcome.receipt_stamp,
                }));
            }
        }
        Err(error) => fail_group(results, &admitted, &error.to_string()),
    }
}

async fn has_participation(
    conn: &mut SqliteConnection,
    voter_id: i64,
    position_session_id: i64,
) -> Result<bool, StoreError> {
    let row: Option<(i64,)> = sqlx::query_as(
        "SELECT 1 FROM participation WHERE voter_id = ? AND position_session_id = ?",
    )
    .bind(voter_id)
    .bind(position_session_id)
    .fetch_optional(&mut *conn)
    .await?;
    Ok(row.is_some())
}

/// Inserts participation rows for a group of submits in one transaction (M6.4).
/// A row that already exists is left alone and reported as not new, so a retry
/// returns the same stamp. Nothing here sees a ballot, a choice or a time.
async fn record_participation(
    conn: &mut SqliteConnection,
    entries: Vec<ParticipationEntry>,
) -> Result<Vec<ParticipationOutcome>, StoreError> {
    let mut tx = conn.begin().await?;
    let mut keys: std::collections::HashMap<i64, [u8; 32]> = std::collections::HashMap::new();
    let mut outcomes = Vec::with_capacity(entries.len());
    for entry in entries {
        let key = if let Some(key) = keys.get(&entry.position_session_id) {
            *key
        } else {
            let stored: Option<(String,)> = sqlx::query_as(
                "SELECT value FROM settings WHERE key = 'stamp_key_' || (
                     SELECT p.election_id
                     FROM position_sessions ps JOIN positions p ON p.id = ps.position_id
                     WHERE ps.id = ?)",
            )
            .bind(entry.position_session_id)
            .fetch_optional(&mut *tx)
            .await?;
            let key = stored
                .and_then(|(hex,)| key_from_hex(&hex))
                .ok_or_else(|| {
                    StoreError::InvalidReference("session or election stamp key not found".into())
                })?;
            keys.insert(entry.position_session_id, key);
            key
        };
        let receipt_stamp =
            election_core::ballot::receipt_stamp(&key, entry.voter_id, entry.position_session_id);
        let inserted = sqlx::query(
            "INSERT INTO participation (voter_id, position_session_id, receipt_stamp)
             VALUES (?, ?, ?)
             ON CONFLICT (voter_id, position_session_id) DO NOTHING",
        )
        .bind(entry.voter_id)
        .bind(entry.position_session_id)
        .bind(&receipt_stamp)
        .execute(&mut *tx)
        .await?;
        outcomes.push(ParticipationOutcome {
            receipt_stamp,
            newly_recorded: inserted.rows_affected() == 1,
        });
    }
    tx.commit().await?;
    Ok(outcomes)
}

async fn close_election(
    conn: &mut SqliteConnection,
    election_id: i64,
    reason: &str,
) -> Result<(), StoreError> {
    let trimmed_reason = reason.trim();
    if trimmed_reason.is_empty() {
        return Err(StoreError::ReasonRequired);
    }
    let mut tx = conn.begin().await?;
    let current: Option<(String,)> = sqlx::query_as("SELECT status FROM elections WHERE id = ?")
        .bind(election_id)
        .fetch_optional(&mut *tx)
        .await?;
    let Some((raw_status,)) = current else {
        return Err(StoreError::ElectionState);
    };
    let next = EventStatus::parse(&raw_status)
        .ok_or(StoreError::ElectionState)?
        .transition(EventAction::Close)
        .map_err(|_| StoreError::ElectionState)?;

    let (open_sessions,): (i64,) = sqlx::query_as(
        "SELECT count(*)
         FROM position_sessions ps
         JOIN positions p ON p.id = ps.position_id
         WHERE p.election_id = ? AND ps.closed_at IS NULL AND ps.voided_at IS NULL",
    )
    .bind(election_id)
    .fetch_one(&mut *tx)
    .await?;
    if open_sessions > 0 {
        return Err(StoreError::OpenSessionExists);
    }

    sqlx::query("UPDATE elections SET status = ? WHERE id = ?")
        .bind(next.as_str())
        .bind(election_id)
        .execute(&mut *tx)
        .await?;
    append_audit_in_tx(
        &mut tx,
        "operator",
        "election_closed",
        &format!("election_id={election_id}; reason={trimmed_reason}"),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn update_admin_settings(
    conn: &mut SqliteConnection,
    settings: AdminSettings,
) -> Result<(), StoreError> {
    if !(10..=3600).contains(&settings.s1_default_seconds)
        || !(10..=3600).contains(&settings.s2_default_seconds)
    {
        return Err(StoreError::InvalidPositionRule(
            "default stage durations must be between 10 and 3600 seconds".into(),
        ));
    }
    let mut tx = conn.begin().await?;
    let pairs = [
        (
            "s1_default_seconds",
            settings.s1_default_seconds.to_string(),
        ),
        (
            "s2_default_seconds",
            settings.s2_default_seconds.to_string(),
        ),
        (
            "approve_enrollments",
            if settings.approve_enrollments {
                "true".to_owned()
            } else {
                "false".to_owned()
            },
        ),
    ];
    for (key, value) in &pairs {
        sqlx::query("INSERT INTO settings (key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value")
            .bind(key)
            .bind(value)
            .execute(&mut *tx)
            .await?;
    }
    append_audit_in_tx(
        &mut tx,
        "operator",
        "settings_updated",
        &format!(
            "s1_default_seconds={}; s2_default_seconds={}; approve_enrollments={}",
            settings.s1_default_seconds, settings.s2_default_seconds, settings.approve_enrollments
        ),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Changes an election's two stage display names. Allowed while the election is a
/// `draft` or in `registration`; once voting opens the names are fixed, which is
/// before any position session can start. A change that leaves both names as they
/// are writes nothing. Each real change writes a `stage_names_changed` audit entry
/// with the old and new values in the same transaction.
async fn set_stage_names(
    conn: &mut SqliteConnection,
    election_id: i64,
    stage1: &str,
    stage2: &str,
) -> Result<(), StoreError> {
    let names = election_core::setup::StageNames::new(stage1, stage2)
        .map_err(StoreError::InvalidStageName)?;
    let mut tx = conn.begin().await?;
    let current: Option<(String, String, String)> =
        sqlx::query_as("SELECT status, stage1_name, stage2_name FROM elections WHERE id = ?")
            .bind(election_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some((status, old1, old2)) = current else {
        return Err(StoreError::ElectionState);
    };
    if !matches!(status.as_str(), "draft" | "registration") {
        return Err(StoreError::StageNamesLocked);
    }
    if old1 == names.stage1() && old2 == names.stage2() {
        return Ok(());
    }
    sqlx::query("UPDATE elections SET stage1_name = ?, stage2_name = ? WHERE id = ?")
        .bind(names.stage1())
        .bind(names.stage2())
        .bind(election_id)
        .execute(&mut *tx)
        .await?;
    append_audit_in_tx(
        &mut tx,
        "operator",
        "stage_names_changed",
        &format!(
            "election_id={election_id}; old_stage1={old1}; old_stage2={old2}; new_stage1={}; new_stage2={}",
            names.stage1(),
            names.stage2()
        ),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn set_all_stage_durations(
    conn: &mut SqliteConnection,
    election_id: i64,
    seconds: u32,
) -> Result<(), StoreError> {
    let seconds = election_core::setup::validate_stage_seconds(seconds)
        .map_err(|error| StoreError::InvalidPositionRule(error.to_string()))?;
    let seconds = i64::from(seconds);
    let mut tx = conn.begin().await?;
    let status: Option<(String,)> = sqlx::query_as("SELECT status FROM elections WHERE id = ?")
        .bind(election_id)
        .fetch_optional(&mut *tx)
        .await?;
    let Some((status,)) = status else {
        return Err(StoreError::ElectionState);
    };
    if !matches!(status.as_str(), "draft" | "registration") {
        return Err(StoreError::ElectionState);
    }
    let (changing,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM positions
         WHERE election_id = ? AND (s1_seconds <> ? OR s2_seconds <> ?)",
    )
    .bind(election_id)
    .bind(seconds)
    .bind(seconds)
    .fetch_one(&mut *tx)
    .await?;
    if changing == 0 {
        return Ok(());
    }
    sqlx::query("UPDATE positions SET s1_seconds = ?, s2_seconds = ? WHERE election_id = ?")
        .bind(seconds)
        .bind(seconds)
        .bind(election_id)
        .execute(&mut *tx)
        .await?;
    append_audit_in_tx(
        &mut tx,
        "operator",
        "stage_durations_set",
        &format!("election_id={election_id}; seconds={seconds}; positions_changed={changing}"),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Changes an election's name, date and scope while it is still in `draft` or
/// `registration` (the setup wizard's editable step 1). The scope may change
/// only while the election has no positions, because every position must stay
/// inside the event's scope. A save that changes nothing writes nothing. Each
/// real change writes one `election_details_changed` audit entry with the old
/// and new values in the same transaction.
async fn update_election_details(
    conn: &mut SqliteConnection,
    election_id: i64,
    name: &str,
    date: &str,
    scope: ElectionScope,
) -> Result<(), StoreError> {
    let name = name.trim();
    if name.is_empty()
        || date.len() != 10
        || date.as_bytes().get(4) != Some(&b'-')
        || date.as_bytes().get(7) != Some(&b'-')
    {
        return Err(StoreError::InvalidReference(
            "enter an event name and a valid YYYY-MM-DD date".into(),
        ));
    }
    let mut tx = conn.begin().await?;
    let date_valid: (Option<String>,) = sqlx::query_as("SELECT date(?)")
        .bind(date)
        .fetch_one(&mut *tx)
        .await?;
    if date_valid.0.as_deref() != Some(date) {
        return Err(StoreError::InvalidReference(
            "enter a valid YYYY-MM-DD date".into(),
        ));
    }
    #[derive(sqlx::FromRow)]
    struct CurrentElection {
        status: String,
        name: String,
        date: String,
        scope_kind: String,
        scope_district_id: Option<i64>,
        scope_section_id: Option<i64>,
    }
    let current: Option<CurrentElection> = sqlx::query_as(
        "SELECT status, name, date, scope_kind, scope_district_id, scope_section_id
         FROM elections WHERE id = ?",
    )
    .bind(election_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(CurrentElection {
        status,
        name: old_name,
        date: old_date,
        scope_kind: old_kind,
        scope_district_id: old_district_id,
        scope_section_id: old_section_id,
    }) = current
    else {
        return Err(StoreError::ElectionState);
    };
    if !matches!(status.as_str(), "draft" | "registration") {
        return Err(StoreError::ElectionState);
    }
    let (new_kind, new_district_id, new_section_id) = resolve_scope(&mut tx, scope).await?;
    let scope_changes = new_kind != old_kind
        || new_district_id != old_district_id
        || new_section_id != old_section_id;
    if scope_changes {
        let (positions,): (i64,) =
            sqlx::query_as("SELECT count(*) FROM positions WHERE election_id = ?")
                .bind(election_id)
                .fetch_one(&mut *tx)
                .await?;
        if positions > 0 {
            return Err(StoreError::InvalidReference(
                "the event scope can change only before positions are added".into(),
            ));
        }
    }
    if !scope_changes && old_name == name && old_date == date {
        return Ok(());
    }
    sqlx::query(
        "UPDATE elections
         SET name = ?, date = ?, scope_kind = ?, scope_district_id = ?, scope_section_id = ?
         WHERE id = ?",
    )
    .bind(name)
    .bind(date)
    .bind(new_kind)
    .bind(new_district_id)
    .bind(new_section_id)
    .bind(election_id)
    .execute(&mut *tx)
    .await?;
    append_audit_in_tx(
        &mut tx,
        "operator",
        "election_details_changed",
        &format!(
            "election_id={election_id}; old_name={old_name}; new_name={name}; \
             old_date={old_date}; new_date={date}; old_scope={old_kind}; new_scope={new_kind}"
        ),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// The `settings` key that holds the operator-confirmed voter address.
pub(crate) const VOTER_ADDRESS_KEY: &str = "voter_address";

/// Stores the voter address the enrollment QR opens (decision: the Host
/// header is only a fallback). An empty value clears it and the address is
/// derived from the operator's own request again. The value is validated to a
/// plain `http://` or `https://` base address with no whitespace. A save that
/// changes nothing writes nothing; each real change writes one
/// `voter_address_set` audit entry with the new value.
async fn set_voter_address(conn: &mut SqliteConnection, value: &str) -> Result<(), StoreError> {
    let value = value.trim();
    let valid = value.is_empty()
        || (value.len() <= 200
            && !value.bytes().any(|b| b.is_ascii_whitespace())
            && (value.starts_with("http://") || value.starts_with("https://"))
            && value.len() > "http://".len());
    if !valid {
        return Err(StoreError::InvalidReference(
            "enter the address as http://host[:port] or leave it empty".into(),
        ));
    }
    let mut tx = conn.begin().await?;
    let existing: Option<(String,)> = sqlx::query_as("SELECT value FROM settings WHERE key = ?")
        .bind(VOTER_ADDRESS_KEY)
        .fetch_optional(&mut *tx)
        .await?;
    if existing.as_ref().map_or("", |r| r.0.as_str()) == value {
        return Ok(());
    }
    if value.is_empty() {
        sqlx::query("DELETE FROM settings WHERE key = ?")
            .bind(VOTER_ADDRESS_KEY)
            .execute(&mut *tx)
            .await?;
    } else {
        sqlx::query(
            "INSERT INTO settings (key, value) VALUES (?, ?)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        )
        .bind(VOTER_ADDRESS_KEY)
        .bind(value)
        .execute(&mut *tx)
        .await?;
    }
    let shown = if value.is_empty() { "(cleared)" } else { value };
    append_audit_in_tx(
        &mut tx,
        "operator",
        "voter_address_set",
        &format!("voter_address={shown}"),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn remove_position(conn: &mut SqliteConnection, position_id: i64) -> Result<(), StoreError> {
    let mut tx = conn.begin().await?;
    let row: Option<(i64, String, String, i64)> = sqlx::query_as(
        "SELECT e.id, e.status, p.title,
                EXISTS(SELECT 1 FROM position_sessions ps WHERE ps.position_id = p.id)
         FROM positions p JOIN elections e ON e.id = p.election_id WHERE p.id = ?",
    )
    .bind(position_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((election_id, status, title, has_session)) = row else {
        return Err(StoreError::PositionState);
    };
    if has_session != 0 {
        return Err(StoreError::PositionSessionStarted);
    }
    if !matches!(status.as_str(), "draft" | "registration") {
        return Err(StoreError::ElectionState);
    }
    sqlx::query("DELETE FROM nominees WHERE position_id = ?")
        .bind(position_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM auto_nominee_opt_outs WHERE position_id = ?")
        .bind(position_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM positions WHERE id = ?")
        .bind(position_id)
        .execute(&mut *tx)
        .await?;
    append_audit_in_tx(
        &mut tx,
        "operator",
        "position_removed",
        &format!("election_id={election_id}; position_id={position_id}; title={title}"),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn apply_voter_correction(
    tx: &mut SqliteConnection,
    voter_id: i64,
    field: &str,
    new_value: Option<&str>,
) -> Result<(), StoreError> {
    let raw = new_value.unwrap_or("").trim();
    match field {
        "first_name" | "last_name" => {
            if raw.is_empty() {
                return Err(StoreError::InvalidReference("name cannot be empty".into()));
            }
            let sql = if field == "first_name" {
                "UPDATE voters SET first_name = ? WHERE id = ?"
            } else {
                "UPDATE voters SET last_name = ? WHERE id = ?"
            };
            sqlx::query(sql)
                .bind(raw)
                .bind(voter_id)
                .execute(&mut *tx)
                .await?;
        }
        "middle_name" => {
            let val = (!raw.is_empty()).then_some(raw);
            sqlx::query("UPDATE voters SET middle_name = ? WHERE id = ?")
                .bind(val)
                .bind(voter_id)
                .execute(&mut *tx)
                .await?;
        }
        "license_number" => {
            let normalized = normalize_license(raw);
            if normalized.is_empty() {
                return Err(StoreError::InvalidReference(
                    "license number cannot be empty".into(),
                ));
            }
            sqlx::query("UPDATE voters SET license_number = ? WHERE id = ?")
                .bind(&normalized)
                .bind(voter_id)
                .execute(&mut *tx)
                .await?;
        }
        "birth_date" => {
            crate::parse_civil_date(raw)?;
            sqlx::query("UPDATE voters SET birth_date = ? WHERE id = ?")
                .bind(raw)
                .bind(voter_id)
                .execute(&mut *tx)
                .await?;
        }
        "sex" => {
            if !matches!(raw, "M" | "F") {
                return Err(StoreError::InvalidReference("sex must be M or F".into()));
            }
            sqlx::query("UPDATE voters SET sex = ? WHERE id = ?")
                .bind(raw)
                .bind(voter_id)
                .execute(&mut *tx)
                .await?;
        }
        "district" => {
            let (dist_id,): (i64,) =
                sqlx::query_as("SELECT id FROM districts WHERE name = ? COLLATE NOCASE")
                    .bind(raw)
                    .fetch_optional(&mut *tx)
                    .await?
                    .ok_or_else(|| StoreError::InvalidReference("unknown district".into()))?;
            let sec_id: Option<(i64,)> = sqlx::query_as(
                "SELECT s2.id
                 FROM voters v
                 JOIN sections s1 ON s1.id = v.section_id
                 JOIN sections s2 ON s2.district_id = ? AND s2.name = s1.name COLLATE NOCASE
                 WHERE v.id = ?",
            )
            .bind(dist_id)
            .bind(voter_id)
            .fetch_optional(&mut *tx)
            .await?;
            let (new_sec_id,) = sec_id.ok_or_else(|| {
                StoreError::InvalidReference(
                    "voter's current section does not exist in target district".into(),
                )
            })?;
            sqlx::query("UPDATE voters SET district_id = ?, section_id = ? WHERE id = ?")
                .bind(dist_id)
                .bind(new_sec_id)
                .bind(voter_id)
                .execute(&mut *tx)
                .await?;
        }
        "section" => {
            let (dist_id, sec_id): (i64, i64) = if let Some((d, s)) = raw.split_once('/') {
                sqlx::query_as(
                    "SELECT d.id, s.id
                     FROM districts d
                     JOIN sections s ON s.district_id = d.id
                     WHERE d.name = ? COLLATE NOCASE AND s.name = ? COLLATE NOCASE",
                )
                .bind(d.trim())
                .bind(s.trim())
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| StoreError::InvalidReference("unknown district/section".into()))?
            } else {
                sqlx::query_as(
                    "SELECT v.district_id, s.id
                     FROM voters v
                     JOIN sections s ON s.district_id = v.district_id
                     WHERE v.id = ? AND s.name = ? COLLATE NOCASE",
                )
                .bind(voter_id)
                .bind(raw)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| {
                    StoreError::InvalidReference("unknown section in voter's district".into())
                })?
            };
            sqlx::query("UPDATE voters SET district_id = ?, section_id = ? WHERE id = ?")
                .bind(dist_id)
                .bind(sec_id)
                .bind(voter_id)
                .execute(&mut *tx)
                .await?;
        }
        "license_level" => {
            let level_id = if raw.is_empty() {
                None
            } else {
                let (id,): (i64,) =
                    sqlx::query_as("SELECT id FROM license_levels WHERE name = ? COLLATE NOCASE")
                        .bind(raw)
                        .fetch_optional(&mut *tx)
                        .await?
                        .ok_or_else(|| {
                            StoreError::InvalidReference("unknown license level".into())
                        })?;
                Some(id)
            };
            sqlx::query("UPDATE voters SET license_level_id = ? WHERE id = ?")
                .bind(level_id)
                .bind(voter_id)
                .execute(&mut *tx)
                .await?;
        }
        _ => {
            return Err(StoreError::InvalidReference(
                "unsupported correction field".into(),
            ));
        }
    }
    Ok(())
}

async fn decide_correction(
    conn: &mut SqliteConnection,
    correction_id: i64,
    approve: bool,
    reason: &str,
) -> Result<(), StoreError> {
    let trimmed_reason = reason.trim();
    if trimmed_reason.is_empty() {
        return Err(StoreError::ReasonRequired);
    }
    let mut tx = conn.begin().await?;
    #[derive(sqlx::FromRow)]
    struct Row {
        voter_id: i64,
        field: String,
        new_value: Option<String>,
        status: String,
    }
    let row: Option<Row> = sqlx::query_as(
        "SELECT voter_id, field, new_value, status FROM voter_corrections WHERE id = ?",
    )
    .bind(correction_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        return Err(StoreError::InvalidReference("correction not found".into()));
    };
    if row.status != "pending" {
        return Err(StoreError::InvalidReference(
            "correction has already been decided".into(),
        ));
    }
    if approve {
        apply_voter_correction(&mut tx, row.voter_id, &row.field, row.new_value.as_deref()).await?;
    }
    let new_status = if approve { "approved" } else { "rejected" };
    sqlx::query(
        "UPDATE voter_corrections
         SET status = ?, decided_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
         WHERE id = ? AND status = 'pending'",
    )
    .bind(new_status)
    .bind(correction_id)
    .execute(&mut *tx)
    .await?;
    let action = if approve {
        "correction_approved"
    } else {
        "correction_rejected"
    };
    append_audit_in_tx(
        &mut tx,
        "operator",
        action,
        &format!(
            "correction_id={correction_id}; voter_id={}; field={}; reason={trimmed_reason}",
            row.voter_id, row.field
        ),
    )
    .await?;
    if approve {
        let voter_election: Option<(i64,)> =
            sqlx::query_as("SELECT election_id FROM voters WHERE id = ?")
                .bind(row.voter_id)
                .fetch_optional(&mut *tx)
                .await?;
        if let Some((voter_election_id,)) = voter_election {
            sync_auto_nominees_tx(&mut tx, voter_election_id).await?;
        }
    }
    tx.commit().await?;
    Ok(())
}

async fn import_election_public_key(
    conn: &mut SqliteConnection,
    election_id: i64,
    public_key: &[u8],
) -> Result<String, StoreError> {
    if public_key.len() != 32 {
        return Err(StoreError::InvalidReference(
            "election public key must be 32 bytes".into(),
        ));
    }
    let mut tx = conn.begin().await?;
    let status: Option<(String,)> = sqlx::query_as("SELECT status FROM elections WHERE id = ?")
        .bind(election_id)
        .fetch_optional(&mut *tx)
        .await?;
    if !matches!(
        status.as_ref().map(|r| r.0.as_str()),
        Some("draft" | "registration")
    ) {
        return Err(StoreError::ElectionState);
    }
    sqlx::query("UPDATE elections SET public_key = ? WHERE id = ?")
        .bind(public_key)
        .bind(election_id)
        .execute(&mut *tx)
        .await?;
    let fingerprint = audit::sha256_hex(public_key);
    append_audit_in_tx(
        &mut tx,
        "operator",
        "election_public_key_imported",
        &format!("election_id={election_id}; fingerprint={fingerprint}"),
    )
    .await?;
    tx.commit().await?;
    Ok(fingerprint)
}

/// A key kept in `settings` that, once imported, never changes (migration 0007).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum WriteOnceKey {
    /// The Ed25519 signing public key, 64 hex characters.
    SigningPublicKey,
    /// The `age` X25519 backup recipient, an `age1...` string.
    BackupRecipient,
}

impl WriteOnceKey {
    fn setting(self, election_id: i64) -> String {
        match self {
            Self::SigningPublicKey => format!("signing_public_key_{election_id}"),
            Self::BackupRecipient => format!("backup_recipient_{election_id}"),
        }
    }

    fn audit_action(self) -> &'static str {
        match self {
            Self::SigningPublicKey => "signing_public_key_imported",
            Self::BackupRecipient => "backup_recipient_imported",
        }
    }

    /// SHA-256 of the key's raw bytes (the signing key, as `server keygen`
    /// prints it) or of the recipient string.
    fn fingerprint(self, value: &str) -> String {
        match self {
            Self::SigningPublicKey => match key_from_hex(value) {
                Some(bytes) => audit::sha256_hex(&bytes),
                None => audit::sha256_hex(value.as_bytes()),
            },
            Self::BackupRecipient => audit::sha256_hex(value.as_bytes()),
        }
    }

    fn well_formed(self, value: &str) -> bool {
        match self {
            Self::SigningPublicKey => {
                value.len() == 64
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            }
            Self::BackupRecipient => {
                value.len() <= 128
                    && value.starts_with("age1")
                    && value.bytes().all(|b| b.is_ascii_alphanumeric())
            }
        }
    }
}

/// Stores a public key once. Repeating the same value is accepted and changes
/// nothing; a different value is refused. Allowed while the election is in
/// `draft`, `registration` or `open`. Returns the SHA-256 fingerprint of the
/// stored value, which is also what the audit entry records (never the value).
async fn import_write_once_key(
    conn: &mut SqliteConnection,
    election_id: i64,
    kind: WriteOnceKey,
    value: &str,
) -> Result<String, StoreError> {
    if !kind.well_formed(value) {
        return Err(StoreError::InvalidReference(
            "the key is not in the expected form".into(),
        ));
    }
    let mut tx = conn.begin().await?;
    let status: Option<(String,)> = sqlx::query_as("SELECT status FROM elections WHERE id = ?")
        .bind(election_id)
        .fetch_optional(&mut *tx)
        .await?;
    if !matches!(
        status.as_ref().map(|r| r.0.as_str()),
        Some("draft" | "registration" | "open")
    ) {
        return Err(StoreError::ElectionState);
    }
    let setting = kind.setting(election_id);
    let existing: Option<(String,)> = sqlx::query_as("SELECT value FROM settings WHERE key = ?")
        .bind(&setting)
        .fetch_optional(&mut *tx)
        .await?;
    let fingerprint = kind.fingerprint(value);
    match existing {
        Some((current,)) if current == value => return Ok(fingerprint),
        Some(_) => return Err(StoreError::KeyAlreadyImported),
        None => {}
    }
    sqlx::query("INSERT INTO settings (key, value) VALUES (?, ?)")
        .bind(&setting)
        .bind(value)
        .execute(&mut *tx)
        .await?;
    append_audit_in_tx(
        &mut tx,
        "operator",
        kind.audit_action(),
        &format!("election_id={election_id}; fingerprint={fingerprint}"),
    )
    .await?;
    tx.commit().await?;
    Ok(fingerprint)
}

async fn enroll_device(
    conn: &mut SqliteConnection,
    election_id: i64,
    voter_id: i64,
    token_hash: &str,
    pin_hash: &str,
    label: &str,
    corrections: &[StagedCorrection],
) -> Result<String, StoreError> {
    let mut tx = conn.begin().await?;
    let election_status: Option<(String,)> =
        sqlx::query_as("SELECT status FROM elections WHERE id = ?")
            .bind(election_id)
            .fetch_optional(&mut *tx)
            .await?;
    if election_status.as_ref().map(|r| r.0.as_str()) != Some("registration") {
        return Err(StoreError::ElectionState);
    }

    let voter_exists: Option<(i64,)> =
        sqlx::query_as("SELECT id FROM voters WHERE id = ? AND election_id = ?")
            .bind(voter_id)
            .bind(election_id)
            .fetch_optional(&mut *tx)
            .await?;
    if voter_exists.is_none() {
        return Err(StoreError::ElectionState);
    }

    let live_device: Option<(i64,)> = sqlx::query_as(
        "SELECT id FROM devices WHERE voter_id = ? AND status IN ('active', 'pending_approval')",
    )
    .bind(voter_id)
    .fetch_optional(&mut *tx)
    .await?;
    if live_device.is_some() {
        return Err(StoreError::DeviceAlreadyLive);
    }

    let approve_setting: Option<(String,)> =
        sqlx::query_as("SELECT value FROM settings WHERE key = 'approve_enrollments'")
            .fetch_optional(&mut *tx)
            .await?;
    let status = if approve_setting.as_ref().is_some_and(|r| r.0 == "true") {
        "pending_approval"
    } else {
        "active"
    };

    for correction in corrections {
        let res = sqlx::query(
            "INSERT INTO voter_corrections (voter_id, field, old_value, new_value, status)
             VALUES (?, ?, ?, ?, 'pending')",
        )
        .bind(voter_id)
        .bind(&correction.field)
        .bind(correction.old_value.as_deref())
        .bind(correction.new_value.as_deref())
        .execute(&mut *tx)
        .await;
        if let Err(err) = res {
            if err
                .as_database_error()
                .is_some_and(|e| e.is_unique_violation())
            {
                return Err(StoreError::InvalidReference(format!(
                    "a correction for {} is already pending approval",
                    correction.field
                )));
            }
            return Err(err.into());
        }
    }

    let insert_res = sqlx::query(
        "INSERT INTO devices (election_id, voter_id, token_hash, pin_hash, enrolled_at, status, label)
         VALUES (?, ?, ?, ?, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'), ?, ?)",
    )
    .bind(election_id)
    .bind(voter_id)
    .bind(token_hash)
    .bind(pin_hash)
    .bind(status)
    .bind(label)
    .execute(&mut *tx)
    .await;
    let device_id = match insert_res {
        Ok(done) => done.last_insert_rowid(),
        Err(err)
            if err
                .as_database_error()
                .is_some_and(|e| e.is_unique_violation()) =>
        {
            return Err(StoreError::DeviceAlreadyLive);
        }
        Err(err) => return Err(err.into()),
    };

    append_audit_in_tx(
        &mut tx,
        "voter",
        "device_enrolled",
        &format!(
            "election_id={election_id}; voter_id={voter_id}; device_id={device_id}; status={status}; label={label}; corrections={}",
            corrections.len()
        ),
    )
    .await?;
    tx.commit().await?;
    Ok(status.to_owned())
}

async fn record_pin_attempt(
    conn: &mut SqliteConnection,
    device_id: i64,
    success: bool,
) -> Result<PinAttemptResult, StoreError> {
    let mut tx = conn.begin().await?;
    let row: Option<(i64, i64, String, i64, Option<String>, String)> = sqlx::query_as(
        "SELECT election_id, voter_id, status, failed_attempts, locked_at, label
         FROM devices WHERE id = ?",
    )
    .bind(device_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((election_id, voter_id, status, failed_attempts, locked_at, label)) = row else {
        return Err(StoreError::DeviceNotFound);
    };
    if status == "revoked" {
        return Err(StoreError::DeviceRevoked);
    }
    if status != "active" {
        return Err(StoreError::DeviceState);
    }
    if locked_at.is_some() {
        return Err(StoreError::DeviceLocked);
    }

    if success {
        sqlx::query("UPDATE devices SET failed_attempts = 0 WHERE id = ?")
            .bind(device_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        return Ok(PinAttemptResult::Unlocked);
    }

    let next_attempts = failed_attempts + 1;
    let locked = next_attempts >= 5;
    if locked {
        sqlx::query(
            "UPDATE devices
             SET failed_attempts = ?, locked_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
             WHERE id = ?",
        )
        .bind(next_attempts)
        .bind(device_id)
        .execute(&mut *tx)
        .await?;
        append_audit_in_tx(
            &mut tx,
            "system",
            "device_locked",
            &format!(
                "election_id={election_id}; voter_id={voter_id}; device_id={device_id}; label={label}"
            ),
        )
        .await?;
    } else {
        sqlx::query("UPDATE devices SET failed_attempts = ? WHERE id = ?")
            .bind(next_attempts)
            .bind(device_id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(PinAttemptResult::WrongPin {
        failed_attempts: next_attempts,
        locked,
    })
}

async fn approve_device(conn: &mut SqliteConnection, device_id: i64) -> Result<(), StoreError> {
    let mut tx = conn.begin().await?;
    let row: Option<(i64, i64, String, String, String)> = sqlx::query_as(
        "SELECT d.election_id, d.voter_id, d.status, d.label, e.status
         FROM devices d
         JOIN elections e ON e.id = d.election_id
         WHERE d.id = ?",
    )
    .bind(device_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((election_id, voter_id, status, label, election_status)) = row else {
        return Err(StoreError::DeviceNotFound);
    };
    if matches!(election_status.as_str(), "closed" | "archived") {
        return Err(StoreError::ElectionState);
    }
    if status != "pending_approval" {
        return Err(StoreError::DeviceState);
    }
    let res = sqlx::query("UPDATE devices SET status = 'active' WHERE id = ?")
        .bind(device_id)
        .execute(&mut *tx)
        .await;
    if let Err(err) = res {
        if err
            .as_database_error()
            .is_some_and(|e| e.is_unique_violation())
        {
            return Err(StoreError::DeviceAlreadyLive);
        }
        return Err(err.into());
    }
    append_audit_in_tx(
        &mut tx,
        "operator",
        "device_approved",
        &format!(
            "election_id={election_id}; voter_id={voter_id}; device_id={device_id}; label={label}"
        ),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn revoke_device(
    conn: &mut SqliteConnection,
    device_id: i64,
    reason: &str,
) -> Result<(), StoreError> {
    let reason = reason.trim();
    if reason.is_empty() {
        return Err(StoreError::ReasonRequired);
    }
    let mut tx = conn.begin().await?;
    let row: Option<(i64, i64, String, String, String)> = sqlx::query_as(
        "SELECT d.election_id, d.voter_id, d.status, d.label, e.status
         FROM devices d
         JOIN elections e ON e.id = d.election_id
         WHERE d.id = ?",
    )
    .bind(device_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((election_id, voter_id, status, label, election_status)) = row else {
        return Err(StoreError::DeviceNotFound);
    };
    if matches!(election_status.as_str(), "closed" | "archived") {
        return Err(StoreError::ElectionState);
    }
    if status == "revoked" {
        return Err(StoreError::DeviceRevoked);
    }
    sqlx::query("UPDATE devices SET status = 'revoked', revoked_reason = ? WHERE id = ?")
        .bind(reason)
        .bind(device_id)
        .execute(&mut *tx)
        .await?;
    append_audit_in_tx(
        &mut tx,
        "operator",
        "device_revoked",
        &format!(
            "election_id={election_id}; voter_id={voter_id}; device_id={device_id}; label={label}; reason={reason}"
        ),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn clear_device_lockout(
    conn: &mut SqliteConnection,
    device_id: i64,
) -> Result<(), StoreError> {
    let mut tx = conn.begin().await?;
    let row: Option<(i64, i64, String, String, String)> = sqlx::query_as(
        "SELECT d.election_id, d.voter_id, d.status, d.label, e.status
         FROM devices d
         JOIN elections e ON e.id = d.election_id
         WHERE d.id = ?",
    )
    .bind(device_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((election_id, voter_id, status, label, election_status)) = row else {
        return Err(StoreError::DeviceNotFound);
    };
    if matches!(election_status.as_str(), "closed" | "archived") {
        return Err(StoreError::ElectionState);
    }
    if status == "revoked" {
        return Err(StoreError::DeviceRevoked);
    }
    sqlx::query("UPDATE devices SET failed_attempts = 0, locked_at = NULL WHERE id = ?")
        .bind(device_id)
        .execute(&mut *tx)
        .await?;
    append_audit_in_tx(
        &mut tx,
        "operator",
        "device_lockout_cleared",
        &format!(
            "election_id={election_id}; voter_id={voter_id}; device_id={device_id}; label={label}"
        ),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}
