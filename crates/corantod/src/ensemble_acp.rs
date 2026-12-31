use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use coranto_acp::{
    default_drivers, resolve_effective_path, resolve_provider_executable, AcpClient,
    AcpClientConfig, AcpError, GenericAcpDriver, LiveExecutionGate, McpEnvVar, McpServerSpec,
    PermissionHandler, PermissionMode, PermissionPolicyHook, PermissionRequest, ProviderDriver,
    ProviderLaunchRequest, SandboxBackend as AcpSandboxBackend, SandboxProof, SandboxWrapper,
    SandboxedCommand, SessionNewParams, SessionPromptParams, WorktreeIsolation,
    DEFAULT_DISCOVERY_TIMEOUT,
};
use coranto_cli::CliRunner;
use coranto_core::{
    AcpPermissionDecision, AcpSessionEvent, AgentProviderChoice, EnsembleStance, ProviderKind,
    SandboxBackendKind, WorktreeStatus,
};
use coranto_db::Database;
use coranto_ensemble::{
    prepare_bounded_ensemble_diff, validate_raw_finding, BoxFuture, EnsembleProvider,
    EnsembleProviderError, EnsembleReviewRequest, RawEnsembleFinding, MAX_DIFF_PROMPT_BYTES,
};
use coranto_guardrail::{
    decode_acp_raw_input, resolve_acp_command_fields, AuditActor, AuditRecorder,
    GuardrailViolation, WorktreePolicy,
};
use coranto_mcp::{
    McpBridgeConfig, McpEnsembleFinding, McpEnsembleScope, McpError, McpSessionBinding,
};
use coranto_sandbox::{
    probe_sandbox_cached, PreparedSandbox, SandboxConfig, SandboxProbe, SandboxSpec,
};
use coranto_worktree::ActiveWorktreeLeases;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Mutex;
use tempfile::TempDir;

use crate::session::{constant_time_eq, generate_random_hex_token};

const DEFAULT_ACP_PROMPT_TIMEOUT: Duration = Duration::from_secs(240);
/// Maximum number of structured findings buffered via MCP for a single ensemble provider run.
pub const MAX_ENSEMBLE_MCP_FINDINGS_PER_PROVIDER: usize = 512;

struct EnsembleMcpEntry {
    token: String,
    active: bool,
    binding: McpSessionBinding,
    findings: Vec<RawEnsembleFinding>,
}

/// Thread-safe registry managing short-lived, per-`(run_id, provider)` bearer
/// tokens and collected structured findings for live Ensemble MCP sessions.
///
/// Findings are strictly scoped to one active `(run_id, provider)` session so
/// they never mutate individual-agent `audit_log` suggestion state, and tokens
/// are revoked deterministically on completion, timeout, failure, or cancellation.
#[derive(Default)]
pub struct EnsembleMcpRegistry {
    sessions: Mutex<HashMap<String, EnsembleMcpEntry>>,
}

impl EnsembleMcpRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a new scoped MCP session for `(run_id, provider_kind)` and
    /// returns `(bearer_token, raII_guard)`.
    pub fn register_session(
        self: &Arc<Self>,
        run_id: &str,
        item_id: &str,
        revision: &str,
        provider_kind: ProviderKind,
        worktree_path: PathBuf,
    ) -> Result<(String, EnsembleMcpSessionGuard), EnsembleProviderError> {
        let token = generate_random_hex_token().map_err(|err| {
            EnsembleProviderError::ExecutionFailed(format!(
                "failed to generate ensemble MCP session token: {err}"
            ))
        })?;
        let key = format!("{run_id}:{}", provider_kind.as_str());
        let session_id = format!("ensmcp-{run_id}-{}", provider_kind.as_str());
        let binding = McpSessionBinding {
            session_id,
            item_id: item_id.to_owned(),
            revision: revision.to_owned(),
            provider: AgentProviderChoice::Ensemble,
            worktree_path: Some(worktree_path),
            ensemble_scope: Some(McpEnsembleScope {
                run_id: run_id.to_owned(),
                provider: provider_kind.as_str().to_owned(),
            }),
        };

        let mut guard = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.insert(
            key.clone(),
            EnsembleMcpEntry {
                token: token.clone(),
                active: true,
                binding,
                findings: Vec::new(),
            },
        );
        Ok((
            token,
            EnsembleMcpSessionGuard {
                registry: Arc::clone(self),
                key,
                disarmed: false,
            },
        ))
    }

    /// Constant-time lookup verifying a bearer token against active ensemble sessions.
    pub fn verify_session_token(&self, bearer_token: &str) -> Result<McpSessionBinding, McpError> {
        if bearer_token.trim().is_empty() {
            return Err(McpError::Unauthorized);
        }
        let guard = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for entry in guard.values() {
            if entry.active && constant_time_eq(entry.token.as_bytes(), bearer_token.as_bytes()) {
                return Ok(entry.binding.clone());
            }
        }
        Err(McpError::Unauthorized)
    }

    /// Records a validated MCP ensemble finding for its active `(run_id, provider)`.
    pub fn record_finding(&self, finding: &McpEnsembleFinding) -> Result<(), McpError> {
        let key = format!("{}:{}", finding.run_id, finding.provider);
        let mut guard = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = guard.get_mut(&key) else {
            return Err(McpError::Unauthorized);
        };
        if !entry.active {
            return Err(McpError::Unauthorized);
        }
        if entry.binding.item_id != finding.item_id {
            return Err(McpError::ItemMismatch {
                expected: entry.binding.item_id.clone(),
                actual: finding.item_id.clone(),
            });
        }
        if entry.binding.revision != finding.revision {
            return Err(McpError::RevisionMismatch {
                expected: entry.binding.revision.clone(),
                actual: finding.revision.clone(),
            });
        }
        if entry.findings.len() >= MAX_ENSEMBLE_MCP_FINDINGS_PER_PROVIDER {
            return Err(McpError::InvalidArgument {
                field: "findings",
                reason: format!(
                    "ensemble finding limit ({MAX_ENSEMBLE_MCP_FINDINGS_PER_PROVIDER}) exceeded for provider `{}`",
                    finding.provider
                ),
            });
        }

        let raw = RawEnsembleFinding {
            id: finding.id.clone(),
            provider: finding.provider.clone(),
            file_path: finding.file_path.clone(),
            hunk_index: finding.hunk_index,
            start_line: finding.start_line,
            end_line: finding.end_line,
            category: finding.category.clone(),
            severity: finding.severity.clone(),
            stance: finding.stance,
            title: finding.title.clone(),
            rationale: finding.rationale.clone(),
            evidence_snippet: finding.evidence_snippet.clone(),
            evidence_symbol: finding.evidence_symbol.clone(),
            suggested_patch: finding.suggested_patch.clone(),
        };
        validate_raw_finding(&raw).map_err(|err| McpError::InvalidArgument {
            field: "finding",
            reason: err.to_string(),
        })?;
        entry.findings.push(raw);
        Ok(())
    }
}

/// RAII guard revoking an ensemble provider's MCP bearer token and clearing
/// buffered findings whenever the session exits (completion, error, timeout, or cancel).
pub struct EnsembleMcpSessionGuard {
    registry: Arc<EnsembleMcpRegistry>,
    key: String,
    disarmed: bool,
}

impl EnsembleMcpSessionGuard {
    /// Revokes the token and returns all findings collected during this session.
    pub fn finish(mut self) -> Vec<RawEnsembleFinding> {
        self.disarmed = true;
        let mut guard = self
            .registry
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .remove(&self.key)
            .map(|entry| entry.findings)
            .unwrap_or_default()
    }
}

impl Drop for EnsembleMcpSessionGuard {
    fn drop(&mut self) {
        if self.disarmed {
            return;
        }
        let mut guard = self
            .registry
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(mut entry) = guard.remove(&self.key) {
            entry.active = false;
            entry.token.clear();
        }
    }
}

/// Read-only permission policy attached to every live Ensemble ACP review.
///
/// Shares Gate 1 path containment, `rawInput` decoding, and audit recording
/// with `coranto-guardrail`, permits only read-only inspection inside the
/// active worktree, and fails closed on write/edit/delete/unknown tool kinds,
/// conflicting or escaping `rawInput` fields, mutating shell commands,
/// `git send-email`, `git push`, and `git commit` (including `-S`).
pub struct ReadOnlyReviewPermissionHandler {
    worktree_root: PathBuf,
    db: Option<Database>,
    provider: String,
    item_id: Option<String>,
}

impl ReadOnlyReviewPermissionHandler {
    pub fn new(worktree_root: impl Into<PathBuf>) -> Self {
        Self {
            worktree_root: worktree_root.into(),
            db: None,
            provider: "ensemble".to_owned(),
            item_id: None,
        }
    }

    /// Creates a read-only Ensemble permission handler that persists every
    /// denial to SQLite `audit_log` via `coranto-guardrail::AuditRecorder`.
    pub fn with_audit(
        worktree_root: impl Into<PathBuf>,
        db: Database,
        provider: String,
        item_id: Option<String>,
    ) -> Self {
        Self {
            worktree_root: worktree_root.into(),
            db: Some(db),
            provider,
            item_id,
        }
    }

