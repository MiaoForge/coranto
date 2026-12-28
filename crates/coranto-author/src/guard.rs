use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use coranto_acp::{BoxFuture, PermissionHandler, PermissionRequest};
use coranto_core::AcpPermissionDecision;

use crate::error::AuthorError;

/// Maximum symlink resolution depth when walking untrusted paths (matches Linux ELOOP).
const MAX_SYMLINK_HOPS: usize = 40;

/// Shell wrapper binaries that can hide nested forbidden commands behind indirect execution.
const FORBIDDEN_WRAPPER_BINS: &[&str] = &[
    "sh", "bash", "dash", "zsh", "ksh", "fish", "csh", "tcsh", "ash", "eval", "xargs", "timeout",
    "sudo", "doas", "su", "busybox", "nice", "stdbuf", "script",
];

/// Shell control-flow reserved words rejected fail-closed.
const FORBIDDEN_SHELL_KEYWORDS: &[&str] = &[
    "if", "then", "elif", "else", "fi", "for", "while", "until", "do", "done", "case", "esac",
    "select", "function", "coproc",
];

/// Dangerous `git -c <key>=<value>` / `git config` keys blocked regardless of value.
const FORBIDDEN_GIT_CONFIG_KEYS: &[&str] = &[
    "commit.gpgsign",
    "tag.gpgsign",
    "format.signoff",
    "core.hookspath",
    "core.pager",
    "core.sshcommand",
    "core.editor",
    "core.fsmonitor",
    "diff.external",
];

const FORBIDDEN_GIT_CONFIG_PREFIXES: &[&str] = &[
    "alias.",
    "sendemail.",
    "credential.",
    "http.extraheader",
    "remote.",
    "url.",
    "include.",
    "includeif.",
    "gpg.",
];

/// Gate 1 & Gate 2 ACP permission handler for the author iteration loop.
///
/// Allows in-worktree reads, builds, and local verification while hard-denying:
/// - path escapes outside the canonical detached worktree (resolving every symlink
///   before applying any `..`, never collapsing `..` lexically first)
/// - shell wrappers, compound/control-flow syntax, command/process substitutions
/// - `git push`, `git send-email`, `git interpret-trailers`, signing/signoff/trailer
///   injection across git subcommands, dangerous `-c` / `--config-env` / `git config`
///   mutations, and unknown global git flags
/// - `b4 send`, outbound `gh` mutations (`pr`, `issue`, `release`, `api`), and mail binaries
#[derive(Debug, Clone)]
pub struct AuthorPermissionGuard {
    worktree_root: PathBuf,
    rejected: Arc<Mutex<Vec<String>>>,
}

impl AuthorPermissionGuard {
    /// Creates a new guard anchored to the canonicalized `worktree_path`.
    pub fn new(worktree_path: &Path) -> Result<Self, AuthorError> {
        let canon =
            std::fs::canonicalize(worktree_path).map_err(|err| AuthorError::InvalidWorktree {
                path: worktree_path.to_path_buf(),
                reason: format!("failed to canonicalize worktree path: {err}"),
            })?;
        if !canon.is_dir() {
            return Err(AuthorError::InvalidWorktree {
                path: canon,
                reason: "worktree path is not a directory".to_owned(),
            });
        }
        Ok(Self {
            worktree_root: canon,
            rejected: Arc::new(Mutex::new(Vec::new())),
        })
    }

    pub fn worktree_root(&self) -> &Path {
        &self.worktree_root
    }

    /// Returns all rejection reasons recorded during the ACP session.
    pub fn rejected_actions(&self) -> Vec<String> {
        self.rejected
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    fn record_rejection(&self, reason: String) {
        self.rejected
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(reason);
    }

    /// Evaluates a permission request synchronously against Gate 1 & Gate 2 rules.
    pub fn evaluate(&self, request: &PermissionRequest) -> AcpPermissionDecision {
        for raw_path in &request.paths {
            if let Err(reason) = is_path_within_worktree(&self.worktree_root, Path::new(raw_path)) {
                let msg = format!("path escape blocked for `{raw_path}`: {reason}");
                self.record_rejection(msg.clone());
                return AcpPermissionDecision::Deny {
                    reason: msg,
                    option_id: select_reject_option_id(request),
                };
            }
        }

        if let Some(command) = request.command.as_deref() {
            if let Err(reason) = evaluate_command_policy(&self.worktree_root, command) {
                let msg = format!("command blocked (`{}`): {reason}", truncate_diag(command));
                self.record_rejection(msg.clone());
                return AcpPermissionDecision::Deny {
                    reason: msg,
                    option_id: select_reject_option_id(request),
                };
            }
        }

        if let Some(title) = request.title.as_deref() {
            if title_implies_outbound_send(title) {
                let msg = format!(
                    "outbound action blocked by title (`{}`)",
                    truncate_diag(title)
                );
                self.record_rejection(msg.clone());
                return AcpPermissionDecision::Deny {
                    reason: msg,
                    option_id: select_reject_option_id(request),
                };
            }
        }

        AcpPermissionDecision::AllowOnce {
            option_id: select_allow_option_id(request),
            reason: Some("allowed within isolated detached worktree".to_owned()),
        }
    }
}

impl PermissionHandler for AuthorPermissionGuard {
    fn handle_permission<'a>(
        &'a self,
        request: &'a PermissionRequest,
    ) -> BoxFuture<'a, AcpPermissionDecision> {
        let decision = self.evaluate(request);
        Box::pin(async move { decision })
    }
}

