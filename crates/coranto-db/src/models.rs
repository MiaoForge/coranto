use coranto_core::{
    AuditEventKind, BuildRecipeKind, EnsembleRunStatus, GithubReviewDecision,
    GithubReviewSubmissionStatus, ItemRole, ProtocolKind, TriageState, VerificationRunStatus,
    VerificationSource, VerificationStepStatus, WorktreeStatus,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryRecord {
    pub id: String,
    pub slug: String,
    pub display_name: String,
    pub protocol: ProtocolKind,
    pub local_git_path: Option<String>,
    pub pinned_slot: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubscriptionRecord {
    pub id: String,
    pub repo_id: String,
    pub kind: String,
    pub query: String,
    pub enabled: bool,
    pub last_synced_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemRecord {
    pub id: String,
    pub repo_id: String,
    pub protocol: ProtocolKind,
    pub external_id: String,
    pub role: ItemRole,
    pub title: String,
    pub author_name: String,
    pub author_email: Option<String>,
    pub latest_revision: String,
    pub status: String,
    pub triage_state: TriageState,
    pub snooze_until: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailMessageRecord {
    pub id: String,
    pub item_id: String,
    pub message_id: String,
    pub in_reply_to: Option<String>,
    pub references_json: String,
    pub series_version: Option<i64>,
    pub patch_index: Option<i64>,
    pub patch_total: Option<i64>,
    pub from_name: String,
    pub from_addr: String,
    pub to_json: String,
    pub cc_json: String,
    pub subject: String,
    pub body_text: String,
    pub raw_headers_json: String,
    pub sent_at: i64,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrRecord {
    pub item_id: String,
    pub pr_number: i64,
    pub author_login: String,
    pub base_ref: String,
    pub base_sha: String,
    pub head_ref: String,
    pub head_sha: String,
    pub mergeable_state: Option<String>,
    pub ci_summary: Option<String>,
    pub body_markdown: String,
    pub updated_at: i64,
    pub is_draft: bool,
    pub mergeable: Option<String>,
    pub review_decision: Option<String>,
    pub additions: i64,
    pub deletions: i64,
    pub labels_json: String,
    pub approval_count: i64,
    pub review_requested_for_me: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrCommentRecord {
    pub id: String,
    pub item_id: String,
    pub external_comment_id: String,
    pub thread_id: Option<String>,
    pub in_reply_to_id: Option<String>,
    pub author_login: String,
    pub file_path: Option<String>,
    pub diff_side: Option<String>,
    pub start_line: Option<i64>,
    pub end_line: Option<i64>,
    pub body_markdown: String,
    pub is_resolved: bool,
    pub is_outdated: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrCheckRecord {
    pub id: String,
    pub item_id: String,
    pub external_check_id: String,
    pub name: String,
    pub status: String,
    pub conclusion: Option<String>,
    pub details_url: Option<String>,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrCommitRecord {
    pub item_id: String,
    pub commit_sha: String,
    pub position: i64,
    pub author_name: String,
    pub author_email: Option<String>,
    pub message_headline: String,
    pub message_body: String,
    pub committed_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrDiffRecord {
    pub item_id: String,
    pub head_sha: String,
    pub base_sha: String,
    pub base_ref: String,
    pub raw_diff: String,
    pub updated_at: i64,
}

/// Logical category separating mutually incompatible draft payloads stored in
/// the shared `drafts` table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DraftKind {
    #[default]
    Reply,
    CoverLetter,
    AuthorIteration,
}

impl DraftKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Reply => "reply",
            Self::CoverLetter => "cover_letter",
            Self::AuthorIteration => "author_iteration",
        }
    }
}

impl std::str::FromStr for DraftKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "reply" => Ok(Self::Reply),
            "cover_letter" => Ok(Self::CoverLetter),
            "author_iteration" => Ok(Self::AuthorIteration),
            other => Err(format!("unknown draft_kind `{other}`")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftRecord {
    pub id: String,
    pub item_id: String,
    pub protocol: ProtocolKind,
    pub draft_kind: DraftKind,
    pub target_revision: Option<String>,
    pub target_message_id: Option<String>,
    pub reply_to_addr: Option<String>,
    pub subject: Option<String>,
    pub to_json: String,
    pub cc_json: String,
    pub review_decision: Option<String>,
    pub body_text: String,
    pub inline_comments_json: String,
    pub trim_context: bool,
    pub trailers_json: String,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileViewedStateRecord {
    pub item_id: String,
    pub revision: String,
    pub file_path: String,
    pub viewed: bool,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAuditLogEntry {
    pub created_at: i64,
    pub actor: String,
    pub event_type: AuditEventKind,
    pub item_id: Option<String>,
    pub payload_json: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditLogRecord {
    pub id: i64,
    pub created_at: i64,
    pub actor: String,
    pub event_type: String,
    pub item_id: Option<String>,
    pub payload_sha256: String,
    pub payload_json: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit {
    pub source_kind: String,
    pub source_id: String,
    pub item_id: String,
    pub protocol: ProtocolKind,
    pub title: String,
    pub author: String,
    pub snippet: String,
    /// SQLite FTS5 `bm25()` score (lower / more negative means more relevant).
    pub score: f64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeRecord {
    pub id: String,
    pub item_id: String,
    pub repo_id: String,
    pub path: String,
    pub base_commit: String,
    pub applied_revision: String,
    pub status: WorktreeStatus,
    pub disk_bytes: i64,
    pub last_used_at: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildRecipeRecord {
    pub id: String,
    pub repo_id: String,
    pub name: String,
    pub kind: BuildRecipeKind,
    pub steps_json: String,
    pub enabled: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerificationRunRecord {
    pub id: String,
    pub item_id: String,
    pub repo_id: String,
    pub recipe_id: Option<String>,
    pub recipe_name: String,
    pub worktree_id: Option<String>,
    pub worktree_path: String,
    pub revision: String,
    pub git_head_sha: String,
    pub worktree_tree_digest: String,
    pub post_tree_digest: Option<String>,
    pub worktree_mutated_during_run: bool,
    pub status: VerificationRunStatus,
    pub source: VerificationSource,
    pub started_at: i64,
    pub completed_at: Option<i64>,
    pub summary_text: String,
    pub failure_attribution: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerificationRunStepRecord {
    pub id: String,
    pub run_id: String,
    pub step_index: i64,
    pub step_id: String,
    pub name: String,
    pub program: String,
    pub args_json: String,
    pub status: VerificationStepStatus,
    pub exit_code: Option<i32>,
    pub duration_ms: i64,
    pub stdout_log: String,
    pub stderr_log: String,
    pub started_at: Option<i64>,
    pub completed_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GithubReviewSubmissionRecord {
    pub id: String,
    pub item_id: String,
    pub repo_slug: String,
    pub pr_number: i64,
    pub head_sha: String,
    pub decision: GithubReviewDecision,
    pub payload_sha256: String,
    pub approval_token_id: String,
    pub status: GithubReviewSubmissionStatus,
    pub github_review_id: Option<String>,
    pub github_html_url: Option<String>,
    pub inline_comment_count: i64,
    pub error_message: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnsembleRunRecord {
    pub id: String,
    pub item_id: String,
    pub revision: String,
    pub status: EnsembleRunStatus,
    pub providers_json: String,
    pub result_json: Option<String>,
    pub error_message: Option<String>,
    pub created_at: i64,
    pub completed_at: Option<i64>,
}