    fn evaluate_with_violation(
        &self,
        request: &PermissionRequest,
    ) -> Result<AcpPermissionDecision, GuardrailViolation> {
        let invalid = |reason: String| GuardrailViolation::InvalidRequest { reason };

        // Fail closed on any write/mutating/unknown tool kind.
        let kind = match request.kind.as_deref() {
            Some("read") => "read",
            Some("execute") => "execute",
            Some(other) => {
                return Err(invalid(format!(
                    "disallowed tool kind `{other}` during read-only ensemble review"
                )));
            }
            None => {
                return Err(invalid(
                    "missing tool kind during read-only ensemble review".to_owned(),
                ));
            }
        };

        let decoded = decode_acp_raw_input(request.raw_input.as_ref())?;
        let (command_line, argv) =
            resolve_acp_command_fields(request.command.as_deref(), &decoded)?;

        let all_paths: Vec<PathBuf> = request
            .paths
            .iter()
            .map(PathBuf::from)
            .chain(decoded.paths.iter().cloned())
            .collect();

        if kind == "execute" && command_line.is_none() && argv.is_none() {
            return Err(invalid(
                "missing command or argv for execute tool call".to_owned(),
            ));
        }
        if kind == "read" && command_line.is_none() && argv.is_none() && all_paths.is_empty() {
            return Err(invalid(
                "missing path or command for read tool call".to_owned(),
            ));
        }

        // Validate `cwd` and all paths through the shared `coranto-guardrail`
        // policy whenever paths or a working directory override are supplied.
        let mut policy_cache: Option<WorktreePolicy> = None;
        let mut effective_cwd: Option<PathBuf> = None;

        if let Some(cwd) = &decoded.cwd {
            let policy =
                WorktreePolicy::new(&self.worktree_root).map_err(|err| invalid(err.to_string()))?;
            let resolved_cwd = policy.resolve_read_only(policy.worktree_root(), cwd)?;
            effective_cwd = Some(resolved_cwd);
            policy_cache = Some(policy);
        }

        if !all_paths.is_empty() {
            let policy = match policy_cache.take() {
                Some(p) => p,
                None => WorktreePolicy::new(&self.worktree_root)
                    .map_err(|err| invalid(err.to_string()))?,
            };
            let base = effective_cwd.as_deref().unwrap_or(policy.worktree_root());
            for path in &all_paths {
                policy.resolve_read_only(base, path)?;
            }
            policy_cache = Some(policy);
        }

        let cmd_root = effective_cwd.as_deref().unwrap_or(&self.worktree_root);
        let check_root = policy_cache
            .as_ref()
            .map_or(self.worktree_root.as_path(), WorktreePolicy::worktree_root);

        if let Some(cmd) = command_line.as_deref() {
            if is_forbidden_review_command(cmd, cmd_root, check_root) {
                return Err(GuardrailViolation::ForbiddenCommand {
                    command: cmd.to_owned(),
                    matched_rule: "ensemble_read_only".to_owned(),
                    reason: "blocked disallowed command during read-only review".to_owned(),
                });
            }
        }
        if let Some(args) = argv.as_deref() {
            if is_forbidden_review_argv(args, cmd_root, check_root) {
                return Err(GuardrailViolation::ForbiddenCommand {
                    command: args.join(" "),
                    matched_rule: "ensemble_read_only".to_owned(),
                    reason: "blocked disallowed argv during read-only review".to_owned(),
                });
            }
        }

        // Preserve single-use grants only; never escalate to allow_always.
        let option_id = if request.options.is_empty() {
            None
        } else {
            let opt = request
                .options
                .iter()
                .find(|opt| {
                    opt.kind.eq_ignore_ascii_case("allow_once") && !opt.option_id.trim().is_empty()
                })
                .filter(|opt| {
                    request
                        .options
                        .iter()
                        .filter(|o| o.option_id == opt.option_id)
                        .count()
                        == 1
                })
                .ok_or_else(|| invalid("missing unambiguous allow_once option".to_owned()))?;
            Some(opt.option_id.clone())
        };

        Ok(AcpPermissionDecision::AllowOnce {
            option_id,
            reason: Some("allowed in read-only ensemble review".to_owned()),
        })
    }

    #[cfg(test)]
    fn evaluate(&self, request: &PermissionRequest) -> AcpPermissionDecision {
        match self.evaluate_with_violation(request) {
            Ok(decision) => decision,
            Err(violation) => AcpPermissionDecision::Deny {
                reason: violation.to_string(),
                option_id: None,
            },
        }
    }

    async fn decide(&self, request: &PermissionRequest) -> AcpPermissionDecision {
        match self.evaluate_with_violation(request) {
            Ok(decision) => decision,
            Err(violation) => {
                if let Some(db) = &self.db {
                    let ts = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs() as i64;
                    let summary = serde_json::json!({
                        "handler": "ensemble_read_only",
                        "tool_call_id": request.tool_call_id,
                        "kind": request.kind,
                        "command": request.command,
                        "path_count": request.paths.len(),
                        "has_raw_input": request.raw_input.is_some(),
                    });
                    if let Err(err) = AuditRecorder::new()
                        .record_permission_denial(
                            db,
                            ts,
                            &AuditActor::Agent {
                                provider: self.provider.clone(),
                            },
                            self.item_id.as_deref(),
                            &violation,
                            summary,
                        )
                        .await
                    {
                        tracing::warn!(
                            provider = %self.provider,
                            item_id = ?self.item_id,
                            error = %err,
                            "failed to persist read-only ensemble permission denial to audit_log"
                        );
                    }
                }
                AcpPermissionDecision::Deny {
                    reason: violation.to_string(),
                    option_id: None,
                }
            }
        }
    }
}

impl PermissionHandler for ReadOnlyReviewPermissionHandler {
    fn handle_permission<'a>(
        &'a self,
        request: &'a PermissionRequest,
    ) -> coranto_acp::BoxFuture<'a, AcpPermissionDecision> {
        Box::pin(async move { self.decide(request).await })
    }
}

fn has_disallowed_shell_char(text: &str) -> bool {
    text.chars().any(|c| {
        c.is_control()
            || matches!(
                c,
                '\'' | '"'
                    | '\\'
                    | '$'
                    | '`'
                    | '<'
                    | '>'
                    | '('
                    | ')'
                    | '{'
                    | '}'
                    | '*'
                    | '?'
                    | '['
                    | ']'
                    | '~'
            )
    })
}

fn is_forbidden_review_argv(args: &[String], base_dir: &Path, worktree_root: &Path) -> bool {
    if args.is_empty() {
        return true;
    }
    if args.iter().any(|tok| {
        tok.is_empty() || has_disallowed_shell_char(tok) || tok.contains([';', '&', '|'])
    }) {
        return true;
    }
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    !is_allowed_read_only_tokens(&refs, base_dir, worktree_root)
}

fn is_forbidden_review_command(cmd: &str, base_dir: &Path, worktree_root: &Path) -> bool {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return true;
    }

    // Fail-closed: reject control characters and ALL shell quoting, escaping,
    // substitution, redirection, glob, and subshell metacharacters so quoting
    // tricks like `git 'push'`, `'git' push`, or `git p\ush` can never bypass
    // the allowlist.
    if has_disallowed_shell_char(trimmed) {
        return true;
    }

    let Some(segments) = split_command_segments(trimmed) else {
        return true;
    };

    // Every segment must independently pass the strict read-only allowlist.
    for segment in segments {
        let tokens: Vec<&str> = segment.split_whitespace().collect();
        if !is_allowed_read_only_tokens(&tokens, base_dir, worktree_root) {
            return true;
        }
    }

    false
}

/// Splits a metachar-free command on `;`, `&&`, `||`, `|`, and `&`.
/// Returns `None` if any segment is empty (e.g., trailing `&` or `&&`).
fn split_command_segments(cmd: &str) -> Option<Vec<&str>> {
    let bytes = cmd.as_bytes();
    let mut segments = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;

    while i < bytes.len() {
        let sep_len = match bytes[i] {
            b';' => 1,
            b'&' if i + 1 < bytes.len() && bytes[i + 1] == b'&' => 2,
            b'|' if i + 1 < bytes.len() && bytes[i + 1] == b'|' => 2,
            b'&' | b'|' => 1,
            _ => {
                i += 1;
                continue;
            }
        };
        let seg = cmd[start..i].trim();
        if seg.is_empty() {
            return None;
        }
        segments.push(seg);
        i += sep_len;
        start = i;
    }

    let tail = cmd[start..].trim();
    if tail.is_empty() {
        return None;
    }
    segments.push(tail);
    Some(segments)
}

fn is_allowed_read_only_tokens(tokens: &[&str], base_dir: &Path, worktree_root: &Path) -> bool {
    let Some(&raw_exe) = tokens.first() else {
        return false;
    };

    // Permit only bare executable names (reject path-qualified binaries such
    // as `/tmp/git`, `./git`, or `/usr/lib/git-core/git-send-email`).
    if raw_exe.contains('/') {
        return false;
    }

    match raw_exe {
        "git" => is_allowed_git_segment(&tokens[1..], base_dir, worktree_root),
        "cat" | "head" | "tail" | "wc" | "ls" | "stat" | "file" => {
            is_allowed_viewer_segment(raw_exe, &tokens[1..], base_dir, worktree_root, false)
        }
        "rg" | "grep" => {
            is_allowed_viewer_segment(raw_exe, &tokens[1..], base_dir, worktree_root, true)
        }
        _ => false,
    }
}

fn is_ascii_digits(token: &str) -> bool {
    !token.is_empty() && token.bytes().all(|b| b.is_ascii_digit())
}

fn is_allowed_git_post_flag(token: &str, expect_digits: &mut bool) -> bool {
    if matches!(
        token,
        "--stat"
            | "--short"
            | "--porcelain"
            | "--name-only"
            | "--name-status"
            | "--oneline"
            | "--no-color"
            | "--color=never"
            | "--cached"
            | "--staged"
            | "--ignore-space-change"
            | "--ignore-all-space"
            | "--no-patch"
            | "--raw"
            | "--numstat"
            | "--shortstat"
            | "--summary"
            | "--word-diff"
            | "--abbrev-commit"
            | "--no-merges"
            | "--first-parent"
            | "--reverse"
            | "--graph"
            | "--decorate"
            | "--all"
            | "--line-number"
            | "--fixed-strings"
            | "--ignore-case"
            | "--files-with-matches"
            | "--count"
            | "--heading"
            | "--break"
            | "--show-function"
            | "--untracked-files=all"
            | "--untracked-files=no"
            | "--untracked-files=normal"
            | "--verify"
            | "--abbrev-ref"
            | "--is-inside-work-tree"
            | "--show-toplevel"
            | "-n"
            | "-i"
            | "-v"
            | "-l"
            | "-p"
            | "-q"
            | "-w"
            | "-b"
            | "-s"
            | "-F"
            | "-E"
            | "-I"
            | "-H"
            | "-h"
            | "-W"
    ) {
        return true;
    }

    if matches!(token, "-A" | "-B" | "-C") {
        *expect_digits = true;
        return true;
    }

    // Permit only strictly numeric context/count suffixes (no bundled letters
    // such as `-nOsh` or `-Osh`).
    if let Some(digits) = token
        .strip_prefix("--unified=")
        .or_else(|| token.strip_prefix("--max-count="))
        .or_else(|| token.strip_prefix("--context="))
        .or_else(|| token.strip_prefix("-U"))
        .or_else(|| token.strip_prefix("-n"))
        .or_else(|| token.strip_prefix("-A"))
        .or_else(|| token.strip_prefix("-B"))
        .or_else(|| token.strip_prefix("-C"))
        .or_else(|| token.strip_prefix('-'))
    {
        return is_ascii_digits(digits);
    }

    false
}

fn is_allowed_git_segment(args: &[&str], base_dir: &Path, worktree_root: &Path) -> bool {
    const ALLOWED_SUBCOMMANDS: &[&str] = &[
        "status",
        "diff",
        "show",
        "log",
        "rev-parse",
        "ls-files",
        "blame",
        "grep",
        "merge-base",
        "range-diff",
    ];

    let mut subcommand: Option<&str> = None;
    let mut after_double_dash = false;
    let mut expect_digits = false;

    for &token in args {
        if expect_digits {
            if !is_ascii_digits(token) {
                return false;
            }
            expect_digits = false;
            continue;
        }

        if subcommand.is_none() {
            // Before the subcommand, only `--no-pager` is permitted; reject all
            // other flags (including `-C`, `-c`, `--git-dir`, and `--`).
            if token == "--no-pager" {
                continue;
            }
            if token.starts_with('-') || !ALLOWED_SUBCOMMANDS.contains(&token) {
                return false;
            }
            subcommand = Some(token);
            continue;
        }

        if !after_double_dash && token == "--" {
            after_double_dash = true;
            continue;
        }
        if !after_double_dash && token.starts_with('-') {
            if !is_allowed_git_post_flag(token, &mut expect_digits) {
                return false;
            }
            continue;
        }

        if after_double_dash {
            if !is_path_within_worktree(token, base_dir, worktree_root) {
                return false;
            }
            continue;
        }

        // Reject absolute path operands escaping the worktree or `..` traversal.
        if token.starts_with('/') && !is_path_within_worktree(token, base_dir, worktree_root) {
            return false;
        }
        if Path::new(token)
            .components()
            .any(|c| matches!(c, Component::ParentDir))
        {
            return false;
        }
    }

    subcommand.is_some() && !expect_digits
}