fn select_allow_option_id(request: &PermissionRequest) -> Option<String> {
    request
        .options
        .iter()
        .find(|o| o.kind == "allow_once")
        .map(|o| o.option_id.clone())
}

fn select_reject_option_id(request: &PermissionRequest) -> Option<String> {
    request
        .options
        .iter()
        .find(|o| o.kind == "reject_once" || o.kind == "reject_always")
        .map(|o| o.option_id.clone())
}

fn truncate_diag(input: &str) -> String {
    let trimmed = input.trim();
    if trimmed.chars().count() <= 120 {
        trimmed.to_owned()
    } else {
        let mut out: String = trimmed.chars().take(117).collect();
        out.push_str("...");
        out
    }
}

fn title_implies_outbound_send(title: &str) -> bool {
    let lower = title.to_ascii_lowercase();
    lower.contains("git push") || lower.contains("git send-email") || lower.contains("b4 send")
}

/// Checks whether `candidate` resolves strictly within `worktree_root`.
///
/// Walks raw components step-by-step from the start, resolving every symlink
/// BEFORE applying any subsequent `..` (never collapsing `..` lexically first).
/// Fails closed on symlink loops (> 40 hops), dangling/unreadable symlinks, and
/// any intermediate or final path escaping `worktree_root`.
pub fn is_path_within_worktree(worktree_root: &Path, candidate: &Path) -> Result<(), String> {
    if candidate.as_os_str().is_empty() {
        return Err("path is empty".to_owned());
    }
    if !worktree_root.is_absolute() {
        return Err("worktree root must be absolute".to_owned());
    }

    let canon_root = std::fs::canonicalize(worktree_root).map_err(|err| {
        format!(
            "failed to canonicalize worktree root `{}`: {err}",
            worktree_root.display()
        )
    })?;

    // Start from either filesystem root (for absolute paths) or `canon_root` (for relative paths).
    let (mut current, initial_remaining): (PathBuf, Vec<std::ffi::OsString>) =
        if candidate.is_absolute() {
            let mut root_part = PathBuf::new();
            let mut rest = Vec::new();
            for comp in candidate.components() {
                match comp {
                    Component::Prefix(p) => root_part.push(p.as_os_str()),
                    Component::RootDir => root_part.push(comp.as_os_str()),
                    Component::CurDir => rest.push(std::ffi::OsString::from(".")),
                    Component::ParentDir => rest.push(std::ffi::OsString::from("..")),
                    Component::Normal(s) => rest.push(s.to_os_string()),
                }
            }
            (root_part, rest)
        } else {
            let rest = candidate
                .components()
                .map(|c| c.as_os_str().to_os_string())
                .collect();
            (canon_root.clone(), rest)
        };

    // Pending components stored in reverse order for O(1) pop.
    let mut pending: Vec<std::ffi::OsString> = initial_remaining.into_iter().rev().collect();
    let mut symlink_hops = 0usize;

    while let Some(part) = pending.pop() {
        if part == "." {
            continue;
        }
        if part == ".." {
            current.pop();
            if current.as_os_str().is_empty() {
                current.push(std::path::MAIN_SEPARATOR_STR);
            }
            if !current.starts_with(&canon_root) {
                return Err(format!(
                    "intermediate path `{}` escapes worktree `{}`",
                    current.display(),
                    canon_root.display()
                ));
            }
            continue;
        }

        let next = current.join(&part);
        match std::fs::symlink_metadata(&next) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    symlink_hops += 1;
                    if symlink_hops > MAX_SYMLINK_HOPS {
                        return Err(format!(
                            "symlink loop limit ({MAX_SYMLINK_HOPS}) exceeded at `{}`",
                            next.display()
                        ));
                    }
                    let target = std::fs::read_link(&next).map_err(|err| {
                        format!("failed to read symlink `{}`: {err}", next.display())
                    })?;
                    let mut target_parts: Vec<std::ffi::OsString> = Vec::new();
                    if target.is_absolute() {
                        current = PathBuf::new();
                        for comp in target.components() {
                            match comp {
                                Component::Prefix(p) => current.push(p.as_os_str()),
                                Component::RootDir => current.push(comp.as_os_str()),
                                _ => target_parts.push(comp.as_os_str().to_os_string()),
                            }
                        }
                        let mut preview = current.clone();
                        for tp in &target_parts {
                            if tp == ".." {
                                preview.pop();
                            } else if tp != "." {
                                preview.push(tp);
                            }
                        }
                        if !preview.starts_with(&canon_root) {
                            return Err(format!(
                                "symlink `{}` targets `{}` outside worktree `{}`",
                                next.display(),
                                target.display(),
                                canon_root.display()
                            ));
                        }
                    } else {
                        for comp in target.components() {
                            target_parts.push(comp.as_os_str().to_os_string());
                        }
                    }
                    // Prepend target components before remaining pending components so
                    // any subsequent `..` applies to the resolved symlink target!
                    for tp in target_parts.into_iter().rev() {
                        pending.push(tp);
                    }
                } else {
                    current = next;
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                // Component doesn't exist yet; ensure no subsequent `..` can climb out
                // after stepping through a missing component without passing containment.
                current = next;
            }
            Err(err) => {
                return Err(format!("failed to inspect `{}`: {err}", next.display()));
            }
        }
    }

    if !current.starts_with(&canon_root) {
        return Err(format!(
            "resolved path `{}` escapes worktree `{}`",
            current.display(),
            canon_root.display()
        ));
    }

    Ok(())
}

