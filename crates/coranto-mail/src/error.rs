/// Typed errors returned by `coranto-mail`.
#[derive(Debug, thiserror::Error)]
pub enum MailError {
    #[error("invalid configuration or input: {0}")]
    InvalidInput(String),
    #[error("external CLI failed: {0}")]
    Cli(#[from] coranto_cli::CliError),
    #[error("database error: {0}")]
    Db(#[from] coranto_db::DbError),
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error("mail parsing error: {0}")]
    Parse(String),
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("b4 mbox output directory contained no mbox file")]
    EmptyB4Output,
}