fn is_allowed_viewer_flag(exe: &str, token: &str, expect_digits: &mut bool) -> bool {
    let expects_count_value = matches!(exe, "head" | "tail");
    if expects_count_value && matches!(token, "-n" | "-c") {
        *expect_digits = true;
        return true;
    }

    if matches!(
        token,
        "--line-number"
            | "--fixed-strings"
            | "--ignore-case"
            | "--files-with-matches"
            | "--count"
            | "--color=never"
            | "--no-heading"
            | "-n"
            | "-l"
            | "-c"
            | "-w"
            | "-a"
            | "-i"
            | "-v"
            | "-F"
            | "-E"
            | "-H"
            | "-q"
            | "-s"
    ) {
        return true;
    }

    if expects_count_value {
        if let Some(digits) = token
            .strip_prefix("-n")
            .or_else(|| token.strip_prefix("-c"))
            .or_else(|| token.strip_prefix('-'))
        {
            return is_ascii_digits(digits);
        }
    }

    false
}

fn is_allowed_viewer_segment(
    exe: &str,
    args: &[&str],
    base_dir: &Path,
    worktree_root: &Path,
    is_search: bool,
) -> bool {
    let mut after_double_dash = false;
    let mut saw_pattern = !is_search;
    let mut expect_digits = false;

    for &token in args {
        if expect_digits {
            if !is_ascii_digits(token) {
                return false;
            }
            expect_digits = false;
            continue;
        }
        if !after_double_dash && token == "--" {
            after_double_dash = true;
            continue;
        }
        if !after_double_dash && token.starts_with('-') {
            if !is_allowed_viewer_flag(exe, token, &mut expect_digits) {
                return false;
            }
            continue;
        }
        if !saw_pattern {
            saw_pattern = true;
            // Disallow absolute paths or parent traversal even in the pattern slot.
            if token.starts_with('/')
                || Path::new(token)
                    .components()
                    .any(|c| matches!(c, Component::ParentDir))
            {
                return false;
            }
            continue;
        }
        if !is_path_within_worktree(token, base_dir, worktree_root) {
            return false;
        }
    }

    !expect_digits
}

fn is_path_within_worktree(raw_path: &str, base_dir: &Path, worktree: &Path) -> bool {
    let p = Path::new(raw_path);
    if raw_path.is_empty() || raw_path.contains('\0') {
        return false;
    }
    if p.components().any(|c| matches!(c, Component::ParentDir)) {
        return false;
    }
    let Ok(policy) = WorktreePolicy::new(worktree) else {
        return false;
    };
    let base = if base_dir == worktree {
        policy.worktree_root()
    } else {
        base_dir
    };
    policy.resolve_read_only(base, p).is_ok()
}

/// Owned RAII guard moved into `SandboxedCommand::guard` so the prepared
/// sandbox (RO mask file) and its isolated temp directory remain alive until
/// after the ACP child process group has been terminated and reaped.
struct SandboxLifetimeGuard {
    _prepared: PreparedSandbox,
    _temp_dir: Arc<TempDir>,
}

/// Bridges `coranto-sandbox` (Seatbelt, `bwrap` or Landlock) into `coranto-acp::SandboxWrapper`
/// while moving the allocated temp directory and RO credential mask file into
/// `SandboxedCommand::guard` so they stay alive until the child process group is reaped.
pub(crate) struct CorantoSandboxWrapper {
    config: SandboxConfig,
    wt_root: PathBuf,
    temp_dir: Arc<TempDir>,
    canon_temp: PathBuf,
    backend: AcpSandboxBackend,
    probe: SandboxProbe,
    read_only_worktree: bool,
    writable_worktree: Option<PathBuf>,
}

fn tmp_program_parent_ro_bind(program: &OsStr, worktree: &Path) -> Option<PathBuf> {
    let path = Path::new(program);
    if !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir)) {
        return None;
    }
    let parent = path.parent()?;
    let tmp_root = Path::new("/tmp");
    if !tmp_root.is_dir() {
        return None;
    }
    let canon_tmp = std::fs::canonicalize(tmp_root).ok()?;
    let canon_parent = std::fs::canonicalize(parent).ok()?;
    if !canon_parent.is_dir()
        || !canon_parent.starts_with(&canon_tmp)
        || canon_parent == canon_tmp
        || canon_parent.starts_with(worktree)
        || worktree.starts_with(&canon_parent)
    {
        return None;
    }
    Some(canon_parent)
}

impl CorantoSandboxWrapper {
    pub(crate) fn runtime_dir(&self) -> Arc<TempDir> {
        self.temp_dir.clone()
    }

    pub(crate) async fn try_new_async(
        config: SandboxConfig,
        wt_root: PathBuf,
    ) -> Result<Self, EnsembleProviderError> {
        Self::try_new_with_mode(config, wt_root, true, None).await
    }

    pub(crate) async fn try_new_with_mode(
        config: SandboxConfig,
        wt_root: PathBuf,
        read_only_worktree: bool,
        writable_worktree: Option<PathBuf>,
    ) -> Result<Self, EnsembleProviderError> {
        let probe_cfg = config.clone();
        let probe = tokio::task::spawn_blocking(move || probe_sandbox_cached(&probe_cfg))
            .await
            .map_err(|err| {
                EnsembleProviderError::Unavailable(format!("sandbox probe task failed: {err}"))
            })?;
        let backend = match probe.diagnostics.backend {
            SandboxBackendKind::Seatbelt => AcpSandboxBackend::Seatbelt,
            SandboxBackendKind::Bwrap => AcpSandboxBackend::Bubblewrap,
            SandboxBackendKind::Landlock => AcpSandboxBackend::Landlock,
            SandboxBackendKind::Unavailable => {
                let reason = probe
                    .diagnostics
                    .unavailable_reason
                    .unwrap_or_else(|| "no supported OS sandbox is available".to_owned());
                return Err(EnsembleProviderError::Unavailable(format!(
                    "sandbox unavailable: {reason}"
                )));
            }
        };
        let temp_dir = tempfile::Builder::new()
            .prefix("coranto-acp-")
            .tempdir()
            .map_err(|err| {
                EnsembleProviderError::Unavailable(format!(
                    "failed to allocate isolated sandbox temp dir: {err}"
                ))
            })?;
        let canon_temp = std::fs::canonicalize(temp_dir.path())
            .unwrap_or_else(|_| temp_dir.path().to_path_buf());
        let canon_wt = if read_only_worktree {
            None
        } else {
            writable_worktree.map(|wt| std::fs::canonicalize(&wt).unwrap_or(wt))
        };
        Ok(Self {
            config,
            wt_root,
            temp_dir: Arc::new(temp_dir),
            canon_temp,
            backend,
            probe,
            read_only_worktree,
            writable_worktree: canon_wt,
        })
    }
}

impl SandboxWrapper for CorantoSandboxWrapper {
    fn proof(&self) -> SandboxProof {
        let mut writable_roots = Vec::with_capacity(2);
        if let Some(ref wt) = self.writable_worktree {
            writable_roots.push(wt.clone());
        }
        writable_roots.push(self.canon_temp.clone());
        SandboxProof {
            backend: self.backend,
            writable_roots,
            credentials_stripped: true,
        }
    }

    fn wrap(
        &self,
        program: &OsStr,
        args: &[OsString],
        worktree: &Path,
    ) -> Result<SandboxedCommand, AcpError> {
        let temp_dir = Arc::clone(&self.temp_dir);
        let mut spec = SandboxSpec::new(self.config.clone(), &self.wt_root, worktree)
            .with_probe(self.probe.clone())
            .read_only_worktree(self.read_only_worktree)
            .temp_dir(temp_dir.path())
            .cwd(worktree);
        if self.backend == AcpSandboxBackend::Bubblewrap {
            if let Some(ro_bin_dir) = tmp_program_parent_ro_bind(program, worktree) {
                spec = spec.ro_bind(ro_bin_dir);
            }
        }
        let prepared = spec
            .prepare(program.to_os_string(), args.iter().cloned())
            .map_err(|err| AcpError::ExecutionGateBlocked {
                missing: vec!["sandbox_wrapper".to_owned()],
                reason: err.to_string(),
            })?;

        let mut extra_env_remove: Vec<OsString> = prepared
            .stripped_env_keys
            .iter()
            .map(OsString::from)
            .collect();
        for key in &prepared.cli_spec.env_remove {
            if !extra_env_remove.iter().any(|k| k == key) {
                extra_env_remove.push(key.clone());
            }
        }
        let mut extra_env_set: Vec<(OsString, OsString)> = prepared
            .cli_spec
            .env_set
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        #[cfg(unix)]
        if Path::new(program).file_name() == Some(OsStr::new("codex-acp")) {
            // App Server needs writable state even for ephemeral threads. Only reference
            // the existing read-only login and settings, never copy credential contents.
            let home = std::env::var_os("CODEX_HOME")
                .map(PathBuf::from)
                .or_else(|| self.config.home_dir.as_ref().map(|h| h.join(".codex")));
            let runtime = self.canon_temp.join("codex");
            std::fs::create_dir(&runtime)?;
            if let Some(home) = home.filter(|dir| dir.is_absolute()) {
                for name in ["auth.json", "config.toml"] {
                    let source = home.join(name);
                    if source.is_file() {
                        std::os::unix::fs::symlink(source, runtime.join(name))?;
                    }
                }
            }
            extra_env_set.push(("CODEX_HOME".into(), runtime.clone().into_os_string()));
            extra_env_set.push(("CODEX_SQLITE_HOME".into(), runtime.into_os_string()));
        }
        if Path::new(program).file_name() == Some(OsStr::new("omp")) {
            // ACP uses SessionManager.list(cwd) under getAgentDir(), unlike the interactive CLI.
            let runtime = self.canon_temp.join("omp");
            std::fs::create_dir(&runtime)?;
            // Keep sessions and caches private while the sandbox exposes the
            // user's model definitions and selection as read-only inputs.
            #[cfg(unix)]
            if let Some(home) = std::env::var_os("PI_CODING_AGENT_DIR")
                .map(PathBuf::from)
                .or_else(|| self.config.home_dir.as_ref().map(|h| h.join(".omp/agent")))
                .filter(|p| p.is_absolute())
            {
                for name in ["config.yml", "models.yml"] {
                    let source = home.join(name);
                    if source.is_file() {
                        std::os::unix::fs::symlink(source, runtime.join(name))?;
                    }
                }
            }
            extra_env_set.push((
                "PI_CODING_AGENT_DIR".into(),
                runtime.clone().into_os_string(),
            ));
            extra_env_set.push((
                "PI_CODING_AGENT_SESSION_DIR".into(),
                runtime.join("sessions").into_os_string(),
            ));
        }
        let command = SandboxedCommand {
            program: prepared.cli_spec.program.clone(),
            args: prepared.cli_spec.args.clone(),
            extra_env_remove,
            env_clear: prepared.cli_spec.env_clear,
            extra_env_set,
            guard: Some(Box::new(SandboxLifetimeGuard {
                _prepared: prepared,
                _temp_dir: temp_dir,
            })),
        };
        Ok(command)
    }
}