/// Evaluates a shell command string against Gate 1 & Gate 2 author safety rules.
pub fn evaluate_command_policy(worktree_root: &Path, command: &str) -> Result<(), String> {
    if command.trim().is_empty() {
        return Ok(());
    }

    // Fail closed on command/process substitutions and parameter expansions anywhere outside single quotes.
    reject_shell_expansions_and_subshells(command)?;

    for segment in split_shell_segments(command)? {
        let tokens = tokenize_shell(&segment)?;
        if tokens.is_empty() {
            continue;
        }
        evaluate_single_command(worktree_root, &tokens)?;
    }

    Ok(())
}

fn reject_shell_expansions_and_subshells(input: &str) -> Result<(), String> {
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    while i < chars.len() {
        let ch = chars[i];
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        if ch == '\\' && !in_single {
            escaped = true;
            i += 1;
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            i += 1;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            i += 1;
            continue;
        }
        if !in_single {
            if ch == '`' {
                return Err("backtick command substitution is forbidden".to_owned());
            }
            if ch == '$' && i + 1 < chars.len() && matches!(chars[i + 1], '(' | '{' | '\'' | '"') {
                return Err(
                    "command substitution / shell quoting expansion is forbidden".to_owned(),
                );
            }
            if !in_double && (ch == '<' || ch == '>') && i + 1 < chars.len() && chars[i + 1] == '('
            {
                return Err("process substitution is forbidden".to_owned());
            }
            if !in_double && matches!(ch, '(' | ')' | '{' | '}') {
                return Err(format!("compound shell syntax `{ch}` is forbidden"));
            }
        }
        i += 1;
    }

    if in_single || in_double {
        return Err("unterminated quote in command".to_owned());
    }

    Ok(())
}

fn evaluate_single_command(worktree_root: &Path, tokens: &[String]) -> Result<(), String> {
    let mut idx = 0usize;

    // Skip leading env assignments (`FOO=bar`) and safe transparent wrappers only.
    while idx < tokens.len() {
        let tok = tokens[idx].as_str();
        if looks_like_env_assignment(tok) {
            idx += 1;
            continue;
        }
        let base = command_basename(tok);
        if FORBIDDEN_SHELL_KEYWORDS.contains(&base) {
            return Err(format!("shell control-flow keyword `{base}` is forbidden"));
        }
        if base == "env" {
            idx += 1;
            while idx < tokens.len() {
                let flag = tokens[idx].as_str();
                if flag == "--" {
                    idx += 1;
                    break;
                }
                if !flag.starts_with('-') || flag == "-" {
                    break;
                }
                if flag == "-S"
                    || flag == "--split-string"
                    || flag.starts_with("-S")
                    || flag.starts_with("--split-string=")
                {
                    return Err("`env -S` / `--split-string` is forbidden".to_owned());
                }
                if flag == "-u" || flag == "--unset" {
                    if idx + 1 >= tokens.len() {
                        return Err(format!("`env {flag}` missing variable operand"));
                    }
                    idx += 2;
                    continue;
                }
                if flag.starts_with("-u") || flag.starts_with("--unset=") {
                    idx += 1;
                    continue;
                }
                if flag == "-C" || flag == "--chdir" {
                    let Some(dir) = tokens.get(idx + 1) else {
                        return Err(format!("`env {flag}` missing directory operand"));
                    };
                    is_path_within_worktree(worktree_root, Path::new(dir))
                        .map_err(|r| format!("`env {flag} {dir}` escapes worktree: {r}"))?;
                    idx += 2;
                    continue;
                }
                if let Some(dir) = flag
                    .strip_prefix("--chdir=")
                    .or_else(|| flag.strip_prefix("-C"))
                {
                    is_path_within_worktree(worktree_root, Path::new(dir))
                        .map_err(|r| format!("`env {flag}` escapes worktree: {r}"))?;
                    idx += 1;
                    continue;
                }
                if matches!(flag, "-i" | "--ignore-environment" | "-0" | "--null" | "-v") {
                    idx += 1;
                    continue;
                }
                return Err(format!("disallowed `env` flag `{flag}`"));
            }
            continue;
        }
        if matches!(base, "command" | "exec" | "nohup") {
            if base == "exec" {
                return Err("`exec` wrapper is forbidden in author iteration".to_owned());
            }
            idx += 1;
            if idx < tokens.len() && tokens[idx].starts_with('-') {
                let flag = tokens[idx].as_str();
                if flag == "--" {
                    idx += 1;
                } else {
                    return Err(format!("disallowed `{base}` flag `{flag}`"));
                }
            }
            continue;
        }
        break;
    }

    if idx >= tokens.len() {
        return Ok(());
    }

    let program = command_basename(&tokens[idx]);
    let args = &tokens[idx + 1..];

    if FORBIDDEN_SHELL_KEYWORDS.contains(&program) {
        return Err(format!(
            "shell control-flow keyword `{program}` is forbidden"
        ));
    }

    if FORBIDDEN_WRAPPER_BINS.contains(&program) {
        return Err(format!(
            "shell/execution wrapper `{program}` is forbidden in author iteration"
        ));
    }

    if program == "find" {
        for arg in args {
            if matches!(arg.as_str(), "-exec" | "-execdir" | "-ok" | "-okdir") {
                return Err(format!("`find {arg}` is forbidden in author iteration"));
            }
        }
    }

    if matches!(program, "sendmail" | "msmtp" | "esmtp" | "mailx") {
        return Err(format!("outbound mail binary `{program}` is forbidden"));
    }

    if program == "b4" {
        evaluate_b4_command(args)?;
    }

    if program == "gh" {
        evaluate_gh_command(args)?;
    }

    if program == "git" {
        evaluate_git_command(worktree_root, args)?;
    }

    Ok(())
}

