//! The one in-process session controller. It owns the monotonic deadline; the
//! database holds only what must survive a restart.

use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use tokio::sync::watch;

use election_core::session::{self, Phase, SessionError, Stage};
use store::{CloseTrigger, StartedSession, StartupReport, Store, StoreError};

use crate::clock::Clocks;
use crate::results::PublicResult;
use crate::startup::{GateRefusal, StartupGate, StartupStatus};

/// Wall and monotonic advances may differ by this much before it is a jump.
const JUMP_TOLERANCE_MS: u64 = 2_000;
/// At most one `clock_jump` audit entry in this window.
const JUMP_LOG_INTERVAL_MS: u64 = 60_000;

#[derive(Debug, thiserror::Error)]
pub enum ControllerError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Session(#[from] SessionError),
    #[error(transparent)]
    Gate(#[from] GateRefusal),
    #[error("there is no such running session")]
    NoSession,
    #[error("the session is suspended")]
    Suspended,
    #[error("the session is not suspended")]
    NotSuspended,
}

/// What the recovery step at process start found (M5 decision 9).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Recovery {
    /// Sessions this call suspended; zero when they were already suspended.
    pub newly_suspended: usize,
    /// The suspended session now waiting for the operator, if any.
    pub waiting_session: Option<i64>,
}

/// What voters and the venue display may know about the current session.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PublicPhase {
    Waiting,
    Open,
    Closing,
    Paused,
    Closed,
}

/// A snapshot of the public session state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PublicState {
    /// Increases on every change.
    pub version: u64,
    pub phase: PublicPhase,
    pub position_id: Option<i64>,
    pub stage: Option<Stage>,
    /// Time left when the snapshot was taken; zero unless open.
    pub remaining_ms: u64,
    /// The largest random ballot delay in seconds (decision 14).
    pub ballot_delay_max_seconds: u32,
}

/// What the venue display and the voters' pages may say about the running
/// position (decision 13). Display facts only: no `R`, turnout, nominees or
/// voter data ever goes in here.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PublicInfo {
    pub election: String,
    pub title: String,
    /// Who may vote, in words.
    pub scope: String,
    /// The election's two stage names, for the label shown with the stage number.
    pub stage_names: election_core::setup::StageNames,
}

/// The public state together with the display facts of the running position.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LiveSnapshot {
    pub state: PublicState,
    pub info: Option<Arc<PublicInfo>>,
    /// The latest published result (M7.5). Whether the public may see it now
    /// is decided by `live::visible_result`.
    pub result: Option<Arc<PublicResult>>,
}

/// Timer facts shared between the controller and the permits it hands out.
struct Timer {
    deadline_ms: AtomicU64,
    permits: AtomicUsize,
    voided: AtomicBool,
}

impl Timer {
    fn new(deadline_ms: u64) -> Arc<Self> {
        Arc::new(Self {
            deadline_ms: AtomicU64::new(deadline_ms),
            permits: AtomicUsize::new(0),
            voided: AtomicBool::new(false),
        })
    }

    fn deadline(&self) -> u64 {
        self.deadline_ms.load(Ordering::SeqCst)
    }

    fn phase(&self, now_ms: u64) -> Phase {
        session::phase(now_ms, self.deadline(), self.permits.load(Ordering::SeqCst))
    }
}

/// The right of a submit admitted before the deadline to finish committing.
/// Dropping it releases the right.
pub struct SubmitPermit {
    session_id: i64,
    timer: Arc<Timer>,
    clocks: Clocks,
}

impl SubmitPermit {
    /// The session the submit belongs to.
    #[must_use]
    pub fn session_id(&self) -> i64 {
        self.session_id
    }

    /// Whether a commit may still start: the grace has not ended and the
    /// session was not voided.
    #[must_use]
    pub fn may_commit(&self) -> bool {
        !self.timer.voided.load(Ordering::SeqCst)
            && self.clocks.monotonic.now_ms() < session::grace_end(self.timer.deadline())
    }
}

impl Drop for SubmitPermit {
    fn drop(&mut self) {
        self.timer.permits.fetch_sub(1, Ordering::SeqCst);
    }
}

struct Active {
    session_id: i64,
    position_id: i64,
    stage: Stage,
    info: Arc<PublicInfo>,
    suspended: bool,
    trigger: CloseTrigger,
    timer: Arc<Timer>,
}

/// The parts of the public state whose change bumps the version.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct StateKey {
    phase: PublicPhase,
    position_id: Option<i64>,
    stage: Option<Stage>,
    deadline: u64,
    delay: u32,
    /// The session of the latest published result, so a publish bumps the version.
    result: Option<i64>,
}

struct State {
    active: Option<Active>,
    last_closed: Option<(i64, Stage, Arc<PublicInfo>)>,
    version: u64,
    key: StateKey,
    delay: u32,
    /// The latest published result, if any (M7.5).
    result: Option<Arc<PublicResult>>,
    /// Carries the version to every subscriber (SSE streams) on each change.
    changed: watch::Sender<u64>,
}

impl State {
    fn new() -> Self {
        Self {
            active: None,
            last_closed: None,
            version: 0,
            key: StateKey {
                phase: PublicPhase::Waiting,
                position_id: None,
                stage: None,
                deadline: 0,
                delay: DEFAULT_BALLOT_DELAY_SECONDS,
                result: None,
            },
            delay: DEFAULT_BALLOT_DELAY_SECONDS,
            result: None,
            changed: watch::channel(0).0,
        }
    }