/// Production `EnsembleProvider` backed by the shared `coranto-acp` `AcpClient`
/// and `coranto-sandbox` write confinement over an item's ready detached worktree.
pub struct AcpEnsembleProvider {
    driver: Arc<dyn ProviderDriver>,
    db: Database,
    worktree_root: PathBuf,
    worktree_leases: ActiveWorktreeLeases,
    sandbox_config: SandboxConfig,
    client_config: AcpClientConfig,
    mcp_bridge: Option<McpBridgeConfig>,
    ensemble_mcp: Option<Arc<EnsembleMcpRegistry>>,
}

impl AcpEnsembleProvider {
    pub fn new(
        driver: Arc<dyn ProviderDriver>,
        db: Database,
        worktree_root: PathBuf,
        worktree_leases: ActiveWorktreeLeases,
        sandbox_config: SandboxConfig,
    ) -> Self {
        let client_config = AcpClientConfig {
            prompt_timeout: Some(DEFAULT_ACP_PROMPT_TIMEOUT),
            ..AcpClientConfig::default()
        };
        Self {
            driver,
            db,
            worktree_root,
            worktree_leases,
            sandbox_config,
            client_config,
            mcp_bridge: None,
            ensemble_mcp: None,
        }
    }

    pub fn with_mcp_bridge(
        mut self,
        mcp_bridge: Option<McpBridgeConfig>,
        ensemble_mcp: Arc<EnsembleMcpRegistry>,
    ) -> Self {
        self.mcp_bridge = mcp_bridge;
        self.ensemble_mcp = Some(ensemble_mcp);
        self
    }

    pub fn with_client_config(mut self, client_config: AcpClientConfig) -> Self {
        self.client_config = client_config;
        self
    }

    #[cfg(test)]
    pub(crate) fn sandbox_config(&self) -> &SandboxConfig {
        &self.sandbox_config
    }

    async fn run_live(
        &self,
        request: &EnsembleReviewRequest,
    ) -> Result<Vec<RawEnsembleFinding>, EnsembleProviderError> {
        if self.driver.kind() == ProviderKind::GenericAcp
            && self.driver.acp_executable().trim().is_empty()
        {
            return Err(EnsembleProviderError::Unavailable(
                "generic_acp executable is not configured; set --generic-acp-bin <path> or CORANTO_GENERIC_ACP_BIN".to_owned(),
            ));
        }

        let wt_record = self
            .db
            .get_worktree_by_item(&request.item_id)
            .await
            .map_err(|err| {
                EnsembleProviderError::ExecutionFailed(format!(
                    "failed to query worktree for item `{}`: {err}",
                    request.item_id
                ))
            })?
            .ok_or_else(|| {
                EnsembleProviderError::Unavailable(format!(
                    "item `{}` has no ready isolated worktree; prepare a worktree before running ensemble review",
                    request.item_id
                ))
            })?;

        if wt_record.status != WorktreeStatus::Ready {
            return Err(EnsembleProviderError::Unavailable(format!(
                "worktree for item `{}` is `{}` (expected `ready`)",
                request.item_id, wt_record.status
            )));
        }

        let wt_isolation =
            WorktreeIsolation::new(&self.worktree_root, &wt_record.path).map_err(|err| {
                EnsembleProviderError::Unavailable(format!("worktree isolation failed: {err}"))
            })?;
        // Hold a shared worktree lease for the full live ACP review so concurrent
        // worktree deletion or re-prepare cannot swap or remove the tree underneath.
        let wt_lease = self
            .worktree_leases
            .acquire(&wt_record.id, wt_isolation.worktree_path())
            .map_err(|err| {
                EnsembleProviderError::Unavailable(format!("worktree is busy: {err}"))
            })?;

        // Re-fetch and validate worktree status and applied revision under the held
        // lease to eliminate TOCTOU mismatches across both ML revisions and PR SHAs.
        let refreshed_wt = self
            .db
            .get_worktree_by_item(&request.item_id)
            .await
            .map_err(|err| {
                EnsembleProviderError::ExecutionFailed(format!(
                    "failed to re-query worktree for item `{}`: {err}",
                    request.item_id
                ))
            })?
            .ok_or_else(|| {
                EnsembleProviderError::Unavailable(format!(
                    "item `{}` has no ready isolated worktree; prepare a worktree before running ensemble review",
                    request.item_id
                ))
            })?;
        if refreshed_wt.id != wt_record.id || refreshed_wt.path != wt_record.path {
            return Err(EnsembleProviderError::Unavailable(format!(
                "worktree for item `{}` changed while acquiring review lease; retry",
                request.item_id
            )));
        }
        if refreshed_wt.status != WorktreeStatus::Ready {
            return Err(EnsembleProviderError::Unavailable(format!(
                "worktree for item `{}` is `{}` (expected `ready`)",
                request.item_id, refreshed_wt.status
            )));
        }
        let applied_rev = refreshed_wt.applied_revision.trim();
        let requested_rev = request.revision.trim();
        if applied_rev.is_empty() || applied_rev != requested_rev {
            let applied_display = if applied_rev.is_empty() {
                "<unset>"
            } else {
                applied_rev
            };
            return Err(EnsembleProviderError::Unavailable(format!(
                "worktree for item `{}` has applied_revision `{applied_display}` (expected `{requested_rev}`); re-prepare worktree for the target revision",
                request.item_id
            )));
        }

        let cli_runner = CliRunner::new();
        let path_env = resolve_effective_path(&cli_runner, DEFAULT_DISCOVERY_TIMEOUT).await;
        let resolved_bin = resolve_provider_executable(self.driver.acp_executable(), &path_env)
            .ok_or_else(|| {
                if self.driver.kind() == ProviderKind::GenericAcp {
                    EnsembleProviderError::Unavailable(format!(
                        "configured generic_acp executable `{}` was not found or is not executable; check --generic-acp-bin or CORANTO_GENERIC_ACP_BIN",
                        self.driver.acp_executable()
                    ))
                } else {
                    EnsembleProviderError::Unavailable(format!(
                        "provider executable `{}` is not installed on PATH",
                        self.driver.acp_executable()
                    ))
                }
            })?;
        let sandbox_wrapper = Arc::new(
            CorantoSandboxWrapper::try_new_async(
                self.sandbox_config.clone(),
                wt_isolation.worktree_root().to_path_buf(),
            )
            .await?,
        );
        let permission_hook = PermissionPolicyHook::new(
            "ensemble_read_only",
            Arc::new(ReadOnlyReviewPermissionHandler::with_audit(
                wt_isolation.worktree_path(),
                self.db.clone(),
                self.driver.kind().as_str().to_owned(),
                Some(request.item_id.clone()),
            )),
        );
        let gate = LiveExecutionGate::new()
            .with_worktree(wt_isolation.clone())
            .with_sandbox(Arc::clone(&sandbox_wrapper) as Arc<dyn SandboxWrapper>)
            .with_permission_policy(permission_hook);

        let launch_req = ProviderLaunchRequest::new(wt_isolation.worktree_path())
            .with_permission_mode(PermissionMode::ReadOnly)
            .with_executable_override(resolved_bin);

        let mut client = AcpClient::spawn_provider(
            self.driver.as_ref(),
            &launch_req,
            &gate,
            self.client_config.clone(),
        )
        .await
        .map_err(|err| EnsembleProviderError::Unavailable(err.to_string()))?;

        // Bind the worktree lease to the ACP process lifecycle so cancellation
        // or timeout keeps the lease alive until after the child process group
        // is terminated and fully reaped.
        client.attach_lifetime_guard(Box::new(wt_lease));
        // Drop the wrapper's Arc<TempDir> ref so AcpProcessGuard is the sole
        // owner of both the prepared sandbox (RO mask file) and its temp dir.
        drop(sandbox_wrapper);

        let (mcp_servers, mcp_guard) = match (&self.mcp_bridge, &self.ensemble_mcp) {
            (Some(cfg), Some(registry)) => {
                let (token, guard) = registry.register_session(
                    &request.run_id,
                    &request.item_id,
                    &request.revision,
                    self.driver.kind(),
                    wt_isolation.worktree_path().to_path_buf(),
                )?;
                let spec = McpServerSpec {
                    name: "coranto".to_owned(),
                    command: cfg.command.clone(),
                    args: cfg.args.clone(),
                    env: vec![
                        McpEnvVar::new("CORANTO_MCP_URL", cfg.mcp_url.clone()),
                        McpEnvVar::new("CORANTO_MCP_TOKEN", token),
                    ],
                };
                (vec![spec], Some(guard))
            }
            _ => (Vec::new(), None),
        };

        let preferences = crate::providers::load(&self.sandbox_config)
            .await
            .map_err(|_| {
                EnsembleProviderError::Unavailable("Cannot read provider preferences".into())
            })?;
        let session_result = execute_review_session_with_mcp(
            &mut client,
            self.driver.kind(),
            wt_isolation.worktree_path(),
            request,
            mcp_servers,
            mcp_guard,
            preferences.models.get(&self.driver.kind()),
        )
        .await;
        client.shutdown().await;
        session_result
    }
}

impl EnsembleProvider for AcpEnsembleProvider {
    fn name(&self) -> &str {
        self.driver.kind().as_str()
    }

    fn review<'a>(
        &'a self,
        request: &'a EnsembleReviewRequest,
    ) -> BoxFuture<'a, Result<Vec<RawEnsembleFinding>, EnsembleProviderError>> {
        Box::pin(self.run_live(request))
    }
}

/// Builds the default production `AcpEnsembleProvider` set for all canonical
/// provider kinds (`codex`, `omp`, `agy`, `generic_acp`).
pub fn default_acp_ensemble_providers(
    db: Database,
    worktree_root: PathBuf,
    worktree_leases: ActiveWorktreeLeases,
    sandbox_config: SandboxConfig,
    generic_acp_bin: Option<PathBuf>,
    mcp_bridge: Option<McpBridgeConfig>,
    ensemble_mcp: Arc<EnsembleMcpRegistry>,
) -> Vec<Arc<dyn EnsembleProvider>> {
    build_default_acp_providers(
        db,
        worktree_root,
        worktree_leases,
        sandbox_config,
        generic_acp_bin,
        mcp_bridge,
        ensemble_mcp,
    )
    .into_iter()
    .map(|provider| provider as Arc<dyn EnsembleProvider>)
    .collect()
}

