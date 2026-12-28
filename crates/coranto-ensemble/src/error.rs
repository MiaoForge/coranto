use coranto_db::DbError;

/// Error returned by an individual Ensemble provider during fan-out.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EnsembleProviderError {
    #[error("provider execution failed: {0}")]
    ExecutionFailed(String),
    #[error("provider emitted invalid response: {0}")]
    InvalidOutput(String),
    #[error("provider unavailable: {0}")]
    Unavailable(String),
}

/// Top-level error returned by Ensemble adjudication or audit persistence.
#[derive(Debug, thiserror::Error)]
pub enum EnsembleError {
    #[error("adjudicator `{adjudicator}` failed: {message}")]
    AdjudicationFailed {
        adjudicator: String,
        message: String,
    },
    #[error("failed to serialize ensemble audit payload: {0}")]
    Serialization(#[from] serde_json::Error),
    #[error("database error persisting ensemble audit log: {0}")]
    Database(#[from] DbError),
}
