use std::path::{Component, Path, PathBuf};

use coranto_acp::{PermissionHandler, PermissionRequest};
use coranto_core::AcpPermissionDecision;
use coranto_db::Database;
use coranto_guardrail::{
    decode_acp_raw_input, resolve_acp_command_fields, AuditActor, AuditRecorder,
    GuardrailViolation, WorktreePolicy,
};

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
    pub(super) fn evaluate(&self, request: &PermissionRequest) -> AcpPermissionDecision {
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

pub(super) fn has_disallowed_shell_char(text: &str) -> bool {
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

pub(super) fn is_forbidden_review_argv(
    args: &[String],
    base_dir: &Path,
    worktree_root: &Path,
) -> bool {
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

pub(super) fn is_forbidden_review_command(
    cmd: &str,
    base_dir: &Path,
    worktree_root: &Path,
) -> bool {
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
pub(super) fn split_command_segments(cmd: &str) -> Option<Vec<&str>> {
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

pub(super) fn is_allowed_read_only_tokens(
    tokens: &[&str],
    base_dir: &Path,
    worktree_root: &Path,
) -> bool {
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

pub(super) fn is_ascii_digits(token: &str) -> bool {
    !token.is_empty() && token.bytes().all(|b| b.is_ascii_digit())
}

pub(super) fn is_allowed_git_post_flag(token: &str, expect_digits: &mut bool) -> bool {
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

pub(super) fn is_allowed_git_segment(args: &[&str], base_dir: &Path, worktree_root: &Path) -> bool {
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

pub(super) fn is_allowed_viewer_flag(exe: &str, token: &str, expect_digits: &mut bool) -> bool {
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

pub(super) fn is_allowed_viewer_segment(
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

pub(super) fn is_path_within_worktree(raw_path: &str, base_dir: &Path, worktree: &Path) -> bool {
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