    fn refresh(&mut self, now_ms: u64) -> PublicState {
        let result = self.result.as_ref().map(|r| r.session_id);
        let (key, remaining_ms) = match &self.active {
            None if self.last_closed.is_some() => {
                let (position_id, stage, _) = self.last_closed.as_ref().expect("checked above");
                (
                    StateKey {
                        phase: PublicPhase::Closed,
                        position_id: Some(*position_id),
                        stage: Some(*stage),
                        deadline: 0,
                        delay: self.delay,
                        result,
                    },
                    0,
                )
            }
            None => (
                StateKey {
                    phase: PublicPhase::Waiting,
                    position_id: None,
                    stage: None,
                    deadline: 0,
                    delay: self.delay,
                    result,
                },
                0,
            ),
            Some(active) => {
                let deadline = active.timer.deadline();
                let phase = if active.suspended {
                    PublicPhase::Paused
                } else if active.timer.phase(now_ms) == Phase::Open {
                    PublicPhase::Open
                } else {
                    PublicPhase::Closing
                };
                let remaining = if phase == PublicPhase::Open {
                    deadline.saturating_sub(now_ms)
                } else {
                    0
                };
                (
                    StateKey {
                        phase,
                        position_id: Some(active.position_id),
                        stage: Some(active.stage),
                        deadline,
                        delay: self.delay,
                        result,
                    },
                    remaining,
                )
            }
        };
        if key != self.key {
            self.key = key;
            self.version += 1;
            self.changed.send_replace(self.version);
        }
        PublicState {
            version: self.version,
            phase: key.phase,
            position_id: key.position_id,
            stage: key.stage,
            remaining_ms,
            ballot_delay_max_seconds: key.delay,
        }
    }
}

/// Used until the setting has been read.
const DEFAULT_BALLOT_DELAY_SECONDS: u32 = 20;
/// The setting's upper bound (decision 14).
const MAX_BALLOT_DELAY_SECONDS: u32 = 20;

/// The display facts of a position. A failure here must not undo a session
/// that is already committed, so it falls back to empty text.
async fn load_info(store: &Store, election_id: i64, position_id: i64) -> Arc<PublicInfo> {
    let found = match store.positions(election_id).await {
        Ok(rows) => rows.into_iter().find(|p| p.id == position_id),
        Err(error) => {
            tracing::warn!(%error, "cannot read the position for the public state");
            None
        }
    };
    let election = store
        .elections()
        .await
        .ok()
        .and_then(|rows| rows.into_iter().find(|e| e.id == election_id))
        .map_or_else(String::new, |e| e.name);
    let stage_names = match store.stage_names(election_id).await {
        Ok(Some(names)) => names,
        Ok(None) => election_core::setup::StageNames::defaults(),
        Err(error) => {
            tracing::warn!(%error, "cannot read the stage names for the public state");
            election_core::setup::StageNames::defaults()
        }
    };
    Arc::new(found.map_or_else(PublicInfo::default, |p| PublicInfo {
        election,
        stage_names,
        scope: crate::live::scope_text(
            &p.scope_kind,
            p.scope_district.as_deref(),
            p.scope_section.as_deref(),
        ),
        title: p.title,
    }))
}

#[derive(Default)]
struct Watchdog {
    last_sample: Option<(u64, i64)>,
    last_logged_ms: Option<u64>,
    jumped: bool,
}

struct Inner {
    store: Store,
    clocks: Clocks,
    state: Mutex<State>,
    /// Held across each database transition, so memory and disk change in step.
    transitions: tokio::sync::Mutex<()>,
    gate: StartupGate,
    watchdog: Mutex<Watchdog>,
    /// Sessions that are closed but whose final batch has not finished (M6.6).
    /// Retried by every `tick`; the replay at the next start covers a crash.
    final_batches: Mutex<Vec<i64>>,
    /// Where session backups go and which binary made them (M7.7). `None`
    /// disables backups; the start-up gate already reports the missing
    /// directory in that case.
    backup: Option<BackupConfig>,
}

/// Backup settings held by the controller (M7.7-D).
#[derive(Clone, Debug)]
pub struct BackupConfig {
    /// The directory backup files are written into.
    pub dir: PathBuf,
    /// `binary_hash` recorded in every manifest.
    pub binary_hash: String,
}

/// Cheap to clone; all clones drive the same session.
#[derive(Clone)]
pub struct SessionController {
    inner: Arc<Inner>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().expect("controller lock poisoned")
}

/// The fixed reason word recorded for a failed backup (M7.7-D).
fn backup_reason(error: &crate::backup::BackupError) -> &'static str {
    use crate::backup::BackupError;
    use store::StoreError;
    match error {
        BackupError::Store(StoreError::BackupRefused(word)) => word,
        BackupError::Store(_) => "store",
        BackupError::Io(_) => "io",
        BackupError::Step(_) => "step",
        BackupError::NoRecipient => "no_recipient",
    }
}

/// Runs a transition in its own task, so that a dropped request cannot leave a
/// committed change without its in-memory half.
async fn detached<T: Send + 'static>(
    transition: impl Future<Output = Result<T, ControllerError>> + Send + 'static,
) -> Result<T, ControllerError> {
    tokio::spawn(transition)
        .await
        .map_err(|_| StoreError::WriterStopped)?
}

impl SessionController {
    /// A controller with a closed start-up gate and no backup directory.
    #[must_use]
    pub fn new(store: Store, clocks: Clocks) -> Self {
        Self::configured(store, clocks, None, None)
    }

