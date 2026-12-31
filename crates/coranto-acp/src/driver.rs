use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::PathBuf;

use coranto_core::{ProviderAuthState, ProviderKind};

use crate::error::AcpError;

/// CLI flags forbidden in caller-supplied `extra_args` because they can bypass
/// or override a driver's enforced sandbox/permission mode.
pub const FORBIDDEN_EXTRA_ARGS: &[&str] = &[
    "--dangerously-bypass-approvals-and-sandbox",
    "--dangerously-skip-permissions",
    "--ask-for-approval",
    "--full-auto",
    "--yolo",
    "--no-sandbox",
    "--sandbox",
    "danger-full-access",
    "--permission-mode",
    "--approval-mode",
];

fn validate_extra_args(extra_args: &[OsString]) -> Result<(), AcpError> {
    for arg in extra_args {
        let s = arg.to_string_lossy();
        let lower = s.to_ascii_lowercase();
        let flag_name = lower.split_once('=').map_or(lower.as_str(), |(k, _)| k);
        let forbidden_flag = FORBIDDEN_EXTRA_ARGS
            .iter()
            .any(|forbidden| flag_name == *forbidden || lower == *forbidden);
        let forbidden_val = lower.contains("danger-full-access");
        if forbidden_flag || forbidden_val {
            return Err(AcpError::ExecutionGateBlocked {
                missing: vec!["permission_policy".to_owned()],
                reason: format!("forbidden argument `{s}` in extra_args"),
            });
        }
    }
    Ok(())
}

/// Permission mode requested for a provider launch.
///
/// Even in [`PermissionMode::WorkspaceWrite`], live runs remain confined by
/// OS sandbox + ACP permission callback interception (`LiveExecutionGate`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PermissionMode {
    #[default]
    ReadOnly,
    WorkspaceWrite,
    SandboxAutoApprove,
}

/// Request passed to [`ProviderDriver::build_acp_launch`].
#[derive(Debug, Clone)]
pub struct ProviderLaunchRequest {
    pub worktree: PathBuf,
    pub permission_mode: PermissionMode,
    pub local_review: bool,
    pub model: Option<String>,
    pub extra_args: Vec<OsString>,
    /// Optional explicit executable path (e.g. discovered via `discover_providers`
    /// or a test harness binary).
    pub executable_override: Option<OsString>,
}

impl ProviderLaunchRequest {
    pub fn new(worktree: impl Into<PathBuf>) -> Self {
        Self {
            worktree: worktree.into(),
            permission_mode: PermissionMode::ReadOnly,
            local_review: false,
            model: None,
            extra_args: Vec::new(),
            executable_override: None,
        }
    }

    pub fn with_permission_mode(mut self, mode: PermissionMode) -> Self {
        self.permission_mode = mode;
        self
    }

    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = Some(model.into());
        self
    }

    pub fn with_executable_override(mut self, path: impl Into<OsString>) -> Self {
        self.executable_override = Some(path.into());
        self
    }
}

/// Native CLI invocation produced by a [`ProviderDriver`] before OS sandbox wrapping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderLaunchSpec {
    pub program: OsString,
    pub args: Vec<OsString>,
    pub env_set: BTreeMap<OsString, OsString>,
    pub acp_supported: bool,
}

/// Thin adapter encapsulating native CLI argv, permission-mode mapping, and
/// non-secret auth status parsing for one local coding-agent CLI.
pub trait ProviderDriver: Send + Sync {
    fn kind(&self) -> ProviderKind;
    fn display_name(&self) -> &str;
    fn executable(&self) -> &str;

    /// The authentication CLI and the stdio transport may be different programs.
    fn acp_executable(&self) -> &str {
        self.executable()
    }

    fn version_args(&self) -> &[&str] {
        &["--version"]
    }

    /// Non-secret auth-status probe arguments, if supported by the CLI.
    fn auth_probe_args(&self) -> Option<&[&str]>;