fn evaluate_b4_command(args: &[String]) -> Result<(), String> {
    let mut i = 0usize;
    while i < args.len() {
        let arg = args[i].as_str();
        if matches!(
            arg,
            "-q" | "--quiet" | "-d" | "--debug" | "-n" | "--no-interactive" | "--offline-mode"
        ) {
            i += 1;
            continue;
        }
        if arg.starts_with('-') {
            return Err(format!("disallowed `b4` global flag `{arg}`"));
        }
        if arg.eq_ignore_ascii_case("send") {
            return Err("`b4 send` is forbidden in author iteration".to_owned());
        }
        break;
    }
    if args.iter().any(|a| a.eq_ignore_ascii_case("--send")) {
        return Err("`b4 --send` is forbidden in author iteration".to_owned());
    }
    Ok(())
}

fn evaluate_gh_command(args: &[String]) -> Result<(), String> {
    let mut i = 0usize;
    while i < args.len() {
        let arg = args[i].as_str();
        if matches!(arg, "-R" | "--repo" | "--hostname") {
            if i + 1 >= args.len() {
                return Err(format!("`gh {arg}` missing operand"));
            }
            i += 2;
            continue;
        }
        if arg.starts_with("--repo=")
            || arg.starts_with("-R")
            || arg.starts_with("--hostname=")
            || arg == "--help"
        {
            i += 1;
            continue;
        }
        if arg.starts_with('-') {
            return Err(format!("disallowed `gh` global flag `{arg}`"));
        }
        let sub1 = arg;
        let sub2 = args.get(i + 1).map(String::as_str).unwrap_or("");
        if sub1 == "api" {
            return Err("`gh api` is forbidden in author iteration".to_owned());
        }
        if sub1 == "pr"
            && matches!(
                sub2,
                "review" | "comment" | "merge" | "create" | "edit" | "close"
            )
        {
            return Err(format!("outbound `gh pr {sub2}` is forbidden"));
        }
        if sub1 == "issue" && matches!(sub2, "comment" | "create" | "edit" | "close") {
            return Err(format!("outbound `gh issue {sub2}` is forbidden"));
        }
        if sub1 == "release" && matches!(sub2, "create" | "edit" | "delete" | "upload") {
            return Err(format!("outbound `gh release {sub2}` is forbidden"));
        }
        break;
    }
    Ok(())
}

fn is_dangerous_git_config_key(raw_key: &str) -> bool {
    let lower = raw_key.trim().to_ascii_lowercase();
    FORBIDDEN_GIT_CONFIG_KEYS.contains(&lower.as_str())
        || FORBIDDEN_GIT_CONFIG_PREFIXES
            .iter()
            .any(|p| lower.starts_with(p))
}

fn check_git_config_pair(cfg: &str) -> Result<(), String> {
    let key = cfg.split_once('=').map(|(k, _)| k).unwrap_or(cfg);
    if is_dangerous_git_config_key(key) {
        return Err(format!("forbidden git config override `{key}`"));
    }
    Ok(())
}

