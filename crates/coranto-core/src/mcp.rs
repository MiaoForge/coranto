use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Context attachments mounted into a Coding Agent run from the bottom Agent bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum AgentContextAttachment {
    CurrentDiff,
    WorktreeLogs,
    InterVersionDiff,
    RepoSymbolIndex,
}

impl AgentContextAttachment {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CurrentDiff => "current_diff",
            Self::WorktreeLogs => "worktree_logs",
            Self::InterVersionDiff => "inter_version_diff",
            Self::RepoSymbolIndex => "repo_symbol_index",
        }
    }
}

/// Provider selection exposed in the Coding Agent bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum AgentProviderChoice {
    Codex,
    Omp,
    Agy,
    GenericAcp,
    Ensemble,
}

impl AgentProviderChoice {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Omp => "omp",
            Self::Agy => "agy",
            Self::GenericAcp => "generic_acp",
            Self::Ensemble => "ensemble",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct AgentModelDto {
    pub id: String,
    pub name: String,
    pub efforts: Vec<String>,
    pub default_effort: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct AgentModelSelection {
    pub model: String,
    pub reasoning_effort: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ProviderPreferences {
    pub primary: crate::ProviderKind,
    pub disabled: Vec<crate::ProviderKind>,
    pub models: std::collections::HashMap<crate::ProviderKind, AgentModelSelection>,
}

impl Default for ProviderPreferences {
    fn default() -> Self {
        Self {
            primary: crate::ProviderKind::Codex,
            disabled: vec![],
            models: Default::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct ProviderProbe {
    pub provider: crate::ProviderKind,
    pub test: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub selection: Option<AgentModelSelection>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct ProviderProbeResult {
    pub models: Vec<AgentModelDto>,
    pub current: Option<AgentModelSelection>,
    pub reply: Option<String>,
}

/// Response payload for `GET /api/v1/agent/providers`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct AgentProvidersResponse {
    #[serde(default)]
    #[ts(optional)]
    pub preferences: Option<ProviderPreferences>,
    #[serde(default)]
    pub codex_models: Vec<AgentModelDto>,
    pub providers: Vec<crate::acp::ProviderStatusDto>,
}

/// Lifecycle state of a managed Coding Agent run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum AgentRunStatus {
    Pending,
    Running,
    Completed,
    Cancelled,
    Failed,
}

impl AgentRunStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
        }
    }
}

/// Diff side targeted by an agent review comment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum AgentReviewSide {
    Old,
    New,
}

/// Severity level emitted by `emit_review_comment`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum AgentReviewSeverity {
    High,
    Medium,
    Note,
}

/// Current human review status of an AI review suggestion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum AgentSuggestionStatus {
    Open,
    Adopted,
    Submitted,
    Dismissed,
}

/// Reversible human decision recorded against an AI review suggestion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum AgentSuggestionDecision {
    Adopt,
    Dismiss,
    Restore,
}

impl AgentSuggestionDecision {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Adopt => "adopt",
            Self::Dismiss => "dismiss",
            Self::Restore => "restore",
        }
    }

    pub const fn resulting_status(self) -> AgentSuggestionStatus {
        match self {
            Self::Adopt => AgentSuggestionStatus::Adopted,
            Self::Dismiss => AgentSuggestionStatus::Dismissed,
            Self::Restore => AgentSuggestionStatus::Open,
        }
    }
}

/// Provenance constant attached to every MCP `report_build_result` observation.
pub const AGENT_BUILD_NOTE_SOURCE: &str = "agent_mcp_note";

/// Structured review comment emitted via Coranto MCP `emit_review_comment`.
///
/// Strictly bound to `(session_id, item_id, revision, provider)` and persisted
/// into SQLite `audit_log` as `AuditEventKind::AiSuggestion`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct AgentReviewCommentDto {
    pub suggestion_id: String,
    pub session_id: String,
    pub item_id: String,
    pub revision: String,
    pub file_path: String,
    #[ts(type = "number")]
    pub line_start: u32,
    #[ts(type = "number")]
    pub line_end: u32,
    pub side: AgentReviewSide,
    pub severity: AgentReviewSeverity,
    pub category: String,
    pub title: String,
    pub body: String,
    pub suggested_comment: String,
    pub provider: String,
    pub evidence_snippet: String,
    pub status: AgentSuggestionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub decision_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub submitted_url: Option<String>,
    // Inline Markdown from the verified submission snapshot, before any later GitHub edits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub submitted_body: Option<String>,
    // Only populated for a uniquely matched GitHub inline comment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub submitted_author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub submitted_at: Option<i64>,
    #[ts(type = "number")]
    pub created_at: i64,
}