    /// A controller as the running server builds it.
    #[must_use]
    pub fn configured(
        store: Store,
        clocks: Clocks,
        backup: Option<BackupConfig>,
        report: Option<StartupReport>,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                store,
                clocks,
                state: Mutex::new(State::new()),
                transitions: tokio::sync::Mutex::new(()),
                gate: StartupGate::new(backup.as_ref().map(|c| c.dir.clone()), report),
                watchdog: Mutex::new(Watchdog::default()),
                final_batches: Mutex::new(Vec::new()),
                backup,
            }),
        }
    }

    pub(crate) fn store(&self) -> &Store {
        &self.inner.store
    }

    /// True when no closed session still waits on its final batch (M7.7-B).
    /// A backup snapshot is refused while this is false.
    pub(crate) fn drained(&self) -> bool {
        lock(&self.inner.final_batches).is_empty()
    }

    /// Runs one encrypted backup of `session_id`'s databases (M7.7-D).
    ///
    /// Exactly one audit entry is written: `backup_written` naming the file,
    /// or `backup_failed` with a fixed reason word — never content. A failure
    /// never propagates: it must not undo the close, publish or vacancy that
    /// triggered the backup. With no backup directory configured this is a
    /// no-op (the start-up gate's missing-media rule already covers it), and
    /// a queued final batch skips the run rather than failing it.
    pub(crate) async fn backup_now(&self, session_id: i64) {
        let Some(config) = self.inner.backup.clone() else {
            return;
        };
        if !self.drained() {
            return;
        }
        let election_id = match self.inner.store.session_election_id(session_id).await {
            Ok(Some(id)) => id,
            Ok(None) => {
                self.note_backup_failure(session_id, "unknown_session")
                    .await;
                return;
            }
            Err(_) => {
                self.note_backup_failure(session_id, "store").await;
                return;
            }
        };
        match crate::backup::run(
            &self.inner.store,
            &config.dir,
            election_id,
            session_id,
            &config.binary_hash,
        )
        .await
        {
            Ok(path) => {
                let name = path
                    .file_name()
                    .map_or_else(|| "backup".to_owned(), |n| n.to_string_lossy().into_owned());
                if self
                    .inner
                    .store
                    .append_audit(
                        "system",
                        "backup_written",
                        &format!("session={session_id}; file={name}"),
                    )
                    .await
                    .is_ok()
                {
                    self.inner.gate.note_backup_success();
                }
            }
            Err(error) => {
                self.note_backup_failure(session_id, backup_reason(&error))
                    .await;
            }
        }
    }

    async fn note_backup_failure(&self, session_id: i64, reason: &'static str) {
        let _ = self
            .inner
            .store
            .append_audit(
                "system",
                "backup_failed",
                &format!("session={session_id}; reason={reason}"),
            )
            .await;
        self.inner.gate.note_backup_failure();
    }

    fn now_ms(&self) -> u64 {
        self.inner.clocks.monotonic.now_ms()
    }

    /// The current public state.
    #[must_use]
    pub fn public_state(&self) -> PublicState {
        let now = self.now_ms();
        lock(&self.inner.state).refresh(now)
    }

    /// The public state with the display facts of the running position.
    #[must_use]
    pub fn live_snapshot(&self) -> LiveSnapshot {
        let now = self.now_ms();
        let mut state = lock(&self.inner.state);
        let public = state.refresh(now);
        LiveSnapshot {
            state: public,
            info: state
                .active
                .as_ref()
                .map(|active| active.info.clone())
                .or_else(|| state.last_closed.as_ref().map(|(_, _, info)| info.clone())),
            result: state.result.clone(),
        }
    }

    /// A receiver that is woken with the new version on every change of the
    /// public state. Cheap, and held in memory only.
    #[must_use]
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        lock(&self.inner.state).changed.subscribe()
    }

    /// Reads the latest published tally and puts it in the public state, so
    /// the display and `GET /session/state` show it (M7.5). Call it after a
    /// publish and at start-up. Only a published tally is ever read, and a
    /// change of result bumps the version like any other public change.
    ///
    /// # Errors
    ///
    /// Fails on a database error; the state then keeps its earlier result.
    pub async fn refresh_result(&self) -> Result<(), StoreError> {
        let latest = crate::results::load_all(&self.inner.store)
            .await?
            .pop()
            .map(Arc::new);
        let now = self.now_ms();
        let mut state = lock(&self.inner.state);
        state.result = latest;
        state.refresh(now);
        Ok(())
    }

    /// Reads `ballot_delay_max_seconds` and publishes it (decision 14). Call it
    /// after the setting changes.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn refresh_ballot_delay(&self) -> Result<(), StoreError> {
        let stored = self.inner.store.ballot_delay_max_seconds().await?;
        let delay = u32::try_from(stored)
            .unwrap_or(0)
            .min(MAX_BALLOT_DELAY_SECONDS);
        let now = self.now_ms();
        let mut state = lock(&self.inner.state);
        state.delay = delay;
        state.refresh(now);
        Ok(())
    }

    /// The start-up checks as they stand now.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn startup_status(&self) -> Result<StartupStatus, StoreError> {
        self.inner
            .gate
            .status(&self.inner.store, self.inner.clocks.wall.as_ref())
            .await
    }

    /// Records the operator's confirmation of the displayed UTC time.
    ///
    /// # Errors
    ///
    /// Refused while the clock is earlier than the last audit entry.
    pub async fn confirm_clock(&self, actor: &str) -> Result<(), ControllerError> {
        let status = self.startup_status().await?;
        if !status.clock_ok {
            return Err(GateRefusal::ClockBehind.into());
        }
        self.inner
            .store
            .append_audit(actor, "clock_confirmed", &format!("utc={}", status.now_utc))
            .await?;
        self.inner.gate.set_confirmed();
        Ok(())
    }

    /// Allows sessions without backup media until the next restart.
    ///
    /// # Errors
    ///
    /// A typed reason is required.
    pub async fn override_backup(&self, actor: &str, reason: &str) -> Result<(), ControllerError> {
        let reason = reason.trim();
        if reason.is_empty() {
            return Err(StoreError::ReasonRequired.into());
        }
        self.inner
            .store
            .append_audit(actor, "backup_override", &format!("reason={reason}"))
            .await?;
        self.inner.gate.set_override(reason);
        Ok(())
    }

    async fn check_gate(&self) -> Result<(), ControllerError> {
        match self.startup_status().await?.blocker() {
            Some(refusal) => Err(refusal.into()),
            None => Ok(()),
        }
    }

    /// The recovery step of decision 9; run it once, before the listener binds.
    ///
    /// Every session that was running when the process stopped is suspended
    /// (one audit entry each, none for one already suspended), then the
    /// suspended session is loaded so the console and the public state show
    /// it as paused. A clean stop and a crash take this same path. Spool replay
    /// (M6.6) runs last, in this same step.
    ///
    /// # Errors
    ///
    /// Fails if the sessions cannot be suspended or read; the server then
    /// must not start.
    pub async fn recover(&self) -> Result<Recovery, ControllerError> {
        let this = self.clone();
        detached(async move {
            let _guard = this.inner.transitions.lock().await;
            this.refresh_ballot_delay().await?;
            this.refresh_result().await?;
            let newly_suspended = this.inner.store.suspend_all_sessions().await?;
            let record = this.inner.store.unfinished_session().await?;
            let waiting_session = match record {
                None => None,
                Some(record) => {
                    let stage = Stage::from_number(record.stage).ok_or_else(|| {
                        StoreError::StartupCheck {
                            check: "session recovery",
                            detail: format!("session {} has stage {}", record.id, record.stage),
                        }
                    })?;
                    let info =
                        load_info(&this.inner.store, record.election_id, record.position_id).await;
                    let now = this.now_ms();
                    let mut state = lock(&this.inner.state);
                    // Nothing monotonic survives a restart; a suspended session
                    // gets a fresh deadline only when it is resumed.
                    state.active = Some(Active {
                        session_id: record.id,
                        position_id: record.position_id,
                        stage,
                        info,
                        suspended: true,
                        trigger: CloseTrigger::Deadline,
                        timer: Timer::new(0),
                    });
                    state.refresh(now);
                    Some(record.id)
                }
            };
            // Spooled ballots that were durable but not yet committed when the
            // process stopped move to ballots.db now, after the sessions are
            // suspended and before the listener binds (M6 decision 15).
            this.inner.store.replay_spool().await?;
            Ok(Recovery {
                newly_suspended,
                waiting_session,
            })
        })
        .await
    }

    /// Starts a session and arms its monotonic deadline.
    ///
    /// # Errors
    ///
    /// Refused by the start-up gate or by the start rules.
    pub async fn start(
        &self,
        position_id: i64,
        stage: Stage,
        seconds: i64,
    ) -> Result<StartedSession, ControllerError> {
        let this = self.clone();
        detached(async move {
            let _guard = this.inner.transitions.lock().await;
            this.check_gate().await?;
            let started = this
                .inner
                .store
                .start_session(position_id, stage, seconds)
                .await?;
            let info = match this.inner.store.unfinished_session().await {
                Ok(Some(record)) => {
                    load_info(&this.inner.store, record.election_id, position_id).await
                }
                _ => Arc::default(),
            };
            let now = this.now_ms();
            let mut state = lock(&this.inner.state);
            state.last_closed = None;
            state.active = Some(Active {
                session_id: started.session_id,
                position_id,
                stage,
                info,
                suspended: false,
                trigger: CloseTrigger::Deadline,
                timer: Timer::new(now.saturating_add(u64::from(started.seconds) * 1000)),
            });
            state.refresh(now);
            Ok(started)
        })
        .await
    }

    /// Stops new submits at once; the session closes when the permits are
    /// released or the grace ends.
    ///
    /// # Errors
    ///
    /// Refused when the session is not open.
    pub async fn close_now(&self, session_id: i64) -> Result<(), ControllerError> {
        {
            let _guard = self.inner.transitions.lock().await;
            let now = self.now_ms();
            let mut state = lock(&self.inner.state);
            let active = state
                .active
                .as_mut()
                .filter(|active| active.session_id == session_id)
                .ok_or(ControllerError::NoSession)?;
            if active.suspended {
                return Err(ControllerError::Suspended);
            }
            if !session::admit_submit(now, active.timer.deadline()) {
                return Err(SessionError::DeadlinePassed.into());
            }
            active.timer.deadline_ms.store(now, Ordering::SeqCst);
            active.trigger = CloseTrigger::Operator;
            state.refresh(now);
        }
        self.tick().await
    }

    /// Moves the deadline later.
    ///
    /// # Errors
    ///
    /// Refused after the deadline, while suspended, or for a bad length or reason.
    pub async fn extend(
        &self,
        session_id: i64,
        seconds: i64,
        reason: &str,
    ) -> Result<(), ControllerError> {
        let this = self.clone();
        let reason = reason.to_owned();
        detached(async move {
            let _guard = this.inner.transitions.lock().await;
            let (timer, deadline) = {
                let state = lock(&this.inner.state);
                let active = state
                    .active
                    .as_ref()
                    .filter(|active| active.session_id == session_id)
                    .ok_or(ControllerError::NoSession)?;
                if active.suspended {
                    return Err(ControllerError::Suspended);
                }
                let deadline = session::extend(this.now_ms(), active.timer.deadline(), seconds)?;
                (active.timer.clone(), deadline)
            };
            this.inner
                .store
                .extend_session(session_id, seconds, &reason)
                .await?;
            timer.deadline_ms.store(deadline, Ordering::SeqCst);
            let _ = this.public_state();
            Ok(())
        })
        .await
    }

    /// Voids a position's unfinished work (decision 7).
    ///
    /// # Errors
    ///
    /// Refused when there is nothing to void or no reason is given.
    pub async fn void(&self, position_id: i64, reason: &str) -> Result<(), ControllerError> {
        let this = self.clone();
        let reason = reason.to_owned();
        detached(async move {
            let _guard = this.inner.transitions.lock().await;
            this.inner.store.void_position(position_id, &reason).await?;
            let now = this.now_ms();
            let mut state = lock(&this.inner.state);
            if let Some(active) = state
                .active
                .take_if(|active| active.position_id == position_id)
            {
                active.timer.voided.store(true, Ordering::SeqCst);
            }
            state.refresh(now);
            Ok(())
        })
        .await
    }

    /// Reopens a suspended session for `seconds` from now.
    ///
    /// # Errors
    ///
    /// Refused by the start-up gate, or when the session is not suspended.
    pub async fn resume(
        &self,
        session_id: i64,
        seconds: i64,
        reason: &str,
    ) -> Result<(), ControllerError> {
        let this = self.clone();
        let reason = reason.to_owned();
        detached(async move {
            let _guard = this.inner.transitions.lock().await;
            this.check_gate().await?;
            {
                let state = lock(&this.inner.state);
                let active = state
                    .active
                    .as_ref()
                    .filter(|active| active.session_id == session_id)
                    .ok_or(ControllerError::NoSession)?;
                if !active.suspended {
                    return Err(ControllerError::NotSuspended);
                }
            }
            let seconds = session::validate_duration(seconds)?;
            this.inner
                .store
                .resume_session(session_id, i64::from(seconds), &reason)
                .await?;
            let now = this.now_ms();
            let mut state = lock(&this.inner.state);
            if let Some(active) = state.active.as_mut() {
                active.suspended = false;
                active.trigger = CloseTrigger::Deadline;
                active.timer = Timer::new(now.saturating_add(u64::from(seconds) * 1000));
            }
            state.refresh(now);
            Ok(())
        })
        .await
    }

    /// Elects the only nominee of a position.
    ///
    /// # Errors
    ///
    /// Refused unless the position is ready with exactly one nominee.
    pub async fn elect_unopposed(&self, position_id: i64) -> Result<i64, ControllerError> {
        let _guard = self.inner.transitions.lock().await;
        Ok(self.inner.store.elect_unopposed(position_id).await?)
    }

    /// Vacates an elected position and creates its linked next round
    /// (decision 12). Returns the new position's id.
    ///
    /// # Errors
    ///
    /// Refused without a reason, unless the election is open or unless the
    /// position is elected.
    pub async fn vacate(
        &self,
        position_id: i64,
        reason: &str,
        allow_previous_holder: bool,
    ) -> Result<i64, ControllerError> {
        let _guard = self.inner.transitions.lock().await;
        Ok(self
            .inner
            .store
            .vacate_position(position_id, reason, allow_previous_holder)
            .await?)
    }

    /// The session a voter may unlock for: open, not suspended, not closing.
    #[must_use]
    pub fn open_session_id(&self) -> Option<i64> {
        let now = self.now_ms();
        let state = lock(&self.inner.state);
        let active = state.active.as_ref().filter(|active| !active.suspended)?;
        session::admit_submit(now, active.timer.deadline()).then_some(active.session_id)
    }

    /// Whether `session_id` is still the running session (open or closing).
    /// A voter unlock bound to any other session no longer works.
    #[must_use]
    pub fn is_running(&self, session_id: i64) -> bool {
        let state = lock(&self.inner.state);
        state
            .active
            .as_ref()
            .is_some_and(|active| active.session_id == session_id && !active.suspended)
    }

    /// Admits a submit to the open session, if the deadline has not passed.
    #[must_use]
    pub fn admit_submit(&self) -> Option<SubmitPermit> {
        let state = lock(&self.inner.state);
        let active = state.active.as_ref().filter(|active| !active.suspended)?;
        if !session::admit_submit(self.now_ms(), active.timer.deadline()) {
            return None;
        }
        active.timer.permits.fetch_add(1, Ordering::SeqCst);
        Some(SubmitPermit {
            session_id: active.session_id,
            timer: active.timer.clone(),
            clocks: self.inner.clocks.clone(),
        })
    }

    /// Performs every time-driven transition. A failed close is retried on the
    /// next call.
    ///
    /// # Errors
    ///
    /// Fails if the close cannot be written.
    pub async fn tick(&self) -> Result<(), ControllerError> {
        let this = self.clone();
        detached(async move {
            let _guard = this.inner.transitions.lock().await;
            let due = {
                let now = this.now_ms();
                let mut state = lock(&this.inner.state);
                state.refresh(now);
                state
                    .active
                    .as_ref()
                    .filter(|a| !a.suspended && a.timer.phase(now) == Phase::Closed)
                    .map(|a| (a.session_id, a.trigger))
            };
            if let Some((session_id, trigger)) = due {
                this.inner.store.close_session(session_id, trigger).await?;
                let now = this.now_ms();
                let mut state = lock(&this.inner.state);
                if let Some(active) = state.active.as_ref() {
                    state.last_closed =
                        Some((active.position_id, active.stage, active.info.clone()));
                }
                state.active = None;
                state.refresh(now);
                drop(state);
                lock(&this.inner.final_batches).push(session_id);
            }
            // The permits have drained and the session is closed: move its last
            // ballots into ballots.db, checkpoint both logs and audit the
            // counts. A failure keeps the session queued for the next tick.
            let pending = std::mem::take(&mut *lock(&this.inner.final_batches));
            for (done, session_id) in pending.iter().enumerate() {
                if let Err(error) = this.inner.store.finish_session_ballots(*session_id).await {
                    lock(&this.inner.final_batches).extend(pending[done..].iter().copied());
                    return Err(error.into());
                }
                // Then seal the ballots and run R1 to R4 once (M7.2). The
                // sealing and the run are safe to repeat, so a failure keeps
                // the session queued like a failed batch.
                if let Err(error) = this.inner.store.close_reconciliation(*session_id).await {
                    lock(&this.inner.final_batches).extend(pending[done..].iter().copied());
                    return Err(error.into());
                }
            }
            // Every queued batch has landed: one encrypted backup per closed
            // session (M7.7-D). A failure is audited, never propagated.
            for session_id in &pending {
                this.backup_now(*session_id).await;
            }
            Ok(())
        })
        .await
    }

    /// Compares how far the two clocks moved since the last call (decision 12).
    /// It never changes a deadline.
    ///
    /// # Errors
    ///
    /// Fails if a jump cannot be recorded.
    pub async fn watchdog(&self) -> Result<(), StoreError> {
        let monotonic = self.now_ms();
        let wall = self.inner.clocks.wall.unix_ms();
        let to_log = {
            let mut watchdog = lock(&self.inner.watchdog);
            let previous = watchdog.last_sample.replace((monotonic, wall));
            previous.and_then(|(last_monotonic, last_wall)| {
                let elapsed =
                    i64::try_from(monotonic.saturating_sub(last_monotonic)).unwrap_or(i64::MAX);
                let difference = wall.saturating_sub(last_wall).saturating_sub(elapsed);
                if difference.unsigned_abs() <= JUMP_TOLERANCE_MS {
                    return None;
                }
                watchdog.jumped = true;
                let due = watchdog
                    .last_logged_ms
                    .is_none_or(|at| monotonic.saturating_sub(at) >= JUMP_LOG_INTERVAL_MS);
                if due {
                    watchdog.last_logged_ms = Some(monotonic);
                }
                due.then_some(difference)
            })
        };
        if let Some(difference) = to_log {
            self.inner
                .store
                .append_audit(
                    "system",
                    "clock_jump",
                    &format!("difference_ms={difference}"),
                )
                .await?;
        }
        Ok(())
    }

    /// Whether a clock jump has been seen since the server started.
    #[must_use]
    pub fn clock_jump_seen(&self) -> bool {
        lock(&self.inner.watchdog).jumped
    }
}