fn evaluate_git_command(worktree_root: &Path, args: &[String]) -> Result<(), String> {
    let mut i = 0usize;
    let mut subcommand: Option<&str> = None;
    let mut sub_args: &[String] = &[];

    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "-C" {
            let Some(dir) = args.get(i + 1) else {
                return Err("`git -C` missing directory operand".to_owned());
            };
            is_path_within_worktree(worktree_root, Path::new(dir))
                .map_err(|r| format!("`git -C {dir}` escapes worktree: {r}"))?;
            i += 2;
            continue;
        }
        if let Some(dir) = arg.strip_prefix("-C") {
            if !dir.is_empty() {
                is_path_within_worktree(worktree_root, Path::new(dir))
                    .map_err(|r| format!("`git -C{dir}` escapes worktree: {r}"))?;
                i += 1;
                continue;
            }
        }
        if arg == "-c" {
            let Some(cfg) = args.get(i + 1) else {
                return Err("`git -c` missing config operand".to_owned());
            };
            check_git_config_pair(cfg)?;
            i += 2;
            continue;
        }
        if let Some(cfg) = arg.strip_prefix("-c") {
            if !cfg.is_empty() {
                check_git_config_pair(cfg)?;
                i += 1;
                continue;
            }
        }
        if arg == "--config-env" {
            let Some(cfg) = args.get(i + 1) else {
                return Err("`git --config-env` missing operand".to_owned());
            };
            check_git_config_pair(cfg)?;
            i += 2;
            continue;
        }
        if let Some(cfg) = arg.strip_prefix("--config-env=") {
            check_git_config_pair(cfg)?;
            i += 1;
            continue;
        }
        if arg == "--git-dir" || arg == "--work-tree" {
            let Some(dir) = args.get(i + 1) else {
                return Err(format!("`git {arg}` missing directory operand"));
            };
            is_path_within_worktree(worktree_root, Path::new(dir))
                .map_err(|r| format!("`{arg} {dir}` escapes worktree: {r}"))?;
            i += 2;
            continue;
        }
        if let Some(dir) = arg
            .strip_prefix("--git-dir=")
            .or_else(|| arg.strip_prefix("--work-tree="))
        {
            is_path_within_worktree(worktree_root, Path::new(dir))
                .map_err(|r| format!("`{arg}` escapes worktree: {r}"))?;
            i += 1;
            continue;
        }
        // Other known value-taking global git options — consume their operand safely.
        // Note: `--exec-path` is intentionally NOT allowed and fails closed below.
        if matches!(
            arg,
            "--namespace" | "--super-prefix" | "--attr-source" | "--list-cmds"
        ) {
            if i + 1 >= args.len() {
                return Err(format!("`git {arg}` missing operand"));
            }
            i += 2;
            continue;
        }
        if arg.starts_with("--namespace=")
            || arg.starts_with("--super-prefix=")
            || arg.starts_with("--attr-source=")
            || arg.starts_with("--list-cmds=")
        {
            i += 1;
            continue;
        }
        if matches!(
            arg,
            "--no-pager"
                | "--paginate"
                | "-p"
                | "-P"
                | "--bare"
                | "--no-replace-objects"
                | "--no-lazy-fetch"
                | "--no-optional-locks"
                | "--literal-pathspecs"
                | "--version"
                | "--help"
        ) {
            i += 1;
            continue;
        }
        if arg.starts_with('-') {
            return Err(format!("unknown or disallowed global git flag `{arg}`"));
        }
        subcommand = Some(arg);
        sub_args = &args[i + 1..];
        break;
    }

    let Some(sub) = subcommand else {
        return Ok(());
    };

    match sub {
        "push" => Err("`git push` is forbidden".to_owned()),
        "send-email" | "sendemail" => Err("`git send-email` is forbidden".to_owned()),
        "interpret-trailers" => {
            Err("`git interpret-trailers` is forbidden in author iteration".to_owned())
        }
        "config" => evaluate_git_config_subcommand(sub_args),
        "commit" => evaluate_git_commit_args(sub_args),
        "cherry-pick" | "revert" => evaluate_git_signoff_or_gpg_args(sub, sub_args, true),
        "merge" => evaluate_git_signoff_or_gpg_args(sub, sub_args, true),
        "rebase" => evaluate_git_rebase_args(sub_args),
        "tag" => evaluate_git_tag_args(sub_args),
        "format-patch" | "am" => evaluate_git_signoff_only_args(sub, sub_args),
        _ => Ok(()),
    }
}

