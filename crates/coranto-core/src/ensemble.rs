use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Lifecycle status of a persisted Multi-Agent Ensemble run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum EnsembleRunStatus {
    Running,
    Completed,
    Partial,
    Failed,
    Cancelled,
}

impl EnsembleRunStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Partial => "partial",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub const fn is_terminal(self) -> bool {
        !matches!(self, Self::Running)
    }
}

impl fmt::Display for EnsembleRunStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for EnsembleRunStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "running" => Ok(Self::Running),
            "completed" => Ok(Self::Completed),
            "partial" => Ok(Self::Partial),
            "failed" => Ok(Self::Failed),
            "cancelled" => Ok(Self::Cancelled),
            other => Err(format!("unknown ensemble run status `{other}`")),
        }
    }
}

/// Execution outcome status for a single provider participating in an Ensemble run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum EnsembleProviderStatus {
    Completed,
    TimedOut,
    Failed,
    Cancelled,
}

/// Normalized review finding category across heterogeneous coding-agent providers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum EnsembleFindingCategory {
    Security,
    Correctness,
    Concurrency,
    Performance,
    ErrorHandling,
    ApiContract,
    Maintainability,
    Style,
}

impl EnsembleFindingCategory {
    /// Deterministic category priority weight (higher means more critical).
    pub const fn weight(self) -> u32 {
        match self {
            Self::Security => 80,
            Self::Concurrency => 75,
            Self::Correctness => 70,
            Self::ErrorHandling => 55,
            Self::ApiContract => 50,
            Self::Performance => 45,
            Self::Maintainability => 25,
            Self::Style => 0,
        }
    }
}

/// Normalized finding severity across providers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum EnsembleFindingSeverity {
    Critical,
    High,
    Medium,
    Low,
    Info,
}

impl EnsembleFindingSeverity {
    /// Deterministic numeric rank (higher means more severe).
    pub const fn rank(self) -> u32 {
        match self {
            Self::Critical => 50,
            Self::High => 40,
            Self::Medium => 30,
            Self::Low => 15,
            Self::Info => 5,
        }
    }
}

/// Position expressed by a provider regarding a clustered code location.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum EnsembleStance {
    Defect,
    Intentional,
    Safe,
    NeedsHumanVerification,
    StyleSuggestion,
}

impl EnsembleStance {
    /// Returns `true` for stances reporting an actionable defect.
    pub const fn is_concern(self) -> bool {
        matches!(self, Self::Defect)
    }

    /// Returns `true` for stances asserting the code is intentional or safe.
    pub const fn is_benign(self) -> bool {
        matches!(self, Self::Intentional | Self::Safe)
    }
}

/// Adjudicated classification for a spatially clustered group of findings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum EnsembleClusterKind {
    Consensus,
    Disagreement,
    SingleProvider,
}

/// Normalized finding emitted by one provider and anchored to a specific diff hunk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct EnsembleFindingDto {
    pub id: String,
    pub provider: String,
    pub file_path: String,
    #[ts(type = "number")]
    pub hunk_index: u32,
    #[ts(type = "number")]
    pub start_line: u32,
    #[ts(type = "number")]
    pub end_line: u32,
    pub category: EnsembleFindingCategory,
    pub severity: EnsembleFindingSeverity,
    pub stance: EnsembleStance,
    pub title: String,
    pub rationale: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub evidence_snippet: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub evidence_symbol: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub suggested_patch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub raw_category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub raw_severity: Option<String>,
}

/// Preserved per-provider attribution record attached to an adjudicated cluster.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct EnsembleProviderAttributionDto {
    pub provider: String,
    pub finding_id: String,
    pub category: EnsembleFindingCategory,
    pub severity: EnsembleFindingSeverity,
    pub stance: EnsembleStance,
    pub rationale: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub evidence_snippet: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub evidence_symbol: Option<String>,
    pub has_evidence: bool,
}

/// Grouped provider positions preserved side-by-side when a cluster has disagreement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct EnsembleStanceGroupDto {
    pub stance: EnsembleStance,
    pub providers: Vec<String>,
    pub attributions: Vec<EnsembleProviderAttributionDto>,
}