pub(crate) fn build_default_acp_providers(
    db: Database,
    worktree_root: PathBuf,
    worktree_leases: ActiveWorktreeLeases,
    sandbox_config: SandboxConfig,
    generic_acp_bin: Option<PathBuf>,
    mcp_bridge: Option<McpBridgeConfig>,
    ensemble_mcp: Arc<EnsembleMcpRegistry>,
) -> Vec<Arc<AcpEnsembleProvider>> {
    let mut providers: Vec<Arc<AcpEnsembleProvider>> = default_drivers()
        .into_iter()
        .map(|driver| {
            Arc::new(
                AcpEnsembleProvider::new(
                    driver,
                    db.clone(),
                    worktree_root.clone(),
                    worktree_leases.clone(),
                    sandbox_config.clone(),
                )
                .with_mcp_bridge(mcp_bridge.clone(), Arc::clone(&ensemble_mcp)),
            )
        })
        .collect();

    // Register `generic_acp` without hardcoding a phantom binary name; when
    // unconfigured, `run_live` fails closed with actionable configuration guidance.
    let generic_executable = generic_acp_bin
        .map(|p| p.to_string_lossy().trim().to_owned())
        .unwrap_or_default();
    let generic_driver = Arc::new(GenericAcpDriver::new("Generic ACP", generic_executable));
    providers.push(Arc::new(
        AcpEnsembleProvider::new(
            generic_driver,
            db,
            worktree_root,
            worktree_leases,
            sandbox_config,
        )
        .with_mcp_bridge(mcp_bridge, ensemble_mcp),
    ));
    providers
}

/// Runs a single structured code-review prompt over an established [`AcpClient`]
/// (live sandboxed process or `MockAcpTransport`) and parses structured JSON
/// findings into [`RawEnsembleFinding`].
pub async fn execute_review_session(
    client: &mut AcpClient,
    provider_kind: ProviderKind,
    cwd: &Path,
    request: &EnsembleReviewRequest,
) -> Result<Vec<RawEnsembleFinding>, EnsembleProviderError> {
    execute_review_session_with_mcp(client, provider_kind, cwd, request, Vec::new(), None, None)
        .await
}

/// Runs a single Ensemble review session with optional Coranto MCP stdio bridge
/// mounting. If the provider emits validated findings through MCP
/// (`emit_ensemble_finding`), those findings are returned directly even when the
/// final response text contains explanatory prose; otherwise falls back to
/// structured JSON extraction from the response text.
pub async fn execute_review_session_with_mcp(
    client: &mut AcpClient,
    provider_kind: ProviderKind,
    cwd: &Path,
    request: &EnsembleReviewRequest,
    mcp_servers: Vec<McpServerSpec>,
    mcp_guard: Option<EnsembleMcpSessionGuard>,
    selection: Option<&coranto_core::AgentModelSelection>,
) -> Result<Vec<RawEnsembleFinding>, EnsembleProviderError> {
    let has_mcp = !mcp_servers.is_empty();
    let mut event_rx = client.take_event_receiver();
    let collector = tokio::spawn(async move {
        let mut text = String::new();
        if let Some(ref mut rx) = event_rx {
            while let Some(ev) = rx.recv().await {
                if let AcpSessionEvent::TextChunk {
                    text: chunk,
                    is_thought: false,
                    ..
                } = ev
                {
                    text.push_str(&chunk);
                }
            }
        }
        text
    });

    client
        .initialize("corantod-ensemble", env!("CARGO_PKG_VERSION"))
        .await
        .map_err(|err| {
            EnsembleProviderError::ExecutionFailed(format!("initialize failed: {err}"))
        })?;

    let session = client
        .session_new(SessionNewParams {
            cwd: cwd.display().to_string(),
            mcp_servers,
            model: None,
        })
        .await
        .map_err(|err| {
            EnsembleProviderError::ExecutionFailed(format!("session/new failed: {err}"))
        })?;

    if let Some(choice) = selection {
        client
            .configure_model(&session.session_id, choice)
            .await
            .map_err(|e| EnsembleProviderError::ExecutionFailed(e.to_string()))?;
    }
    let prompt = build_review_prompt_with_mcp(request, has_mcp);
    client
        .session_prompt(SessionPromptParams::text(session.session_id, prompt))
        .await
        .map_err(|err| {
            EnsembleProviderError::ExecutionFailed(format!("session/prompt failed: {err}"))
        })?;

    client.shutdown().await;
    let collected = collector.await.unwrap_or_default();

    let mcp_findings = mcp_guard
        .map(EnsembleMcpSessionGuard::finish)
        .unwrap_or_default();
    if !mcp_findings.is_empty() {
        return Ok(mcp_findings);
    }

    parse_findings_from_response(provider_kind.as_str(), &collected)
}

pub fn build_review_prompt(request: &EnsembleReviewRequest) -> String {
    build_review_prompt_with_mcp(request, false)
}

pub fn build_review_prompt_with_mcp(request: &EnsembleReviewRequest, mcp_enabled: bool) -> String {
    let bounded = prepare_bounded_ensemble_diff(&request.diff_text, MAX_DIFF_PROMPT_BYTES);
    let disclosure_block = bounded
        .prompt_disclosure()
        .map(|d| format!("{d}\n\n"))
        .unwrap_or_default();
    let mcp_note = if mcp_enabled {
        "Prefer calling the Coranto MCP tool `emit_ensemble_finding` for each structured finding \
         (setting `item_id`, `revision`, `provider`, `file_path`, `hunk_index`, `start_line`, `end_line`, \
         `category`, `severity`, `stance`, `title`, `rationale`, and optional evidence fields). \
         If you do not call `emit_ensemble_finding`, respond with a JSON object:\n"
    } else {
        "Respond ONLY with a JSON object of the form:\n"
    };

    format!(
        "Perform a strict read-only code review of item `{item_id}` revision `{revision}`.\n\
Do not modify files, do not run git commit/push/send-email, and do not write Signed-off-by or Tested-by.\n\
{disclosure_block}\
{mcp_note}\
{{\"findings\":[{{\"id\":\"f-1\",\"file_path\":\"path/to/file.c\",\"hunk_index\":0,\"start_line\":1,\"end_line\":1,\"category\":\"correctness\",\"severity\":\"high\",\"stance\":\"defect\",\"title\":\"short title\",\"rationale\":\"grounded explanation\",\"evidence_snippet\":null,\"evidence_symbol\":null,\"suggested_patch\":null}}]}}\n\
Allowed `stance` values: `defect`, `intentional`, `safe`, `needs_human_verification`, `style_suggestion`.\n\
If there are no findings, respond with {{\"findings\":[]}}.\n\n\
Diff:\n```diff\n{included_diff}\n```",
        item_id = request.item_id,
        revision = request.revision,
        included_diff = bounded.included_diff,
    )
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum StructuredFindingsEnvelope {
    Wrapped { findings: Vec<JsonEnsembleFinding> },
    Array(Vec<JsonEnsembleFinding>),
}

#[derive(Debug, Deserialize)]
struct JsonEnsembleFinding {
    id: String,
    file_path: String,
    #[serde(default)]
    hunk_index: u32,
    start_line: u32,
    #[serde(default)]
    end_line: Option<u32>,
    #[serde(default = "default_category")]
    category: String,
    #[serde(default = "default_severity")]
    severity: String,
    #[serde(default = "default_stance")]
    stance: EnsembleStance,
    title: String,
    rationale: String,
    #[serde(default)]
    evidence_snippet: Option<String>,
    #[serde(default)]
    evidence_symbol: Option<String>,
    #[serde(default)]
    suggested_patch: Option<String>,
}

fn default_category() -> String {
    "correctness".to_owned()
}

fn default_severity() -> String {
    "medium".to_owned()
}

fn default_stance() -> EnsembleStance {
    EnsembleStance::Defect
}

/// Parses structured JSON findings emitted by an ACP provider.
///
/// Accepts raw JSON, a Markdown code fence anywhere inside explanatory prose,
/// or a balanced JSON object/array embedded alongside prose.
pub fn parse_findings_from_response(
    provider_name: &str,
    raw_text: &str,
) -> Result<Vec<RawEnsembleFinding>, EnsembleProviderError> {
    let parsed = extract_findings_envelope(raw_text).map_err(|err| {
        EnsembleProviderError::InvalidOutput(format!(
            "provider `{provider_name}` returned non-JSON findings output: {err}"
        ))
    })?;

    let items = match parsed {
        StructuredFindingsEnvelope::Wrapped { findings } => findings,
        StructuredFindingsEnvelope::Array(findings) => findings,
    };

    let mut validated = Vec::with_capacity(items.len());
    for f in items {
        let mut raw = RawEnsembleFinding {
            id: f.id,
            provider: provider_name.to_owned(),
            file_path: f.file_path,
            hunk_index: f.hunk_index,
            start_line: f.start_line,
            end_line: f.end_line.unwrap_or(f.start_line),
            category: f.category,
            severity: f.severity,
            stance: f.stance,
            title: f.title,
            rationale: f.rationale,
            evidence_snippet: f.evidence_snippet,
            evidence_symbol: f.evidence_symbol,
            suggested_patch: f.suggested_patch,
        };
        raw.file_path = validate_raw_finding(&raw)?;
        validated.push(raw);
    }
    Ok(validated)
}

fn extract_findings_envelope(raw: &str) -> Result<StructuredFindingsEnvelope, serde_json::Error> {
    let trimmed = raw.trim();
    // 1. Direct parse for pure JSON payloads.
    if let Ok(parsed) = serde_json::from_str::<StructuredFindingsEnvelope>(trimmed) {
        return Ok(parsed);
    }

    // 2. Scan Markdown fenced code blocks anywhere in the response (preferring last valid).
    let mut last_fenced: Option<StructuredFindingsEnvelope> = None;
    let mut search = trimmed;
    while let Some(open_idx) = search.find("```") {
        let after_open = &search[open_idx + 3..];
        let Some(nl_idx) = after_open.find('\n') else {
            break;
        };
        let lang = after_open[..nl_idx].trim();
        let body_start = &after_open[nl_idx + 1..];
        let Some(close_idx) = body_start.find("```") else {
            break;
        };
        if lang.is_empty() || lang.eq_ignore_ascii_case("json") {
            let block = body_start[..close_idx].trim();
            if let Ok(parsed) = serde_json::from_str::<StructuredFindingsEnvelope>(block) {
                last_fenced = Some(parsed);
            }
        }
        search = &body_start[close_idx + 3..];
    }
    if let Some(parsed) = last_fenced {
        return Ok(parsed);
    }

    // 3. Scan balanced JSON object/array slices embedded inside explanatory prose.
    let mut last_embedded: Option<StructuredFindingsEnvelope> = None;
    for candidate in scan_balanced_json_slices(trimmed) {
        if let Ok(parsed) = serde_json::from_str::<StructuredFindingsEnvelope>(candidate) {
            last_embedded = Some(parsed);
        }
    }
    if let Some(parsed) = last_embedded {
        return Ok(parsed);
    }

    serde_json::from_str::<StructuredFindingsEnvelope>(trimmed)
}

fn scan_balanced_json_slices(input: &str) -> Vec<&str> {
    let mut slices = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let open = bytes[i];
        if open != b'{' && open != b'[' {
            i += 1;
            continue;
        }
        let close = if open == b'{' { b'}' } else { b']' };
        let mut depth = 0usize;
        let mut in_string = false;
        let mut escaped = false;
        let mut j = i;
        while j < bytes.len() {
            let b = bytes[j];
            if in_string {
                if escaped {
                    escaped = false;
                } else if b == b'\\' {
                    escaped = true;
                } else if b == b'"' {
                    in_string = false;
                }
            } else if b == b'"' {
                in_string = true;
            } else if b == open {
                depth += 1;
            } else if b == close {
                depth -= 1;
                if depth == 0 {
                    slices.push(&input[i..=j]);
                    i = j + 1;
                    break;
                }
            }
            j += 1;
        }
        if depth != 0 {
            i += 1;
        }
    }
    slices
}