    /// Maps a [`PermissionMode`] to provider-native CLI flags.
    fn map_permission_mode(&self, mode: PermissionMode) -> Vec<OsString>;

    /// Classifies auth status strictly without echoing raw credentials/tokens.
    fn parse_auth_status(
        &self,
        exit_code: Option<i32>,
        stdout: &str,
        stderr: &str,
    ) -> (ProviderAuthState, Option<String>) {
        default_parse_auth_status(exit_code, stdout, stderr)
    }

    /// Builds the native ACP stdio launch spec before sandbox wrapping.
    fn build_acp_launch(&self, req: &ProviderLaunchRequest)
        -> Result<ProviderLaunchSpec, AcpError>;
}

/// Thin driver for OpenAI Codex CLI (`codex` / `codex-acp`).
#[derive(Debug, Clone, Default)]
pub struct CodexDriver {
    acp_adapter_program: Option<OsString>,
}

impl CodexDriver {
    pub fn new() -> Self {
        Self::default()
    }

    /// Optional explicit ACP adapter executable (e.g. `codex-acp`).
    pub fn with_acp_adapter(mut self, adapter: impl Into<OsString>) -> Self {
        self.acp_adapter_program = Some(adapter.into());
        self
    }
}

impl ProviderDriver for CodexDriver {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Codex
    }

    fn display_name(&self) -> &str {
        "Codex"
    }

    fn executable(&self) -> &str {
        "codex"
    }

    fn acp_executable(&self) -> &str {
        self.acp_adapter_program
            .as_deref()
            .and_then(|p| p.to_str())
            .unwrap_or("codex-acp")
    }

    fn auth_probe_args(&self) -> Option<&[&str]> {
        Some(&["login", "status"])
    }

    fn map_permission_mode(&self, mode: PermissionMode) -> Vec<OsString> {
        let flag = match mode {
            PermissionMode::ReadOnly => "read-only",
            PermissionMode::WorkspaceWrite | PermissionMode::SandboxAutoApprove => {
                "workspace-write"
            }
        };
        vec![OsString::from("--sandbox"), OsString::from(flag)]
    }

    fn build_acp_launch(
        &self,
        req: &ProviderLaunchRequest,
    ) -> Result<ProviderLaunchSpec, AcpError> {
        validate_extra_args(&req.extra_args)?;
        let program = req
            .executable_override
            .clone()
            .or_else(|| self.acp_adapter_program.clone())
            .unwrap_or_else(|| OsString::from(self.acp_executable()));

        // codex-acp drives app-server. It reads CODEX_CONFIG, not Codex TUI flags.
        let sandbox = match req.permission_mode {
            PermissionMode::ReadOnly => "read-only",
            PermissionMode::WorkspaceWrite | PermissionMode::SandboxAutoApprove => {
                "workspace-write"
            }
        };
        let mut config =
            serde_json::json!({"sandbox_mode": sandbox, "approval_policy": "on-request"});
        // Only the session-bound tool for local draft findings. No shell,
        // verification or outbound tools receive this permission.
        if req.local_review {
            config["mcp_servers"] = serde_json::json!({"coranto":{"tools":{"emit_review_comment":{"approval_mode":"approve"}}}});
        }
        if let Some(model) = &req.model {
            config["model"] = serde_json::Value::String(model.clone());
        }
        Ok(ProviderLaunchSpec {
            program,
            args: req.extra_args.clone(),
            env_set: BTreeMap::from([(
                OsString::from("CODEX_CONFIG"),
                OsString::from(config.to_string()),
            )]),
            acp_supported: true,
        })
    }
}

/// Thin driver for Oh My Pi (`omp`) CLI.
#[derive(Debug, Clone, Default)]
pub struct OmpDriver;

impl OmpDriver {
    pub fn new() -> Self {
        Self
    }
}

