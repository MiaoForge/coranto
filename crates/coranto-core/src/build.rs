use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Supported per-repository build and verification recipe categories.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum BuildRecipeKind {
    #[default]
    Build,
    Test,
    Qemu,
    Lit,
    Twister,
    Custom,
}

impl BuildRecipeKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Build => "build",
            Self::Test => "test",
            Self::Qemu => "qemu",
            Self::Lit => "lit",
            Self::Twister => "twister",
            Self::Custom => "custom",
        }
    }
}

impl fmt::Display for BuildRecipeKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for BuildRecipeKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "build" => Ok(Self::Build),
            "test" => Ok(Self::Test),
            "qemu" => Ok(Self::Qemu),
            "lit" => Ok(Self::Lit),
            "twister" => Ok(Self::Twister),
            "custom" => Ok(Self::Custom),
            other => Err(format!("unknown build recipe kind `{other}`")),
        }
    }
}

/// Ordered structured step executed directly via argv (never via shell eval).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct BuildRecipeStepDto {
    pub id: String,
    pub name: String,
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default = "default_step_timeout_secs")]
    #[ts(type = "number")]
    pub timeout_secs: u64,
    #[serde(default)]
    pub continue_on_error: bool,
}

const fn default_step_timeout_secs() -> u64 {
    300
}

const fn default_true() -> bool {
    true
}

/// Persisted per-repository build recipe returned by the HTTP API.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct BuildRecipeDto {
    pub id: String,
    pub repo_id: String,
    pub name: String,
    pub kind: BuildRecipeKind,
    pub steps: Vec<BuildRecipeStepDto>,
    pub enabled: bool,
    #[ts(type = "number")]
    pub created_at: i64,
    #[ts(type = "number")]
    pub updated_at: i64,
}

/// Request payload for `POST /api/v1/repos/:repo_id/recipes`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct CreateBuildRecipeRequest {
    pub name: String,
    #[serde(default)]
    pub kind: BuildRecipeKind,
    pub steps: Vec<BuildRecipeStepDto>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

/// Request payload for `PATCH /api/v1/recipes/:recipe_id`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct UpdateBuildRecipeRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub kind: Option<BuildRecipeKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub steps: Option<Vec<BuildRecipeStepDto>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub enabled: Option<bool>,
}

/// Overall lifecycle state of a verification run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum VerificationRunStatus {
    Running,
    Passed,
    Failed,
    Cancelled,
    Error,
}

impl VerificationRunStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Error => "error",
        }
    }
}

impl fmt::Display for VerificationRunStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for VerificationRunStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "running" => Ok(Self::Running),
            "passed" => Ok(Self::Passed),
            "failed" => Ok(Self::Failed),
            "cancelled" => Ok(Self::Cancelled),
            "error" => Ok(Self::Error),
            other => Err(format!("unknown verification run status `{other}`")),
        }
    }
}

/// Lifecycle state of an individual step within a verification run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum VerificationStepStatus {
    Pending,
    Running,
    Passed,
    Failed,
    Cancelled,
    Skipped,
    Error,
}

impl VerificationStepStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Skipped => "skipped",
            Self::Error => "error",
        }
    }
}

impl fmt::Display for VerificationStepStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for VerificationStepStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "pending" => Ok(Self::Pending),
            "running" => Ok(Self::Running),
            "passed" => Ok(Self::Passed),
            "failed" => Ok(Self::Failed),
            "cancelled" => Ok(Self::Cancelled),
            "skipped" => Ok(Self::Skipped),
            "error" => Ok(Self::Error),
            other => Err(format!("unknown verification step status `{other}`")),
        }
    }
}

/// Trust provenance of a verification record.
///
/// Only `DaemonRecipeRunner` records executed directly by `corantod` inside an
/// isolated worktree may authorize `Tested-by:`. Agent-emitted notes
/// (`AgentMcpNote`) are strictly informational.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum VerificationSource {
    DaemonRecipeRunner,
    AgentMcpNote,
}

impl VerificationSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DaemonRecipeRunner => "daemon_recipe_runner",
            Self::AgentMcpNote => "agent_mcp_note",
        }
    }

    /// Returns `true` only for daemon-executed records trusted to back `Tested-by:`.
    pub const fn is_trusted_for_tested_by(self) -> bool {
        matches!(self, Self::DaemonRecipeRunner)
    }
}

impl fmt::Display for VerificationSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for VerificationSource {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "daemon_recipe_runner" => Ok(Self::DaemonRecipeRunner),
            "agent_mcp_note" => Ok(Self::AgentMcpNote),
            other => Err(format!("unknown verification source `{other}`")),
        }
    }
}

/// Output stream identifier for streamed build step log events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum BuildLogStream {
    Stdout,
    Stderr,
}

/// Single step outcome persisted inside `verification_run_steps`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct VerificationRunStepDto {
    pub id: String,
    pub run_id: String,
    #[ts(type = "number")]
    pub step_index: u32,
    pub step_id: String,
    pub name: String,
    pub program: String,
    pub args: Vec<String>,
    pub status: VerificationStepStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub exit_code: Option<i32>,
    #[ts(type = "number")]
    pub duration_ms: u64,
    pub stdout: String,
    pub stderr: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub started_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub completed_at: Option<i64>,
}