/// Untrusted AI build observation emitted via Coranto MCP `report_build_result`.
///
/// `source` is always `"agent_mcp_note"` and `tested_by_eligible` is always `false`:
/// agent observations never grant daemon-verified `Tested-by:` authority.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct AgentBuildNoteDto {
    pub note_id: String,
    pub session_id: String,
    pub item_id: String,
    pub revision: String,
    pub summary: String,
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub exit_code: Option<i32>,
    pub notes: String,
    pub provider: String,
    pub source: String,
    pub tested_by_eligible: bool,
    #[ts(type = "number")]
    pub created_at: i64,
}

/// Request payload for `POST /api/v1/items/:item_id/agent/runs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct StartAgentRunRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub model_selection: Option<AgentModelSelection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub parent_run_id: Option<String>,
    pub prompt: String,
    pub provider: AgentProviderChoice,
    #[serde(default)]
    pub contexts: Vec<AgentContextAttachment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub revision: Option<String>,
}

/// Safe display data in first-observed order. Provider identifiers stay in memory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct AgentActionDto {
    pub kind: String,
    pub tool: String,
    pub status: String,
    pub exit_code: Option<i32>,
    pub duration_ms: Option<u32>,
    pub diagnostic: Option<String>,
}

/// Snapshot of a managed Coding Agent run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct AgentRunDto {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub model_selection: Option<AgentModelSelection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub review_steps: Option<Vec<String>>,
    // ACP operation used for this turn, or history replay on a fresh session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub session_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub parent_run_id: Option<String>,
    pub run_id: String,
    pub session_id: String,
    pub item_id: String,
    pub revision: String,
    pub provider: AgentProviderChoice,
    pub contexts: Vec<AgentContextAttachment>,
    pub prompt: String,
    pub status: AgentRunStatus,
    pub stage: String,
    pub progress_message: String,
    // Safe activity labels only. Never include commands, arguments or thought text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub activity: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub timeline: Option<Vec<AgentActionDto>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub timeline_truncated: Option<bool>,
    // Bounded public agent response. Never includes reasoning or tool events.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub response: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub worktree_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error: Option<String>,
    #[ts(type = "number")]
    pub started_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub completed_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub token_usage: Option<Vec<crate::usage::TokenSample>>,
}

/// Response payload for `GET /api/v1/items/:item_id/agent/suggestions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct AgentSuggestionsResponse {
    pub item_id: String,
    pub revision: String,
    pub comments: Vec<AgentReviewCommentDto>,
    pub build_notes: Vec<AgentBuildNoteDto>,
    pub active_runs: Vec<AgentRunDto>,
}

/// Request payload for `POST /api/v1/agent/suggestions/:suggestion_id/decision`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct UpdateAgentSuggestionRequest {
    pub decision: AgentSuggestionDecision,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub note: Option<String>,
}

/// Response payload for `POST /api/v1/agent/suggestions/:suggestion_id/decision`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct UpdateAgentSuggestionResponse {
    pub suggestion_id: String,
    pub item_id: String,
    pub revision: String,
    pub decision: AgentSuggestionDecision,
    pub status: AgentSuggestionStatus,
    #[ts(type = "number")]
    pub audit_id: i64,
    #[ts(type = "number")]
    pub updated_at: i64,
}

/// Target format for the controlled single-provider translation helper.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum TranslateTargetKind {
    MailingList72Col,
    GithubPrSummary,
}

/// Request payload for `POST /api/v1/items/:item_id/agent/translate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct TranslateDraftRequest {
    pub target: TranslateTargetKind,
    pub source_text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub context_hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub provider: Option<AgentProviderChoice>,
}

/// Response payload for `POST /api/v1/items/:item_id/agent/translate`.
///
/// Always returns a non-destructive suggestion that the human can apply, edit,
/// or discard without locking out manual editing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct TranslateDraftResponse {
    pub item_id: String,
    pub target: TranslateTargetKind,
    pub provider: String,
    pub suggested_text: String,
    pub used_fallback: bool,
    pub stripped_forbidden_trailers: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}
