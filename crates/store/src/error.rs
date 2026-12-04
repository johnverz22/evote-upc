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
}