/// Verification run record with live `Tested-by:` eligibility evaluation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct VerificationRunDto {
    pub id: String,
    pub item_id: String,
    pub repo_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub recipe_id: Option<String>,
    pub recipe_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub worktree_id: Option<String>,
    pub worktree_path: String,
    pub revision: String,
    pub git_head_sha: String,
    pub worktree_tree_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub post_tree_digest: Option<String>,
    #[serde(default)]
    pub worktree_mutated_during_run: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub current_tree_digest: Option<String>,
    pub status: VerificationRunStatus,
    pub source: VerificationSource,
    #[ts(type = "number")]
    pub started_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub completed_at: Option<i64>,
    pub summary_text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub failure_attribution: Option<String>,
    pub tested_by_eligible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub invalidation_reason: Option<String>,
    pub steps: Vec<VerificationRunStepDto>,
}

/// Request payload for `POST /api/v1/items/:item_id/builds`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct StartBuildRequest {
    pub recipe_id: String,
}

/// Response returned by `GET /api/v1/items/:item_id/builds`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct BuildRunListResponse {
    pub runs: Vec<VerificationRunDto>,
}

/// Explicit redaction placeholder emitted when exporting sensitive recipe env vars.
pub const REDACTED_VALUE: &str = "[REDACTED]";

/// Returns `true` when an environment variable name holds credentials or secrets
/// that must be stripped from child build processes.
pub fn is_credential_env_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "GH_TOKEN"
            | "GITHUB_TOKEN"
            | "GITHUB_PAT"
            | "GL_TOKEN"
            | "GITLAB_TOKEN"
            | "SSH_AUTH_SOCK"
            | "SSH_ASKPASS"
            | "GPG_AGENT_INFO"
            | "GIT_ASKPASS"
            | "AWS_SECRET_ACCESS_KEY"
            | "AWS_SESSION_TOKEN"
    ) || upper.starts_with("SMTP_")
        || upper.starts_with("GIT_SEND_EMAIL_")
        || upper.starts_with("CORANTO_BOOTSTRAP_SECRET")
        || upper.contains("TOKEN")
        || upper.contains("SECRET")
        || upper.contains("PASSWORD")
        || upper.contains("PASSWD")
        || upper.contains("API_KEY")
        || upper.contains("CREDENTIAL")
        || upper.contains("PRIVATE_KEY")
}

/// Returns `true` when an environment variable name should be redacted in JSON
/// state exports.
pub fn is_sensitive_export_env_key(key: &str) -> bool {
    is_credential_env_key(key)
}

/// Returns `true` when a CLI flag name likely carries a secret value.
pub fn is_sensitive_cli_flag(flag: &str) -> bool {
    let normalized = flag.trim_start_matches('-').to_ascii_lowercase();
    normalized == "token"
        || normalized == "password"
        || normalized == "passwd"
        || normalized == "secret"
        || normalized == "api-key"
        || normalized == "apikey"
        || normalized == "api_key"
        || normalized == "access-token"
        || normalized == "auth-token"
        || normalized == "bearer"
        || normalized == "client-secret"
        || normalized == "private-key"
        || normalized.ends_with("-token")
        || normalized.ends_with("_token")
        || normalized.ends_with("-password")
        || normalized.ends_with("_password")
        || normalized.ends_with("-secret")
        || normalized.ends_with("_secret")
        || normalized.ends_with("-api-key")
        || normalized.ends_with("_api_key")
}

/// Redacts inline CLI flag secrets such as `--token=abc` or `--api-key=xyz`.
pub fn redact_cli_arg_secrets(arg: &str) -> String {
    if arg.starts_with('-') {
        if let Some((flag, _val)) = arg.split_once('=') {
            if is_sensitive_cli_flag(flag) {
                return format!("{flag}={REDACTED_VALUE}");
            }
        }
    }
    arg.to_owned()
}

/// Returns a copy of `env` with values for sensitive keys replaced by `[REDACTED]`.
pub fn redact_recipe_env(env: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    env.iter()
        .map(|(k, v)| {
            let redacted = if is_sensitive_export_env_key(k) {
                REDACTED_VALUE.to_owned()
            } else {
                v.clone()
            };
            (k.clone(), redacted)
        })
        .collect()
}

/// Formats a recipe's ordered steps into a compact single-line command summary.
pub fn format_recipe_command_summary(steps: &[BuildRecipeStepDto]) -> String {
    steps
        .iter()
        .map(|step| {
            if step.args.is_empty() {
                step.program.clone()
            } else {
                format!("{} {}", step.program, step.args.join(" "))
            }
        })
        .collect::<Vec<_>>()
        .join(" && ")
}

/// Evaluates whether a verification record may authorize a `Tested-by:` trailer,
/// returning `(eligible, invalidation_reason)`.
pub fn evaluate_tested_by_eligibility(
    source: VerificationSource,
    status: VerificationRunStatus,
    worktree_mutated_during_run: bool,
    recorded_tree_digest: &str,
    live_tree_digest: Option<&str>,
) -> (bool, Option<String>) {
    if !source.is_trusted_for_tested_by() {
        return (false, Some("untrusted_verification_source".to_owned()));
    }
    match status {
        VerificationRunStatus::Passed => {}
        VerificationRunStatus::Running => {
            return (false, Some("run_in_progress".to_owned()));
        }
        VerificationRunStatus::Cancelled => {
            return (false, Some("run_cancelled".to_owned()));
        }
        VerificationRunStatus::Failed | VerificationRunStatus::Error => {
            return (false, Some("run_did_not_pass".to_owned()));
        }
    }
    if worktree_mutated_during_run {
        return (false, Some("worktree_modified_during_run".to_owned()));
    }
    if recorded_tree_digest.is_empty() {
        return (false, Some("missing_worktree_digest".to_owned()));
    }
    match live_tree_digest {
        None => (false, Some("worktree_unavailable".to_owned())),
        Some(current) if current == recorded_tree_digest => (true, None),
        Some(_) => (false, Some("worktree_modified_after_run".to_owned())),
    }
}