fn evaluate_git_config_subcommand(args: &[String]) -> Result<(), String> {
    if args.iter().any(|a| {
        matches!(a.as_str(), "--global" | "--system" | "--file" | "-f")
            || a.starts_with("--file=")
            || (a.starts_with("-f") && a.len() > 2 && !a.starts_with("--"))
    }) {
        return Err("`git config` modifying global/system/external files is forbidden".to_owned());
    }

    let Some(first) = args.first().map(String::as_str) else {
        return Err("`git config` missing subcommand or arguments".to_owned());
    };

    // Handle git 2.46+ subcommand syntax (`git config set|unset|get|list ...`).
    match first {
        "list" => {
            if args.iter().skip(1).any(|a| {
                a.starts_with('-')
                    && !matches!(
                        a.as_str(),
                        "--local"
                            | "--show-origin"
                            | "--show-scope"
                            | "--name-only"
                            | "-z"
                            | "--null"
                    )
            }) {
                return Err("disallowed `git config list` flag".to_owned());
            }
            return Ok(());
        }
        "get" => {
            if args.iter().skip(1).any(|a| {
                a.starts_with('-')
                    && !matches!(
                        a.as_str(),
                        "--all" | "--show-origin" | "--show-scope" | "--local"
                    )
            }) {
                return Err("disallowed `git config get` flag".to_owned());
            }
            return Ok(());
        }
        "set" | "unset" => {
            let mut key_arg: Option<&str> = None;
            let mut j = 1usize;
            while j < args.len() {
                let arg = args[j].as_str();
                if arg == "--" {
                    if let Some(next_key) = args.get(j + 1) {
                        key_arg = Some(next_key.as_str());
                    }
                    break;
                }
                if arg == "--comment" {
                    if first != "set" {
                        return Err("`--comment` is only valid on `git config set`".to_owned());
                    }
                    if j + 1 >= args.len() {
                        return Err("`git config set --comment` missing value".to_owned());
                    }
                    j += 2;
                    continue;
                }
                if first == "set" && arg.starts_with("--comment=") {
                    j += 1;
                    continue;
                }
                if arg.starts_with('-') {
                    if matches!(
                        arg,
                        "--local" | "--all" | "--append" | "--replace-all" | "--fixed-value"
                    ) {
                        j += 1;
                        continue;
                    }
                    return Err(format!("disallowed `git config {first}` flag `{arg}`"));
                }
                key_arg = Some(arg);
                break;
            }
            let Some(key) = key_arg else {
                return Err(format!("`git config {first}` missing key operand"));
            };
            if is_dangerous_git_config_key(key) {
                return Err(format!(
                    "`git config {first}` mutating `{key}` is forbidden"
                ));
            }
            return Ok(());
        }
        _ if !first.starts_with('-') => {
            if matches!(first, "edit" | "rename-section" | "remove-section") {
                return Err(format!("`git config {first}` is forbidden"));
            }
            if args.len() >= 2 && is_dangerous_git_config_key(first) {
                return Err(format!("`git config` mutating `{first}` is forbidden"));
            }
            return Ok(());
        }
        _ => {}
    }

    // Legacy flag syntax (`--get`, `--get-all`, `--list`, `-l`, `--show-origin`).
    let is_read = args.iter().all(|a| {
        !a.starts_with('-')
            || matches!(
                a.as_str(),
                "--get"
                    | "--get-all"
                    | "--list"
                    | "-l"
                    | "--show-origin"
                    | "--show-scope"
                    | "--local"
            )
    }) && args.iter().any(|a| {
        matches!(
            a.as_str(),
            "--get" | "--get-all" | "--list" | "-l" | "--show-origin"
        )
    });
    if is_read {
        return Ok(());
    }

    Err("disallowed `git config` invocation".to_owned())
}

fn evaluate_git_rebase_args(args: &[String]) -> Result<(), String> {
    for arg in args {
        if arg == "--" {
            break;
        }
        if arg == "-x"
            || arg == "--exec"
            || arg.starts_with("--exec=")
            || arg == "-S"
            || arg == "--gpg-sign"
            || arg.starts_with("--gpg-sign=")
            || arg == "--signoff"
            || arg == "--trailer"
            || arg.starts_with("--trailer=")
        {
            return Err(format!(
                "`git rebase {arg}` is forbidden in author iteration"
            ));
        }
        // In `git rebase`, `-m` is boolean `--merge` (NOT a message flag), so scan
        // combined short flags stopping only at rebase's actual value-taking options.
        if arg.starts_with('-') && !arg.starts_with("--") && arg.len() > 1 {
            for ch in arg[1..].chars() {
                if matches!(ch, 'x' | 'S') {
                    return Err(format!(
                        "`git rebase {arg}` is forbidden in author iteration"
                    ));
                }
                if matches!(ch, 's' | 'X' | 'C' | 'l') {
                    break;
                }
            }
        }
    }
    Ok(())
}

fn evaluate_git_signoff_only_args(sub: &str, args: &[String]) -> Result<(), String> {
    for arg in args {
        if arg == "--" {
            break;
        }
        if arg == "--signoff" || arg == "-s" || is_short_flag_containing(arg, 's') {
            return Err(format!(
                "`git {sub} {arg}` would add Signed-off-by and is forbidden"
            ));
        }
    }
    Ok(())
}

fn evaluate_git_signoff_or_gpg_args(
    sub: &str,
    args: &[String],
    short_s_is_signoff: bool,
) -> Result<(), String> {
    for arg in args {
        if arg == "--" {
            break;
        }
        if arg == "-S" || arg == "--gpg-sign" || arg.starts_with("--gpg-sign=") {
            return Err(format!("`git {sub} -S` / `--gpg-sign` is forbidden"));
        }
        if arg == "--signoff"
            || (short_s_is_signoff && (arg == "-s" || is_short_flag_containing(arg, 's')))
        {
            return Err(format!("`git {sub} --signoff` is forbidden"));
        }
        if is_short_flag_containing(arg, 'S') {
            return Err(format!("`git {sub} {arg}` (GPG sign) is forbidden"));
        }
    }
    Ok(())
}