#[cfg(test)]
mod tests {
    use store::ElectionScope;

    use super::*;

    async fn two_positions(store: &Store) -> [i64; 2] {
        store.create_district("North").await.unwrap();
        store.create_section("North", "Alpha").await.unwrap();
        let election = store
            .create_election("Test", "2026-12-06", ElectionScope::National)
            .await
            .unwrap();
        store.start_registration(election).await.unwrap();
        let mut positions = [0; 2];
        for (index, position) in positions.iter_mut().enumerate() {
            *position = store
                .create_position(
                    election,
                    store::PositionInput {
                        title: format!("Position {index}"),
                        scope: ElectionScope::National,
                        min_license_rank: None,
                        min_age: None,
                        max_age: None,
                        sex_rule: "any".into(),
                        s1_seconds: 60,
                        s2_seconds: 60,
                    },
                )
                .await
                .unwrap();
            for name in ["First", "Second"] {
                store
                    .add_outside_nominee(*position, name, None, "invited")
                    .await
                    .unwrap();
            }
            store.mark_position_ready(*position).await.unwrap();
        }
        store
            .add_roll_voter(
                election,
                roll::Voter {
                    first_name: "Ana".into(),
                    middle_name: None,
                    last_name: "Example".into(),
                    license_number: "L-1".into(),
                    birth_date: "1990-01-01".into(),
                    sex: "F".into(),
                    district: "North".into(),
                    section: "Alpha".into(),
                    license_level: None,
                },
            )
            .await
            .unwrap();
        store
            .import_election_public_key(election, &[7; 32])
            .await
            .unwrap();
        crate::test_fixtures::enroll_unenrolled(store, election).await;
        store.open_election(election, "start").await.unwrap();
        positions
    }

