/// Typed errors returned by `coranto-db`.
#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("invalid database configuration: {0}")]
    InvalidConfig(String),
    #[error("failed to prepare database directory: {0}")]
    Io(#[from] std::io::Error),
    #[error("sqlite error: {0}")]
    Sqlx(#[from] sqlx::Error),
    #[error("database migration failed: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),
    #[error("unexpected pragma `{pragma}` value: expected `{expected}`, got `{actual}`")]
    PragmaMismatch {
        pragma: &'static str,
        expected: &'static str,
        actual: String,
    },
    #[error("invalid stored enum value: {0}")]
    InvalidData(String),
}