/// Spatially clustered and adjudicated Ensemble finding group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct EnsembleClusterDto {
    pub cluster_id: String,
    pub file_path: String,
    #[ts(type = "number")]
    pub hunk_index: u32,
    #[ts(type = "number")]
    pub start_line: u32,
    #[ts(type = "number")]
    pub end_line: u32,
    pub kind: EnsembleClusterKind,
    pub category: EnsembleFindingCategory,
    pub severity: EnsembleFindingSeverity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub dominant_stance: Option<EnsembleStance>,
    pub agreeing_providers: Vec<String>,
    pub opposing_stances: Vec<EnsembleStanceGroupDto>,
    pub attributions: Vec<EnsembleProviderAttributionDto>,
    pub findings: Vec<EnsembleFindingDto>,
    #[ts(type = "number")]
    pub priority_rank: u32,
    #[ts(type = "number")]
    pub confidence_bps: u16,
    pub is_low_signal_noise: bool,
    pub adjudication_summary: String,
    pub adjudicator: String,
}

/// Execution telemetry and status summary for a single Ensemble provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct EnsembleProviderOutcomeDto {
    pub provider: String,
    pub status: EnsembleProviderStatus,
    #[ts(type = "number")]
    pub duration_ms: u64,
    #[ts(type = "number")]
    pub finding_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error: Option<String>,
}

/// Metadata disclosing whether part of a large diff was omitted from the
/// Ensemble review prompt due to the per-prompt byte budget.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct EnsembleDiffTruncationDto {
    pub truncated: bool,
    #[ts(type = "number")]
    pub included_bytes: u64,
    #[ts(type = "number")]
    pub total_bytes: u64,
    #[ts(type = "number")]
    pub omitted_file_count: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub omitted_files: Vec<String>,
}

/// Complete output of a concurrent Multi-Agent Ensemble fan-out and adjudication run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct EnsembleRunResultDto {
    pub run_id: String,
    pub item_id: String,
    pub revision: String,
    pub partial_degradation: bool,
    pub provider_outcomes: Vec<EnsembleProviderOutcomeDto>,
    pub clusters: Vec<EnsembleClusterDto>,
    #[ts(type = "number")]
    pub consensus_count: u32,
    #[ts(type = "number")]
    pub disagreement_count: u32,
    #[ts(type = "number")]
    pub single_provider_count: u32,
    #[ts(type = "number")]
    pub low_signal_noise_count: u32,
    #[ts(type = "number")]
    pub raw_finding_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub diff_truncation: Option<EnsembleDiffTruncationDto>,
}

/// Request payload for `POST /api/v1/items/:item_id/ensemble/run`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct StartEnsembleRunRequest {
    pub providers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub timeout_secs: Option<u64>,
}

/// Persisted Multi-Agent Ensemble run record returned by the daemon API.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct EnsembleRunRecordDto {
    pub id: String,
    pub item_id: String,
    pub revision: String,
    pub status: EnsembleRunStatus,
    pub providers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub result: Option<EnsembleRunResultDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error_message: Option<String>,
    #[ts(type = "number")]
    pub created_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub completed_at: Option<i64>,
}

/// Response payload for `GET /api/v1/items/:item_id/ensemble/runs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct EnsembleRunListResponse {
    pub item_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub revision: Option<String>,
    pub runs: Vec<EnsembleRunRecordDto>,
}

/// Response payload for `POST /api/v1/ensemble/runs/:run_id/cancel`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct CancelEnsembleRunResponse {
    pub run_id: String,
    pub item_id: String,
    pub status: EnsembleRunStatus,
    pub cancelled: bool,
}

/// Human decision applied to a persisted Ensemble cluster.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum EnsembleClusterDecisionKind {
    Adopt,
    Return,
}

/// Request payload for `POST /api/v1/ensemble/runs/:run_id/clusters/:cluster_id/decision`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct EnsembleClusterDecisionRequest {
    pub decision: EnsembleClusterDecisionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub stance: Option<EnsembleStance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub note: Option<String>,
}

/// Response payload for `POST /api/v1/ensemble/runs/:run_id/clusters/:cluster_id/decision`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct EnsembleClusterDecisionResponse {
    #[ts(type = "number")]
    pub audit_id: i64,
    pub run_id: String,
    pub cluster_id: String,
    pub decision: EnsembleClusterDecisionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub stance: Option<EnsembleStance>,
    #[ts(type = "number")]
    pub recorded_at: i64,
}