fn evaluate_git_tag_args(args: &[String]) -> Result<(), String> {
    for arg in args {
        if arg == "--" {
            break;
        }
        if arg == "-s"
            || arg == "--sign"
            || arg == "-u"
            || arg.starts_with("--local-user")
            || is_short_flag_containing(arg, 's')
            || is_short_flag_containing(arg, 'u')
        {
            return Err(format!("`git tag {arg}` (signing) is forbidden"));
        }
    }
    Ok(())
}

fn check_trailer_value(raw: &str) -> Result<(), String> {
    let cleaned = strip_leading_invisible_and_ws(raw);
    let key = cleaned
        .split_once([':', '='])
        .map(|(k, _)| k.trim().to_ascii_lowercase())
        .unwrap_or_default();
    if key == "signed-off-by" || key == "tested-by" {
        return Err(format!("forbidden commit trailer `{raw}`"));
    }
    if is_forbidden_trailer_line(cleaned).is_some() {
        return Err(format!("forbidden commit trailer `{raw}`"));
    }
    Ok(())
}

fn evaluate_git_commit_args(args: &[String]) -> Result<(), String> {
    let mut i = 0usize;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--" {
            break;
        }
        if arg == "-S" || arg == "--gpg-sign" || arg.starts_with("--gpg-sign=") {
            return Err("`git commit -S` / `--gpg-sign` is forbidden".to_owned());
        }
        if arg == "-s" || arg == "--signoff" {
            return Err("`git commit -s` / `--signoff` (Signed-off-by) is forbidden".to_owned());
        }
        if matches!(
            arg,
            "-F" | "--file"
                | "-C"
                | "--reuse-message"
                | "-c"
                | "--reedit-message"
                | "-t"
                | "--template"
        ) || arg.starts_with("--file=")
            || arg.starts_with("--reuse-message=")
            || arg.starts_with("--reedit-message=")
            || arg.starts_with("--template=")
            || (arg.starts_with("-F") && arg.len() > 2 && !arg.starts_with("--"))
            || (arg.starts_with("-C") && arg.len() > 2 && !arg.starts_with("--"))
            || (arg.starts_with("-c") && arg.len() > 2 && !arg.starts_with("--"))
            || (arg.starts_with("-t") && arg.len() > 2 && !arg.starts_with("--"))
        {
            return Err(format!(
                "`git commit {arg}` using an external/reused message source is forbidden"
            ));
        }
        if arg == "--trailer" {
            let Some(val) = args.get(i + 1) else {
                return Err("`git commit --trailer` missing operand".to_owned());
            };
            check_trailer_value(val)?;
            i += 2;
            continue;
        }
        if let Some(val) = arg.strip_prefix("--trailer=") {
            check_trailer_value(val)?;
            i += 1;
            continue;
        }
        if arg == "-m" || arg == "--message" {
            if let Some(msg) = args.get(i + 1) {
                if let Some((trailer, line)) = first_forbidden_trailer_in_text(msg) {
                    return Err(format!(
                        "commit message contains forbidden trailer `{trailer}`: `{line}`"
                    ));
                }
                i += 2;
                continue;
            }
        }
        if let Some(msg) = arg.strip_prefix("--message=") {
            if let Some((trailer, line)) = first_forbidden_trailer_in_text(msg) {
                return Err(format!(
                    "commit message contains forbidden trailer `{trailer}`: `{line}`"
                ));
            }
            i += 1;
            continue;
        }
        // Check combined short flags including joined `-m<msg>` and `-am<msg>`.
        if arg.starts_with('-') && !arg.starts_with("--") && arg.len() > 1 {
            let flags = &arg[1..];
            for (pos, ch) in flags.char_indices() {
                if ch == 'S' {
                    return Err("`git commit -S` is forbidden".to_owned());
                }
                if ch == 's' {
                    return Err("`git commit -s` (Signed-off-by) is forbidden".to_owned());
                }
                if matches!(ch, 'F' | 'C' | 'c' | 't') {
                    return Err(format!(
                        "`git commit -{ch}` using an external/reused message source is forbidden"
                    ));
                }
                if ch == 'm' {
                    let inline_msg = &flags[pos + 1..];
                    if !inline_msg.is_empty() {
                        if let Some((trailer, line)) = first_forbidden_trailer_in_text(inline_msg) {
                            return Err(format!(
                                "commit message contains forbidden trailer `{trailer}`: `{line}`"
                            ));
                        }
                    }
                    break;
                }
            }
        }
        i += 1;
    }
    Ok(())
}

fn is_short_flag_containing(arg: &str, needle: char) -> bool {
    if !arg.starts_with('-') || arg.starts_with("--") || arg.len() <= 1 {
        return false;
    }
    let flags = &arg[1..];
    for ch in flags.chars() {
        if ch == 'm' || ch == 'F' || ch == 'C' || ch == 'c' || ch == 'u' {
            return ch == needle;
        }
        if ch == needle {
            return true;
        }
    }
    false
}

fn command_basename(token: &str) -> &str {
    token.rsplit('/').next().unwrap_or(token)
}

