use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use coranto_acp::{
    default_drivers, find_executable_in_path, AcpClient, AcpClientConfig, AcpError,
    GenericAcpDriver, LiveExecutionGate, PermissionHandler, PermissionMode, PermissionPolicyHook,
    PermissionRequest, ProviderDriver, ProviderLaunchRequest, SandboxBackend as AcpSandboxBackend,
    SandboxProof, SandboxWrapper, SandboxedCommand, SessionNewParams, SessionPromptParams,
    WorktreeIsolation,
};
use coranto_core::{
    AcpPermissionDecision, AcpSessionEvent, EnsembleStance, ProviderKind, SandboxBackendKind,
    WorktreeStatus,
};
use coranto_db::Database;
use coranto_ensemble::{
    BoxFuture, EnsembleProvider, EnsembleProviderError, EnsembleReviewRequest, RawEnsembleFinding,
};
use coranto_sandbox::{probe_sandbox, PreparedSandbox, SandboxConfig, SandboxSpec};
use coranto_worktree::ActiveWorktreeLeases;
use serde::Deserialize;
use tempfile::TempDir;

const DEFAULT_ACP_PROMPT_TIMEOUT: Duration = Duration::from_secs(240);
const MAX_DIFF_PROMPT_CHARS: usize = 64_000;

/// Read-only permission policy attached to every live Ensemble ACP review.
///
/// Permits in-worktree inspection while hard-refusing path escapes, mutating
/// shell commands, `git send-email`, `git push`, and `git commit` (including `-S`).
pub struct ReadOnlyReviewPermissionHandler {
    worktree_root: PathBuf,
}

impl ReadOnlyReviewPermissionHandler {
    pub fn new(worktree_root: impl Into<PathBuf>) -> Self {
        Self {
            worktree_root: worktree_root.into(),
        }
    }

    fn evaluate(&self, request: &PermissionRequest) -> AcpPermissionDecision {
        if let Some(cmd) = request.command.as_deref() {
            if is_forbidden_review_command(cmd, &self.worktree_root) {
                return AcpPermissionDecision::Deny {
                    reason: format!("blocked disallowed command during read-only review: `{cmd}`"),
                    option_id: None,
                };
            }
        }
        for raw_path in &request.paths {
            if !is_path_within_worktree(raw_path, &self.worktree_root) {
                return AcpPermissionDecision::Deny {
                    reason: format!("blocked path outside isolated review worktree: `{raw_path}`"),
                    option_id: None,
                };
            }
        }
        let option_id = request
            .options
            .iter()
            .find(|opt| opt.kind.eq_ignore_ascii_case("allow_once"))
            .map(|opt| opt.option_id.clone());
        AcpPermissionDecision::AllowOnce {
            option_id,
            reason: Some("allowed in read-only ensemble review".to_owned()),
        }
    }
}

impl PermissionHandler for ReadOnlyReviewPermissionHandler {
    fn handle_permission<'a>(
        &'a self,
        request: &'a PermissionRequest,
    ) -> coranto_acp::BoxFuture<'a, AcpPermissionDecision> {
        let decision = self.evaluate(request);
        Box::pin(async move { decision })
    }
}

