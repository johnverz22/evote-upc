use election_core::audit::ChainError;
use election_core::session::SessionError;
use election_core::setup::StageNameError;

/// Errors from the store.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("migration failed: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),
    #[error("cannot prepare the data directory: {0}")]
    Io(#[from] std::io::Error),
    /// The writer queue is full. Callers answer 503 with `Retry-After`.
    #[error("the write queue is full")]
    Busy,
    #[error("the writer task has stopped")]
    WriterStopped,
    #[error("{0}")]
    AuditChain(#[from] ChainError),
    #[error("the election roll is frozen")]
    FrozenRoll,
    #[error("roll row {row}: {reason}")]
    InvalidRollRow { row: usize, reason: String },
    #[error("duplicate license number in import: {0}")]
    DuplicateImportLicense(String),
    #[error("license number already exists; enable update matches to replace it")]
    MatchExists,
    #[error("new district or section names require operator confirmation")]
    ReferencesUnconfirmed,
    #[error("invalid managed reference: {0}")]
    InvalidReference(String),
    /// A district, section or license level of that name already exists.
    /// Race-tolerant callers treat this as success.
    #[error("that district, section or level already exists")]
    ReferenceExists,
    #[error("license level is in use")]
    LicenseLevelInUse,
    #[error("position scope lies outside the event scope")]
    PositionOutOfScope,
    #[error("invalid position rule: {0}")]
    InvalidPositionRule(String),
    #[error("position cannot be edited after a session has started")]
    PositionSessionStarted,
    #[error("a typed reason is required for an unqualified or outside nominee")]
    ExceptionReasonRequired,
    #[error("that voter is already nominated for this position")]
    DuplicateNominee,
    #[error("a position needs at least one nominee before it can be marked ready")]
    NoNominees,
    #[error("a typed reason is required")]
    ReasonRequired,
    #[error("election cannot be opened: {0}")]
    OpenRequirementsNotMet(String),
    #[error("election cannot be closed while a position session is open")]
    OpenSessionExists,
    #[error("election does not exist or is not in the required state")]
    ElectionState,
    #[error("another election is already in registration or open")]
    AnotherElectionLive,
    #[error("an operator account already exists")]
    OperatorExists,
    #[error("no operator account exists")]
    OperatorMissing,
    #[error("this voter already has an active or pending device")]
    DeviceAlreadyLive,
    #[error("device not found")]
    DeviceNotFound,
    #[error("device has been revoked")]
    DeviceRevoked,
    #[error("device is locked")]
    DeviceLocked,
    #[error("device is not in the required state")]
    DeviceState,
    #[error("license number is already used in this election")]
    DuplicateLicense,
    #[error("start-up check failed: {check}: {detail}")]
    StartupCheck { check: &'static str, detail: String },
    #[error("{0}")]
    SessionRule(#[from] SessionError),
    #[error("the election is not open")]
    ElectionNotOpen,
    #[error("the position is not in a state that allows this")]
    PositionState,
    #[error("another position is unfinished")]
    AnotherPositionUnfinished,
    #[error("a position needs at least two nominees to be voted on")]
    NotEnoughNominees,
    #[error("only a position with exactly one nominee is unopposed")]
    NotUnopposed,
    #[error("there is no such unfinished session")]
    SessionNotFound,
    #[error("the session is suspended")]
    SessionSuspended,
    #[error("the session is not suspended")]
    SessionNotSuspended,
    /// A submit could not be made durable. Nothing was recorded and no receipt
    /// was issued; the caller answers 503 and the browser retries (M6.4).
    #[error("the submit could not be made durable: {0}")]
    SubmitFailed(String),
    /// The spool could not be read, rolled or cleared (M6.6).
    #[error("the ballot spool failed: {0}")]
    SpoolFailed(String),
    #[error("a different key is already imported for this election")]
    KeyAlreadyImported,
    /// A stage name failed validation (empty, too long, or a control character).
    #[error("{0}")]
    InvalidStageName(StageNameError),
    /// Stage names are display labels fixed once voting opens.
    #[error("stage names are locked once voting has opened")]
    StageNamesLocked,
    /// A backup snapshot was refused before it started (M7.7-B).
    #[error("backup refused: {0}")]
    BackupRefused(&'static str),
}