impl ProviderDriver for OmpDriver {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Omp
    }

    fn display_name(&self) -> &str {
        "OMP"
    }

    fn executable(&self) -> &str {
        "omp"
    }

    fn auth_probe_args(&self) -> Option<&[&str]> {
        Some(&["auth", "status"])
    }

    fn parse_auth_status(
        &self,
        exit_code: Option<i32>,
        stdout: &str,
        stderr: &str,
    ) -> (ProviderAuthState, Option<String>) {
        // Some OMP releases expose only export/import/key. Never inspect credentials.
        if exit_code != Some(0)
            && [stdout, stderr].iter().any(|text| {
                text.contains("Expected action to be one of:") && text.contains("status")
            })
        {
            return (
                ProviderAuthState::Unknown,
                Some("OMP does not support auth status".into()),
            );
        }
        default_parse_auth_status(exit_code, stdout, stderr)
    }

    fn map_permission_mode(&self, _mode: PermissionMode) -> Vec<OsString> {
        // OMP ACP has no --permission-mode CLI option. The launch gate enforces
        // read-only vs. writable worktrees and handles ACP permission requests.
        Vec::new()
    }

    fn build_acp_launch(
        &self,
        req: &ProviderLaunchRequest,
    ) -> Result<ProviderLaunchSpec, AcpError> {
        validate_extra_args(&req.extra_args)?;
        let program = req
            .executable_override
            .clone()
            .unwrap_or_else(|| OsString::from(self.executable()));

        let mut args = vec![OsString::from("acp")];
        args.extend(self.map_permission_mode(req.permission_mode));
        if let Some(model) = &req.model {
            args.push(OsString::from("--model"));
            args.push(OsString::from(model));
        }
        args.extend(req.extra_args.iter().cloned());

        Ok(ProviderLaunchSpec {
            program,
            args,
            env_set: BTreeMap::new(),
            acp_supported: true,
        })
    }
}

/// Thin driver for Antigravity (`agy`) CLI.
#[derive(Debug, Clone, Default)]
pub struct AgyDriver;

impl AgyDriver {
    pub fn new() -> Self {
        Self
    }
}

impl ProviderDriver for AgyDriver {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Agy
    }

    fn display_name(&self) -> &str {
        "Antigravity"
    }

    fn executable(&self) -> &str {
        "agy"
    }

    fn auth_probe_args(&self) -> Option<&[&str]> {
        Some(&["auth", "status"])
    }

    fn map_permission_mode(&self, mode: PermissionMode) -> Vec<OsString> {
        let flag = match mode {
            PermissionMode::ReadOnly => "read-only",
            PermissionMode::WorkspaceWrite => "workspace-write",
            PermissionMode::SandboxAutoApprove => "sandbox-auto",
        };
        vec![OsString::from("--mode"), OsString::from(flag)]
    }

    fn build_acp_launch(
        &self,
        req: &ProviderLaunchRequest,
    ) -> Result<ProviderLaunchSpec, AcpError> {
        validate_extra_args(&req.extra_args)?;
        let program = req
            .executable_override
            .clone()
            .unwrap_or_else(|| OsString::from(self.executable()));

        let mut args = vec![OsString::from("acp")];
        args.extend(self.map_permission_mode(req.permission_mode));
        if let Some(model) = &req.model {
            args.push(OsString::from("--model"));
            args.push(OsString::from(model));
        }
        args.extend(req.extra_args.iter().cloned());

        Ok(ProviderLaunchSpec {
            program,
            args,
            env_set: BTreeMap::new(),
            acp_supported: true,
        })
    }
}

/// Configurable adapter for any stdio JSON-RPC 2.0 ACP-compatible binary.
#[derive(Debug, Clone)]
pub struct GenericAcpDriver {
    display_name: String,
    executable: String,
    base_args: Vec<OsString>,
    permission_flag: Option<String>,
}

