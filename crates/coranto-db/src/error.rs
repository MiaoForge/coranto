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

impl DbError {
    /// Returns `true` when SQLite rejected a write due to a `UNIQUE`, `PRIMARY KEY`,
    /// or uniqueness-guard trigger constraint.
    pub fn is_unique_violation(&self) -> bool {
        if let Self::Sqlx(sqlx::Error::Database(db_err)) = self {
            let code = db_err.code();
            let code_str = code.as_deref();
            let msg = db_err.message();
            return code_str == Some("2067")
                || code_str == Some("1555")
                || (code_str == Some("1811") && msg.contains("UNIQUE constraint failed"))
                || msg.contains("UNIQUE constraint failed")
                || msg.contains("PRIMARY KEY constraint failed");
        }
        false
    }

    /// Returns `true` when SQLite rejected a write due to a foreign key constraint.
    pub fn is_foreign_key_violation(&self) -> bool {
        if let Self::Sqlx(sqlx::Error::Database(db_err)) = self {
            return db_err.code().as_deref() == Some("787")
                || db_err.message().contains("FOREIGN KEY constraint failed");
        }
        false
    }
}