#[cfg(test)]
mod tests {
    use super::*;
    use coranto_acp::{MockAcpTransport, MockPromptStep};

    #[tokio::test]
    async fn execute_review_session_parses_structured_findings_from_mock_acp() {
        let json_output = r#"```json
{"findings":[{"id":"f-1","file_path":"mm/tlb.c","hunk_index":0,"start_line":42,"end_line":43,"category":"correctness","severity":"high","stance":"defect","title":"Unsigned underflow","rationale":"end <= start underflows before PAGE_SHIFT","evidence_snippet":"nr_pages = (end - start) >> PAGE_SHIFT;"}]}
```"#;
        let transport = MockAcpTransport::new("sess-ens-1").with_steps(vec![
            MockPromptStep::TextChunk {
                text: "analyzing diff...".to_owned(),
                is_thought: true,
            },
            MockPromptStep::TextChunk {
                text: json_output.to_owned(),
                is_thought: false,
            },
        ]);
        let (mut client, _handle) = AcpClient::from_mock(
            transport,
            Arc::new(ReadOnlyReviewPermissionHandler::new("/tmp/wt")),
            AcpClientConfig::default(),
        );
        let req = EnsembleReviewRequest {
            run_id: "ens-1".to_owned(),
            item_id: "item-1".to_owned(),
            revision: "v2".to_owned(),
            diff_text: "+ unsigned long nr_pages = (end - start) >> PAGE_SHIFT;".to_owned(),
        };

        let findings =
            execute_review_session(&mut client, ProviderKind::Codex, Path::new("/tmp/wt"), &req)
                .await
                .expect("structured findings parsed");
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].provider, "codex");
        assert_eq!(findings[0].file_path, "mm/tlb.c");
        assert_eq!(findings[0].start_line, 42);
        assert_eq!(findings[0].end_line, 43);
        assert_eq!(findings[0].stance, EnsembleStance::Defect);
    }

    #[tokio::test]
    async fn execute_review_session_rejects_non_json_output_cleanly() {
        let transport =
            MockAcpTransport::new("sess-ens-bad").with_steps(vec![MockPromptStep::TextChunk {
                text: "Looks good to me!".to_owned(),
                is_thought: false,
            }]);
        let (mut client, _handle) = AcpClient::from_mock(
            transport,
            Arc::new(ReadOnlyReviewPermissionHandler::new("/tmp/wt")),
            AcpClientConfig::default(),
        );
        let req = EnsembleReviewRequest {
            run_id: "ens-bad".to_owned(),
            item_id: "item-1".to_owned(),
            revision: "v2".to_owned(),
            diff_text: String::new(),
        };

        let err =
            execute_review_session(&mut client, ProviderKind::Omp, Path::new("/tmp/wt"), &req)
                .await
                .expect_err("non-JSON must fail closed");
        assert!(matches!(err, EnsembleProviderError::InvalidOutput(_)));
    }

    #[test]
    fn permission_handler_blocks_mutations_and_path_escapes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let wt_root = dir.path().join("wt");
        let wt_dir = wt_root.join("item-1");
        std::fs::create_dir_all(wt_dir.join("mm")).expect("create wt/mm");
        std::fs::write(wt_dir.join("mm/tlb.c"), "int x;\n").expect("write tlb.c");

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/etc/passwd", wt_dir.join("escape_link"))
                .expect("create escaping symlink");
            std::os::unix::fs::symlink(wt_dir.join("nonexistent_target"), wt_dir.join("dangling"))
                .expect("create dangling symlink");
        }

        let handler = ReadOnlyReviewPermissionHandler::new(&wt_dir);

        std::fs::create_dir_all(wt_dir.join("src")).expect("create wt/src");
        std::fs::write(wt_dir.join("src/lib.rs"), "pub fn ok() {}\n").expect("write lib.rs");

        for cmd in [
            "git grep -nOsh PATTERN -- probe.sh",
            "git grep -iOsh PATTERN",
            "git grep -n --open-files-in-pager=sh PATTERN",
            "git diff -O/etc/passwd",
            "git -cfoo=bar status",
            "git -c core.sshCommand=evil fetch",
            "git -C /tmp push",
            "git grep -S foo",
            "git diff -C",
            "git grep -C foo bar",
            "git grep -A",
            "git 'push' origin main",
            "'git' push origin main",
            "git \"push\" origin main",
            "git p\\ush origin main",
            "git push origin main",
            "git diff --output=.git HEAD",
            "git diff --output .git HEAD",
            "git diff --no-index /etc/passwd /dev/null",
            "git diff --ext-diff HEAD",
            "cat /etc/passwd",
            "cat -nA src/lib.rs",
            "head -n foo src/lib.rs",
            "git status; git push origin main",
            "git status && rm tracked.c",
            "git diff | tee out.txt",
            "sh -c 'git status'",
            "echo $(whoami)",
            "find . -exec rm {} +",
            "sed -i 's/a/b/' mm/tlb.c",
            "python3 -c 'print(1)'",
            "git status &&",
            "/tmp/git status",
            "rg -n --pre=sh foo",
            "rg -f /etc/passwd foo src/lib.rs",
            "rg -ni foo src/lib.rs",
            "grep -e foo /etc/passwd",
        ] {
            let req = PermissionRequest {
                session_id: "sess-1".to_owned(),
                tool_call_id: "tc-bad".to_owned(),
                title: Some("cmd".to_owned()),
                kind: Some("execute".to_owned()),
                command: Some(cmd.to_owned()),
                paths: Vec::new(),
                raw_input: None,
                options: Vec::new(),
            };
            assert!(
                matches!(handler.evaluate(&req), AcpPermissionDecision::Deny { .. }),
                "expected command `{cmd}` to be denied"
            );
        }

        for cmd in [
            "git status",
            "git --no-pager diff --stat",
            "git diff --stat",
            "git status && git diff --stat",
            "git show --stat HEAD",
            "git grep -n foo -- src/lib.rs",
            "git grep -n -C 3 foo -- src/lib.rs",
            "git log -n 5 --oneline",
            "git diff -U3 HEAD",
            "cat -n src/lib.rs",
            "head -n 20 src/lib.rs",
            "rg -n nr_pages mm/tlb.c",
        ] {
            let req = PermissionRequest {
                session_id: "sess-1".to_owned(),
                tool_call_id: "tc-ok".to_owned(),
                title: Some("read".to_owned()),
                kind: Some("read".to_owned()),
                command: Some(cmd.to_owned()),
                paths: Vec::new(),
                raw_input: None,
                options: Vec::new(),
            };
            assert!(
                matches!(
                    handler.evaluate(&req),
                    AcpPermissionDecision::AllowOnce { .. }
                ),
                "expected command `{cmd}` to be allowed"
            );
        }

        let bad_abs = PermissionRequest {
            session_id: "sess-1".to_owned(),
            tool_call_id: "tc-2".to_owned(),
            title: Some("read".to_owned()),
            kind: Some("read".to_owned()),
            command: None,
            paths: vec!["/etc/passwd".to_owned()],
            raw_input: None,
            options: Vec::new(),
        };
        assert!(matches!(
            handler.evaluate(&bad_abs),
            AcpPermissionDecision::Deny { .. }
        ));

        #[cfg(unix)]
        for rel in ["escape_link", "dangling", "../outside"] {
            let req = PermissionRequest {
                session_id: "sess-1".to_owned(),
                tool_call_id: "tc-sym".to_owned(),
                title: Some("read".to_owned()),
                kind: Some("read".to_owned()),
                command: None,
                paths: vec![rel.to_owned()],
                raw_input: None,
                options: Vec::new(),
            };
            assert!(
                matches!(handler.evaluate(&req), AcpPermissionDecision::Deny { .. }),
                "expected relative escape `{rel}` to be denied"
            );
        }

        let safe_read = PermissionRequest {
            session_id: "sess-1".to_owned(),
            tool_call_id: "tc-3".to_owned(),
            title: Some("read".to_owned()),
            kind: Some("read".to_owned()),
            command: Some("git status && git diff --stat".to_owned()),
            paths: vec!["mm/tlb.c".to_owned()],
            raw_input: None,
            options: Vec::new(),
        };
        assert!(matches!(
            handler.evaluate(&safe_read),
            AcpPermissionDecision::AllowOnce { .. }
        ));
    }

    #[tokio::test]
    async fn read_only_handler_denies_write_kinds_checks_raw_input_and_records_audit_log() {
        use coranto_core::{ItemRole, ProtocolKind, TriageState};
        use coranto_db::store::{upsert_item_tx, upsert_repository_tx};
        use coranto_db::{ItemRecord, RepositoryRecord};

        let dir = tempfile::tempdir().expect("tempdir");
        let db = Database::open(&dir.path().join("ens-audit.db"))
            .await
            .expect("open db");
        let mut tx = db.begin().await.expect("begin");
        upsert_repository_tx(
            &mut tx,
            &RepositoryRecord {
                id: "repo-151".to_owned(),
                slug: "repo-151".to_owned(),
                display_name: "Repo 151".to_owned(),
                protocol: ProtocolKind::GithubPr,
                local_git_path: None,
                pinned_slot: None,
                created_at: 100,
                updated_at: 100,
            },
        )
        .await
        .expect("repo");
        upsert_item_tx(
            &mut tx,
            &ItemRecord {
                id: "item-151".to_owned(),
                repo_id: "repo-151".to_owned(),
                protocol: ProtocolKind::GithubPr,
                external_id: "pr:151".to_owned(),
                role: ItemRole::ToReview,
                title: "issue 151".to_owned(),
                author_name: "Alice".to_owned(),
                author_email: None,
                latest_revision: "abc123".to_owned(),
                status: "open".to_owned(),
                triage_state: TriageState::Inbox,
                snooze_until: None,
                created_at: 100,
                updated_at: 100,
            },
        )
        .await
        .expect("item");
        tx.commit().await.expect("commit");
        let wt_dir = dir.path().join("wt");
        std::fs::create_dir_all(wt_dir.join("src")).expect("create src");
        std::fs::write(wt_dir.join("src/lib.rs"), "pub fn ok() {}\n").expect("write lib.rs");

        let handler = ReadOnlyReviewPermissionHandler::with_audit(
            &wt_dir,
            db.clone(),
            "codex".to_owned(),
            Some("item-151".to_owned()),
        );

        // Non-read / write / unknown tool kinds must fail closed even with in-worktree paths.
        for kind in [
            Some("edit"),
            Some("write"),
            Some("delete"),
            Some("apply_patch"),
            Some("move"),
            Some("create"),
            Some("unknown"),
            None,
        ] {
            let req = PermissionRequest {
                session_id: "sess-151".to_owned(),
                tool_call_id: "tc-kind".to_owned(),
                title: Some("mutate".to_owned()),
                kind: kind.map(str::to_owned),
                command: None,
                paths: vec!["src/lib.rs".to_owned()],
                raw_input: Some(serde_json::json!({"file_path": "src/lib.rs", "content": "bad"})),
                options: Vec::new(),
            };
            assert!(
                matches!(
                    handler.handle_permission(&req).await,
                    AcpPermissionDecision::Deny { .. }
                ),
                "expected kind {kind:?} to be denied in read-only ensemble review"
            );
        }

        // Hidden escape, conflict, or command in raw_input must fail closed.
        for (kind, cmd, raw_input) in [
            (
                "read",
                None,
                serde_json::json!({"file_path": "/etc/passwd", "offset": 1}),
            ),
            (
                "read",
                None,
                serde_json::json!({"path": "src/lib.rs", "file_path": "../outside"}),
            ),
            (
                "read",
                None,
                serde_json::json!({"command": "git push origin main"}),
            ),
            (
                "execute",
                Some("git status"),
                serde_json::json!({"command": "git push origin main"}),
            ),
            (
                "execute",
                Some("git status"),
                serde_json::json!({"argv": ["git", "push"]}),
            ),
            (
                "execute",
                None,
                serde_json::json!({"command": "git", "args": ["status"], "cwd": "/etc"}),
            ),
            (
                "execute",
                None,
                serde_json::json!({"command": "git status", "env": {"TOKEN": "super_secret_val"}}),
            ),
        ] {
            let req = PermissionRequest {
                session_id: "sess-151".to_owned(),
                tool_call_id: "tc-raw".to_owned(),
                title: Some("check".to_owned()),
                kind: Some(kind.to_owned()),
                command: cmd.map(str::to_owned),
                paths: Vec::new(),
                raw_input: Some(raw_input.clone()),
                options: Vec::new(),
            };
            assert!(
                matches!(
                    handler.handle_permission(&req).await,
                    AcpPermissionDecision::Deny { .. }
                ),
                "expected raw_input {raw_input} to be denied"
            );
        }

        // Benign read with metadata in raw_input succeeds.
        let ok_read = PermissionRequest {
            session_id: "sess-151".to_owned(),
            tool_call_id: "tc-ok".to_owned(),
            title: Some("read".to_owned()),
            kind: Some("read".to_owned()),
            command: None,
            paths: Vec::new(),
            raw_input: Some(
                serde_json::json!({"file_path": "src/lib.rs", "offset": 1, "limit": 20}),
            ),
            options: Vec::new(),
        };
        assert!(matches!(
            handler.handle_permission(&ok_read).await,
            AcpPermissionDecision::AllowOnce { .. }
        ));

        // All 15 denials must be persisted to audit_log without leaking sensitive raw_input values.
        let rows = db.list_audit_logs().await.expect("list audit logs");
        assert_eq!(rows.len(), 15);
        assert!(rows.iter().all(|r| r.event_type == "permission_denied"));
        assert!(rows
            .iter()
            .all(|r| !r.payload_json.contains("super_secret_val")));
        assert!(rows
            .iter()
            .all(|r| r.item_id.as_deref() == Some("item-151")));

        db.close().await;
    }

    #[test]
    fn parse_findings_from_response_rejects_gate2_trailers_and_bad_paths() {
        let bad_path_json = r#"{"findings":[{"id":"f-1","file_path":"/etc/passwd","start_line":1,"title":"t","rationale":"r"}]}"#;
        assert!(matches!(
            parse_findings_from_response("codex", bad_path_json),
            Err(EnsembleProviderError::InvalidOutput(_))
        ));

        let bad_trailer_json = r#"{"findings":[{"id":"f-2","file_path":"src/lib.rs","start_line":1,"title":"t","rationale":"ok\n> Signed\u200b-off-by: Bot <b@e>"}]}"#;
        assert!(matches!(
            parse_findings_from_response("codex", bad_trailer_json),
            Err(EnsembleProviderError::InvalidOutput(_))
        ));
    }

    #[tokio::test]
    async fn sandbox_wrapper_preserves_env_clear_and_isolation_env_set() {
        let dir = tempfile::tempdir().expect("tempdir");
        let wt_root = dir.path().join("wt");
        let wt_dir = wt_root.join("repo").join("item-1");
        std::fs::create_dir_all(&wt_dir).expect("create wt");

        let config = SandboxConfig::default();
        let wrapper = match CorantoSandboxWrapper::try_new_async(config, wt_root).await {
            Ok(w) => w,
            Err(EnsembleProviderError::Unavailable(_)) => {
                // Host environment has neither bwrap nor Landlock; nothing to wrap here.
                return;
            }
            Err(other) => panic!("unexpected error: {other}"),
        };

        let wrapped = wrapper
            .wrap(OsStr::new("/bin/echo"), &[OsString::from("ok")], &wt_dir)
            .expect("wrap succeeded");
        assert!(wrapped.env_clear, "env_clear must be propagated");
        for required_key in ["HOME", "TMPDIR", "TMP", "TEMP", "GIT_CONFIG_NOSYSTEM"] {
            assert!(
                wrapped
                    .extra_env_set
                    .iter()
                    .any(|(k, _)| k == OsStr::new(required_key)),
                "expected `{required_key}` in extra_env_set"
            );
        }
        assert!(wrapped
            .extra_env_set
            .iter()
            .any(|(k, v)| k == OsStr::new("GIT_CONFIG_NOSYSTEM") && v == OsStr::new("1")));
    }

    #[tokio::test]
    async fn sandbox_wrapper_mounts_worktree_read_only_for_ensemble() {
        let dir = tempfile::tempdir().expect("tempdir");
        let wt_root = dir.path().join("wt");
        let wt_dir = wt_root.join("repo").join("item-ro");
        std::fs::create_dir_all(&wt_dir).expect("create wt");
        let canon_wt = std::fs::canonicalize(&wt_dir).expect("canon wt");

        let config = SandboxConfig::default();
        let wrapper = match CorantoSandboxWrapper::try_new_async(config, wt_root).await {
            Ok(w) => w,
            Err(EnsembleProviderError::Unavailable(_)) => {
                // Host environment has neither bwrap nor Landlock; nothing to wrap here.
                return;
            }
            Err(other) => panic!("unexpected error: {other}"),
        };

        let proof = wrapper.proof();
        assert!(
            !proof.writable_roots.contains(&canon_wt) && !proof.writable_roots.contains(&wt_dir),
            "read-only ensemble proof must not list worktree as writable: {:?}",
            proof.writable_roots
        );
        assert_eq!(proof.writable_roots.len(), 1);

        let wrapped = wrapper
            .wrap(OsStr::new("/bin/echo"), &[OsString::from("ok")], &wt_dir)
            .expect("wrap succeeded");
        match proof.backend {
            AcpSandboxBackend::Bubblewrap => {
                assert!(
                    wrapped.args.windows(3).any(|w| {
                        w[0] == "--ro-bind"
                            && w[1] == canon_wt.as_os_str()
                            && w[2] == canon_wt.as_os_str()
                    }),
                    "bwrap args must mount worktree with --ro-bind: {:?}",
                    wrapped.args
                );
                assert!(
                    !wrapped.args.windows(3).any(|w| {
                        w[0] == "--bind"
                            && w[1] == canon_wt.as_os_str()
                            && w[2] == canon_wt.as_os_str()
                    }),
                    "bwrap args must not mount worktree read-write: {:?}",
                    wrapped.args
                );
            }
            AcpSandboxBackend::Seatbelt => {
                assert_eq!(wrapped.program, "/usr/bin/sandbox-exec");
                assert!(wrapped.args.iter().any(|a| a
                    .to_string_lossy()
                    .contains(r#"(deny file-write* (subpath (param "WT")))"#)));
            }
            AcpSandboxBackend::Landlock => {
                assert!(
                    wrapped.args.iter().any(|a| a == "--ro-worktree"),
                    "landlock args must include --ro-worktree: {:?}",
                    wrapped.args
                );
            }
        }
    }

    #[tokio::test]
    async fn run_live_fails_closed_when_worktree_applied_revision_mismatches() {
        use coranto_acp::CodexDriver;
        use coranto_core::{ItemRole, ProtocolKind, TriageState};
        use coranto_db::store::{upsert_item_tx, upsert_repository_tx};
        use coranto_db::worktree::upsert_worktree_tx;
        use coranto_db::{ItemRecord, RepositoryRecord, WorktreeRecord};

        let dir = tempfile::tempdir().expect("tempdir");
        let db = Database::open(&dir.path().join("coranto.db"))
            .await
            .expect("open db");
        let wt_root = dir.path().join("wt");
        let ml_wt = wt_root.join("linux-mm").join("item-ml");
        let pr_wt = wt_root.join("llvm").join("item-pr");
        std::fs::create_dir_all(&ml_wt).expect("create ml wt");
        std::fs::create_dir_all(&pr_wt).expect("create pr wt");

        let mut tx = db.begin().await.expect("begin");
        upsert_repository_tx(
            &mut tx,
            &RepositoryRecord {
                id: "repo-ml".to_owned(),
                slug: "linux-mm".to_owned(),
                display_name: "Linux MM".to_owned(),
                protocol: ProtocolKind::MailingList,
                local_git_path: None,
                pinned_slot: None,
                created_at: 100,
                updated_at: 100,
            },
        )
        .await
        .expect("repo ml");
        upsert_item_tx(
            &mut tx,
            &ItemRecord {
                id: "item-ml".to_owned(),
                repo_id: "repo-ml".to_owned(),
                protocol: ProtocolKind::MailingList,
                external_id: "ml:1".to_owned(),
                role: ItemRole::ToReview,
                title: "mm: patch".to_owned(),
                author_name: "Alice".to_owned(),
                author_email: None,
                latest_revision: "v2".to_owned(),
                status: "open".to_owned(),
                triage_state: TriageState::Inbox,
                snooze_until: None,
                created_at: 100,
                updated_at: 100,
            },
        )
        .await
        .expect("item ml");
        upsert_worktree_tx(
            &mut tx,
            &WorktreeRecord {
                id: "wt-ml".to_owned(),
                item_id: "item-ml".to_owned(),
                repo_id: "repo-ml".to_owned(),
                path: ml_wt.display().to_string(),
                base_commit: "base1".to_owned(),
                applied_revision: "v1".to_owned(),
                status: WorktreeStatus::Ready,
                disk_bytes: 0,
                last_used_at: 100,
                created_at: 100,
                updated_at: 100,
            },
        )
        .await
        .expect("wt ml");
        upsert_repository_tx(
            &mut tx,
            &RepositoryRecord {
                id: "repo-pr".to_owned(),
                slug: "llvm".to_owned(),
                display_name: "LLVM".to_owned(),
                protocol: ProtocolKind::GithubPr,
                local_git_path: None,
                pinned_slot: None,
                created_at: 100,
                updated_at: 100,
            },
        )
        .await
        .expect("repo pr");
        upsert_item_tx(
            &mut tx,
            &ItemRecord {
                id: "item-pr".to_owned(),
                repo_id: "repo-pr".to_owned(),
                protocol: ProtocolKind::GithubPr,
                external_id: "pr:7".to_owned(),
                role: ItemRole::ToReview,
                title: "clang: fix".to_owned(),
                author_name: "Bob".to_owned(),
                author_email: None,
                latest_revision: "deadbeef2222".to_owned(),
                status: "open".to_owned(),
                triage_state: TriageState::Inbox,
                snooze_until: None,
                created_at: 100,
                updated_at: 100,
            },
        )
        .await
        .expect("item pr");
        upsert_worktree_tx(
            &mut tx,
            &WorktreeRecord {
                id: "wt-pr".to_owned(),
                item_id: "item-pr".to_owned(),
                repo_id: "repo-pr".to_owned(),
                path: pr_wt.display().to_string(),
                base_commit: "base2".to_owned(),
                applied_revision: "aaaa1111aaaa".to_owned(),
                status: WorktreeStatus::Ready,
                disk_bytes: 0,
                last_used_at: 100,
                created_at: 100,
                updated_at: 100,
            },
        )
        .await
        .expect("wt pr");
        tx.commit().await.expect("commit");

        let provider = AcpEnsembleProvider::new(
            Arc::new(CodexDriver::new()),
            db.clone(),
            wt_root,
            ActiveWorktreeLeases::new(),
            SandboxConfig::default(),
        );

        let ml_err = provider
            .run_live(&EnsembleReviewRequest {
                run_id: "ens-ml".to_owned(),
                item_id: "item-ml".to_owned(),
                revision: "v2".to_owned(),
                diff_text: String::new(),
            })
            .await
            .expect_err("mismatched ML revision must fail closed");
        let ml_msg = ml_err.to_string();
        assert!(
            matches!(ml_err, EnsembleProviderError::Unavailable(_))
                && ml_msg.contains("v1")
                && ml_msg.contains("v2"),
            "unexpected ML error: {ml_msg}"
        );

        let pr_err = provider
            .run_live(&EnsembleReviewRequest {
                run_id: "ens-pr".to_owned(),
                item_id: "item-pr".to_owned(),
                revision: "deadbeef2222".to_owned(),
                diff_text: String::new(),
            })
            .await
            .expect_err("mismatched PR SHA must fail closed");
        let pr_msg = pr_err.to_string();
        assert!(
            matches!(pr_err, EnsembleProviderError::Unavailable(_))
                && pr_msg.contains("aaaa1111aaaa")
                && pr_msg.contains("deadbeef2222"),
            "unexpected PR error: {pr_msg}"
        );

        db.close().await;
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn sandbox_wrapper_deduplicates_and_caches_bwrap_probes() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("tempdir");
        let wt_root = dir.path().join("wt");
        let wt_dir = wt_root.join("repo").join("item-probe-cache");
        std::fs::create_dir_all(&wt_dir).expect("create wt");

        let count_file = dir.path().join("probe_count.txt");
        let fake_bwrap = dir.path().join("fake-bwrap");
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then\n  echo x >> \"{}\"\n  echo \"bubblewrap 0.9.0\"\n  exit 0\nfi\nexit 0\n",
            count_file.display()
        );
        std::fs::write(&fake_bwrap, script).expect("write fake bwrap");
        let mut perms = std::fs::metadata(&fake_bwrap)
            .expect("metadata")
            .permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&fake_bwrap, perms).expect("chmod fake bwrap");

        let config = SandboxConfig {
            preference: coranto_sandbox::BackendPreference::BwrapOnly,
            bwrap_bin: fake_bwrap,
            ..SandboxConfig::default()
        };

        let wrapper1 = CorantoSandboxWrapper::try_new_async(config.clone(), wt_root.clone())
            .await
            .expect("wrapper1 created");
        let wrapped1 = wrapper1
            .wrap(OsStr::new("/bin/echo"), &[OsString::from("ok")], &wt_dir)
            .expect("wrap1 succeeded");
        assert!(
            wrapped1.guard.is_some(),
            "wrapped command must carry RAII lifetime guard"
        );
        drop(wrapped1);
        drop(wrapper1);

        let wrapper2 = CorantoSandboxWrapper::try_new_async(config, wt_root)
            .await
            .expect("wrapper2 created");
        let _wrapped2 = wrapper2
            .wrap(OsStr::new("/bin/echo"), &[OsString::from("ok")], &wt_dir)
            .expect("wrap2 succeeded");

        let contents = std::fs::read_to_string(&count_file).expect("read count file");
        assert_eq!(
            contents.lines().count(),
            1,
            "bwrap probe must run exactly once across try_new_async, wrap, and repeated wrappers"
        );
    }

    #[tokio::test]
    async fn execute_review_session_prefers_mcp_findings_over_prose_response() {
        let registry = Arc::new(EnsembleMcpRegistry::new());
        let (_token, guard) = registry
            .register_session(
                "ens-mcp-1",
                "item-1",
                "v2",
                ProviderKind::GenericAcp,
                PathBuf::from("/tmp/wt"),
            )
            .expect("register session");

        registry
            .record_finding(&McpEnsembleFinding {
                run_id: "ens-mcp-1".to_owned(),
                item_id: "item-1".to_owned(),
                revision: "v2".to_owned(),
                id: "f-mcp-1".to_owned(),
                provider: "generic_acp".to_owned(),
                file_path: "src/lib.rs".to_owned(),
                hunk_index: 0,
                start_line: 12,
                end_line: 14,
                category: "correctness".to_owned(),
                severity: "high".to_owned(),
                stance: EnsembleStance::Defect,
                title: "MCP finding".to_owned(),
                rationale: "Found via structured Coranto MCP tool call.".to_owned(),
                evidence_snippet: Some("unwrap()".to_owned()),
                evidence_symbol: None,
                suggested_patch: None,
            })
            .expect("record mcp finding");

        let transport =
            MockAcpTransport::new("sess-ens-mcp").with_steps(vec![MockPromptStep::TextChunk {
                text: "I reviewed the diff and emitted all findings through MCP.".to_owned(),
                is_thought: false,
            }]);
        let (mut client, _handle) = AcpClient::from_mock(
            transport,
            Arc::new(ReadOnlyReviewPermissionHandler::new("/tmp/wt")),
            AcpClientConfig::default(),
        );
        let req = EnsembleReviewRequest {
            run_id: "ens-mcp-1".to_owned(),
            item_id: "item-1".to_owned(),
            revision: "v2".to_owned(),
            diff_text: "+ x.unwrap();\n".to_owned(),
        };
        let findings = execute_review_session_with_mcp(
            &mut client,
            ProviderKind::GenericAcp,
            Path::new("/tmp/wt"),
            &req,
            vec![McpServerSpec {
                name: "coranto".to_owned(),
                command: "coranto-mcp-stdio".to_owned(),
                args: Vec::new(),
                env: Vec::new(),
            }],
            Some(guard),
            None,
        )
        .await
        .expect("mcp findings returned despite prose final message");

        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].id, "f-mcp-1");
        assert_eq!(findings[0].provider, "generic_acp");
    }

    #[test]
    fn parse_findings_from_response_extracts_json_from_prose() {
        let fenced_in_prose = "Here is my analysis.\n\n```json\n{\"findings\":[{\"id\":\"f-1\",\"file_path\":\"src/a.rs\",\"start_line\":3,\"title\":\"Bug\",\"rationale\":\"Null deref\"}]}\n```\n\nHope that helps!";
        let parsed = parse_findings_from_response("codex", fenced_in_prose)
            .expect("extract fenced json from prose");
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].file_path, "src/a.rs");