impl GenericAcpDriver {
    pub fn new(display_name: impl Into<String>, executable: impl Into<String>) -> Self {
        Self {
            display_name: display_name.into(),
            executable: executable.into(),
            base_args: Vec::new(),
            permission_flag: None,
        }
    }

    pub fn with_base_args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        self.base_args = args.into_iter().map(Into::into).collect();
        self
    }

    pub fn with_permission_flag(mut self, flag: impl Into<String>) -> Self {
        self.permission_flag = Some(flag.into());
        self
    }
}

impl ProviderDriver for GenericAcpDriver {
    fn kind(&self) -> ProviderKind {
        ProviderKind::GenericAcp
    }

    fn display_name(&self) -> &str {
        &self.display_name
    }

    fn executable(&self) -> &str {
        &self.executable
    }

    fn auth_probe_args(&self) -> Option<&[&str]> {
        None
    }

    fn map_permission_mode(&self, mode: PermissionMode) -> Vec<OsString> {
        let Some(flag) = &self.permission_flag else {
            return Vec::new();
        };
        let value = match mode {
            PermissionMode::ReadOnly => "read-only",
            PermissionMode::WorkspaceWrite => "workspace-write",
            PermissionMode::SandboxAutoApprove => "sandbox-auto",
        };
        vec![OsString::from(flag), OsString::from(value)]
    }

    fn build_acp_launch(
        &self,
        req: &ProviderLaunchRequest,
    ) -> Result<ProviderLaunchSpec, AcpError> {
        validate_extra_args(&req.extra_args)?;
        let program = req
            .executable_override
            .clone()
            .unwrap_or_else(|| OsString::from(self.executable()));
        if program.is_empty() {
            return Err(AcpError::Protocol(
                "generic ACP driver executable cannot be empty".to_owned(),
            ));
        }

        let mut args = self.base_args.clone();
        args.extend(self.map_permission_mode(req.permission_mode));
        if let Some(model) = &req.model {
            args.push(OsString::from("--model"));
            args.push(OsString::from(model));
        }
        args.extend(req.extra_args.iter().cloned());

        Ok(ProviderLaunchSpec {
            program,
            args,
            env_set: BTreeMap::new(),
            acp_supported: true,
        })
    }
}

fn default_parse_auth_status(
    exit_code: Option<i32>,
    stdout: &str,
    stderr: &str,
) -> (ProviderAuthState, Option<String>) {
    let combined = format!("{stdout}\n{stderr}").to_ascii_lowercase();
    let negative = combined.contains("not logged in")
        || combined.contains("not authenticated")
        || combined.contains("unauthenticated")
        || combined.contains("login required")
        || combined.contains("signed out")
        || combined.contains("no active session");
    let positive = !negative
        && (combined.contains("logged in")
            || combined.contains("authenticated")
            || combined.contains("signed in")
            || combined.contains("active session"));

    match (exit_code, negative, positive) {
        (_, true, _) => (
            ProviderAuthState::Unauthenticated,
            Some("not logged in".to_owned()),
        ),
        (Some(0), false, true) => (
            ProviderAuthState::Authenticated,
            Some("authenticated".to_owned()),
        ),
        (Some(0), false, false) => (
            ProviderAuthState::Unknown,
            Some("status command exited 0 without recognized state".to_owned()),
        ),
        (Some(_), false, true) => (
            ProviderAuthState::Unknown,
            Some("auth status command exited non-zero despite status text".to_owned()),
        ),
        (Some(_), false, false) => (
            ProviderAuthState::Unauthenticated,
            Some("auth status check returned non-zero".to_owned()),
        ),
        (None, _, _) => (
            ProviderAuthState::Unknown,
            Some("auth status check did not exit cleanly".to_owned()),
        ),
    }
}

