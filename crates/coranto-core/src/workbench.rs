use crate::DiffFileDto;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum LocalScope {
    Unstaged,
    Staged,
    Working,
    Commit,
    Branch,
    Merge,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum LocalAction {
    Inspect,
    Stage {
        file: u32,
        hunk: Option<u32>,
        fingerprint: String,
    },
    Unstage {
        file: u32,
        hunk: Option<u32>,
        fingerprint: String,
    },
    Snapshot {
        fingerprint: String,
    },
    OpenBranch {
        name: String,
    },
    Create {
        name: String,
    },
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct WorkbenchRequest {
    pub checkout: Option<String>,
    pub scope: LocalScope,
    pub target: Option<String>,
    pub base: Option<String>,
    pub operation: LocalAction,
}

#[derive(Debug, Serialize, Deserialize, TS)]
pub struct LocalCheckout {
    pub path: String,
    pub branch: String,
}

#[derive(Debug, Serialize, Deserialize, TS)]
pub struct WorkbenchResponse {
    pub checkout: String,
    pub checkouts: Vec<LocalCheckout>,
    pub upstream: Option<String>,
    pub ahead: Option<u32>,
    pub behind: Option<u32>,
    pub local_branches: Vec<String>,
    pub branches: Vec<String>,
    pub commits: Vec<String>,
    pub head: String,
    pub base: String,
    pub target: String,
    pub fingerprint: String,
    pub files: Vec<DiffFileDto>,
    pub item_id: Option<String>,
    pub revision: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum SourceAction {
    List,
    Find,
    Analyze {
        content: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        query: Option<SourceQuery>,
    },
    Read {
        known_version: Option<String>,
    },
    Write {
        version: String,
        content: String,
    },
}

#[derive(Debug, Serialize, Deserialize, TS)]
pub struct SourceRequest {
    pub checkout: Option<String>,
    pub path: String,
    pub operation: SourceAction,
}

#[derive(Debug, Serialize, Deserialize, TS)]
pub struct SourceResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub analysis: Option<SourceAnalysis>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub symbols: Option<SourceSymbols>,
    pub directories: Vec<String>,
    pub files: Vec<String>,
    pub content: Option<String>,
    pub version: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, TS)]
pub struct SourceAnalysis {
    pub database: String,
    pub legend: Vec<String>,
    pub tokens: Vec<u32>,
    pub diagnostics: Vec<SourceDiagnostic>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct SourceDiagnostic {
    pub line: u32,
    pub column: u32,
    pub end_line: u32,
    pub end_column: u32,
    pub severity: u32,
    pub message: String,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SymbolKind {
    Hover,
    Completion,
    Definition,
    References,
}

/// Zero-based UTF-16 position, as negotiated with clangd.
#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct SourceQuery {
    pub kind: SymbolKind,
    pub line: u32,
    pub column: u32,
    pub include_declaration: bool,
}

#[derive(Debug, Serialize, Deserialize, TS)]
pub struct SourceSymbols {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub hover: Option<String>,
    pub locations: Vec<SymbolLocation>,
    pub completions: Vec<SourceCompletion>,
    pub incomplete: bool,
}

#[derive(Debug, Serialize, Deserialize, TS)]
pub struct SymbolLocation {
    pub path: String,
    pub line: u32,
    pub column: u32,
    pub end_line: u32,
    pub end_column: u32,
}

#[derive(Debug, Serialize, Deserialize, TS)]
pub struct SourceCompletion {
    pub snippet: bool,
    pub label: String,
    pub insert: String,
    pub detail: String,
    pub rank: String,
    pub kind: u32,
    pub start: Option<u32>,
    pub end: Option<u32>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum IndexAction {
    Status,
    Check,
    Rebuild,
    Restart,
    Cancel,
    Prune,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, TS)]
pub struct IndexProgress {
    pub phase: String,
    pub file_status: String,
    pub completed: u32,
    pub total: u32,
    pub queued: u32,
    pub indexed: u32,
    pub failed: u32,
    pub logs: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct IndexSnapshot {
    pub key: String,
    pub revision: String,
    pub config: String,
    pub version: String,
    pub commands: u32,
    pub shards: u32,
    pub failed: u32,
    #[ts(type = "number")]
    pub bytes: u64,
    #[ts(type = "number")]
    pub published: u64,
}

#[derive(Debug, Serialize, TS)]
pub struct IndexStatus {
    pub running: bool,
    pub publisher: IndexProgress,
    pub service: IndexProgress,
    pub mounted: Option<String>,
    pub current: Option<String>,
    pub snapshots: Vec<IndexSnapshot>,
    #[ts(type = "number")]
    pub checked: u64,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceChat {
    pub checkout: String,
}

#[derive(Debug, Serialize, Deserialize, TS)]
pub struct WorkspaceSession {
    pub full_access: bool,
    pub item_id: String,
    pub revision: String,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceTurn {
    pub workspace: WorkspaceChat,
    pub run: crate::StartAgentRunRequest,
}