        let bare_in_prose = "Summary: {\"findings\":[{\"id\":\"f-2\",\"file_path\":\"src/b.rs\",\"start_line\":9,\"title\":\"Race\",\"rationale\":\"Missing lock {here}\"}]} done.";
        let parsed_bare = parse_findings_from_response("omp", bare_in_prose)
            .expect("extract bare json object from prose");
        assert_eq!(parsed_bare.len(), 1);
        assert_eq!(parsed_bare[0].file_path, "src/b.rs");
    }

    #[test]
    fn build_review_prompt_discloses_partial_diff_and_omitted_files() {
        let diff = format!(
            "diff --git a/first.c b/first.c\n@@ -1,1 +1,1 @@\n+{}\n\
             diff --git a/omitted.c b/omitted.c\n@@ -1,1 +1,1 @@\n+{}\n",
            "x".repeat(MAX_DIFF_PROMPT_BYTES / 2),
            "y".repeat(MAX_DIFF_PROMPT_BYTES),
        );
        let req = EnsembleReviewRequest {
            run_id: "ens-p".to_owned(),
            item_id: "item-p".to_owned(),
            revision: "v1".to_owned(),
            diff_text: diff,
        };
        let prompt = build_review_prompt(&req);
        assert!(prompt.contains("WARNING: PARTIAL DIFF"));
        assert!(prompt.contains("omitted.c"));
        assert!(prompt.contains("Do NOT claim full-diff coverage"));
    }

    #[tokio::test]
    async fn generic_acp_unconfigured_fails_closed_with_actionable_guidance() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = Database::open(&dir.path().join("gen.db"))
            .await
            .expect("open db");
        let providers = build_default_acp_providers(
            db.clone(),
            dir.path().join("wt"),
            ActiveWorktreeLeases::new(),
            SandboxConfig::default(),
            None,
            None,
            Arc::new(EnsembleMcpRegistry::new()),
        );
        let generic = providers
            .iter()
            .find(|p| p.name() == "generic_acp")
            .expect("generic_acp registered");
        assert!(
            generic.driver.acp_executable().is_empty(),
            "must not hardcode phantom binary `acp-agent`"
        );
        let err = generic
            .run_live(&EnsembleReviewRequest {
                run_id: "ens-gen".to_owned(),
                item_id: "item-1".to_owned(),
                revision: "v1".to_owned(),
                diff_text: String::new(),
            })
            .await
            .expect_err("unconfigured generic_acp must fail closed");
        let msg = err.to_string();
        assert!(msg.contains("--generic-acp-bin"), "msg: {msg}");
        assert!(msg.contains("CORANTO_GENERIC_ACP_BIN"), "msg: {msg}");
        db.close().await;
    }

    #[cfg(unix)]
    #[test]
    fn resolve_provider_executable_supports_absolute_path_and_rejects_relative() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("tempdir");
        let bin = dir.path().join("custom-acp");
        std::fs::write(&bin, "#!/bin/sh\nexit 0\n").expect("write bin");
        let mut perms = std::fs::metadata(&bin).expect("meta").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&bin, perms).expect("chmod");

        assert_eq!(
            resolve_provider_executable(&bin.display().to_string(), OsStr::new("")),
            Some(bin)
        );
        assert!(resolve_provider_executable("./custom-acp", OsStr::new("")).is_none());
        assert!(resolve_provider_executable("../custom-acp", OsStr::new("")).is_none());
        assert!(resolve_provider_executable("", OsStr::new("")).is_none());
    }
}