/// Redacts token/key/cookie/credential substrings and URL userinfo from
/// diagnostic text so discovery output can never leak secrets.
pub fn sanitize_diagnostic_text(raw: &str) -> String {
    let first_line = raw.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    let mut sanitized_tokens = Vec::new();
    let mut redact_next = false;
    let mut redact_auth_value = false;

    for token in first_line.split_whitespace() {
        if redact_auth_value {
            let lower = token.to_ascii_lowercase();
            // Preserve the scheme keyword (e.g. `Bearer` / `Basic`) and redact the credential.
            if lower == "bearer" || lower == "basic" || lower == "token" {
                sanitized_tokens.push(token.to_owned());
                redact_auth_value = false;
                redact_next = true;
            } else {
                sanitized_tokens.push("[REDACTED]".to_owned());
                redact_auth_value = false;
            }
            continue;
        }
        if redact_next {
            sanitized_tokens.push("[REDACTED]".to_owned());
            redact_next = false;
            continue;
        }

        let lower = token.to_ascii_lowercase();
        if lower == "authorization:" {
            sanitized_tokens.push(token.to_owned());
            redact_auth_value = true;
            continue;
        }
        if lower == "bearer"
            || lower == "basic"
            || lower == "cookie:"
            || lower == "set-cookie:"
            || lower == "token:"
            || lower == "password:"
            || lower == "secret:"
            || lower == "x-api-key:"
            || lower == "api-key:"
            || lower == "api_key:"
        {
            sanitized_tokens.push(token.to_owned());
            redact_next = true;
            continue;
        }

        if let Some(redacted_url) = redact_url_userinfo(token) {
            sanitized_tokens.push(redacted_url);
            continue;
        }

        if let Some((k, v)) = token.split_once(':') {
            let kl = k.to_ascii_lowercase();
            if !v.is_empty()
                && (kl == "token"
                    || kl == "password"
                    || kl == "secret"
                    || kl == "authorization"
                    || kl == "x-api-key"
                    || kl == "api-key"
                    || kl == "api_key"
                    || kl == "cookie")
            {
                sanitized_tokens.push(format!("{k}:[REDACTED]"));
                continue;
            }
        }

        if let Some((k, _v)) = token.split_once('=') {
            let kl = k.to_ascii_lowercase();
            if kl.contains("token")
                || kl.contains("key")
                || kl.contains("secret")
                || kl.contains("pass")
                || kl.contains("cookie")
                || kl.contains("auth")
            {
                sanitized_tokens.push(format!("{k}=[REDACTED]"));
                continue;
            }
        }

        if looks_like_secret(token) {
            sanitized_tokens.push("[REDACTED]".to_owned());
        } else {
            sanitized_tokens.push(token.to_owned());
        }
    }

    let joined = sanitized_tokens.join(" ");
    const MAX_LEN: usize = 120;
    if joined.chars().count() > MAX_LEN {
        let mut truncated: String = joined.chars().take(MAX_LEN).collect();
        truncated.push_str("...");
        truncated
    } else {
        joined
    }
}

fn redact_url_userinfo(token: &str) -> Option<String> {
    let (scheme, rest) = token.split_once("://")?;
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let at_pos = authority.rfind('@')?;
    let host_and_tail = &rest[at_pos + 1..];
    Some(format!("{scheme}://[REDACTED]@{host_and_tail}"))
}

fn looks_like_secret(token: &str) -> bool {
    let stripped = token.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-');
    if stripped.len() < 12 {
        return false;
    }
    stripped.starts_with("sk-")
        || stripped.starts_with("sk_live_")
        || stripped.starts_with("sk_test_")
        || stripped.starts_with("ghp_")
        || stripped.starts_with("gho_")
        || stripped.starts_with("ghu_")
        || stripped.starts_with("ghs_")
        || stripped.starts_with("ghr_")
        || stripped.starts_with("github_pat_")
        || stripped.starts_with("glpat-")
        || stripped.starts_with("hf_")
        || stripped.starts_with("AIza")
        || stripped.starts_with("xoxb-")
        || stripped.starts_with("xoxp-")
        || stripped.starts_with("AKIA")
        || stripped.starts_with("eyJ")
}
