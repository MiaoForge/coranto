use serde::{Deserialize, Serialize};
use ts_rs::TS;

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
}