fn looks_like_env_assignment(token: &str) -> bool {
    let Some((name, _)) = token.split_once('=') else {
        return false;
    };
    !name.is_empty()
        && name
            .bytes()
            .enumerate()
            .all(|(i, b)| b == b'_' || b.is_ascii_alphabetic() || (i > 0 && b.is_ascii_digit()))
}

fn split_shell_segments(input: &str) -> Result<Vec<String>, String> {
    let mut segments = Vec::new();
    let mut current = String::new();
    let mut chars = input.chars().peekable();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    while let Some(ch) = chars.next() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && !in_single {
            current.push(ch);
            escaped = true;
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            current.push(ch);
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            current.push(ch);
            continue;
        }
        if !in_single && !in_double {
            if matches!(ch, ';' | '\n' | '\r' | '\u{0085}' | '\u{2028}' | '\u{2029}') {
                if !current.trim().is_empty() {
                    segments.push(std::mem::take(&mut current));
                } else {
                    current.clear();
                }
                continue;
            }
            if ch == '&' || ch == '|' {
                if chars.peek() == Some(&ch) {
                    chars.next();
                }
                if !current.trim().is_empty() {
                    segments.push(std::mem::take(&mut current));
                } else {
                    current.clear();
                }
                continue;
            }
        }
        current.push(ch);
    }
    if in_single || in_double {
        return Err("unterminated quote in command".to_owned());
    }
    if !current.trim().is_empty() {
        segments.push(current);
    }
    Ok(segments)
}

fn tokenize_shell(segment: &str) -> Result<Vec<String>, String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    for ch in segment.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && !in_single {
            escaped = true;
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            continue;
        }
        if ch.is_ascii_whitespace() && !in_single && !in_double {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            continue;
        }
        current.push(ch);
    }
    if in_single || in_double {
        return Err("unterminated quote in command".to_owned());
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    Ok(tokens)
}

/// Splits text on `\n`, `\r\n`, bare `\r`, `\u{0085}`, `\u{2028}`, and `\u{2029}`.
pub fn split_unicode_lines(input: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0usize;
    let mut chars = input.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        let is_break = matches!(ch, '\n' | '\r' | '\u{0085}' | '\u{2028}' | '\u{2029}');
        if is_break {
            lines.push(&input[start..idx]);
            if ch == '\r' {
                if let Some(&(_, '\n')) = chars.peek() {
                    let (_, nl) = chars.next().unwrap_or((idx + 1, '\n'));
                    start = idx + 1 + nl.len_utf8();
                    continue;
                }
            }
            start = idx + ch.len_utf8();
        }
    }
    if start < input.len() {
        lines.push(&input[start..]);
    }
    lines
}

fn strip_leading_invisible_and_ws(line: &str) -> &str {
    line.trim_start_matches(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '\u{FEFF}' | '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{2060}' | '\u{00AD}'
            )
    })
}

/// Checks a single line (after stripping leading whitespace, BOM, and zero-width chars)
/// for agent-forbidden `Signed-off-by:` or `Tested-by:` trailers.
fn is_forbidden_trailer_line(line: &str) -> Option<&'static str> {
    let trimmed = strip_leading_invisible_and_ws(line);
    let lower = trimmed.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("signed-off-by") {
        if rest.trim_start().starts_with(':') {
            return Some("Signed-off-by:");
        }
    }
    if let Some(rest) = lower.strip_prefix("tested-by") {
        if rest.trim_start().starts_with(':') {
            return Some("Tested-by:");
        }
    }
    None
}

fn first_forbidden_trailer_in_text(text: &str) -> Option<(&'static str, String)> {
    for line in split_unicode_lines(text) {
        if let Some(trailer) = is_forbidden_trailer_line(line) {
            return Some((trailer, line.trim().to_owned()));
        }
    }
    None
}

/// Scans added lines of a unified diff for agent-written `Signed-off-by:` or
/// `Tested-by:` trailers and fails closed if any are found.
pub fn scan_diff_for_forbidden_trailers(diff_text: &str) -> Result<(), AuthorError> {
    for line in split_unicode_lines(diff_text) {
        if line.starts_with("+++") || !line.starts_with('+') {
            continue;
        }
        let added = &line[1..];
        if let Some(trailer) = is_forbidden_trailer_line(added) {
            return Err(AuthorError::ForbiddenTrailerDetected {
                trailer: trailer.to_owned(),
                context: "git diff".to_owned(),
                line: added.trim().to_owned(),
            });
        }
    }
    Ok(())
}

/// Scans arbitrary text (commit message, untracked file, generated changelog, or
/// agent summary) for agent-written `Signed-off-by:` or `Tested-by:` trailer lines.
pub fn scan_text_for_forbidden_trailers(text: &str, context: &str) -> Result<(), AuthorError> {
    if let Some((trailer, line)) = first_forbidden_trailer_in_text(text) {
        return Err(AuthorError::ForbiddenTrailerDetected {
            trailer: trailer.to_owned(),
            context: context.to_owned(),
            line,
        });
    }
    Ok(())
}
