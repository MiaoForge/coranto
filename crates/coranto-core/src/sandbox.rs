use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Active OS confinement backend used to sandbox Coding Agent subprocesses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SandboxBackendKind {
    Bwrap,
    Landlock,
    Seatbelt,
    Unavailable,
}

impl SandboxBackendKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bwrap => "bwrap",
            Self::Seatbelt => "seatbelt",
            Self::Landlock => "landlock",
            Self::Unavailable => "unavailable",
        }
    }

    /// Returns `true` when this backend enforces kernel-level write confinement.
    pub const fn is_enforced(self) -> bool {
        matches!(self, Self::Bwrap | Self::Landlock | Self::Seatbelt)
    }
}

/// Structured preflight diagnostics describing sandbox readiness and
/// actionable remediation steps when OS confinement prerequisites are missing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SandboxDiagnosticsDto {
    pub backend: SandboxBackendKind,
    pub enforced: bool,
    pub credential_dir_masking: bool,
    pub env_stripping: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub bwrap_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub bwrap_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub bwrap_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub landlock_abi: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub landlock_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub unavailable_reason: Option<String>,
    pub notes: Vec<String>,
    pub remediation: Vec<String>,
}
