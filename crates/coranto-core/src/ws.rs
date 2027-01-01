use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::build::{BuildLogStream, VerificationRunStatus, VerificationStepStatus};
use crate::domain::{ItemRole, TriageState};
use crate::ensemble::EnsembleRunStatus;
use crate::inbox::SyncStatus;
use crate::mcp::{AgentBuildNoteDto, AgentProviderChoice, AgentReviewCommentDto, AgentRunStatus};
use crate::outbound::{GithubReviewSubmissionStatus, OutboundMailDeliveryStatus};

/// Category of local workbench filesystem or Git metadata change observed by
/// the daemon's OS file watcher.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum WorkbenchChangeKind {
    /// Working-tree file or directory created, removed, or renamed.
    Tree,
    /// Existing working-tree file content modified.
    Content,
    /// Git metadata changed (`.git/index`, `.git/HEAD`, `.git/refs/**`).
    Git,
}

/// Typed client-to-daemon WebSocket messages sent over `GET /api/v1/ws`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum WsClientMessage {
    Ping {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        nonce: Option<String>,
    },
    WatchWorkbench {
        repo_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        checkout: Option<String>,
    },
    UnwatchWorkbench,
}

/// Typed daemon-to-client WebSocket events pushed over `GET /api/v1/ws`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum WsServerEvent {
    Ready {
        version: String,
        api_version: String,
    },
    Pong {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        nonce: Option<String>,
    },
    TriageUpdated {
        item_id: String,
        repo_id: String,
        triage_state: TriageState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional, type = "number")]
        snooze_until: Option<i64>,
        #[ts(type = "number")]
        updated_at: i64,
    },
    RoleUpdated {
        item_id: String,
        repo_id: String,
        role: ItemRole,
        #[ts(type = "number")]
        updated_at: i64,
    },
    FileViewedUpdated {
        item_id: String,
        repo_id: String,
        revision: String,
        file_path: String,
        viewed: bool,
        #[ts(type = "number")]
        updated_at: i64,
    },
    RepoUpdated {
        repo_id: String,
        action: String,
    },
    SubscriptionUpdated {
        subscription_id: String,
        repo_id: String,
        action: String,
    },
    PrRefreshed {
        repo_id: String,
        #[ts(optional)]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        item_id: Option<String>,
    },
    SyncProgress {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        completed: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        total: Option<u32>,
        repo_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        subscription_id: Option<String>,
        stage: String,
        message: String,
    },
    SyncCompleted {
        repo_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        subscription_id: Option<String>,
        status: SyncStatus,
        #[ts(type = "number")]
        items_touched: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        error: Option<String>,
        #[ts(type = "number")]
        synced_at: i64,
    },
    BuildRunUpdated {
        run_id: String,
        item_id: String,
        repo_id: String,
        recipe_name: String,
        status: VerificationRunStatus,
        summary_text: String,
        tested_by_eligible: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        invalidation_reason: Option<String>,
        #[ts(type = "number")]
        updated_at: i64,
    },
    BuildStepLog {
        run_id: String,
        item_id: String,
        #[ts(type = "number")]
        step_index: u32,
        step_id: String,
        status: VerificationStepStatus,
        stream: BuildLogStream,
        chunk: String,
        #[ts(type = "number")]
        timestamp: i64,
    },
    AgentRunProgress {
        run_id: String,
        session_id: String,
        item_id: String,
        revision: String,
        provider: AgentProviderChoice,
        stage: String,
        message: String,
    },
    AgentReviewCommentEmitted {
        comment: AgentReviewCommentDto,
    },
    AgentBuildNoteReported {
        note: AgentBuildNoteDto,
    },
    AgentRunCompleted {
        run_id: String,
        session_id: String,
        item_id: String,
        revision: String,
        provider: AgentProviderChoice,
        status: AgentRunStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        error: Option<String>,
        #[ts(type = "number")]
        completed_at: i64,
    },
    EnsembleRunUpdated {
        run_id: String,
        item_id: String,
        revision: String,
        status: EnsembleRunStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        error_message: Option<String>,
        #[ts(type = "number")]
        updated_at: i64,
    },
    OutboundMailUpdated {
        item_id: String,
        delivery_id: String,
        status: OutboundMailDeliveryStatus,
        #[ts(type = "number")]
        updated_at: i64,
    },
    GithubReviewSubmitted {
        item_id: String,
        submission_id: String,
        status: GithubReviewSubmissionStatus,
        #[ts(type = "number")]
        updated_at: i64,
    },
    WorkbenchChanged {
        repo_id: String,
        checkout: String,
        kinds: Vec<WorkbenchChangeKind>,
        paths: Vec<String>,
    },
    Error {
        code: String,
        message: String,
    },
}

/// Typed client-to-daemon WebSocket frames sent over `GET /api/v1/pty/ws`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum PtyClientFrame {
    Input { data: String },
    Resize { cols: u16, rows: u16 },
    Close,
}

/// Typed daemon-to-client WebSocket frames pushed over `GET /api/v1/pty/ws`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum PtyServerFrame {
    Ready {
        session_id: String,
        cwd: String,
        cols: u16,
        rows: u16,
    },
    Output {
        data: String,
    },
    Exited {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        exit_code: Option<i32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        signal: Option<String>,
    },
    Error {
        code: String,
        message: String,
    },
}