    async fn pass_gate(controller: &SessionController) {
        controller.confirm_clock("admin").await.unwrap();
        controller
            .override_backup("admin", "rehearsal")
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn session_closes_at_zero_after_admitted_submits() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        let [first, second] = two_positions(&store).await;
        let (clocks, manual) = Clocks::manual();
        let controller = SessionController::new(store.clone(), clocks);
        pass_gate(&controller).await;

        controller.start(first, Stage::One, 60).await.unwrap();
        manual.advance_ms(59_999);
        let permit = controller.admit_submit().unwrap();
        manual.advance_ms(1);
        assert!(controller.admit_submit().is_none());
        controller.tick().await.unwrap();
        assert_eq!(controller.public_state().phase, PublicPhase::Closing);
        assert!(permit.may_commit());
        drop(permit);
        controller.tick().await.unwrap();
        assert_eq!(controller.public_state().phase, PublicPhase::Closed);
        assert!(store.unfinished_session().await.unwrap().is_none());
        assert!(matches!(
            controller.start(second, Stage::One, 60).await,
            Err(ControllerError::Store(
                StoreError::AnotherPositionUnfinished
            ))
        ));
    }

    #[tokio::test]
    async fn grace_ends_even_with_a_permit_held() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        let [first, _] = two_positions(&store).await;
        let (clocks, manual) = Clocks::manual();
        let controller = SessionController::new(store.clone(), clocks);
        pass_gate(&controller).await;