fn is_forbidden_review_command(cmd: &str, worktree_root: &Path) -> bool {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return true;
    }

    // Fail-closed: reject control characters and ALL shell quoting, escaping,
    // substitution, redirection, glob, and subshell metacharacters so quoting
    // tricks like `git 'push'`, `'git' push`, or `git p\ush` can never bypass
    // the allowlist.
    if trimmed.chars().any(|c| {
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
    }) {
        return true;
    }

    let Some(segments) = split_command_segments(trimmed) else {
        return true;
    };

    // Every segment must independently pass the strict read-only allowlist.
    for segment in segments {
        if !is_allowed_read_only_segment(segment, worktree_root) {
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

fn is_allowed_read_only_segment(segment: &str, worktree_root: &Path) -> bool {
    let tokens: Vec<&str> = segment.split_whitespace().collect();
    let Some(&raw_exe) = tokens.first() else {
        return false;
    };

    // Permit only bare executable names (reject path-qualified binaries such
    // as `/tmp/git` or `./git` that could spoof an allowlisted command).
    if raw_exe.contains('/') {
        return false;
    }

    match raw_exe {
        "git" => is_allowed_git_segment(&tokens[1..], worktree_root),
        "cat" | "head" | "tail" | "wc" | "ls" | "stat" | "file" => {
            is_allowed_viewer_segment(raw_exe, &tokens[1..], worktree_root, false)
        }
        "rg" | "grep" => is_allowed_viewer_segment(raw_exe, &tokens[1..], worktree_root, true),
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

fn is_allowed_git_segment(args: &[&str], worktree_root: &Path) -> bool {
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
            if !is_path_within_worktree(token, worktree_root) {
                return false;
            }
            continue;
        }

        // Reject absolute path operands escaping the worktree or `..` traversal.
        if token.starts_with('/') && !is_path_within_worktree(token, worktree_root) {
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
        if !is_path_within_worktree(token, worktree_root) {
            return false;
        }
    }

    !expect_digits
}

fn is_path_within_worktree(raw_path: &str, worktree: &Path) -> bool {
    let p = Path::new(raw_path);
    if raw_path.is_empty() || raw_path.contains('\0') {
        return false;
    }
    if p.components().any(|c| matches!(c, Component::ParentDir)) {
        return false;
    }

    let Ok(canon_wt) = std::fs::canonicalize(worktree) else {
        return false;
    };

    let candidate = if p.is_relative() {
        canon_wt.join(p)
    } else {
        p.to_path_buf()
    };

    // Walk components strictly using symlink_metadata so relative symlinks
    // inside the worktree pointing outside (or dangling symlinks) fail closed.
    let mut cursor = PathBuf::new();
    let mut missing_tail = Vec::new();
    let mut seen_missing = false;

    for component in candidate.components() {
        match component {
            Component::Prefix(prefix) => cursor.push(prefix.as_os_str()),
            Component::RootDir => cursor.push(component.as_os_str()),
            Component::CurDir => continue,
            Component::ParentDir => return false,
            Component::Normal(seg) => {
                if seen_missing {
                    missing_tail.push(seg.to_os_string());
                    continue;
                }
                let next = cursor.join(seg);
                match std::fs::symlink_metadata(&next) {
                    Ok(meta) => {
                        if meta.file_type().is_symlink() {
                            let Ok(target) = std::fs::canonicalize(&next) else {
                                // Dangling or inaccessible symlink: fail closed.
                                return false;
                            };
                            if !target.starts_with(&canon_wt) {
                                return false;
                            }
                            cursor = target;
                        } else {
                            cursor = next;
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                        seen_missing = true;
                        missing_tail.push(seg.to_os_string());
                    }
                    Err(_) => return false,
                }
            }
        }
    }

    let Ok(mut resolved) = std::fs::canonicalize(&cursor) else {
        return false;
    };
    for seg in missing_tail {
        resolved.push(seg);
    }
    resolved.starts_with(&canon_wt)
}

/// Bridges `coranto-sandbox` (`bwrap` or Landlock) into `coranto-acp::SandboxWrapper`
/// while keeping the allocated temp directory and RO credential mask file alive
/// for the full duration of the ACP subprocess.
struct CorantoSandboxWrapper {
    config: SandboxConfig,
    wt_root: PathBuf,
    temp_dir: TempDir,
    canon_temp: PathBuf,
    backend: AcpSandboxBackend,
    prepared: Mutex<Option<PreparedSandbox>>,
}

impl CorantoSandboxWrapper {
    fn try_new(config: SandboxConfig, wt_root: PathBuf) -> Result<Self, EnsembleProviderError> {
        let probe = probe_sandbox(&config);
        let backend = match probe.diagnostics.backend {
            SandboxBackendKind::Bwrap => AcpSandboxBackend::Bubblewrap,
            SandboxBackendKind::Landlock => AcpSandboxBackend::Landlock,
            SandboxBackendKind::Unavailable => {
                let reason = probe.diagnostics.unavailable_reason.unwrap_or_else(|| {
                    "no Linux write confinement backend (bwrap or Landlock) is available".to_owned()
                });
                return Err(EnsembleProviderError::Unavailable(format!(
                    "sandbox unavailable: {reason}"
                )));
            }
        };
        let temp_dir = tempfile::Builder::new()
            .prefix("coranto-ens-")
            .tempdir()
            .map_err(|err| {
                EnsembleProviderError::Unavailable(format!(
                    "failed to allocate isolated sandbox temp dir: {err}"
                ))
            })?;
        let canon_temp = std::fs::canonicalize(temp_dir.path())
            .unwrap_or_else(|_| temp_dir.path().to_path_buf());
        Ok(Self {
            config,
            wt_root,
            temp_dir,
            canon_temp,
            backend,
            prepared: Mutex::new(None),
        })
    }
}

impl SandboxWrapper for CorantoSandboxWrapper {
    fn proof(&self) -> SandboxProof {
        SandboxProof {
            backend: self.backend,
            writable_roots: vec![self.canon_temp.clone()],
            credentials_stripped: true,
        }
    }

    fn wrap(
        &self,
        program: &OsStr,
        args: &[OsString],
        worktree: &Path,
    ) -> Result<SandboxedCommand, AcpError> {
        let prepared = SandboxSpec::new(self.config.clone(), &self.wt_root, worktree)
            .read_only_worktree(true)
            .temp_dir(self.temp_dir.path())
            .cwd(worktree)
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
        let extra_env_set: Vec<(OsString, OsString)> = prepared
            .cli_spec
            .env_set
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let command = SandboxedCommand {
            program: prepared.cli_spec.program.clone(),
            args: prepared.cli_spec.args.clone(),
            extra_env_remove,
            env_clear: prepared.cli_spec.env_clear,
            extra_env_set,
        };
        *self
            .prepared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(prepared);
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
        }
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

        let path_env = std::env::var_os("PATH").unwrap_or_default();
        let resolved_bin = find_executable_in_path(self.driver.executable(), &path_env)
            .ok_or_else(|| {
                EnsembleProviderError::Unavailable(format!(
                    "provider executable `{}` is not installed on PATH",
                    self.driver.executable()
                ))
            })?;
        let sandbox_wrapper = Arc::new(CorantoSandboxWrapper::try_new(
            self.sandbox_config.clone(),
            wt_isolation.worktree_root().to_path_buf(),
        )?);
        let permission_hook = PermissionPolicyHook::new(
            "ensemble_read_only",
            Arc::new(ReadOnlyReviewPermissionHandler::new(
                wt_isolation.worktree_path(),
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

        let session_result = execute_review_session(
            &mut client,
            self.driver.kind(),
            wt_isolation.worktree_path(),
            request,
        )
        .await;
        client.shutdown().await;
        // Keep sandbox temp dir, RO mask file, and worktree lease alive until
        // after client shutdown finishes.
        drop(sandbox_wrapper);
        drop(wt_lease);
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
) -> Vec<Arc<dyn EnsembleProvider>> {
    build_default_acp_providers(db, worktree_root, worktree_leases, sandbox_config)
        .into_iter()
        .map(|provider| provider as Arc<dyn EnsembleProvider>)
        .collect()
}

pub(crate) fn build_default_acp_providers(
    db: Database,
    worktree_root: PathBuf,
    worktree_leases: ActiveWorktreeLeases,
    sandbox_config: SandboxConfig,
) -> Vec<Arc<AcpEnsembleProvider>> {
    let mut providers: Vec<Arc<AcpEnsembleProvider>> = default_drivers()
        .into_iter()
        .map(|driver| {
            Arc::new(AcpEnsembleProvider::new(
                driver,
                db.clone(),
                worktree_root.clone(),
                worktree_leases.clone(),
                sandbox_config.clone(),
            ))
        })
        .collect();

    // Also register `generic_acp` so all four `ProviderKind` values offered by
    // the daemon API have a registered adapter (failing closed if uninstalled).
    let generic_driver = Arc::new(GenericAcpDriver::new("Generic ACP", "acp-agent"));
    providers.push(Arc::new(AcpEnsembleProvider::new(
        generic_driver,
        db,
        worktree_root,
        worktree_leases,
        sandbox_config,
    )));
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
            mcp_servers: Vec::new(),
            model: None,
        })
        .await
        .map_err(|err| {
            EnsembleProviderError::ExecutionFailed(format!("session/new failed: {err}"))
        })?;

    let prompt = build_review_prompt(request);
    client
        .session_prompt(SessionPromptParams::text(session.session_id, prompt))
        .await
        .map_err(|err| {
            EnsembleProviderError::ExecutionFailed(format!("session/prompt failed: {err}"))
        })?;

    client.shutdown().await;
    let collected = collector.await.unwrap_or_default();
    parse_findings_from_response(provider_kind.as_str(), &collected)
}

pub fn build_review_prompt(request: &EnsembleReviewRequest) -> String {
    let truncated_diff = if request.diff_text.len() > MAX_DIFF_PROMPT_CHARS {
        let mut end = MAX_DIFF_PROMPT_CHARS;
        while end > 0 && !request.diff_text.is_char_boundary(end) {
            end -= 1;
        }
        &request.diff_text[..end]
    } else {
        request.diff_text.as_str()
    };

    format!(
        "Perform a strict read-only code review of item `{item_id}` revision `{revision}`.\n\
Do not modify files, do not run git commit/push/send-email, and do not write Signed-off-by or Tested-by.\n\
Respond ONLY with a JSON object of the form:\n\
{{\"findings\":[{{\"id\":\"f-1\",\"file_path\":\"path/to/file.c\",\"hunk_index\":0,\"start_line\":1,\"end_line\":1,\"category\":\"correctness\",\"severity\":\"high\",\"stance\":\"defect\",\"title\":\"short title\",\"rationale\":\"grounded explanation\",\"evidence_snippet\":null,\"evidence_symbol\":null,\"suggested_patch\":null}}]}}\n\
Allowed `stance` values: `defect`, `intentional`, `safe`, `needs_human_verification`, `style_suggestion`.\n\
If there are no findings, respond with {{\"findings\":[]}}.\n\n\
Diff:\n```diff\n{truncated_diff}\n```",
        item_id = request.item_id,
        revision = request.revision,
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

/// Parses structured JSON findings emitted by an ACP provider (tolerating an
/// optional Markdown code fence around the JSON payload).
pub fn parse_findings_from_response(
    provider_name: &str,
    raw_text: &str,
) -> Result<Vec<RawEnsembleFinding>, EnsembleProviderError> {
    let json_slice = extract_json_payload(raw_text);
    let parsed: StructuredFindingsEnvelope = serde_json::from_str(json_slice).map_err(|err| {
        EnsembleProviderError::InvalidOutput(format!(
            "provider `{provider_name}` returned non-JSON findings output: {err}"
        ))
    })?;

    let items = match parsed {
        StructuredFindingsEnvelope::Wrapped { findings } => findings,
        StructuredFindingsEnvelope::Array(findings) => findings,
    };

    Ok(items
        .into_iter()
        .map(|f| RawEnsembleFinding {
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
        })
        .collect())
}

fn extract_json_payload(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(after_fence) = trimmed.strip_prefix("```") {
        let content = after_fence
            .strip_prefix("json")
            .or_else(|| after_fence.strip_prefix("JSON"))
            .unwrap_or(after_fence);
        if let Some(idx) = content.rfind("```") {
            return content[..idx].trim();
        }
        return content.trim();
    }
    trimmed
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

    #[test]
    fn sandbox_wrapper_preserves_env_clear_and_isolation_env_set() {
        let dir = tempfile::tempdir().expect("tempdir");
        let wt_root = dir.path().join("wt");
        let wt_dir = wt_root.join("repo").join("item-1");
        std::fs::create_dir_all(&wt_dir).expect("create wt");

        let config = SandboxConfig::default();
        let wrapper = match CorantoSandboxWrapper::try_new(config, wt_root) {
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

    #[test]
    fn sandbox_wrapper_mounts_worktree_read_only_for_ensemble() {
        let dir = tempfile::tempdir().expect("tempdir");
        let wt_root = dir.path().join("wt");
        let wt_dir = wt_root.join("repo").join("item-ro");
        std::fs::create_dir_all(&wt_dir).expect("create wt");
        let canon_wt = std::fs::canonicalize(&wt_dir).expect("canon wt");

        let config = SandboxConfig::default();
        let wrapper = match CorantoSandboxWrapper::try_new(config, wt_root) {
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
}
