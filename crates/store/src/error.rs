use election_core::audit::ChainError;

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
    #[error("license level is in use")]
    LicenseLevelInUse,
    #[error("election does not exist or is not in the required state")]
    ElectionState,
    #[error("an operator account already exists")]
    OperatorExists,
}