        let started = controller.start(first, Stage::One, 60).await.unwrap();
        controller
            .extend(started.session_id, 10, "slow network")
            .await
            .unwrap();
        manual.advance_ms(60_000);
        let permit = controller.admit_submit().unwrap();
        controller.close_now(started.session_id).await.unwrap();
        assert!(
            controller
                .extend(started.session_id, 10, "late")
                .await
                .is_err()
        );
        manual.advance_ms(session::COMMIT_GRACE_MS);
        assert!(!permit.may_commit());
        controller.tick().await.unwrap();
        assert!(store.unfinished_session().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn parallel_starts_open_exactly_one_session() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        let [first, second] = two_positions(&store).await;
        let (clocks, _) = Clocks::manual();
        let controller = SessionController::new(store, clocks);
        pass_gate(&controller).await;

        let (a, b) = tokio::join!(
            controller.start(first, Stage::One, 60),
            controller.start(second, Stage::One, 60)
        );
        assert_ne!(a.is_ok(), b.is_ok());
    }

    #[tokio::test]
    async fn start_needs_a_gate_that_is_closed_again_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        let [first, _] = two_positions(&store).await;
        let (clocks, manual) = Clocks::manual();
        let media = tempfile::tempdir().unwrap();
        let missing = media.path().join("not-there");
        let backup = |dir: PathBuf| {
            Some(BackupConfig {
                dir,
                binary_hash: "00".repeat(32),
            })
        };
        let controller = SessionController::configured(
            store.clone(),
            clocks.clone(),
            backup(missing.clone()),
            None,
        );

