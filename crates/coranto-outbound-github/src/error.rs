use coranto_approval::{ApprovalError, PreSendValidationReport};
use coranto_core::GithubHeadFreshnessDto;

/// Typed errors returned by `coranto-outbound-github`.
#[derive(Debug, thiserror::Error)]
pub enum GithubOutboundError {
    #[error("wrong outbound action kind: expected github_pr_review")]
    WrongActionKind,
    #[error("invalid GitHub review input: {0}")]
    InvalidInput(String),
    #[error("GitHub review payload failed pre-send validation")]
    ValidationFailed(PreSendValidationReport),
    #[error("item `{0}` not found")]
    ItemNotFound(String),
    #[error("repository `{0}` not found")]
    RepoNotFound(String),
    #[error("item `{item_id}` protocol mismatch: expected github_pr, got `{actual}`")]
    ProtocolMismatch { item_id: String, actual: String },
    #[error("payload repo_slug `{payload}` does not match repository `{repo}`")]
    RepoSlugMismatch { payload: String, repo: String },
    #[error("payload pr_number `{payload}` does not match item external_id `{external_id}`")]
    PrNumberMismatch { payload: u64, external_id: String },
    #[error("duplicate GitHub PR review submission blocked for payload SHA-256 `{payload_sha256}` (existing submission `{existing_id}` is `{existing_status}`)")]
    DuplicateSubmission {
        payload_sha256: String,
        existing_id: String,
        existing_status: String,
    },
    #[error("PR head SHA is stale: {0}")]
    StaleHeadSha(Box<StaleHeadShaDetails>),
    #[error("approval gate rejected submission: {0}")]
    Approval(#[from] ApprovalError),
    #[error("GitHub authentication required: {0}")]
    GithubAuthRequired(String),
    #[error("GitHub API rate limit exceeded: {0}")]
    GithubRateLimited(String),
    #[error("GitHub resource not found: {0}")]
    GithubNotFound(String),
    #[error("GitHub rejected review payload (422 Unprocessable Entity): {message}")]
    GithubUnprocessable {
        submission_id: Option<String>,
        message: String,
    },
    #[error("GitHub API call timed out: {message}")]
    GithubTimeout {
        submission_id: Option<String>,
        message: String,
    },
    #[error("GitHub API call cancelled")]
    GithubCancelled { submission_id: Option<String> },
    #[error("GitHub API error: {message}")]
    GithubApiFailed {
        submission_id: Option<String>,
        status: Option<u16>,
        message: String,
    },
    #[error("database error: {0}")]
    Db(#[from] coranto_db::DbError),
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Structured details attached to [`GithubOutboundError::StaleHeadSha`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaleHeadShaDetails {
    pub freshness: GithubHeadFreshnessDto,
    pub message: String,
}

impl std::fmt::Display for StaleHeadShaDetails {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