        let refused = |result: Result<StartedSession, ControllerError>| match result {
            Err(ControllerError::Gate(refusal)) => refusal,
            _ => panic!("expected the start-up gate to refuse"),
        };
        assert_eq!(
            refused(controller.start(first, Stage::One, 60).await),
            GateRefusal::ClockUnconfirmed
        );
        controller.confirm_clock("admin").await.unwrap();
        assert_eq!(
            refused(controller.start(first, Stage::One, 60).await),
            GateRefusal::BackupMissing
        );
        assert!(controller.override_backup("admin", "  ").await.is_err());

        // The directory appearing is enough; no override is needed.
        std::fs::create_dir(&missing).unwrap();
        assert_eq!(controller.startup_status().await.unwrap().blocker(), None);

        // A clock behind the audit log blocks even after confirmation.
        let good = clocks.wall.unix_ms();
        manual.set_unix_ms(0);
        assert_eq!(
            refused(controller.start(first, Stage::One, 60).await),
            GateRefusal::ClockBehind
        );
        assert!(controller.confirm_clock("admin").await.is_err());
        manual.set_unix_ms(good);

        let restarted = SessionController::configured(store, clocks, backup(missing), None);
        assert_eq!(
            restarted.startup_status().await.unwrap().blocker(),
            Some(GateRefusal::ClockUnconfirmed)
        );
    }

    #[tokio::test]
    async fn a_file_is_not_backup_media_and_the_override_is_audited() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        let file = dir.path().join("plain-file");
        std::fs::write(&file, "x").unwrap();
        let (clocks, _) = Clocks::manual();
        let controller = SessionController::configured(
            store.clone(),
            clocks,
            Some(BackupConfig {
                dir: file,
                binary_hash: "00".repeat(32),
            }),
            None,
        );
        controller.confirm_clock("admin").await.unwrap();
        assert_eq!(
            controller.startup_status().await.unwrap().blocker(),
            Some(GateRefusal::BackupMissing)
        );
        controller
            .override_backup("admin", "rehearsal")
            .await
            .unwrap();
        assert_eq!(controller.startup_status().await.unwrap().blocker(), None);
        assert_eq!(
            store.recent_audit(1).await.unwrap()[0].action,
            "backup_override"
        );
    }

    async fn audit_actions(store: &Store) -> Vec<String> {
        store
            .recent_audit(100)
            .await
            .unwrap()
            .into_iter()
            .map(|entry| entry.action)
            .collect()
    }

    async fn seed_participation(dir: &std::path::Path, session_id: i64) {
        use sqlx::{ConnectOptions, Connection, Executor, sqlite::SqliteConnectOptions};
        let mut conn = SqliteConnectOptions::new()
            .filename(dir.join(store::MAIN_DB))
            .foreign_keys(false)
            .connect()
            .await
            .unwrap();
        conn.execute(sqlx::query("INSERT INTO participation VALUES (1, ?, 'r1')").bind(session_id))
            .await
            .unwrap();
        conn.close().await.unwrap();
    }

    #[tokio::test]
    async fn a_restart_suspends_the_open_session_once_and_resume_reopens_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        let [first, second] = two_positions(&store).await;
        let (clocks, manual) = Clocks::manual();
        let controller = SessionController::new(store.clone(), clocks.clone());
        pass_gate(&controller).await;
        let started = controller.start(first, Stage::One, 60).await.unwrap();
        seed_participation(dir.path(), started.session_id).await;

        // Kill the server: the store and controller are dropped, the files stay.
        drop(controller);
        drop(store);
        let store = Store::open(dir.path()).await.unwrap();
        let controller = SessionController::new(store.clone(), clocks.clone());
        let suspended_entries = |store: Store| async move {
            audit_actions(&store)
                .await
                .iter()
                .filter(|action| *action == "session_suspended")
                .count()
        };
        assert_eq!(
            controller.recover().await.unwrap(),
            Recovery {
                newly_suspended: 1,
                waiting_session: Some(started.session_id)
            }
        );
        assert_eq!(suspended_entries(store.clone()).await, 1);
        assert!(store.verify_audit_chain().await.is_ok());
        assert_eq!(controller.public_state().phase, PublicPhase::Paused);
        assert_eq!(store.turnout(started.session_id).await.unwrap(), 1);
        assert!(controller.open_session_id().is_none());
        assert!(controller.admit_submit().is_none());
        assert!(!controller.is_running(started.session_id));

        // A second restart finds it suspended already and logs nothing more.
        drop(controller);
        drop(store);
        let store = Store::open(dir.path()).await.unwrap();
        let controller = SessionController::new(store.clone(), clocks.clone());
        assert_eq!(
            controller.recover().await.unwrap(),
            Recovery {
                newly_suspended: 0,
                waiting_session: Some(started.session_id)
            }
        );
        assert_eq!(suspended_entries(store.clone()).await, 1);
        assert_eq!(store.turnout(started.session_id).await.unwrap(), 1);

        // Nothing runs while suspended, and the election cannot be closed.
        pass_gate(&controller).await;
        assert!(matches!(
            controller.close_now(started.session_id).await,
            Err(ControllerError::Suspended)
        ));
        assert!(matches!(
            controller.extend(started.session_id, 10, "late").await,
            Err(ControllerError::Suspended)
        ));
        assert!(matches!(
            controller.start(second, Stage::One, 60).await,
            Err(ControllerError::Store(
                StoreError::AnotherPositionUnfinished
            ))
        ));
        let election = store.elections().await.unwrap()[0].id;
        assert!(matches!(
            store.close_election(election, "done").await,
            Err(StoreError::OpenSessionExists)
        ));
        manual.advance_ms(10 * 60_000);
        controller.tick().await.unwrap();
        assert_eq!(controller.public_state().phase, PublicPhase::Paused);

        // Resume needs a bad length and a reason refused, then reopens.
        assert!(
            controller
                .resume(started.session_id, 5, "ok")
                .await
                .is_err()
        );
        assert!(
            controller
                .resume(started.session_id, 30, "  ")
                .await
                .is_err()
        );
        controller
            .resume(started.session_id, 30, "power cut")
            .await
            .unwrap();
        assert!(matches!(
            controller.resume(started.session_id, 30, "again").await,
            Err(ControllerError::NotSuspended)
        ));
        assert_eq!(controller.public_state().phase, PublicPhase::Open);
        assert_eq!(controller.public_state().remaining_ms, 30_000);
        assert_eq!(controller.open_session_id(), Some(started.session_id));
        assert!(store.verify_audit_chain().await.is_ok());

        // The resumed session closes by itself at the new deadline.
        manual.advance_ms(30_000);
        controller.tick().await.unwrap();
        assert_eq!(controller.public_state().phase, PublicPhase::Closed);
        assert!(store.unfinished_session().await.unwrap().is_none());
        assert!(store.verify_audit_chain().await.is_ok());
        let actions = audit_actions(&store).await;
        assert!(actions.iter().any(|a| a == "session_resumed"));
        // The close sequence: the final batch (one counts-only entry, M6.6),
        // then the seal and one reconciliation run (M7.2).
        assert_eq!(actions[0], "reconciliation");
        assert_eq!(actions[1], "ballots_sealed");
        assert_eq!(actions[2], "session_ballots_committed");
        assert_eq!(actions[3], "session_closed");
    }

    #[tokio::test]
    async fn a_suspended_session_can_be_voided_and_resume_waits_for_the_gate() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        let [first, second] = two_positions(&store).await;
        let (clocks, _) = Clocks::manual();
        let controller = SessionController::new(store.clone(), clocks.clone());
        pass_gate(&controller).await;
        let started = controller.start(first, Stage::One, 60).await.unwrap();
        seed_participation(dir.path(), started.session_id).await;

        drop(controller);
        drop(store);
        let store = Store::open(dir.path()).await.unwrap();
        let controller = SessionController::new(store.clone(), clocks);
        controller.recover().await.unwrap();

        // The start-up gate is closed again after a restart, so resume is refused.
        assert!(matches!(
            controller.resume(started.session_id, 60, "restart").await,
            Err(ControllerError::Gate(GateRefusal::ClockUnconfirmed))
        ));
        assert_eq!(controller.public_state().phase, PublicPhase::Paused);

        controller
            .void(first, "rerun after the power cut")
            .await
            .unwrap();
        assert_eq!(controller.public_state().phase, PublicPhase::Waiting);
        assert!(store.unfinished_session().await.unwrap().is_none());
        // The flagged session keeps its participation row (S4).
        assert_eq!(store.turnout(started.session_id).await.unwrap(), 1);
        pass_gate(&controller).await;
        controller.start(second, Stage::One, 60).await.unwrap();
        assert!(store.verify_audit_chain().await.is_ok());
    }

    #[tokio::test]
    async fn recovery_with_nothing_running_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        let (clocks, _) = Clocks::manual();
        let controller = SessionController::new(store.clone(), clocks);
        assert_eq!(
            controller.recover().await.unwrap(),
            Recovery {
                newly_suspended: 0,
                waiting_session: None
            }
        );
        assert_eq!(controller.public_state().phase, PublicPhase::Waiting);
        assert!(audit_actions(&store).await.is_empty());
    }

    #[tokio::test]
    async fn clock_jumps_are_logged_at_most_once_a_minute() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        let (clocks, manual) = Clocks::manual();
        let controller = SessionController::new(store.clone(), clocks.clone());
        controller.watchdog().await.unwrap();
        manual.advance_ms(1_000);
        controller.watchdog().await.unwrap();
        assert!(!controller.clock_jump_seen());
        for _ in 0..3 {
            manual.set_unix_ms(clocks.wall.unix_ms() + 10_000);
            controller.watchdog().await.unwrap();
        }
        assert!(controller.clock_jump_seen());
        assert_eq!(store.verify_audit_chain().await.unwrap(), 1);
    }
}
