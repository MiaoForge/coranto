use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::error::GuardrailViolation;
use crate::path::{ensure_confined_path, is_worktree_git_entry};
use crate::trailer::{restricted_trailer_key, TrailerActor, TrailerGuard};

const MAX_WRAP_DEPTH: usize = 16;
const MAX_REACHABLE_CWDS: usize = 16;

/// Validates a direct `argv` invocation (if provided) and/or a shell command
/// string (if provided) against Gate 1 forbidden-command rules and worktree
/// confinement for git/b4/env/sudo/cd directory override flags.
pub fn check_command(
    raw_command_display: &str,
    argv: Option<&[String]>,
    command_line: Option<&str>,
    canonical_worktree: &Path,
    resolved_cwd: &Path,
) -> Result<(), GuardrailViolation> {
    if let Some(args) = argv {
        if !args.is_empty() {
            inspect_argv(
                args,
                &[],
                false,
                false,
                raw_command_display,
                canonical_worktree,
                resolved_cwd,
                0,
            )?;
        }
    }
    if let Some(cmd) = command_line {
        if !cmd.trim().is_empty() {
            inspect_shell_string(
                cmd,
                &[],
                raw_command_display,
                canonical_worktree,
                resolved_cwd,
                0,
            )?;
        }
    }
    Ok(())
}

fn inspect_shell_string(
    input: &str,
    inherited_env: &[(String, String)],
    raw_display: &str,
    canonical_worktree: &Path,
    resolved_cwd: &Path,
    depth: usize,
) -> Result<(), GuardrailViolation> {
    if depth > MAX_WRAP_DEPTH {
        return Err(GuardrailViolation::InvalidCommand {
            command: raw_display.to_owned(),
            reason: "command nesting exceeded maximum recursion depth".to_owned(),
        });
    }

    let parsed = tokenize_shell(input).map_err(|reason| GuardrailViolation::InvalidCommand {
        command: raw_display.to_owned(),
        reason,
    })?;

    let mut shell_env = inherited_env.to_vec();
    let mut reachable_cwds: Vec<PathBuf> = vec![resolved_cwd.to_path_buf()];

    // A later sequence, pipeline or alternative can run even after failure.
    let success_suffix = parsed
        .segments
        .windows(2)
        .rposition(|pair| !pair[0].followed_by_and)
        .map_or(0, |last| last + 1);
    for (index, seg) in parsed.segments.iter().enumerate() {
        // Validate every file redirection target under EVERY reachable cwd
        // (confinement, .git write protection, and unresolved expansions).
        for cwd in &reachable_cwds {
            validate_redirections(&seg.redirections, raw_display, canonical_worktree, cwd)?;
        }

        // Validate substitutions owned by this segment under every reachable cwd
        // (before any `cd` in this segment updates `reachable_cwds`).
        let mut seg_env = shell_env.clone();
        seg_env.extend(seg.env_vars.iter().cloned());
        for sub in &seg.substitutions {
            for cwd in &reachable_cwds {
                inspect_shell_string(
                    sub,
                    &seg_env,
                    raw_display,
                    canonical_worktree,
                    cwd,
                    depth + 1,
                )?;
            }
        }

        if seg.words.is_empty() && seg.env_vars.is_empty() {
            continue;
        }

        // Fail closed on unresolved expansions in executable or security-sensitive
        // command positions (e.g. `$CMD push`, `git $(printf push)`, `git $action`).
        validate_segment_expansions(seg, raw_display, canonical_worktree)?;

        // Propagate `export KEY=VALUE` assignments across chained segments.
        if let Some(first) = seg.words.first() {
            if first == "export" {
                let mut combined = shell_env.clone();
                combined.extend(seg.env_vars.iter().cloned());
                for arg in &seg.words[1..] {
                    if arg == "--" || arg.starts_with('-') {
                        continue;
                    }
                    if let Some((k, v)) = split_env_assignment(arg) {
                        shell_env.push((k.to_owned(), v.to_owned()));
                        combined.push((k.to_owned(), v.to_owned()));
                    }
                }
                for cwd in &reachable_cwds {
                    check_dangerous_env(&combined, raw_display, canonical_worktree, cwd)?;
                }
                continue;
            }
            if first == "cd" {
                let mut combined = shell_env.clone();
                combined.extend(seg.env_vars.iter().cloned());
                let mut next_targets: Vec<PathBuf> = Vec::new();
                for cwd in &reachable_cwds {
                    check_dangerous_env(&combined, raw_display, canonical_worktree, cwd)?;
                    let target = inspect_cd(&seg.words[1..], raw_display, canonical_worktree, cwd)?;
                    if !next_targets.contains(&target) {
                        next_targets.push(target);
                    }
                }
                // Failure keeps the old cwd, even for an existing directory. Only
                // drop it when every remaining segment depends on success.
                if seg.preceded_by_conditional || index < success_suffix {
                    for target in next_targets {
                        if !reachable_cwds.contains(&target) {
                            reachable_cwds.push(target);
                        }
                    }
                } else {
                    reachable_cwds = next_targets;
                }
                if reachable_cwds.len() > MAX_REACHABLE_CWDS {
                    return Err(GuardrailViolation::InvalidCommand {
                        command: raw_display.to_owned(),
                        reason: "shell command exceeded maximum reachable working-directory states"
                            .to_owned(),
                    });
                }
                continue;
            }
        }

        for cwd in &reachable_cwds {
            inspect_argv(
                &seg.words,
                &seg_env,
                seg.piped_in,
                seg.has_stdin_redir,
                raw_display,
                canonical_worktree,
                cwd,
                depth + 1,
            )?;
        }
    }

    Ok(())
}

fn inspect_cd(
    args: &[String],
    raw_display: &str,
    canonical_worktree: &Path,
    current_cwd: &Path,
) -> Result<PathBuf, GuardrailViolation> {
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            i += 1;
            break;
        }
        if matches!(arg.as_str(), "-L" | "-P") {
            i += 1;
            continue;
        }
        if arg == "-" {
            break;
        }
        if arg.starts_with('-') {
            return Err(forbidden(
                raw_display,
                &format!("cd {arg}"),
                &format!("unsupported `cd` option `{arg}` is forbidden for agents"),
            ));
        }
        break;
    }
    let Some(target) = args.get(i) else {
        return Err(GuardrailViolation::PathEscape {
            requested: String::new(),
            resolved: String::new(),
            worktree: canonical_worktree.display().to_string(),
            reason: format!("`cd` without an explicit in-worktree directory in `{raw_display}`"),
        });
    };
    if args.len() > i + 1 {
        return Err(forbidden(
            raw_display,
            "cd extra operands",
            "passing multiple positional operands to `cd` is forbidden for agents",
        ));
    }
    if target == "-" {
        return Err(GuardrailViolation::PathEscape {
            requested: target.clone(),
            resolved: target.clone(),
            worktree: canonical_worktree.display().to_string(),
            reason: "`cd -` target cannot be proven confined to the active worktree".to_owned(),
        });
    }
    if target.is_empty() {
        return Err(GuardrailViolation::PathEscape {
            requested: String::new(),
            resolved: String::new(),
            worktree: canonical_worktree.display().to_string(),
            reason: "empty `cd` target is not allowed".to_owned(),
        });
    }

    // Walk every component lexically BEFORE collapsing `..` and reject any
    // symlink encountered so Bash's logical `$PWD` and physical cwd never diverge.
    let target_path = Path::new(target);
    let mut walk = if target_path.is_absolute() {
        PathBuf::from("/")
    } else {
        current_cwd.to_path_buf()
    };
    for comp in target_path.components() {
        match comp {
            std::path::Component::RootDir => {
                walk = PathBuf::from("/");
            }
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if walk != Path::new("/") {
                    walk.pop();
                }
            }
            std::path::Component::Normal(seg) => {
                walk.push(seg);
                match std::fs::symlink_metadata(&walk) {
                    Ok(meta) if meta.is_dir() => {}
                    Ok(_) => {
                        return Err(GuardrailViolation::PathEscape {
                            requested: target.clone(),
                            resolved: walk.display().to_string(),
                            worktree: canonical_worktree.display().to_string(),
                            reason: "cd requires real directory components, not links or files"
                                .to_owned(),
                        })
                    }
                    Err(err) => {
                        return Err(GuardrailViolation::PathEscape {
                            requested: target.clone(),
                            resolved: walk.display().to_string(),
                            worktree: canonical_worktree.display().to_string(),
                            reason: format!(
                                "failed to inspect directory component `{}` in `cd`: {err}",
                                walk.display()
                            ),
                        });
                    }
                }
            }
            std::path::Component::Prefix(_) => {
                walk.push(comp.as_os_str());
            }
        }
    }

    let lexical_dest = walk;
    let resolved = check_flag_dir(canonical_worktree, current_cwd, target, "cd")?;
    if lexical_dest != resolved {
        return Err(GuardrailViolation::PathEscape {
            requested: target.clone(),
            resolved: resolved.display().to_string(),
            worktree: canonical_worktree.display().to_string(),
            reason: format!(
                "`cd` logical destination `{}` differs from physical destination `{}`",
                lexical_dest.display(),
                resolved.display()
            ),
        });
    }
    let physical_dest =
        std::fs::canonicalize(&lexical_dest).map_err(|err| GuardrailViolation::PathEscape {
            requested: target.clone(),
            resolved: lexical_dest.display().to_string(),
            worktree: canonical_worktree.display().to_string(),
            reason: format!("cannot confirm cd destination: {err}"),
        })?;
    if physical_dest != lexical_dest {
        return Err(GuardrailViolation::PathEscape {
            requested: target.clone(),
            resolved: physical_dest.display().to_string(),
            worktree: canonical_worktree.display().to_string(),
            reason: "cd logical and physical destinations differ".to_owned(),
        });
    }
    if is_worktree_git_entry(canonical_worktree, &resolved) {
        return Err(GuardrailViolation::PathEscape {
            requested: target.clone(),
            resolved: resolved.display().to_string(),
            worktree: canonical_worktree.display().to_string(),
            reason: format!("`cd` into worktree `.git` entry via `{raw_display}` is forbidden"),
        });
    }
    Ok(resolved)
}

#[allow(clippy::too_many_arguments)]
fn inspect_argv(
    argv: &[String],
    inherited_env: &[(String, String)],
    piped_in: bool,
    has_stdin_redir: bool,
    raw_display: &str,
    canonical_worktree: &Path,
    resolved_cwd: &Path,
    depth: usize,
) -> Result<(), GuardrailViolation> {
    if depth > MAX_WRAP_DEPTH {
        return Err(GuardrailViolation::InvalidCommand {
            command: raw_display.to_owned(),
            reason: "command wrapper nesting exceeded maximum recursion depth".to_owned(),
        });
    }

    let mut env_pairs: Vec<(String, String)> = inherited_env.to_vec();
    let mut idx = 0usize;

    // Consume any inline `KEY=VALUE` assignments that appear before the executable.
    while idx < argv.len() {
        if let Some((k, v)) = split_env_assignment(&argv[idx]) {
            env_pairs.push((k.to_owned(), v.to_owned()));
            idx += 1;
        } else {
            break;
        }
    }

    // Validate dangerous git config/path/exec env vars BEFORE dispatching ANY wrapper.
    check_dangerous_env(&env_pairs, raw_display, canonical_worktree, resolved_cwd)?;

    if idx >= argv.len() {
        return Ok(());
    }

    let cmd_raw = &argv[idx];
    let cmd_name = executable_basename(cmd_raw);
    let rest = &argv[idx + 1..];

    // Unwrap common shell and process wrappers.
    match cmd_name.as_str() {
        // Reject unsupported shell control-flow keywords and compound constructs
        // in command position so statements like `if true; then git push; fi` or
        // `for x in 1; do git push; done` cannot bypass command inspection.
        "if" | "then" | "elif" | "else" | "fi" | "for" | "while" | "until" | "do" | "done"
        | "case" | "esac" | "select" | "function" | "coproc" | "{" | "}" | "[[" | "]]"
        | "pushd" | "popd" => {
            return Err(forbidden(
                raw_display,
                &format!("shell keyword `{cmd_name}`"),
                &format!(
                    "unsupported shell control-flow keyword `{cmd_name}` is forbidden for agents"
                ),
            ));
        }
        "!" => {
            if rest.is_empty() {
                return Err(GuardrailViolation::InvalidCommand {
                    command: raw_display.to_owned(),
                    reason: "shell negation `!` missing target command".to_owned(),
                });
            }
            return inspect_argv(
                rest,
                &env_pairs,
                piped_in,
                has_stdin_redir,
                raw_display,
                canonical_worktree,
                resolved_cwd,
                depth + 1,
            );
        }
        "sh" | "bash" | "dash" | "zsh" | "ksh" | "ash" => {
            return inspect_shell_wrapper(
                rest,
                &env_pairs,
                piped_in,
                has_stdin_redir,
                raw_display,
                canonical_worktree,
                resolved_cwd,
                depth,
            );
        }
        "busybox" => {
            if let Some((first, tail)) = rest.split_first() {
                let applet = executable_basename(first);
                if matches!(applet.as_str(), "sh" | "ash") {
                    return inspect_shell_wrapper(
                        tail,
                        &env_pairs,
                        piped_in,
                        has_stdin_redir,
                        raw_display,
                        canonical_worktree,
                        resolved_cwd,
                        depth,
                    );
                }
                return inspect_argv(
                    rest,
                    &env_pairs,
                    piped_in,
                    has_stdin_redir,
                    raw_display,
                    canonical_worktree,
                    resolved_cwd,
                    depth + 1,
                );
            }
            return Ok(());
        }
        "env" => {
            return inspect_env_wrapper(
                rest,
                &env_pairs,
                piped_in,
                has_stdin_redir,
                raw_display,
                canonical_worktree,
                resolved_cwd,
                depth,
            );
        }
        "eval" => {
            let mut j = 0usize;
            if rest.first().map(String::as_str) == Some("--") {
                j = 1;
            }
            if j < rest.len() {
                let joined = rest[j..].join(" ");
                return inspect_shell_string(
                    &joined,
                    &env_pairs,
                    raw_display,
                    canonical_worktree,
                    resolved_cwd,
                    depth + 1,
                );
            }
            return Ok(());
        }
        "command" => {
            let mut j = 0usize;
            while j < rest.len() {
                let arg = &rest[j];
                if arg == "--" {
                    j += 1;
                    break;
                }
                if arg == "-v" || arg == "-V" {
                    // Query-only lookup; does not execute the target command.
                    return Ok(());
                }
                if arg == "-p" {
                    j += 1;
                    continue;
                }
                if arg.starts_with('-') && arg.len() > 1 && !arg.starts_with("--") {
                    let flags = &arg[1..];
                    if flags.contains('v') || flags.contains('V') {
                        return Ok(());
                    }
                    if flags.chars().all(|c| c == 'p') {
                        j += 1;
                        continue;
                    }
                }
                break;
            }
            return inspect_argv(
                &rest[j..],
                &env_pairs,
                piped_in,
                has_stdin_redir,
                raw_display,
                canonical_worktree,
                resolved_cwd,
                depth + 1,
            );
        }
        "exec" => {
            return inspect_exec_wrapper(
                rest,
                &env_pairs,
                piped_in,
                has_stdin_redir,
                raw_display,
                canonical_worktree,
                resolved_cwd,
                depth,
            );
        }
        "nohup" | "setsid" | "time" | "builtin" => {
            let mut j = 0usize;
            while j < rest.len() {
                let arg = &rest[j];
                if arg == "--" {
                    j += 1;
                    break;
                }
                if arg.starts_with('-') && arg.len() > 1 {
                    j += 1;
                    continue;
                }
                break;
            }
            return inspect_argv(
                &rest[j..],
                &env_pairs,
                piped_in,
                has_stdin_redir,
                raw_display,
                canonical_worktree,
                resolved_cwd,
                depth + 1,
            );
        }
        "nice" => {
            let mut j = 0usize;
            while j < rest.len() {
                let arg = &rest[j];
                if arg == "--" {
                    j += 1;
                    break;
                }
                if arg == "-n" || arg == "--adjustment" {
                    j += 2;
                    continue;
                }
                if arg.starts_with("-n") || arg.starts_with("--adjustment=") {
                    j += 1;
                    continue;
                }
                if arg.starts_with('-') && arg.len() > 1 {
                    j += 1;
                    continue;
                }
                break;
            }
            return inspect_argv(
                &rest[j..],
                &env_pairs,
                piped_in,
                has_stdin_redir,
                raw_display,
                canonical_worktree,
                resolved_cwd,
                depth + 1,
            );
        }
        "stdbuf" => {
            let mut j = 0usize;
            while j < rest.len() {
                let arg = &rest[j];
                if arg == "--" {
                    j += 1;
                    break;
                }
                if matches!(
                    arg.as_str(),
                    "-i" | "-o" | "-e" | "--input" | "--output" | "--error"
                ) {
                    j += 2;
                    continue;
                }
                if arg.starts_with("-i")
                    || arg.starts_with("-o")
                    || arg.starts_with("-e")
                    || arg.starts_with("--input=")
                    || arg.starts_with("--output=")
                    || arg.starts_with("--error=")
                {
                    j += 1;
                    continue;
                }
                if arg.starts_with('-') && arg.len() > 1 {
                    j += 1;
                    continue;
                }
                break;
            }
            return inspect_argv(
                &rest[j..],
                &env_pairs,
                piped_in,
                has_stdin_redir,
                raw_display,
                canonical_worktree,
                resolved_cwd,
                depth + 1,
            );
        }
        "timeout" => {
            let mut j = 0usize;
            while j < rest.len() {
                let arg = &rest[j];
                if arg == "--" {
                    j += 1;
                    break;
                }
                if matches!(arg.as_str(), "-k" | "-s" | "--kill-after" | "--signal") {
                    j += 2;
                    continue;
                }
                if arg.starts_with('-') && arg.len() > 1 {
                    j += 1;
                    continue;
                }
                break;
            }
            // Skip duration positional argument.
            if j < rest.len() {
                j += 1;
            }
            return inspect_argv(
                &rest[j..],
                &env_pairs,
                piped_in,
                has_stdin_redir,
                raw_display,
                canonical_worktree,
                resolved_cwd,
                depth + 1,
            );
        }
        "sudo" => {
            return inspect_sudo_wrapper(
                rest,
                &env_pairs,
                piped_in,
                has_stdin_redir,
                raw_display,
                canonical_worktree,
                resolved_cwd,
                depth,
            );
        }
        "xargs" => {
            return inspect_xargs(rest, raw_display, canonical_worktree, resolved_cwd);
        }
        "find" => {
            return inspect_find(rest, raw_display, canonical_worktree, resolved_cwd);
        }
        _ => {}
    }

    // Check direct forbidden binaries and inline script escapes.
    match cmd_name.as_str() {
        "sendmail" => {
            return Err(forbidden(
                raw_display,
                "sendmail",
                "direct outbound mail sending via sendmail is forbidden for agents",
            ));
        }
        "msmtp" => {
            return Err(forbidden(
                raw_display,
                "msmtp",
                "direct outbound mail sending via msmtp is forbidden for agents",
            ));
        }
        "git-send-email" => {
            return Err(forbidden(
                raw_display,
                "git send-email",
                "outbound email sending via git-send-email is forbidden for agents",
            ));
        }
        "git-push" => {
            return Err(forbidden(
                raw_display,
                "git push",
                "pushing commits via git-push is forbidden for agents",
            ));
        }
        "git-send-pack" => {
            return Err(forbidden(
                raw_display,
                "git send-pack",
                "pushing objects via git-send-pack is forbidden for agents",
            ));
        }
        "git-http-push" => {
            return Err(forbidden(
                raw_display,
                "git http-push",
                "pushing objects via git-http-push is forbidden for agents",
            ));
        }
        "git-imap-send" => {
            return Err(forbidden(
                raw_display,
                "git imap-send",
                "sending emails via git-imap-send is forbidden for agents",
            ));
        }
        "git-commit" => {
            return inspect_git_commit(rest, raw_display);
        }
        "git-tag" => {
            return inspect_git_tag(rest, raw_display);
        }
        "git" => {
            return inspect_git(rest, raw_display, canonical_worktree, resolved_cwd);
        }
        "b4" => {
            return inspect_b4(rest, raw_display, canonical_worktree, resolved_cwd);
        }
        "gh" => {
            return inspect_gh(rest, raw_display);
        }
        "perl" => {
            inspect_perl(rest, raw_display)?;
            return inspect_script_file_operands(
                rest,
                canonical_worktree,
                resolved_cwd,
                raw_display,
                &["-I", "-M", "-m", "-F"],
                'i',
            );
        }
        "ruby" => {
            inspect_ruby(rest, raw_display)?;
            return inspect_script_file_operands(
                rest,
                canonical_worktree,
                resolved_cwd,
                raw_display,
                &["-I", "-r", "-C", "-E", "-F"],
                'i',
            );
        }
        "node" | "nodejs" => {
            inspect_node(rest, raw_display)?;
            return inspect_fallback_operands(
                &cmd_name,
                rest,
                canonical_worktree,
                resolved_cwd,
                raw_display,
            );
        }
        "awk" | "gawk" | "mawk" | "nawk" => {
            return inspect_awk_operands(rest, canonical_worktree, resolved_cwd, raw_display);
        }
        name if is_python_binary(name) => {
            inspect_python(rest, raw_display)?;
            return inspect_fallback_operands(
                &cmd_name,
                rest,
                canonical_worktree,
                resolved_cwd,
                raw_display,
            );
        }
        _ => {}
    }

    inspect_file_command_or_fallback(
        &cmd_name,
        rest,
        canonical_worktree,
        resolved_cwd,
        raw_display,
    )
}

fn validate_read_path(
    raw_path: &str,
    canonical_worktree: &Path,
    resolved_cwd: &Path,
    raw_display: &str,
) -> Result<PathBuf, GuardrailViolation> {
    if raw_path == "/dev/null" {
        return Ok(PathBuf::from("/dev/null"));
    }
    if raw_path.starts_with('~') || raw_path.contains('$') {
        return Err(GuardrailViolation::PathEscape {
            requested: raw_path.to_owned(),
            resolved: raw_path.to_owned(),
            worktree: canonical_worktree.display().to_string(),
            reason: format!("unexpanded path `{raw_path}` in `{raw_display}`"),
        });
    }
    ensure_confined_path(canonical_worktree, resolved_cwd, Path::new(raw_path))
}

fn is_worktree_root_or_ancestor(canonical_worktree: &Path, resolved: &Path) -> bool {
    resolved == canonical_worktree || canonical_worktree.starts_with(resolved)
}

fn validate_write_path(
    raw_path: &str,
    canonical_worktree: &Path,
    resolved_cwd: &Path,
    raw_display: &str,
) -> Result<PathBuf, GuardrailViolation> {
    if raw_path == "/dev/null" {
        return Ok(PathBuf::from("/dev/null"));
    }
    let resolved = validate_read_path(raw_path, canonical_worktree, resolved_cwd, raw_display)?;
    if is_worktree_git_entry(canonical_worktree, &resolved) {
        return Err(GuardrailViolation::PathEscape {
            requested: raw_path.to_owned(),
            resolved: resolved.display().to_string(),
            worktree: canonical_worktree.display().to_string(),
            reason: format!(
                "modifying or deleting worktree `.git` entry via `{raw_display}` is forbidden"
            ),
        });
    }
    Ok(resolved)
}

fn inspect_file_command_or_fallback(
    cmd_name: &str,
    args: &[String],
    canonical_worktree: &Path,
    resolved_cwd: &Path,
    raw_display: &str,
) -> Result<(), GuardrailViolation> {
    // File utilities must opt into long options explicitly. The per-command
    // parsers below still validate values, paths and positional operands.
    let long_options: Option<&[&str]> = match cmd_name {
        "cargo" => Some(&[
            "--version",
            "--help",
            "--verbose",
            "--quiet",
            "--color",
            "--workspace",
            "--all",
            "--package",
            "--exclude",
            "--all-targets",
            "--lib",
            "--bin",
            "--bins",
            "--test",
            "--tests",
            "--example",
            "--examples",
            "--benches",
            "--doc",
            "--release",
            "--profile",
            "--features",
            "--all-features",
            "--no-default-features",
            "--locked",
            "--offline",
            "--frozen",
            "--jobs",
            "--target",
            "--message-format",
            "--no-run",
            "--no-fail-fast",
            "--check",
        ]),
        "make" | "gmake" => Some(&[
            "--jobs",
            "--keep-going",
            "--silent",
            "--dry-run",
            "--no-print-directory",
            "--print-directory",
            "--version",
            "--help",
            "--output-sync",
        ]),
        "date" => Some(&["--file", "--reference", "--date", "--utc", "--iso-8601"]),
        "sed" => Some(&[
            "--sandbox",
            "--quiet",
            "--silent",
            "--expression",
            "--regexp-extended",
        ]),
        "grep" | "egrep" | "fgrep" | "rg" | "ag" | "ack" => Some(&[
            "--color",
            "--ignore-case",
            "--line-number",
            "--fixed-strings",
            "--word-regexp",
            "--invert-match",
            "--files-with-matches",
            "--count",
            "--recursive",
            "--hidden",
            "--regexp",
            "--file",
            "--exclude-from",
            "--ignore-file",
        ]),
        "chmod" | "chown" | "chgrp" | "cp" | "mv" | "ln" | "install" | "mktemp" | "tar"
        | "bsdtar" | "shuf" | "split" | "csplit" | "iconv" | "fd" | "rsync" | "gzip" | "gunzip"
        | "xz" | "unxz" | "bzip2" | "bunzip2" | "zstd" | "unzstd" | "lz4" | "unlz4" | "lzma"
        | "unlzma" | "compress" | "uncompress" | "link" | "dd" | "zip" | "7z" | "7za" | "7zr"
        | "ar" | "pax" | "xxd" | "dos2unix" | "unix2dos" | "tr" => Some(&[]),
        _ => None,
    };
    if let Some(allowed) = long_options {
        for arg in args.iter().take_while(|arg| *arg != "--") {
            let flag = arg.split_once('=').map_or(arg.as_str(), |(name, _)| name);
            if flag.starts_with("--") && !allowed.contains(&flag) {
                return Err(forbidden(
                    raw_display,
                    cmd_name,
                    "unsupported long option for file utility",
                ));
            }
        }
    }
    match cmd_name {
        // Pure text / status builtins that do not treat operands as file paths
        // (any shell redirections on these commands are already validated).
        "echo" | "printf" | "true" | "false" | "pwd" | "sleep" | "exit" | "return" | "basename"
        | "dirname" | "uname" | "seq" | "expr" | "yes" | "whoami" | "id" => Ok(()),

        // `date` reads files via `-f`/`--file`, stats files via `-r`/`--reference`,
        // and mutates system clock via `-s`/`--set`.
        "date" => inspect_date_operands(args, canonical_worktree, resolved_cwd, raw_display),

        // Mutating / destructive file commands: all path operands must pass write confinement + .git protection.
        // Reject targeting the active worktree root itself on destructive commands.
        "rm" | "unlink" | "rmdir" | "shred" | "tee" | "sponge" | "touch" | "truncate" | "mkdir" =>
            inspect_all_write_operands(cmd_name, args, canonical_worktree, resolved_cwd, raw_display),
        "mktemp" => inspect_mktemp_operands(args, canonical_worktree, resolved_cwd, raw_display),
        "chmod" | "chown" | "chgrp" => inspect_mode_or_owner_command(
            args,
            canonical_worktree,
            resolved_cwd,
            raw_display,
            cmd_name,
        ),

        // Copy / move / link / install / rsync commands.
        "cp" | "mv" | "ln" | "link" | "install" | "rsync" => inspect_copy_move_command(
            cmd_name,
            args,
            canonical_worktree,
            resolved_cwd,
            raw_display,
        ),

        "dd" => inspect_dd_command(args, canonical_worktree, resolved_cwd, raw_display),

        "sed" => inspect_sed_operands(args, canonical_worktree, resolved_cwd, raw_display),

        "sort" => inspect_sort_operands(args, canonical_worktree, resolved_cwd, raw_display),

        // Archive / patch / compression tools: validate targets and block unsafe extraction.
        "tar" | "bsdtar" => {
            inspect_tar_command(args, canonical_worktree, resolved_cwd, raw_display)
        }
        "zip" => inspect_zip_command(args, canonical_worktree, resolved_cwd, raw_display),
        "unzip" | "unrar" => Err(forbidden(
            raw_display,
            cmd_name,
            "archive extraction is forbidden because member paths cannot be verified before extraction",
        )),
        "7z" | "7za" | "7zr" => inspect_7z_command(args, raw_display),
        "cpio" => Err(forbidden(
            raw_display,
            "cpio",
            "`cpio` is forbidden because it extracts unverified member paths or reads dynamic path lists from stdin",
        )),
        "ar" => inspect_ar_command(args, raw_display),
        "pax" => inspect_pax_command(args, raw_display),
        "patch" | "uudecode" | "ed" | "ex" => Err(forbidden(
            raw_display,
            cmd_name,
            "content-derived file writes via this command are forbidden because target paths cannot be verified safely",
        )),
        "gzip" | "gunzip" | "bzip2" | "bunzip2" | "xz" | "unxz" | "zstd" | "unzstd" | "lz4"
        | "unlz4" | "lzma" | "unlzma" | "compress" | "uncompress" => {
            inspect_compress_stdout_only(cmd_name, args, canonical_worktree, resolved_cwd, raw_display)
        }
        "zcat" | "gzcat" | "bzcat" | "xzcat" | "zstdcat" | "lzcat" => inspect_read_operands(
            cmd_name,
            args,
            canonical_worktree,
            resolved_cwd,
            raw_display,
        ),
        "split" => inspect_archive_command(
            cmd_name,
            args,
            canonical_worktree,
            resolved_cwd,
            raw_display,
        ),

        // Read-only search commands where first positional is a pattern unless `-e`/`-f` is given.
        "grep" | "egrep" | "fgrep" | "rg" | "ag" | "ack" => inspect_grep_operands(
            cmd_name,
            args,
            canonical_worktree,
            resolved_cwd,
            raw_display,
        ),

        // `fd` file finder: reject `-x`/`-X` exec flags and validate search roots.
        "fd" => inspect_fd_operands(args, canonical_worktree, resolved_cwd, raw_display),

        // Commands taking positional or flag-specified output files.
        "uniq" => inspect_input_output_command(
            "uniq",
            args,
            canonical_worktree,
            resolved_cwd,
            raw_display,
            &['f', 's', 'w'],
            &["--skip-fields", "--skip-chars", "--check-chars"],
        ),
        "xxd" => inspect_input_output_command(
            "xxd",
            args,
            canonical_worktree,
            resolved_cwd,
            raw_display,
            &['c', 'g', 'l', 's', 'o', 'n'],
            &[],
        ),
        "shuf" => inspect_shuf_operands(args, canonical_worktree, resolved_cwd, raw_display),
        "iconv" => inspect_iconv_operands(args, canonical_worktree, resolved_cwd, raw_display),
        "csplit" => inspect_csplit_operands(args, canonical_worktree, resolved_cwd, raw_display),
        "dos2unix" | "unix2dos" => {
            inspect_newline_conv_operands(args, canonical_worktree, resolved_cwd, raw_display)
        }

        // Read-only file inspection commands with strict per-executable option arity.
        "cat" | "head" | "tail" | "less" | "more" | "nl" | "tac" | "rev" | "wc" | "ls" | "dir"
        | "stat" | "file" | "strings" | "hexdump" | "od" | "base64" | "sha256sum"
        | "sha1sum" | "sha512sum" | "md5sum" | "b2sum" | "shasum" | "cksum" | "sum"
        | "readlink" | "realpath" | "diff" | "cmp" | "comm" | "cut" | "paste" | "join"
        | "fold" | "fmt" | "column" | "tree" | "du" => inspect_read_operands(
            cmd_name,
            args,
            canonical_worktree,
            resolved_cwd,
            raw_display,
        ),

        // Only jq-style filters can replace an inline expression with a file.
        "tr" => Ok(()), // Both sets are literals. Input and output use shell redirections.
        "jq" | "yq" => inspect_filter_operands(cmd_name, args, canonical_worktree, resolved_cwd, raw_display),

        "test" | "[" => inspect_fallback_operands(cmd_name, args, canonical_worktree, resolved_cwd, raw_display),

        // Build tools still require the launch sandbox. Do not silently
        // assign their operand policy to an arbitrary executable.
        "cargo" | "make" | "gmake" | "cmake" | "ninja" | "meson" | "pytest" | "go"
        | "npm" | "pnpm" | "yarn" | "rustfmt" | "clippy-driver" | "clang-format"
        | "clang-tidy" | "rustdoc" | "c++" | "ccache" | "ctest" | "gradle" | "mvn"
        | "qemu-system-riscv64" | "qemu-system-riscv32" | "qemu-system-x86_64"
        | "qemu-system-aarch64" | "qemu-system-arm" | "qemu-riscv64" =>
            inspect_fallback_operands(cmd_name, args, canonical_worktree, resolved_cwd, raw_display),
        name if is_response_file_tool(name) =>
            inspect_fallback_operands(name, args, canonical_worktree, resolved_cwd, raw_display),
        _ => {
            // Preserve specific path denials in the audit record.
            inspect_fallback_operands(cmd_name, args, canonical_worktree, resolved_cwd, raw_display)?;
            Err(forbidden(raw_display, cmd_name, "no command policy for this executable"))
        }
    }
}

fn inspect_date_operands(
    args: &[String],
    canonical_worktree: &Path,
    resolved_cwd: &Path,
    raw_display: &str,
) -> Result<(), GuardrailViolation> {
    let mut after_ddash = false;
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if !after_ddash && arg == "--" {
            after_ddash = true;
            i += 1;
            continue;
        }
        if !after_ddash && matches!(arg.as_str(), "-s" | "--set") {
            return Err(forbidden(
                raw_display,
                &format!("date {arg}"),
                "modifying the system clock via `date -s/--set` is forbidden for agents",
            ));
        }
        if !after_ddash && arg.starts_with("--set=") {
            return Err(forbidden(
                raw_display,
                "date --set",
                "modifying the system clock via `date -s/--set` is forbidden for agents",
            ));
        }
        if !after_ddash && matches!(arg.as_str(), "-f" | "--file" | "-r" | "--reference") {
            let Some(path) = args.get(i + 1) else {
                return Err(GuardrailViolation::InvalidCommand {
                    command: raw_display.to_owned(),
                    reason: format!("date `{arg}` requires a path argument"),
                });
            };
            if !(matches!(arg.as_str(), "-f" | "--file") && path == "-") {
                let _ = validate_read_path(path, canonical_worktree, resolved_cwd, raw_display)?;
            }
            i += 2;
            continue;
        }
        if !after_ddash {
            if let Some(path) = arg
                .strip_prefix("--file=")
                .or_else(|| arg.strip_prefix("--reference="))
            {
                if !(arg.starts_with("--file=") && path == "-") {
                    let _ =
                        validate_read_path(path, canonical_worktree, resolved_cwd, raw_display)?;
                }
                i += 1;
                continue;
            }
            if matches!(arg.as_str(), "-d" | "--date") {
                i += 2;
                continue;
            }
            if arg.starts_with("--date=")
                || arg.starts_with("--iso-8601")
                || arg.starts_with("--rfc-3339")
                || matches!(
                    arg.as_str(),
                    "--debug" | "--resolution" | "--rfc-email" | "--utc" | "--universal"
                )
            {
                i += 1;
                continue;
            }
            if arg.starts_with('-') && !arg.starts_with("--") && arg.len() > 1 {
                let chars: Vec<(usize, char)> = arg[1..].char_indices().collect();
                for (pos, ch) in chars {
                    if ch == 's' {
                        return Err(forbidden(
                            raw_display,
                            "date -s",
                            "modifying the system clock via `date -s/--set` is forbidden for agents",
                        ));
                    }
                    if ch == 'f' || ch == 'r' {
                        let inline = &arg[1 + pos + ch.len_utf8()..];
                        if !inline.is_empty() {
                            if !(ch == 'f' && inline == "-") {
                                let _ = validate_read_path(
                                    inline,
                                    canonical_worktree,
                                    resolved_cwd,
                                    raw_display,
                                )?;
                            }
                        } else if let Some(path) = args.get(i + 1) {
                            if !(ch == 'f' && path == "-") {
                                let _ = validate_read_path(
                                    path,
                                    canonical_worktree,
                                    resolved_cwd,
                                    raw_display,
                                )?;
                            }
                            i += 1;
                        } else {
                            return Err(GuardrailViolation::InvalidCommand {
                                command: raw_display.to_owned(),
                                reason: format!("date `-{ch}` requires a path argument"),
                            });
                        }
                        break;
                    }
                    if ch == 'd' {
                        if 1 + pos + ch.len_utf8() == arg.len() {
                            i += 1;
                        }
                        break;
                    }
                    if ch == 'I' {
                        // `-I` accepts an optional *attached* TIMESPEC only (e.g. `-Iseconds`).
                        break;
                    }
                }
                i += 1;
                continue;
            }
        }
        if !arg.starts_with('+') {
            return Err(forbidden(
                raw_display,
                "date positional",
                "unexpected positional operand to `date` is forbidden for agents",
            ));
        }
        i += 1;
    }
    Ok(())
}

fn inspect_all_write_operands(
    cmd: &str,
    args: &[String],
    canonical_worktree: &Path,
    resolved_cwd: &Path,
    raw_display: &str,
) -> Result<(), GuardrailViolation> {
    let forbid_worktree_root = !matches!(cmd, "mkdir" | "touch");
    let switches = match cmd {
        "rm" => "dfiIrRv",
        "rmdir" | "mkdir" => "pv",
        "tee" => "ai",
        "sponge" => "a",
        "shred" => "fuvxz",
        "touch" => "acm",
        "truncate" => "co",
        _ => "",
    };
    let invalid = || forbidden(raw_display, cmd, "unsupported or incomplete file option");
    let mut options = true;
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        if options && arg == "--" {
            options = false;
            continue;
        }
        if options && arg.starts_with('-') && arg != "-" {
            let (name, attached) = arg
                .split_once('=')
                .filter(|(name, _)| name.starts_with("--"))
                .map_or((arg, None), |(k, v)| (k, Some(v)));
            match (cmd, name) {
                ("touch" | "truncate", "-r" | "--reference") => {
                    let path = attached.or_else(|| args.next()).ok_or_else(invalid)?;
                    validate_read_path(path, canonical_worktree, resolved_cwd, raw_display)?;
                }
                ("mkdir", "-m" | "--mode") | ("truncate", "-s" | "--size") => {
                    attached.or_else(|| args.next()).ok_or_else(invalid)?;
                }
                ("rm", "--force" | "--recursive" | "--verbose")
                | ("mkdir" | "rmdir", "--parents" | "--verbose")
                | ("tee", "--append")
                    if attached.is_none() => {}
                _ if arg[1..].chars().all(|c| switches.contains(c)) => {}
                _ => return Err(invalid()),
            }
            continue;
        }
        let resolved = validate_write_path(arg, canonical_worktree, resolved_cwd, raw_display)?;
        if forbid_worktree_root && is_worktree_root_or_ancestor(canonical_worktree, &resolved) {
            return Err(GuardrailViolation::PathEscape {
                requested: arg.to_owned(),
                resolved: resolved.display().to_string(),
                worktree: canonical_worktree.display().to_string(),
                reason: format!(
                    "destructive operation targeting active worktree root via `{raw_display}` is forbidden"
                ),
            });
        }
    }
    Ok(())
}

fn inspect_mktemp_operands(
    args: &[String],
    canonical_worktree: &Path,
    resolved_cwd: &Path,
    raw_display: &str,
) -> Result<(), GuardrailViolation> {
    let mut i = 0usize;
    let mut after_ddash = false;
    while i < args.len() {
        let arg = &args[i];
        if !after_ddash && arg == "--" {
            after_ddash = true;
            i += 1;
            continue;
        }
        if !after_ddash && (arg == "-p" || arg == "--tmpdir") {
            if let Some(dir) = args.get(i + 1) {
                let _ = validate_write_path(dir, canonical_worktree, resolved_cwd, raw_display)?;
                i += 2;
                continue;
            }
        }
        if !after_ddash {
            if let Some(dir) = arg
                .strip_prefix("--tmpdir=")
                .or_else(|| arg.strip_prefix("-p"))
            {
                if !dir.is_empty() {
                    let _ =
                        validate_write_path(dir, canonical_worktree, resolved_cwd, raw_display)?;
                    i += 1;
                    continue;
                }
            }
            if arg.starts_with('-') && arg.len() > 1 {
                i += 1;
                continue;
            }
        }
        let _ = validate_write_path(arg, canonical_worktree, resolved_cwd, raw_display)?;
        i += 1;
    }
    Ok(())
}

fn inspect_mode_or_owner_command(
    args: &[String],
    canonical_worktree: &Path,
    resolved_cwd: &Path,
    raw_display: &str,
    cmd_name: &str,
) -> Result<(), GuardrailViolation> {
    let mut after_ddash = false;
    let mut skipped_spec = false;
    let mut is_recursive = false;
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if !after_ddash && arg == "--" {
            after_ddash = true;
            i += 1;
            continue;
        }
        if !after_ddash && arg.starts_with('-') && arg.len() > 1 {
            if arg == "--recursive" || (!arg.starts_with("--") && arg[1..].contains('R')) {
                is_recursive = true;
            }
            if let Some(ref_path) = arg.strip_prefix("--reference=") {
                let _ =
                    validate_read_path(ref_path, canonical_worktree, resolved_cwd, raw_display)?;
                skipped_spec = true;
            } else if arg == "--reference" {
                if let Some(ref_path) = args.get(i + 1) {
                    let _ = validate_read_path(
                        ref_path,
                        canonical_worktree,
                        resolved_cwd,
                        raw_display,
                    )?;
                    skipped_spec = true;
                    i += 2;
                    continue;
                }
            }
            i += 1;
            continue;
        }
        if !skipped_spec {
            skipped_spec = true;
            let _ = cmd_name;
            i += 1;
            continue;
        }
        let resolved = validate_write_path(arg, canonical_worktree, resolved_cwd, raw_display)?;
        if is_recursive && is_worktree_root_or_ancestor(canonical_worktree, &resolved) {
            return Err(GuardrailViolation::PathEscape {
                requested: arg.clone(),
                resolved: resolved.display().to_string(),
                worktree: canonical_worktree.display().to_string(),
                reason: format!(
                    "recursive `{cmd_name}` targeting active worktree root via `{raw_display}` is forbidden"
                ),
            });
        }
        i += 1;
    }
    Ok(())
}

fn inspect_copy_move_command(
    cmd_name: &str,
    args: &[String],
    canonical_worktree: &Path,
    resolved_cwd: &Path,
    raw_display: &str,
) -> Result<(), GuardrailViolation> {
    let mut positionals: Vec<&str> = Vec::new();
    let mut target_dir: Option<&str> = None;
    let mut is_recursive = cmd_name == "mv";
    let mut after_ddash = false;
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if !after_ddash && arg == "--" {
            after_ddash = true;
            i += 1;
            continue;
        }
        if !after_ddash && (arg == "-t" || arg == "--target-directory") {
            if let Some(dir) = args.get(i + 1) {
                target_dir = Some(dir.as_str());
                i += 2;
                continue;
            }
        }
        if !after_ddash {
            if let Some(dir) = arg
                .strip_prefix("--target-directory=")
                .or_else(|| arg.strip_prefix("-t"))
            {
                if !dir.is_empty() {
                    target_dir = Some(dir);
                    i += 1;
                    continue;
                }
            }
            if matches!(arg.as_str(), "--recursive" | "--archive") {
                is_recursive = true;
                i += 1;
                continue;
            }
            if cmd_name == "cp" && matches!(arg.as_str(), "--dereference" | "--link") {
                return Err(forbidden(
                    raw_display,
                    &format!("cp {arg}"),
                    "dereferencing symlinks or creating hard links via `cp` is forbidden for agents",
                ));
            }
            if cmd_name == "rsync"
                && (matches!(arg.as_str(), "-e" | "--rsh" | "--rsync-path")
                    || arg.starts_with("--rsh=")
                    || arg.starts_with("--rsync-path=")
                    || (arg.starts_with('-') && !arg.starts_with("--") && arg[1..].contains('e')))
            {
                return Err(forbidden(
                    raw_display,
                    &format!("rsync {arg}"),
                    "command execution flags (-e/--rsh/--rsync-path) in rsync are forbidden for agents",
                ));
            }
            if matches!(
                arg.as_str(),
                "-S" | "--suffix" | "-m" | "--mode" | "-o" | "--owner" | "-g" | "--group"
            ) {
                i += 2;
                continue;
            }
            if arg.starts_with('-') && arg.len() > 1 {
                if cmd_name == "cp"
                    && !arg.starts_with("--")
                    && arg[1..].chars().any(|ch| matches!(ch, 'L' | 'H' | 'l'))
                {
                    return Err(forbidden(
                        raw_display,
                        &format!("cp {arg}"),
                        "dereferencing symlinks (-L/-H) or creating hard links (-l) via `cp` is forbidden for agents",
                    ));
                }
                if !arg.starts_with("--")
                    && arg[1..].chars().any(|ch| matches!(ch, 'r' | 'R' | 'a'))
                {
                    is_recursive = true;
                }
                i += 1;
                continue;
            }
        }
        if cmd_name == "rsync" && is_remote_transfer_spec(arg) {
            return Err(forbidden(
                raw_display,
                "rsync remote target",
                "remote rsync targets are forbidden for agents",
            ));
        }
        positionals.push(arg.as_str());
        i += 1;
    }

    if let Some(dir) = target_dir {
        let dest_resolved =
            validate_write_path(dir, canonical_worktree, resolved_cwd, raw_display)?;
        for src in &positionals {
            if matches!(cmd_name, "mv" | "ln" | "link") {
                let resolved_src =
                    validate_write_path(src, canonical_worktree, resolved_cwd, raw_display)?;
                if cmd_name == "mv"
                    && is_worktree_root_or_ancestor(canonical_worktree, &resolved_src)
                {
                    return Err(GuardrailViolation::PathEscape {
                        requested: (*src).to_owned(),
                        resolved: resolved_src.display().to_string(),
                        worktree: canonical_worktree.display().to_string(),
                        reason: format!(
                            "moving active worktree root via `{raw_display}` is forbidden"
                        ),
                    });
                }
            } else {
                let _ = validate_read_path(src, canonical_worktree, resolved_cwd, raw_display)?;
            }
            validate_effective_dest_entry(
                src,
                &dest_resolved,
                is_recursive,
                canonical_worktree,
                resolved_cwd,
                raw_display,
            )?;
        }
        return Ok(());
    }

    if positionals.is_empty() {
        return Ok(());
    }
    if positionals.len() == 1 {
        let _ = validate_write_path(
            positionals[0],
            canonical_worktree,
            resolved_cwd,
            raw_display,
        )?;
        return Ok(());
    }

    let (dest_raw, sources) = (
        positionals[positionals.len() - 1],
        &positionals[..positionals.len() - 1],
    );
    let dest_resolved =
        validate_write_path(dest_raw, canonical_worktree, resolved_cwd, raw_display)?;
    let dest_is_dir = sources.len() > 1
        || dest_raw.ends_with('/')
        || dest_raw == "."
        || dest_raw == ".."
        || dest_resolved.is_dir();

    for src in sources {
        if matches!(cmd_name, "mv" | "ln" | "link") {
            let resolved_src =
                validate_write_path(src, canonical_worktree, resolved_cwd, raw_display)?;
            if cmd_name == "mv" && is_worktree_root_or_ancestor(canonical_worktree, &resolved_src) {
                return Err(GuardrailViolation::PathEscape {
                    requested: (*src).to_owned(),
                    resolved: resolved_src.display().to_string(),
                    worktree: canonical_worktree.display().to_string(),
                    reason: format!("moving active worktree root via `{raw_display}` is forbidden"),
                });
            }
        } else {
            let _ = validate_read_path(src, canonical_worktree, resolved_cwd, raw_display)?;
        }
        if dest_is_dir {
            validate_effective_dest_entry(
                src,
                &dest_resolved,
                is_recursive,
                canonical_worktree,
                resolved_cwd,
                raw_display,
            )?;
        }
    }
    Ok(())
}

/// Verifies the effective destination path produced when copying, moving, or
/// linking `src_raw` into `dest_dir_resolved`, blocking entries that would land
/// on `<worktree>/.git` (including `cp fixtures/.git .` and `cp -r fixtures/. .`).
fn validate_effective_dest_entry(
    src_raw: &str,
    dest_dir_resolved: &Path,
    is_recursive: bool,
    canonical_worktree: &Path,
    resolved_cwd: &Path,
    raw_display: &str,
) -> Result<(), GuardrailViolation> {
    let trimmed = src_raw.trim_end_matches('/');
    let copies_dir_contents = trimmed == "." || trimmed.ends_with("/.");
    if copies_dir_contents {
        let src_dir = validate_read_path(src_raw, canonical_worktree, resolved_cwd, raw_display)?;
        let candidate_git = dest_dir_resolved.join(".git");
        if is_worktree_git_entry(canonical_worktree, &candidate_git)
            && std::fs::symlink_metadata(src_dir.join(".git")).is_ok()
        {
            return Err(GuardrailViolation::PathEscape {
                requested: src_raw.to_owned(),
                resolved: candidate_git.display().to_string(),
                worktree: canonical_worktree.display().to_string(),
                reason: format!(
                    "copying directory contents containing `.git` into `{}` via `{raw_display}` would overwrite `.git`",
                    dest_dir_resolved.display()
                ),
            });
        }
        return Ok(());
    }

    if let Some(src_name) = Path::new(trimmed).file_name() {
        let effective = dest_dir_resolved.join(src_name);
        let resolved_eff = ensure_confined_path(canonical_worktree, resolved_cwd, &effective)?;
        if is_worktree_git_entry(canonical_worktree, &resolved_eff) {
            return Err(GuardrailViolation::PathEscape {
                requested: src_raw.to_owned(),
                resolved: resolved_eff.display().to_string(),
                worktree: canonical_worktree.display().to_string(),
                reason: format!(
                    "effective destination `{}` in `{raw_display}` targets worktree `.git`",
                    resolved_eff.display()
                ),
            });
        }
        if is_recursive && resolved_eff == canonical_worktree {
            let src_dir =
                validate_read_path(src_raw, canonical_worktree, resolved_cwd, raw_display)?;
            if std::fs::symlink_metadata(src_dir.join(".git")).is_ok() {
                return Err(GuardrailViolation::PathEscape {
                    requested: src_raw.to_owned(),
                    resolved: canonical_worktree.join(".git").display().to_string(),
                    worktree: canonical_worktree.display().to_string(),
                    reason: format!(
                        "recursive copy from `{src_raw}` containing `.git` into worktree root via `{raw_display}` is forbidden"
                    ),
                });
            }
        }
    }
    Ok(())
}

fn inspect_dd_command(
    args: &[String],
    canonical_worktree: &Path,
    resolved_cwd: &Path,
    raw_display: &str,
) -> Result<(), GuardrailViolation> {
    for arg in args {
        if let Some(src) = arg.strip_prefix("if=") {
            let _ = validate_read_path(src, canonical_worktree, resolved_cwd, raw_display)?;
        } else if let Some(dst) = arg.strip_prefix("of=") {
            let _ = validate_write_path(dst, canonical_worktree, resolved_cwd, raw_display)?;
        }
    }
    Ok(())
}

fn inspect_sed_operands(
    args: &[String],
    canonical_worktree: &Path,
    resolved_cwd: &Path,
    raw_display: &str,
) -> Result<(), GuardrailViolation> {
    let mut in_place = false;
    let mut sandbox = false;
    let mut exprs: Vec<String> = Vec::new();
    let mut positionals: Vec<&str> = Vec::new();
    let mut after_ddash = false;
    let mut i = 0usize;

    while i < args.len() {
        let arg = &args[i];
        if !after_ddash && arg == "--" {
            after_ddash = true;
            i += 1;
            continue;
        }
        if !after_ddash && arg == "--sandbox" {
            sandbox = true;
            i += 1;
            continue;
        }
        if !after_ddash && arg.starts_with("--in-place") {
            in_place = true;
            i += 1;
            continue;
        }
        if !after_ddash && (arg == "-f" || arg == "--file" || arg.starts_with("--file=")) {
            return Err(forbidden(
                raw_display,
                "sed -f/--file",
                "executing unchecked sed script files via -f/--file is forbidden for agents",
            ));
        }
        if !after_ddash && (arg == "-e" || arg == "--expression") {
            let Some(expr) = args.get(i + 1) else {
                return Err(GuardrailViolation::InvalidCommand {
                    command: raw_display.to_owned(),
                    reason: format!("sed `{arg}` requires an expression argument"),
                });
            };
            exprs.push(expr.clone());
            i += 2;
            continue;
        }
        if !after_ddash {
            if let Some(expr) = arg.strip_prefix("--expression=") {
                exprs.push(expr.to_owned());
                i += 1;
                continue;
            }
        }
        if !after_ddash && arg.starts_with('-') && !arg.starts_with("--") && arg.len() > 1 {
            let chars: Vec<(usize, char)> = arg[1..].char_indices().collect();
            for (pos, ch) in chars {
                match ch {
                    'i' => in_place = true,
                    'f' => {
                        return Err(forbidden(
                            raw_display,
                            "sed -f",
                            "executing unchecked sed script files via -f is forbidden for agents",
                        ));
                    }
                    'e' => {
                        let inline = &arg[1 + pos + ch.len_utf8()..];
                        if !inline.is_empty() {
                            exprs.push(inline.to_owned());
                        } else {
                            let Some(expr) = args.get(i + 1) else {
                                return Err(GuardrailViolation::InvalidCommand {
                                    command: raw_display.to_owned(),
                                    reason: "sed `-e` requires an expression argument".to_owned(),
                                });
                            };
                            exprs.push(expr.clone());
                            i += 1;
                        }
                        break;
                    }
                    'n' | 'E' | 'r' | 's' | 'u' | 'z' | 'b' => {}
                    _ => return Err(forbidden(raw_display, "sed", "unsupported short option")),
                }
            }
            i += 1;
            continue;
        }
        if !after_ddash && arg.starts_with("--") {
            i += 1;
            continue;
        }
        positionals.push(arg.as_str());
        i += 1;
    }

    let has_expr = !exprs.is_empty();
    let files = if has_expr {
        &positionals[..]
    } else if let Some((prog, rest_files)) = positionals.split_first() {
        exprs.push((*prog).to_owned());
        rest_files
    } else {
        &[]
    };

    if !sandbox {
        for expr in &exprs {
            validate_sed_program(expr, raw_display)?;
        }
    }

    for file in files {
        if in_place {
            let _ = validate_write_path(file, canonical_worktree, resolved_cwd, raw_display)?;
        } else {
            let _ = validate_read_path(file, canonical_worktree, resolved_cwd, raw_display)?;
        }
    }
    Ok(())
}

/// Strictly validates a `sed` program string, rejecting shell execution (`e`),
/// file read/write commands (`r`, `R`, `w`, `W`), and substitution `e`/`w`/`W`
/// flags (including after addresses, braces, semicolons, newlines, or `!`).
fn validate_sed_program(program: &str, raw_display: &str) -> Result<(), GuardrailViolation> {
    let chars: Vec<char> = program.chars().collect();
    let mut i = 0usize;

    while i < chars.len() {
        // Skip whitespace, separators, and grouping braces.
        while i < chars.len() && matches!(chars[i], ' ' | '\t' | '\r' | '\n' | ';' | '{' | '}') {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        // Comment runs until newline.
        if chars[i] == '#' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }

        // Skip up to two optional addresses separated by `,`.
        i = skip_sed_address(&chars, i, raw_display)?;
        while i < chars.len() && matches!(chars[i], ' ' | '\t') {
            i += 1;
        }
        if i < chars.len() && chars[i] == ',' {
            i += 1;
            while i < chars.len() && matches!(chars[i], ' ' | '\t') {
                i += 1;
            }
            i = skip_sed_address(&chars, i, raw_display)?;
            while i < chars.len() && matches!(chars[i], ' ' | '\t') {
                i += 1;
            }
        }
        // Skip optional negation `!` and whitespace.
        while i < chars.len() && matches!(chars[i], '!' | ' ' | '\t') {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }

        let cmd = chars[i];
        i += 1;
        match cmd {
            '{' | '}' | ';' | '\n' => continue,
            'e' | 'r' | 'R' | 'w' | 'W' => {
                return Err(forbidden(
                    raw_display,
                    &format!("sed `{cmd}`"),
                    &format!(
                        "sed command `{cmd}` (shell execution or file I/O) is forbidden for agents"
                    ),
                ));
            }
            's' => {
                i = validate_sed_subst(&chars, i, raw_display)?;
            }
            'y' => {
                i = validate_sed_translit(&chars, i, raw_display)?;
            }
            'a' | 'i' | 'c' => {
                while i < chars.len() {
                    if chars[i] == '\\' && chars.get(i + 1) == Some(&'\n') {
                        i += 2;
                        continue;
                    }
                    if chars[i] == '\n' {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
            }
            ':' | 'b' | 't' | 'T' => {
                while i < chars.len() && !matches!(chars[i], ';' | '\n' | '}') {
                    i += 1;
                }
            }
            _ => {
                while i < chars.len() && !matches!(chars[i], ';' | '\n' | '}') {
                    i += 1;
                }
            }
        }
    }

    Ok(())
}

fn skip_sed_address(
    chars: &[char],
    mut i: usize,
    raw_display: &str,
) -> Result<usize, GuardrailViolation> {
    if i >= chars.len() {
        return Ok(i);
    }
    match chars[i] {
        '$' => {
            i += 1;
        }
        '0'..='9' => {
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
            if i < chars.len() && matches!(chars[i], '~' | '+') {
                i += 1;
                while i < chars.len() && chars[i].is_ascii_digit() {
                    i += 1;
                }
            }
        }
        '/' => {
            i = scan_sed_delimited(chars, i + 1, '/', true, raw_display)?;
        }
        '\\' if i + 1 < chars.len() => {
            let delim = chars[i + 1];
            i = scan_sed_delimited(chars, i + 2, delim, true, raw_display)?;
        }
        _ => {}
    }
    Ok(i)
}

fn validate_sed_subst(
    chars: &[char],
    i: usize,
    raw_display: &str,
) -> Result<usize, GuardrailViolation> {
    let Some(&delim) = chars.get(i) else {
        return Err(GuardrailViolation::InvalidCommand {
            command: raw_display.to_owned(),
            reason: "unterminated sed substitution command".to_owned(),
        });
    };
    if matches!(delim, '\n' | '\\') {
        return Err(GuardrailViolation::InvalidCommand {
            command: raw_display.to_owned(),
            reason: "unsupported delimiter in sed substitution command".to_owned(),
        });
    }
    let after_pat = scan_sed_delimited(chars, i + 1, delim, true, raw_display)?;
    let mut j = scan_sed_delimited(chars, after_pat, delim, false, raw_display)?;
    while j < chars.len() && !matches!(chars[j], ';' | '\n' | '}') {
        let f = chars[j];
        if matches!(f, 'e' | 'w' | 'W') {
            return Err(forbidden(
                raw_display,
                &format!("sed s///{f}"),
                &format!(
                    "sed substitution flag `{f}` (shell execution or file write) is forbidden for agents"
                ),
            ));
        }
        j += 1;
    }
    Ok(j)
}

fn validate_sed_translit(
    chars: &[char],
    i: usize,
    raw_display: &str,
) -> Result<usize, GuardrailViolation> {
    let Some(&delim) = chars.get(i) else {
        return Err(GuardrailViolation::InvalidCommand {
            command: raw_display.to_owned(),
            reason: "unterminated sed transliteration command".to_owned(),
        });
    };
    if matches!(delim, '\n' | '\\') {
        return Err(GuardrailViolation::InvalidCommand {
            command: raw_display.to_owned(),
            reason: "unsupported delimiter in sed transliteration command".to_owned(),
        });
    }
    let after_src = scan_sed_delimited(chars, i + 1, delim, false, raw_display)?;
    scan_sed_delimited(chars, after_src, delim, false, raw_display)
}

fn scan_sed_delimited(
    chars: &[char],
    mut i: usize,
    delim: char,
    track_brackets: bool,
    raw_display: &str,
) -> Result<usize, GuardrailViolation> {
    let mut in_bracket = false;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '\\' {
            i = i.saturating_add(2);
            continue;
        }
        if track_brackets {
            if !in_bracket && ch == '[' {
                in_bracket = true;
                i += 1;
                if chars.get(i) == Some(&'^') {
                    i += 1;
                }
                if chars.get(i) == Some(&']') {
                    i += 1;
                }
                continue;
            }
            if in_bracket && ch == ']' {
                in_bracket = false;
                i += 1;
                continue;
            }
        }
        if !in_bracket && ch == delim {
            return Ok(i + 1);
        }
        i += 1;
    }
    Err(GuardrailViolation::InvalidCommand {
        command: raw_display.to_owned(),
        reason: "unterminated delimited section in sed program".to_owned(),
    })
}

fn inspect_sort_operands(
    args: &[String],
    canonical_worktree: &Path,
    resolved_cwd: &Path,
    raw_display: &str,
) -> Result<(), GuardrailViolation> {
    // GNU long options accept unique prefixes. Only admit exact spellings
    // with known arity, and never infer that an unknown flag is harmless.
    let mut args = args.iter().map(String::as_str);
    let invalid = || forbidden(raw_display, "sort", "unsupported or incomplete sort option");
    while let Some(arg) = args.next() {
        match arg {
            "--" => {
                for path in args {
                    validate_read_path(path, canonical_worktree, resolved_cwd, raw_display)?;
                }
                break;
            }
            "-o" | "--output" => {
                validate_write_path(
                    args.next().ok_or_else(invalid)?,
                    canonical_worktree,
                    resolved_cwd,
                    raw_display,
                )?;
            }
            "-k" | "-t" | "-S" | "--key" | "--field-separator" | "--buffer-size" => {
                args.next().ok_or_else(invalid)?;
            }
            "--reverse"
            | "--unique"
            | "--numeric-sort"
            | "--human-numeric-sort"
            | "--stable"
            | "--ignore-case"
            | "--version-sort"
            | "--zero-terminated"
            | "--check"
            | "--merge"
            | "--ignore-leading-blanks" => {}
            "-" => {}
            _ if arg.starts_with('-') => {
                if let Some(path) = arg
                    .strip_prefix("--output=")
                    .or_else(|| arg.strip_prefix("-o"))
                {
                    validate_write_path(path, canonical_worktree, resolved_cwd, raw_display)?;
                } else if !(arg[1..].chars().all(|c| "bdfgiMhnRrVcmCsuz".contains(c))
                    || matches!(
                        arg.split_once('='),
                        Some(("--key" | "--field-separator" | "--buffer-size", _))
                    )
                    || arg.starts_with("-k")
                    || arg.starts_with("-t")
                    || arg.starts_with("-S"))
                {
                    return Err(invalid());
                }
            }
            _ => {
                validate_read_path(arg, canonical_worktree, resolved_cwd, raw_display)?;
            }
        }
    }
    Ok(())
}

fn inspect_7z_command(args: &[String], raw_display: &str) -> Result<(), GuardrailViolation> {
    if args.iter().any(|a| a == "x" || a == "e") {
        return Err(forbidden(
            raw_display,
            "7z extract",
            "archive extraction via `7z x/e` is forbidden because member paths cannot be verified before extraction",
        ));
    }
    Ok(())
}

fn inspect_ar_command(args: &[String], raw_display: &str) -> Result<(), GuardrailViolation> {
    if args.iter().any(|a| a.starts_with('@') && a.len() > 1) {
        return Err(forbidden(
            raw_display,
            "ar @file",
            "response-file arguments (`@file`) in `ar` are forbidden for agents",
        ));
    }
    if let Some(op) = args.first() {
        let stripped = op.trim_start_matches('-');
        if op == "--extract" || stripped.contains('x') {
            return Err(forbidden(
                raw_display,
                "ar x",
                "archive extraction via `ar` is forbidden because member paths cannot be verified before extraction",
            ));
        }
    }
    Ok(())
}

fn inspect_pax_command(args: &[String], raw_display: &str) -> Result<(), GuardrailViolation> {
    for arg in args {
        if arg == "--" {
            break;
        }
        if arg == "-r" || (arg.starts_with('-') && !arg.starts_with("--") && arg[1..].contains('r'))
        {
            return Err(forbidden(
                raw_display,
                "pax -r",
                "archive extraction via `pax -r` is forbidden because member paths cannot be verified before extraction",
            ));
        }
    }
    Ok(())
}

fn inspect_tar_command(
    args: &[String],
    canonical_worktree: &Path,
    resolved_cwd: &Path,
    raw_display: &str,
) -> Result<(), GuardrailViolation> {
    let force_local = args.iter().any(|a| a == "--force-local");
    let mut after_ddash = false;
    let mut i = 0usize;

    // Reject old-style bundled tar options containing `x` or `h` (e.g. `tar xf`, `tar chf`).
    if let Some(first) = args.first() {
        if !first.starts_with('-') && first.contains('x') {
            return Err(forbidden(
                raw_display,
                "tar x",
                "archive extraction via `tar` is forbidden because member paths cannot be verified before extraction",
            ));
        }
        if !first.starts_with('-') && first.contains('h') {
            return Err(forbidden(
                raw_display,
                "tar h",
                "dereferencing symlinks via `tar -h/--dereference` is forbidden for agents",
            ));
        }
        if !first.starts_with('-') && first.contains('T') {
            return Err(forbidden(
                raw_display,
                "tar T",
                "file-supplied member lists via `tar -T/--files-from` are forbidden for agents",
            ));
        }
        if !first.starts_with('-') && first.contains('f') {
            if let Some(archive) = args.get(1) {
                check_tar_archive_path(
                    archive,
                    force_local,
                    canonical_worktree,
                    resolved_cwd,
                    raw_display,
                )?;
                i = 2;
            }
        }
    }

    while i < args.len() {
        let arg = &args[i];
        if !after_ddash && arg == "--" {
            after_ddash = true;
            i += 1;
            continue;
        }
        if !after_ddash {
            // Reject archive extraction fail-closed (member paths cannot be guaranteed).
            if matches!(arg.as_str(), "-x" | "--extract" | "--get") {
                return Err(forbidden(
                    raw_display,
                    &format!("tar {arg}"),
                    "archive extraction via `tar` is forbidden because member paths cannot be verified before extraction",
                ));
            }
            // Reject command-execution, remote-shell, and absolute-path options unconditionally.
            if matches!(
                arg.as_str(),
                "--checkpoint-action"
                    | "--to-command"
                    | "--use-compress-program"
                    | "--rsh-command"
                    | "--rmt-command"
                    | "--new-volume-script"
                    | "--info-script"
                    | "--absolute-names"
                    | "--dereference"
            ) || arg.starts_with("--checkpoint-action=")
                || arg.starts_with("--to-command=")
                || arg.starts_with("--use-compress-program=")
                || arg.starts_with("--rsh-command=")
                || arg.starts_with("--rmt-command=")
                || arg.starts_with("--new-volume-script=")
                || arg.starts_with("--info-script=")
            {
                return Err(forbidden(
                    raw_display,
                    &format!("tar {arg}"),
                    "command execution or absolute-path tar options are forbidden for agents",
                ));
            }
            if arg == "-C" || arg == "--directory" {
                if let Some(dir) = args.get(i + 1) {
                    let _ =
                        validate_write_path(dir, canonical_worktree, resolved_cwd, raw_display)?;
                    i += 2;
                    continue;
                }
            }
            if let Some(dir) = arg.strip_prefix("--directory=") {
                let _ = validate_write_path(dir, canonical_worktree, resolved_cwd, raw_display)?;
                i += 1;
                continue;
            }
            if matches!(arg.as_str(), "-T" | "--files-from" | "--add-file")
                || arg.starts_with("--files-from=")
                || arg.starts_with("--add-file=")
            {
                return Err(forbidden(
                    raw_display,
                    &format!("tar {arg}"),
                    "file-supplied member lists via `tar -T/--files-from/--add-file` are forbidden for agents",
                ));
            }
            if arg == "-X" || arg == "--exclude-from" {
                if let Some(path) = args.get(i + 1) {
                    let _ =
                        validate_read_path(path, canonical_worktree, resolved_cwd, raw_display)?;
                    i += 2;
                    continue;
                }
            }
            if let Some(path) = arg.strip_prefix("--exclude-from=") {
                let _ = validate_read_path(path, canonical_worktree, resolved_cwd, raw_display)?;
                i += 1;
                continue;
            }
            if arg == "-g" || arg == "--listed-incremental" {
                if let Some(path) = args.get(i + 1) {
                    let _ =
                        validate_write_path(path, canonical_worktree, resolved_cwd, raw_display)?;
                    i += 2;
                    continue;
                }
            }
            if let Some(path) = arg.strip_prefix("--listed-incremental=") {
                let _ = validate_write_path(path, canonical_worktree, resolved_cwd, raw_display)?;
                i += 1;
                continue;
            }
            if arg == "-f" || arg == "--file" {
                if let Some(archive) = args.get(i + 1) {
                    check_tar_archive_path(
                        archive,
                        force_local,
                        canonical_worktree,
                        resolved_cwd,
                        raw_display,
                    )?;
                    i += 2;
                    continue;
                }
            }
            if let Some(archive) = arg.strip_prefix("--file=") {
                check_tar_archive_path(
                    archive,
                    force_local,
                    canonical_worktree,
                    resolved_cwd,
                    raw_display,
                )?;
                i += 1;
                continue;
            }
            if arg.starts_with('-') && !arg.starts_with("--") && arg.len() > 1 {
                let chars: Vec<(usize, char)> = arg[1..].char_indices().collect();
                let mut skip_next = 0usize;
                for (pos, ch) in chars {
                    if ch == 'x' {
                        return Err(forbidden(
                            raw_display,
                            "tar -x",
                            "archive extraction via `tar` is forbidden because member paths cannot be verified before extraction",
                        ));
                    }
                    if matches!(ch, 'I' | 'F' | 'P' | 'h') {
                        return Err(forbidden(
                            raw_display,
                            &format!("tar -{ch}"),
                            "command execution, absolute-path, or symlink-dereferencing tar options are forbidden for agents",
                        ));
                    }
                    if ch == 'f' {
                        let inline = &arg[1 + pos + ch.len_utf8()..];
                        if !inline.is_empty() {
                            check_tar_archive_path(
                                inline,
                                force_local,
                                canonical_worktree,
                                resolved_cwd,
                                raw_display,
                            )?;
                        } else if let Some(archive) = args.get(i + 1 + skip_next) {
                            check_tar_archive_path(
                                archive,
                                force_local,
                                canonical_worktree,
                                resolved_cwd,
                                raw_display,
                            )?;
                            skip_next += 1;
                        }
                        break;
                    }
                    if ch == 'C' {
                        let inline = &arg[1 + pos + ch.len_utf8()..];
                        if !inline.is_empty() {
                            let _ = validate_write_path(
                                inline,
                                canonical_worktree,
                                resolved_cwd,
                                raw_display,
                            )?;
                        } else if let Some(dir) = args.get(i + 1 + skip_next) {
                            let _ = validate_write_path(
                                dir,
                                canonical_worktree,
                                resolved_cwd,
                                raw_display,
                            )?;
                            skip_next += 1;
                        }
                        break;
                    }
                    if ch == 'T' {
                        return Err(forbidden(
                            raw_display,
                            "tar -T",
                            "file-supplied member lists via `tar -T/--files-from` are forbidden for agents",
                        ));
                    }
                    if ch == 'X' {
                        let inline = &arg[1 + pos + ch.len_utf8()..];
                        if !inline.is_empty() {
                            let _ = validate_read_path(
                                inline,
                                canonical_worktree,
                                resolved_cwd,
                                raw_display,
                            )?;
                        } else if let Some(path) = args.get(i + 1 + skip_next) {
                            let _ = validate_read_path(
                                path,
                                canonical_worktree,
                                resolved_cwd,
                                raw_display,
                            )?;
                            skip_next += 1;
                        }
                        break;
                    }
                }
                i += 1 + skip_next;
                continue;
            }
            if arg.starts_with("--") {
                if let Some((_, val)) = arg.split_once('=') {
                    if looks_like_path_operand(val) {
                        let _ = validate_write_path(
                            val,
                            canonical_worktree,
                            resolved_cwd,
                            raw_display,
                        )?;
                    }
                }
                i += 1;
                continue;
            }
        }
        let _ = validate_write_path(arg, canonical_worktree, resolved_cwd, raw_display)?;
        i += 1;
    }
    Ok(())
}

fn check_tar_archive_path(
    archive: &str,
    force_local: bool,
    canonical_worktree: &Path,
    resolved_cwd: &Path,
    raw_display: &str,
) -> Result<(), GuardrailViolation> {
    if !force_local && is_remote_transfer_spec(archive) {
        return Err(forbidden(
            raw_display,
            "tar remote archive",
            "remote `host:file` tar archive paths are forbidden for agents",
        ));
    }
    let _ = validate_write_path(archive, canonical_worktree, resolved_cwd, raw_display)?;
    Ok(())
}

fn inspect_zip_command(
    args: &[String],
    canonical_worktree: &Path,
    resolved_cwd: &Path,
    raw_display: &str,
) -> Result<(), GuardrailViolation> {
    let mut after_ddash = false;
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if !after_ddash && arg == "--" {
            after_ddash = true;
            i += 1;
            continue;
        }
        if !after_ddash
            && (arg == "-TT"
                || arg.starts_with("-TT")
                || arg == "--unzip-command"
                || arg.starts_with("--unzip-command="))
        {
            return Err(forbidden(
                raw_display,
                "zip -TT/--unzip-command",
                "command execution via `zip -TT`/`--unzip-command` is forbidden for agents",
            ));
        }
        if !after_ddash && arg.starts_with('-') && arg.len() > 1 {
            i += 1;
            continue;
        }
        let _ = validate_write_path(arg, canonical_worktree, resolved_cwd, raw_display)?;
        i += 1;
    }
    Ok(())
}

fn is_remote_transfer_spec(spec: &str) -> bool {
    spec.starts_with("rsync://")
        || spec
            .split_once(':')
            .is_some_and(|(host, _)| !host.is_empty() && !host.contains('/') && host != ".")
}

fn inspect_archive_command(
    cmd_name: &str,
    args: &[String],
    canonical_worktree: &Path,
    resolved_cwd: &Path,
    raw_display: &str,
) -> Result<(), GuardrailViolation> {
    let mut after_ddash = false;
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if !after_ddash && arg == "--" {
            after_ddash = true;
            i += 1;
            continue;
        }
        if !after_ddash
            && cmd_name == "split"
            && (arg == "--filter" || arg.starts_with("--filter="))
        {
            return Err(forbidden(
                raw_display,
                "split --filter",
                "external command execution via `split --filter` is forbidden for agents",
            ));
        }
        if !after_ddash
            && matches!(
                arg.as_str(),
                "-C" | "-d" | "-o" | "-f" | "-i" | "--directory"
            )
        {
            if let Some(path) = args.get(i + 1) {
                let _ = validate_write_path(path, canonical_worktree, resolved_cwd, raw_display)?;
                i += 2;
                continue;
            }
        }
        if !after_ddash && arg.starts_with('-') && arg.len() > 1 {
            if let Some((_, val)) = arg.split_once('=') {
                if looks_like_path_operand(val) {
                    let _ =
                        validate_write_path(val, canonical_worktree, resolved_cwd, raw_display)?;
                }
            }
            i += 1;
            continue;
        }
        let _ = validate_write_path(arg, canonical_worktree, resolved_cwd, raw_display)?;
        i += 1;
    }
    Ok(())
}

fn inspect_script_file_operands(
    args: &[String],
    canonical_worktree: &Path,
    resolved_cwd: &Path,
    raw_display: &str,
    value_flags: &[&str],
    in_place_flag: char,
) -> Result<(), GuardrailViolation> {
    let mut in_place = false;
    let mut after_ddash = false;
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if !after_ddash && arg == "--" {
            after_ddash = true;
            i += 1;
            continue;
        }
        if !after_ddash && value_flags.contains(&arg.as_str()) {
            i += 2;
            continue;
        }
        if !after_ddash && arg.starts_with('-') && !arg.starts_with("--") && arg.len() > 1 {
            if arg[1..].starts_with(in_place_flag) || arg[1..].contains(in_place_flag) {
                in_place = true;
            }
            i += 1;
            continue;
        }
        if !after_ddash && arg.starts_with("--") {
            i += 1;
            continue;
        }
        if in_place {
            let _ = validate_write_path(arg, canonical_worktree, resolved_cwd, raw_display)?;
        } else {
            let _ = validate_read_path(arg, canonical_worktree, resolved_cwd, raw_display)?;
        }
        i += 1;
    }
    Ok(())
}

fn inspect_awk_operands(
    args: &[String],
    canonical_worktree: &Path,
    resolved_cwd: &Path,
    raw_display: &str,
) -> Result<(), GuardrailViolation> {
    let mut positionals: Vec<&str> = Vec::new();
    let mut after_ddash = false;
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if !after_ddash && arg == "--" {
            after_ddash = true;
            i += 1;
            continue;
        }
        if !after_ddash && matches!(arg.as_str(), "-F" | "-v" | "--field-separator" | "--assign") {
            i += 2;
            continue;
        }
        if !after_ddash && arg.starts_with('-') && arg.len() > 1 {
            if !arg.starts_with("-F") && !arg.starts_with("-v") {
                return Err(forbidden(
                    raw_display,
                    "awk",
                    "only field separators and variable assignments are supported",
                ));
            }
            i += 1;
            continue;
        }
        positionals.push(arg.as_str());
        i += 1;
    }
    if let Some((prog, files)) = positionals.split_first() {
        validate_awk_program(prog, raw_display)?;
        for file in files {
            let _ = validate_read_path(file, canonical_worktree, resolved_cwd, raw_display)?;
        }
    }
    Ok(())
}

fn validate_awk_program(program: &str, raw_display: &str) -> Result<(), GuardrailViolation> {
    let chars: Vec<char> = program.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '#' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if ch == '"' {
            i += 1;
            while i < chars.len() {
                if chars[i] == '\\' {
                    i += 2;
                    continue;
                }
                if chars[i] == '"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if ch == '@' {
            let start = i + 1;
            let mut end = start;
            while end < chars.len() && (chars[end].is_ascii_alphanumeric() || chars[end] == '_') {
                end += 1;
            }
            let directive: String = chars[start..end].iter().collect();
            let lower = directive.to_ascii_lowercase();
            if matches!(lower.as_str(), "load" | "include") {
                return Err(forbidden(
                    raw_display,
                    &format!("awk @{lower}"),
                    &format!("awk directive `@{lower}` is forbidden for agents"),
                ));
            }
            i = end;
            continue;
        }
        if ch == '|' || ch == '>' {
            return Err(forbidden(
                raw_display,
                &format!("awk `{ch}`"),
                "awk pipe and output file redirections are forbidden for agents",
            ));
        }
        if ch.is_ascii_alphabetic() || ch == '_' {
            let start = i;
            let mut end = start;
            while end < chars.len() && (chars[end].is_ascii_alphanumeric() || chars[end] == '_') {
                end += 1;
            }
            let ident: String = chars[start..end].iter().collect();
            let lower = ident.to_ascii_lowercase();
            if matches!(lower.as_str(), "system" | "getline" | "close" | "fflush") {
                return Err(forbidden(
                    raw_display,
                    &format!("awk {lower}"),
                    &format!("awk I/O or execution primitive `{lower}` is forbidden for agents"),
                ));
            }
            i = end;
            continue;
        }
        i += 1;
    }
    Ok(())
}

fn inspect_fd_operands(
    args: &[String],
    canonical_worktree: &Path,
    resolved_cwd: &Path,
    raw_display: &str,
) -> Result<(), GuardrailViolation> {
    let mut has_pattern = false;
    let mut positionals: Vec<&str> = Vec::new();
    let mut after_ddash = false;
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if !after_ddash && arg == "--" {
            after_ddash = true;
            i += 1;
            continue;
        }
        if !after_ddash
            && (matches!(arg.as_str(), "-x" | "--exec" | "-X" | "--exec-batch")
                || arg.starts_with("--exec=")
                || arg.starts_with("--exec-batch="))
        {
            return Err(forbidden(
                raw_display,
                &format!("fd {arg}"),
                "executing commands via `fd -x/-X` is forbidden for agents",
            ));
        }
        if !after_ddash && arg == "--search-path" {
            if let Some(p) = args.get(i + 1) {
                let _ = validate_read_path(p, canonical_worktree, resolved_cwd, raw_display)?;
                has_pattern = true;
                i += 2;
                continue;
            }
        }
        if !after_ddash {
            if let Some(p) = arg.strip_prefix("--search-path=") {
                let _ = validate_read_path(p, canonical_worktree, resolved_cwd, raw_display)?;
                has_pattern = true;
                i += 1;
                continue;
            }
            if matches!(
                arg.as_str(),
                "-e" | "-E"
                    | "-t"
                    | "-d"
                    | "-S"
                    | "-c"
                    | "-j"
                    | "--extension"
                    | "--exclude"
                    | "--type"
                    | "--max-depth"
                    | "--size"
                    | "--color"
                    | "--threads"
                    | "--changed-within"
                    | "--changed-before"
                    | "--owner"
            ) {
                i += 2;
                continue;
            }
            if arg == "--ignore-file" {
                if let Some(f) = args.get(i + 1) {
                    let _ = validate_read_path(f, canonical_worktree, resolved_cwd, raw_display)?;
                    i += 2;
                    continue;
                }
            }
            if let Some(f) = arg.strip_prefix("--ignore-file=") {
                let _ = validate_read_path(f, canonical_worktree, resolved_cwd, raw_display)?;
                i += 1;
                continue;
            }
            if arg == "--follow" {
                return Err(forbidden(
                    raw_display,
                    "fd --follow",
                    "following symlinks via `fd -L/--follow` is forbidden for agents",
                ));
            }
            if arg.starts_with('-') && arg.len() > 1 {
                for (offset, flag) in arg[1..].char_indices() {
                    if "eEtdScj".contains(flag) {
                        if offset + 2 == arg.len() {
                            i += 1;
                            if i == args.len() {
                                return Err(forbidden(raw_display, "fd", "missing option value"));
                            }
                        }
                        break;
                    }
                    if !"HIusigFp0lahV".contains(flag) {
                        return Err(forbidden(raw_display, "fd", "unsupported search option"));
                    }
                }
                i += 1;
                continue;
            }
        }
        positionals.push(arg.as_str());
        i += 1;
    }

    let roots = if has_pattern {
        &positionals[..]
    } else if !positionals.is_empty() {
        &positionals[1..]
    } else {
        &[]
    };
    for root in roots {
        let _ = validate_read_path(root, canonical_worktree, resolved_cwd, raw_display)?;
    }
    Ok(())
}

fn inspect_grep_operands(
    cmd_name: &str,
    args: &[String],
    canonical_worktree: &Path,
    resolved_cwd: &Path,
    raw_display: &str,
) -> Result<(), GuardrailViolation> {
    let is_rg = cmd_name == "rg";
    let mut has_explicit_pattern = false;
    let mut positionals: Vec<&str> = Vec::new();
    let mut after_ddash = false;
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if !after_ddash && arg == "--" {
            after_ddash = true;
            i += 1;
            continue;
        }
        if !after_ddash
            && is_rg
            && (matches!(arg.as_str(), "--pre" | "--pre-glob")
                || arg.starts_with("--pre=")
                || arg.starts_with("--pre-glob="))
        {
            return Err(forbidden(
                raw_display,
                &format!("rg {arg}"),
                "external preprocessor execution via `rg --pre` is forbidden for agents",
            ));
        }
        if !after_ddash && is_rg && arg == "--follow" {
            return Err(forbidden(
                raw_display,
                "rg --follow",
                "following symlinks via `rg -L/--follow` is forbidden for agents",
            ));
        }
        if !after_ddash && !is_rg && arg == "--dereference-recursive" {
            return Err(forbidden(
                raw_display,
                "grep --dereference-recursive",
                "symlink-following recursive search via `grep -R/--dereference-recursive` is forbidden for agents",
            ));
        }
        if !after_ddash
            && matches!(arg.as_str(), "-e" | "--regexp" | "-f" | "--file")
            && args.get(i + 1).is_none()
        {
            return Err(forbidden(
                raw_display,
                cmd_name,
                "missing pattern or pattern file",
            ));
        }
        if !after_ddash && matches!(arg.as_str(), "-e" | "--regexp") {
            has_explicit_pattern = true;
            i += 2;
            continue;
        }
        if !after_ddash && matches!(arg.as_str(), "-f" | "--file") {
            has_explicit_pattern = true;
            if let Some(pfile) = args.get(i + 1) {
                let _ = validate_read_path(pfile, canonical_worktree, resolved_cwd, raw_display)?;
            }
            i += 2;
            continue;
        }
        if !after_ddash && (arg == "--exclude-from" || (is_rg && arg == "--ignore-file")) {
            if let Some(pfile) = args.get(i + 1) {
                let _ = validate_read_path(pfile, canonical_worktree, resolved_cwd, raw_display)?;
            }
            i += 2;
            continue;
        }
        if !after_ddash {
            if let Some(pfile) = arg.strip_prefix("--exclude-from=").or_else(|| {
                if is_rg {
                    arg.strip_prefix("--ignore-file=")
                } else {
                    None
                }
            }) {
                let _ = validate_read_path(pfile, canonical_worktree, resolved_cwd, raw_display)?;
                i += 1;
                continue;
            }
        }

        let takes_sep_value = if is_rg {
            matches!(
                arg.as_str(),
                "-g" | "-t"
                    | "-T"
                    | "-m"
                    | "-A"
                    | "-B"
                    | "-C"
                    | "-j"
                    | "-M"
                    | "-r"
                    | "-d"
                    | "--glob"
                    | "--iglob"
                    | "--type"
                    | "--type-not"
                    | "--type-add"
                    | "--type-clear"
                    | "--max-count"
                    | "--after-context"
                    | "--before-context"
                    | "--context"
                    | "--threads"
                    | "--max-columns"
                    | "--replace"
                    | "--max-depth"
                    | "--max-filesize"
                    | "--encoding"
                    | "--color"
                    | "--colors"
            )
        } else {
            // grep / egrep / fgrep / ag / ack: `--color`/`--colour` take optional `=` only.
            matches!(
                arg.as_str(),
                "-m" | "-A"
                    | "-B"
                    | "-C"
                    | "-d"
                    | "-D"
                    | "--max-count"
                    | "--after-context"
                    | "--before-context"
                    | "--context"
                    | "--directories"
                    | "--devices"
                    | "--include"
                    | "--exclude"
                    | "--exclude-dir"
                    | "--label"
                    | "--binary-files"
            )
        };
        if !after_ddash && takes_sep_value {
            i += 2;
            continue;
        }
        if !after_ddash && arg.starts_with('-') && arg.len() > 1 {
            if arg.starts_with("--regexp=") {
                has_explicit_pattern = true;
            } else if let Some(pfile) = arg.strip_prefix("--file=") {
                has_explicit_pattern = true;
                let _ = validate_read_path(pfile, canonical_worktree, resolved_cwd, raw_display)?;
            } else if !arg.starts_with("--") {
                // Handle combined short flags ending in value-taking `-e` or `-f`.
                let chars: Vec<(usize, char)> = arg[1..].char_indices().collect();
                for (pos, ch) in chars {
                    if is_rg && ch == 'L' {
                        return Err(forbidden(
                            raw_display,
                            "rg -L",
                            "following symlinks via `rg -L/--follow` is forbidden for agents",
                        ));
                    }
                    if !is_rg && ch == 'R' {
                        return Err(forbidden(
                            raw_display,
                            "grep -R",
                            "symlink-following recursive search via `grep -R/--dereference-recursive` is forbidden for agents",
                        ));
                    }
                    if ch == 'e' {
                        has_explicit_pattern = true;
                        if 1 + pos + ch.len_utf8() == arg.len() {
                            i += 1;
                        }
                        break;
                    }
                    if ch == 'f' {
                        has_explicit_pattern = true;
                        let tail = &arg[1 + pos + ch.len_utf8()..];
                        let path = if tail.is_empty() {
                            i += 1;
                            args.get(i).ok_or_else(|| {
                                forbidden(raw_display, cmd_name, "missing pattern file")
                            })?
                        } else {
                            tail
                        };
                        validate_read_path(path, canonical_worktree, resolved_cwd, raw_display)?;
                        break;
                    }
                    let val_short = if is_rg {
                        matches!(
                            ch,
                            'g' | 't' | 'T' | 'm' | 'A' | 'B' | 'C' | 'j' | 'M' | 'r' | 'd'
                        )
                    } else {
                        matches!(ch, 'm' | 'A' | 'B' | 'C' | 'd' | 'D')
                    };
                    if !val_short
                        && !(if is_rg {
                            "abBcEFhiIlnoNpPqsSuUvVwxz"
                        } else {
                            "abBcEFGhHiIJlLnoPqrsUuvVwxZz"
                        })
                        .contains(ch)
                    {
                        return Err(forbidden(
                            raw_display,
                            cmd_name,
                            "unsupported short search option",
                        ));
                    }
                    if val_short {
                        if 1 + pos + ch.len_utf8() == arg.len() {
                            i += 1;
                        }
                        break;
                    }
                }
            }
            i += 1;
            continue;
        }
        positionals.push(arg.as_str());
        i += 1;
    }
    let files = if has_explicit_pattern {
        &positionals[..]
    } else if !positionals.is_empty() {
        &positionals[1..]
    } else {
        &[]
    };
    for file in files {
        let _ = validate_read_path(file, canonical_worktree, resolved_cwd, raw_display)?;
    }
    Ok(())
}

/// Returns per-executable `(short_value_flags, long_value_flags, read_path_value_flags, write_path_value_flags)`
/// so unrelated tools never share value-taking options (e.g., `cat -s` is valueless).
fn read_cmd_option_spec(
    cmd_name: &str,
) -> (
    &'static [char],
    &'static [&'static str],
    &'static [&'static str],
    &'static [&'static str],
) {
    match cmd_name {
        // `cat` has NO standard value-taking flags: -A -b -e -E -n -s -t -T -u -v are all valueless.
        "cat" | "rev" | "sha256sum" | "sha1sum" | "sha512sum" | "md5sum" | "b2sum" | "shasum"
        | "cksum" | "sum" | "comm" | "dir" => (&[], &[], &[], &[]),
        "readlink" => (&[], &[], &[], &[]),
        "realpath" => (&[], &[], &["--relative-to", "--relative-base"], &[]),
        "tac" => (&['s'], &["--separator"], &[], &[]),
        "base64" => (&['w'], &["--wrap"], &[], &[]),
        "strings" => (
            &['n', 't', 'e', 's'],
            &["--bytes", "--radix", "--encoding", "--output-separator"],
            &[],
            &[],
        ),
        "paste" => (&['d'], &["--delimiters"], &[], &[]),
        "head" => (&['n', 'c'], &["--lines", "--bytes"], &[], &[]),
        "tail" => (
            &['n', 'c', 's'],
            &[
                "--lines",
                "--bytes",
                "--sleep-interval",
                "--pid",
                "--max-unchanged-stats",
            ],
            &[],
            &[],
        ),
        "nl" => (
            &['b', 'd', 'f', 'h', 'i', 'l', 'n', 's', 'v', 'w'],
            &[
                "--body-numbering",
                "--section-delimiter",
                "--footer-numbering",
                "--header-numbering",
                "--line-increment",
                "--join-blank-lines",
                "--number-format",
                "--number-separator",
                "--starting-line-number",
                "--number-width",
            ],
            &[],
            &[],
        ),
        "wc" => (&[], &[], &[], &[]),
        "ls" => (
            &['I', 'T', 'w'],
            &[
                "--hide",
                "--ignore",
                "--tabsize",
                "--width",
                "--sort",
                "--time",
                "--time-style",
                "--format",
            ],
            &[],
            &[],
        ),
        "stat" => (&['c'], &["--format", "--printf"], &[], &[]),
        "file" => (&['m', 'F'], &["--magic-file", "--separator"], &[], &[]),
        "cut" => (
            &['b', 'c', 'd', 'f'],
            &[
                "--bytes",
                "--characters",
                "--delimiter",
                "--fields",
                "--output-delimiter",
            ],
            &[],
            &[],
        ),
        "join" => (&['1', '2', 'a', 'e', 'j', 'o', 't', 'v'], &[], &[], &[]),
        "uniq" => (
            &['f', 's', 'w'],
            &["--skip-fields", "--skip-chars", "--check-chars"],
            &[],
            &[],
        ),
        "fold" | "fmt" => (&['w', 'p'], &["--width", "--prefix"], &[], &[]),
        "column" => (
            &['s', 'o', 'c', 'R', 'H', 'N'],
            &["--separator", "--output-separator", "--output-width"],
            &[],
            &[],
        ),
        "diff" => (
            &['U', 'C', 'L', 'I', 'x', 'D'],
            &["--label", "--ignore-matching-lines", "--exclude"],
            &["-X", "--exclude-from"],
            &[],
        ),
        "cmp" => (&['i', 'n'], &["--ignore-initial", "--bytes"], &[], &[]),
        "od" | "hexdump" => (
            &['t', 'A', 'N', 'j', 'w', 'S', 'e'],
            &[
                "--format",
                "--address-radix",
                "--read-bytes",
                "--skip-bytes",
                "--width",
            ],
            &["-f"],
            &[],
        ),
        "xxd" => (&['c', 'g', 'l', 's', 'o'], &[], &[], &[]),
        "tree" => (&['L', 'P', 'I'], &["--sort", "--timefmt"], &[], &["-o"]),
        "du" => (
            &['d', 'B', 't'],
            &["--max-depth", "--block-size", "--threshold", "--exclude"],
            &["-X", "--exclude-from"],
            &[],
        ),
        "less" | "more" => (&['p', 'P', 'j', 'x', 'z'], &[], &[], &["-o", "-O"]),
        _ => (&[], &[], &[], &[]),
    }
}

fn inspect_read_operands(
    cmd_name: &str,
    args: &[String],
    canonical_worktree: &Path,
    resolved_cwd: &Path,
    raw_display: &str,
) -> Result<(), GuardrailViolation> {
    let (short_val_flags, long_val_flags, read_path_flags, write_path_flags) =
        read_cmd_option_spec(cmd_name);
    let diff_has_no_dereference = cmd_name == "diff"
        && args
            .iter()
            .take_while(|a| *a != "--")
            .any(|a| *a == "--no-dereference");
    let mut after_ddash = false;
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if !after_ddash && arg == "--" {
            after_ddash = true;
            i += 1;
            continue;
        }
        if !after_ddash && cmd_name == "strings" && arg.starts_with('@') && arg.len() > 1 {
            return Err(forbidden(
                raw_display,
                "strings @file",
                "response-file arguments (`@file`) in `strings` are forbidden for agents",
            ));
        }
        if !after_ddash
            && matches!(cmd_name, "du" | "wc")
            && (arg == "--files0-from" || arg.starts_with("--files0-from="))
        {
            return Err(forbidden(
                raw_display,
                &format!("{cmd_name} --files0-from"),
                "file-supplied path lists via `--files0-from` are forbidden for agents",
            ));
        }
        if !after_ddash
            && cmd_name == "file"
            && (matches!(arg.as_str(), "-f" | "--files-from") || arg.starts_with("--files-from="))
        {
            return Err(forbidden(
                raw_display,
                &format!("file {arg}"),
                "file-supplied target lists via `file -f/--files-from` are forbidden for agents",
            ));
        }
        if !after_ddash
            && matches!(
                cmd_name,
                "sha256sum"
                    | "md5sum"
                    | "sha1sum"
                    | "sha512sum"
                    | "b2sum"
                    | "shasum"
                    | "cksum"
                    | "sum"
            )
            && (arg == "-c" || arg == "--check")
        {
            return Err(forbidden(
                raw_display,
                &format!("{cmd_name} {arg}"),
                "checking target paths read from checksum files is forbidden for agents",
            ));
        }
        if !after_ddash
            && matches!(cmd_name, "du" | "ls" | "stat" | "file")
            && arg == "--dereference"
        {
            return Err(forbidden(
                raw_display,
                &format!("{cmd_name} --dereference"),
                "following symlinks via `--dereference` is forbidden for agents",
            ));
        }
        if !after_ddash && cmd_name == "diff" && arg == "--recursive" && !diff_has_no_dereference {
            return Err(forbidden(
                raw_display,
                "diff --recursive",
                "recursive `diff` without `--no-dereference` follows symlinks and is forbidden for agents",
            ));
        }
        if !after_ddash && read_path_flags.contains(&arg.as_str()) {
            if let Some(p) = args.get(i + 1) {
                let _ = validate_read_path(p, canonical_worktree, resolved_cwd, raw_display)?;
            }
            i += 2;
            continue;
        }
        if !after_ddash && write_path_flags.contains(&arg.as_str()) {
            if let Some(p) = args.get(i + 1) {
                let _ = validate_write_path(p, canonical_worktree, resolved_cwd, raw_display)?;
            }
            i += 2;
            continue;
        }
        if !after_ddash && long_val_flags.contains(&arg.as_str()) {
            i += 2;
            continue;
        }
        if !after_ddash && arg.starts_with("--") {
            let name = arg.split_once('=').map_or(arg.as_str(), |(name, _)| name);
            if !long_val_flags.contains(&name)
                && !read_path_flags.contains(&name)
                && !write_path_flags.contains(&name)
                && !matches!(
                    (cmd_name, name),
                    (
                        "diff",
                        "--no-dereference" | "--unified" | "--context" | "--brief" | "--recursive"
                    ) | ("ls", "--color" | "--all" | "--almost-all" | "--long")
                        | ("wc", "--lines" | "--bytes" | "--words" | "--chars")
                        | ("cat", "--number" | "--show-all")
                        | (_, "--help" | "--version")
                )
            {
                return Err(forbidden(
                    raw_display,
                    cmd_name,
                    "unsupported long option for read utility",
                ));
            }
            if let Some((flag, val)) = arg.split_once('=') {
                if read_path_flags.contains(&flag) {
                    let _ = validate_read_path(val, canonical_worktree, resolved_cwd, raw_display)?;
                } else if write_path_flags.contains(&flag) {
                    let _ =
                        validate_write_path(val, canonical_worktree, resolved_cwd, raw_display)?;
                }
            }
            i += 1;
            continue;
        }
        if !after_ddash && arg.starts_with('-') && arg.len() > 1 {
            let chars: Vec<(usize, char)> = arg[1..].char_indices().collect();
            for (pos, ch) in chars {
                if (cmd_name == "tree" && ch == 'l')
                    || (matches!(cmd_name, "du" | "ls" | "stat" | "file") && ch == 'L')
                    || (matches!(cmd_name, "du" | "ls") && ch == 'H')
                {
                    return Err(forbidden(
                        raw_display,
                        &format!("{cmd_name} -{ch}"),
                        "following symlinks during directory/file traversal is forbidden for agents",
                    ));
                }
                if cmd_name == "diff" && ch == 'r' && !diff_has_no_dereference {
                    return Err(forbidden(
                        raw_display,
                        "diff -r",
                        "recursive `diff` without `--no-dereference` follows symlinks and is forbidden for agents",
                    ));
                }
                if cmd_name == "file" && ch == 'f' {
                    return Err(forbidden(
                        raw_display,
                        "file -f",
                        "file-supplied target lists via `file -f/--files-from` are forbidden for agents",
                    ));
                }
                if matches!(
                    cmd_name,
                    "sha256sum"
                        | "md5sum"
                        | "sha1sum"
                        | "sha512sum"
                        | "b2sum"
                        | "shasum"
                        | "cksum"
                        | "sum"
                ) && ch == 'c'
                {
                    return Err(forbidden(
                        raw_display,
                        &format!("{cmd_name} -c"),
                        "checking target paths read from checksum files is forbidden for agents",
                    ));
                }
                let short_str = format!("-{ch}");
                if read_path_flags.contains(&short_str.as_str()) {
                    let inline = &arg[1 + pos + ch.len_utf8()..];
                    if !inline.is_empty() {
                        let _ = validate_read_path(
                            inline,
                            canonical_worktree,
                            resolved_cwd,
                            raw_display,
                        )?;
                    } else if let Some(p) = args.get(i + 1) {
                        let _ =
                            validate_read_path(p, canonical_worktree, resolved_cwd, raw_display)?;
                        i += 1;
                    }
                    break;
                }
                if write_path_flags.contains(&short_str.as_str()) {
                    let inline = &arg[1 + pos + ch.len_utf8()..];
                    if !inline.is_empty() {
                        let _ = validate_write_path(
                            inline,
                            canonical_worktree,
                            resolved_cwd,
                            raw_display,
                        )?;
                    } else if let Some(p) = args.get(i + 1) {
                        let _ =
                            validate_write_path(p, canonical_worktree, resolved_cwd, raw_display)?;
                        i += 1;
                    }
                    break;
                }
                if short_val_flags.contains(&ch) {
                    if 1 + pos + ch.len_utf8() == arg.len() {
                        i += 1;
                    }
                    break;
                }
            }
            i += 1;
            continue;
        }
        let _ = validate_read_path(arg, canonical_worktree, resolved_cwd, raw_display)?;
        i += 1;
    }
    Ok(())
}

/// Validates `[INPUT [OUTPUT]]` commands such as `uniq` and `xxd` where the
/// 1st positional is read, the 2nd positional is written (`.git` protected),
/// and 3rd+ positionals fail closed.
fn inspect_input_output_command(
    cmd_name: &str,
    args: &[String],
    canonical_worktree: &Path,
    resolved_cwd: &Path,
    raw_display: &str,
    short_val_flags: &[char],
    long_val_flags: &[&str],
) -> Result<(), GuardrailViolation> {
    let mut positionals: Vec<&str> = Vec::new();
    let mut after_ddash = false;
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if !after_ddash && arg == "--" {
            after_ddash = true;
            i += 1;
            continue;
        }
        if !after_ddash && long_val_flags.contains(&arg.as_str()) {
            i += 2;
            continue;
        }
        if !after_ddash && arg.starts_with("--") {
            i += 1;
            continue;
        }
        if !after_ddash && arg.starts_with('-') && arg.len() > 1 {
            let chars: Vec<(usize, char)> = arg[1..].char_indices().collect();
            for (pos, ch) in chars {
                if short_val_flags.contains(&ch) {
                    if 1 + pos + ch.len_utf8() == arg.len() {
                        i += 1;
                    }
                    break;
                }
            }
            i += 1;
            continue;
        }
        positionals.push(arg.as_str());
        i += 1;
    }

    if positionals.len() > 2 {
        return Err(forbidden(
            raw_display,
            &format!("{cmd_name} extra operands"),
            &format!("unexpected extra positional operands for `{cmd_name}`"),
        ));
    }
    if let Some(input) = positionals.first() {
        if *input != "-" {
            let _ = validate_read_path(input, canonical_worktree, resolved_cwd, raw_display)?;
        }
    }
    if let Some(output) = positionals.get(1) {
        if *output != "-" {
            let _ = validate_write_path(output, canonical_worktree, resolved_cwd, raw_display)?;
        }
    }
    Ok(())
}

fn inspect_shuf_operands(
    args: &[String],
    canonical_worktree: &Path,
    resolved_cwd: &Path,
    raw_display: &str,
) -> Result<(), GuardrailViolation> {
    let mut after_ddash = false;
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if !after_ddash && arg == "--" {
            after_ddash = true;
            i += 1;
            continue;
        }
        if !after_ddash && (arg == "-o" || arg == "--output") {
            let Some(out) = args.get(i + 1) else {
                return Err(GuardrailViolation::InvalidCommand {
                    command: raw_display.to_owned(),
                    reason: format!("shuf `{arg}` requires an output file path"),
                });
            };
            let _ = validate_write_path(out, canonical_worktree, resolved_cwd, raw_display)?;
            i += 2;
            continue;
        }
        if !after_ddash {
            if let Some(out) = arg
                .strip_prefix("--output=")
                .or_else(|| arg.strip_prefix("-o"))
            {
                if !out.is_empty() {
                    let _ =
                        validate_write_path(out, canonical_worktree, resolved_cwd, raw_display)?;
                    i += 1;
                    continue;
                }
            }
            if arg == "--random-source" {
                if let Some(src) = args.get(i + 1) {
                    let _ = validate_read_path(src, canonical_worktree, resolved_cwd, raw_display)?;
                }
                i += 2;
                continue;
            }
            if let Some(src) = arg.strip_prefix("--random-source=") {
                let _ = validate_read_path(src, canonical_worktree, resolved_cwd, raw_display)?;
                i += 1;
                continue;
            }
            if matches!(arg.as_str(), "-i" | "--input-range" | "-n" | "--head-count") {
                i += 2;
                continue;
            }
            if arg.starts_with('-') && arg.len() > 1 {
                i += 1;
                continue;
            }
        }
        if arg != "-" {
            let _ = validate_read_path(arg, canonical_worktree, resolved_cwd, raw_display)?;
        }
        i += 1;
    }
    Ok(())
}

fn inspect_iconv_operands(
    args: &[String],
    canonical_worktree: &Path,
    resolved_cwd: &Path,
    raw_display: &str,
) -> Result<(), GuardrailViolation> {
    let mut after_ddash = false;
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if !after_ddash && arg == "--" {
            after_ddash = true;
            i += 1;
            continue;
        }
        if !after_ddash && (arg == "-o" || arg == "--output") {
            let Some(out) = args.get(i + 1) else {
                return Err(GuardrailViolation::InvalidCommand {
                    command: raw_display.to_owned(),
                    reason: format!("iconv `{arg}` requires an output file path"),
                });
            };
            let _ = validate_write_path(out, canonical_worktree, resolved_cwd, raw_display)?;
            i += 2;
            continue;
        }
        if !after_ddash {
            if let Some(out) = arg
                .strip_prefix("--output=")
                .or_else(|| arg.strip_prefix("-o"))
            {
                if !out.is_empty() {
                    let _ =
                        validate_write_path(out, canonical_worktree, resolved_cwd, raw_display)?;
                    i += 1;
                    continue;
                }
            }
            if matches!(arg.as_str(), "-f" | "-t" | "--from-code" | "--to-code") {
                i += 2;
                continue;
            }
            if arg.starts_with('-') && arg.len() > 1 {
                i += 1;
                continue;
            }
        }
        if arg != "-" {
            let _ = validate_read_path(arg, canonical_worktree, resolved_cwd, raw_display)?;
        }
        i += 1;
    }
    Ok(())
}

fn inspect_csplit_operands(
    args: &[String],
    canonical_worktree: &Path,
    resolved_cwd: &Path,
    raw_display: &str,
) -> Result<(), GuardrailViolation> {
    let mut positionals: Vec<&str> = Vec::new();
    let mut after_ddash = false;
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if !after_ddash && arg == "--" {
            after_ddash = true;
            i += 1;
            continue;
        }
        if !after_ddash && (arg == "-f" || arg == "--prefix") {
            let Some(prefix) = args.get(i + 1) else {
                return Err(GuardrailViolation::InvalidCommand {
                    command: raw_display.to_owned(),
                    reason: format!("csplit `{arg}` requires a prefix path"),
                });
            };
            let _ = validate_write_path(prefix, canonical_worktree, resolved_cwd, raw_display)?;
            i += 2;
            continue;
        }
        if !after_ddash {
            if let Some(prefix) = arg
                .strip_prefix("--prefix=")
                .or_else(|| arg.strip_prefix("-f"))
            {
                if !prefix.is_empty() {
                    let _ =
                        validate_write_path(prefix, canonical_worktree, resolved_cwd, raw_display)?;
                    i += 1;
                    continue;
                }
            }
            if matches!(arg.as_str(), "-b" | "--suffix-format" | "-n" | "--digits") {
                i += 2;
                continue;
            }
            if arg.starts_with('-') && arg.len() > 1 {
                i += 1;
                continue;
            }
        }
        positionals.push(arg.as_str());
        i += 1;
    }
    if let Some(input) = positionals.first() {
        if *input != "-" {
            let _ = validate_read_path(input, canonical_worktree, resolved_cwd, raw_display)?;
        }
    }
    Ok(())
}

fn inspect_newline_conv_operands(
    args: &[String],
    canonical_worktree: &Path,
    resolved_cwd: &Path,
    raw_display: &str,
) -> Result<(), GuardrailViolation> {
    let mut after_ddash = false;
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if !after_ddash && arg == "--" {
            after_ddash = true;
            i += 1;
            continue;
        }
        if !after_ddash && (arg == "-n" || arg == "--newfile") {
            let Some(inp) = args.get(i + 1) else {
                return Err(GuardrailViolation::InvalidCommand {
                    command: raw_display.to_owned(),
                    reason: format!("`{arg}` requires INFILE and OUTFILE"),
                });
            };
            let Some(out) = args.get(i + 2) else {
                return Err(GuardrailViolation::InvalidCommand {
                    command: raw_display.to_owned(),
                    reason: format!("`{arg}` requires OUTFILE"),
                });
            };
            let _ = validate_read_path(inp, canonical_worktree, resolved_cwd, raw_display)?;
            let _ = validate_write_path(out, canonical_worktree, resolved_cwd, raw_display)?;
            i += 3;
            continue;
        }
        if !after_ddash && arg.starts_with('-') && arg.len() > 1 {
            i += 1;
            continue;
        }
        let _ = validate_write_path(arg, canonical_worktree, resolved_cwd, raw_display)?;
        i += 1;
    }
    Ok(())
}

fn inspect_filter_operands(
    cmd: &str,
    args: &[String],
    canonical_worktree: &Path,
    resolved_cwd: &Path,
    raw_display: &str,
) -> Result<(), GuardrailViolation> {
    let invalid = || forbidden(raw_display, cmd, "unsupported or incomplete filter option");
    let read = |path: &str| {
        if path.is_empty() {
            return Err(invalid());
        }
        validate_read_path(path, canonical_worktree, resolved_cwd, raw_display).map(|_| ())
    };
    // A file filter replaces the inline expression. Decide which positional
    // arguments are files only after accounting for every option and its values.
    let mut file_filter = false;
    let mut positional = Vec::new();
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        match arg {
            "--" => {
                positional.extend(args);
                break;
            }
            "-" => positional.push(arg),
            "--from-file" | "--library-path" => {
                file_filter |= arg == "--from-file";
                read(args.next().ok_or_else(invalid)?)?;
            }
            "--argfile" | "--slurpfile" | "--rawfile" | "--arg" | "--argjson" if cmd == "jq" => {
                args.next().ok_or_else(invalid)?;
                let value = args.next().ok_or_else(invalid)?;
                if arg.ends_with("file") {
                    read(value)?;
                }
            }
            "--indent" if cmd == "jq" => {
                args.next().ok_or_else(invalid)?;
            }
            "--null-input"
            | "--raw-input"
            | "--slurp"
            | "--compact-output"
            | "--raw-output"
            | "--raw-output0"
            | "--join-output"
            | "--ascii-output"
            | "--sort-keys"
            | "--color-output"
            | "--monochrome-output"
            | "--tab"
            | "--unbuffered"
            | "--stream"
            | "--stream-errors"
            | "--seq"
            | "--exit-status"
            | "--args"
            | "--jsonargs"
                if cmd == "jq" => {}
            _ if arg.starts_with("--") => return Err(invalid()),
            _ if arg.starts_with('-') => {
                for (offset, flag) in arg[1..].char_indices() {
                    match flag {
                        'f' | 'L' => {
                            file_filter |= flag == 'f';
                            let tail = &arg[offset + 2..];
                            let path = if tail.is_empty() {
                                args.next().ok_or_else(invalid)?
                            } else {
                                tail
                            };
                            read(path)?;
                            break;
                        }
                        'n' | 'R' | 's' | 'c' | 'r' | 'j' | 'a' | 'S' | 'C' | 'M' | 'e' => {}
                        _ => return Err(invalid()),
                    }
                }
            }
            _ => positional.push(arg),
        }
    }
    for path in positional.into_iter().skip(usize::from(!file_filter)) {
        read(path)?;
    }
    Ok(())
}

fn inspect_compress_stdout_only(
    cmd_name: &str,
    args: &[String],
    canonical_worktree: &Path,
    resolved_cwd: &Path,
    raw_display: &str,
) -> Result<(), GuardrailViolation> {
    let mut stdout_or_check = false;
    let mut inputs: Vec<&str> = Vec::new();
    let mut after_ddash = false;
    let mut i = 0usize;

    while i < args.len() {
        let arg = &args[i];
        if !after_ddash && arg == "--" {
            after_ddash = true;
            i += 1;
            continue;
        }
        if !after_ddash {
            if matches!(arg.as_str(), "-o" | "--output" | "-N" | "--name")
                || arg.starts_with("--output=")
                || (arg.starts_with("-o") && arg.len() > 2)
            {
                return Err(forbidden(
                    raw_display,
                    &format!("{cmd_name} {arg}"),
                    "file-writing or header-derived output options in compression tools are forbidden for agents",
                ));
            }
            if matches!(
                arg.as_str(),
                "-c" | "--stdout" | "--to-stdout" | "-t" | "--test" | "-l" | "--list"
            ) {
                stdout_or_check = true;
                i += 1;
                continue;
            }
            if arg.starts_with('-') && !arg.starts_with("--") && arg.len() > 1 {
                let flags = &arg[1..];
                if flags.contains('N') || flags.contains('o') {
                    return Err(forbidden(
                        raw_display,
                        &format!("{cmd_name} {arg}"),
                        "file-writing or header-derived output options in compression tools are forbidden for agents",
                    ));
                }
                if flags.chars().any(|ch| matches!(ch, 'c' | 't' | 'l')) {
                    stdout_or_check = true;
                }
                i += 1;
                continue;
            }
            if arg.starts_with("--") {
                i += 1;
                continue;
            }
        }
        inputs.push(arg.as_str());
        i += 1;
    }

    if !stdout_or_check {
        return Err(forbidden(
            raw_display,
            cmd_name,
            "in-place compression/decompression writes to derived paths and is forbidden; use -c/--stdout, -t, or -l",
        ));
    }

    for input in inputs {
        if input != "-" {
            let _ = validate_read_path(input, canonical_worktree, resolved_cwd, raw_display)?;
        }
    }
    Ok(())
}

fn is_response_file_tool(cmd_name: &str) -> bool {
    matches!(
        cmd_name,
        "nm" | "objdump"
            | "readelf"
            | "strings"
            | "ar"
            | "ld"
            | "gcc"
            | "g++"
            | "cc"
            | "clang"
            | "clang++"
            | "rustc"
            | "as"
            | "ranlib"
            | "strip"
            | "size"
            | "addr2line"
            | "c++filt"
            | "objcopy"
    )
}

fn inspect_fallback_operands(
    cmd_name: &str,
    args: &[String],
    canonical_worktree: &Path,
    resolved_cwd: &Path,
    raw_display: &str,
) -> Result<(), GuardrailViolation> {
    let checks_response_files = is_response_file_tool(cmd_name);
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--" || arg == "-" {
            i += 1;
            continue;
        }
        if checks_response_files && arg.starts_with('@') && arg.len() > 1 {
            return Err(forbidden(
                raw_display,
                &format!("{cmd_name} @file"),
                &format!(
                    "response-file arguments (`@file`) in `{cmd_name}` are forbidden for agents"
                ),
            ));
        }
        if matches!(arg.as_str(), "-o" | "--output" | "--out-dir") {
            let Some(out) = args.get(i + 1) else {
                return Err(GuardrailViolation::InvalidCommand {
                    command: raw_display.to_owned(),
                    reason: format!("option `{arg}` requires an output path"),
                });
            };
            let _ = validate_write_path(out, canonical_worktree, resolved_cwd, raw_display)?;
            i += 2;
            continue;
        }
        if let Some(out) = arg
            .strip_prefix("--output=")
            .or_else(|| arg.strip_prefix("--out-dir="))
            .or_else(|| arg.strip_prefix("-o"))
        {
            if !out.is_empty() && (arg.starts_with("--") || out.contains('/') || out == ".git") {
                let _ = validate_write_path(out, canonical_worktree, resolved_cwd, raw_display)?;
                i += 1;
                continue;
            }
        }
        if arg.starts_with('-') {
            if let Some((_, val)) = arg.split_once('=') {
                check_fallback_operand(val, canonical_worktree, resolved_cwd, raw_display)?;
            }
            i += 1;
            continue;
        }
        if let Some((_, val)) = arg.split_once('=') {
            check_fallback_operand(val, canonical_worktree, resolved_cwd, raw_display)?;
            i += 1;
            continue;
        }
        check_fallback_operand(arg, canonical_worktree, resolved_cwd, raw_display)?;
        i += 1;
    }
    Ok(())
}

fn check_fallback_operand(
    token: &str,
    canonical_worktree: &Path,
    resolved_cwd: &Path,
    raw_display: &str,
) -> Result<(), GuardrailViolation> {
    if token.is_empty() || token == "/dev/null" {
        return Ok(());
    }
    if token.starts_with('~') {
        return Err(GuardrailViolation::PathEscape {
            requested: token.to_owned(),
            resolved: token.to_owned(),
            worktree: canonical_worktree.display().to_string(),
            reason: format!("unexpanded home path `{token}` in `{raw_display}`"),
        });
    }
    let has_parent_dir = Path::new(token)
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir));
    if token.starts_with('/') || has_parent_dir || looks_like_git_entry(token) {
        let _ = validate_write_path(token, canonical_worktree, resolved_cwd, raw_display)?;
        return Ok(());
    }
    // Also reject existing symlinks inside the worktree that resolve outside the worktree.
    let candidate = resolved_cwd.join(token);
    if std::fs::symlink_metadata(&candidate).is_ok() {
        let _ = ensure_confined_path(canonical_worktree, resolved_cwd, Path::new(token))?;
    }
    Ok(())
}

fn looks_like_path_operand(val: &str) -> bool {
    val.starts_with('/') || val.starts_with('~') || val.contains('/') || looks_like_git_entry(val)
}

fn looks_like_git_entry(val: &str) -> bool {
    val == ".git" || val.starts_with(".git/") || val.ends_with("/.git") || val.contains("/.git/")
}

#[allow(clippy::too_many_arguments)]
fn inspect_shell_wrapper(
    args: &[String],
    inherited_env: &[(String, String)],
    piped_in: bool,
    has_stdin_redir: bool,
    raw_display: &str,
    canonical_worktree: &Path,
    resolved_cwd: &Path,
    depth: usize,
) -> Result<(), GuardrailViolation> {
    let mut i = 0usize;
    let mut has_c = false;
    let mut saw_unknown_opt = false;

    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            i += 1;
            break;
        }
        if matches!(arg.as_str(), "-o" | "+o" | "-O" | "+O") {
            i += 2;
            continue;
        }
        if matches!(arg.as_str(), "--rcfile" | "--init-file") {
            let Some(rc_path) = args.get(i + 1) else {
                return Err(GuardrailViolation::InvalidCommand {
                    command: raw_display.to_owned(),
                    reason: format!("shell option `{arg}` requires a file path"),
                });
            };
            if rc_path != "/dev/null" {
                return Err(forbidden(
                    raw_display,
                    arg,
                    "loading external shell startup files via --rcfile/--init-file is forbidden for agents",
                ));
            }
            i += 2;
            continue;
        }
        if let Some(rc_path) = arg
            .strip_prefix("--rcfile=")
            .or_else(|| arg.strip_prefix("--init-file="))
        {
            if rc_path != "/dev/null" {
                return Err(forbidden(
                    raw_display,
                    "--rcfile/--init-file",
                    "loading external shell startup files via --rcfile/--init-file is forbidden for agents",
                ));
            }
            i += 1;
            continue;
        }
        if arg == "-c" {
            has_c = true;
            i += 1;
            continue;
        }
        if arg.starts_with('-') && arg.len() > 1 && !arg.starts_with("--") {
            let flags = &arg[1..];
            let mut o_count = 0usize;
            for ch in flags.chars() {
                match ch {
                    'c' => has_c = true,
                    'o' | 'O' => o_count += 1,
                    'a' | 'b' | 'e' | 'f' | 'h' | 'i' | 'k' | 'l' | 'm' | 'n' | 'p' | 'r' | 's'
                    | 't' | 'u' | 'v' | 'x' | 'B' | 'C' | 'E' | 'H' | 'P' | 'T' | 'D' => {}
                    _ => saw_unknown_opt = true,
                }
            }
            i += 1 + o_count;
            continue;
        }
        if arg.starts_with('+') && arg.len() > 1 && !arg.starts_with("++") {
            let flags = &arg[1..];
            let o_count = flags.chars().filter(|ch| matches!(ch, 'o' | 'O')).count();
            i += 1 + o_count;
            continue;
        }
        if arg.starts_with("--") {
            if !matches!(
                arg.as_str(),
                "--login"
                    | "--noprofile"
                    | "--norc"
                    | "--posix"
                    | "--restricted"
                    | "--noediting"
                    | "--verbose"
                    | "--debugger"
            ) {
                saw_unknown_opt = true;
            }
            i += 1;
            continue;
        }
        break;
    }

    if has_c {
        if saw_unknown_opt {
            return Err(GuardrailViolation::InvalidCommand {
                command: raw_display.to_owned(),
                reason: "unrecognized shell option combined with -c cannot be verified safely"
                    .to_owned(),
            });
        }
        let Some(script) = args.get(i) else {
            return Err(GuardrailViolation::InvalidCommand {
                command: raw_display.to_owned(),
                reason: "shell -c invocation missing command string".to_owned(),
            });
        };
        return inspect_shell_string(
            script,
            inherited_env,
            raw_display,
            canonical_worktree,
            resolved_cwd,
            depth + 1,
        );
    }

    // Reject piping or stdin redirection into an interactive shell (`echo ... | sh`,
    // `bash <<< ...`, `sh < file`) because its executed commands cannot be statically verified.
    if piped_in || has_stdin_redir {
        return Err(forbidden(
            raw_display,
            "piped/redirected shell",
            "piping or redirecting stdin into a shell interpreter bypasses command inspection",
        ));
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn inspect_env_wrapper(
    args: &[String],
    inherited_env: &[(String, String)],
    piped_in: bool,
    has_stdin_redir: bool,
    raw_display: &str,
    canonical_worktree: &Path,
    resolved_cwd: &Path,
    depth: usize,
) -> Result<(), GuardrailViolation> {
    let mut env_pairs = inherited_env.to_vec();
    let mut effective_cwd = resolved_cwd.to_path_buf();
    let mut i = 0usize;

    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            i += 1;
            break;
        }
        if arg == "-S" || arg == "--split-string" {
            let Some(split_str) = args.get(i + 1) else {
                return Err(GuardrailViolation::InvalidCommand {
                    command: raw_display.to_owned(),
                    reason: "env -S/--split-string requires a command string".to_owned(),
                });
            };
            return inspect_env_split_string(
                split_str,
                &args[i + 2..],
                &env_pairs,
                piped_in,
                has_stdin_redir,
                raw_display,
                canonical_worktree,
                &effective_cwd,
                depth,
            );
        }
        if let Some(split_str) = arg.strip_prefix("--split-string=") {
            return inspect_env_split_string(
                split_str,
                &args[i + 1..],
                &env_pairs,
                piped_in,
                has_stdin_redir,
                raw_display,
                canonical_worktree,
                &effective_cwd,
                depth,
            );
        }
        if arg == "-C" || arg == "--chdir" {
            if let Some(dir) = args.get(i + 1) {
                effective_cwd = check_flag_dir(canonical_worktree, &effective_cwd, dir, "env -C")?;
                i += 2;
                continue;
            }
            return Err(GuardrailViolation::InvalidCommand {
                command: raw_display.to_owned(),
                reason: "env -C requires a directory argument".to_owned(),
            });
        }
        if let Some(dir) = arg
            .strip_prefix("--chdir=")
            .or_else(|| arg.strip_prefix("-C"))
        {
            if !dir.is_empty() {
                effective_cwd = check_flag_dir(canonical_worktree, &effective_cwd, dir, "env -C")?;
                i += 1;
                continue;
            }
        }
        if matches!(arg.as_str(), "-u" | "--unset" | "-a" | "--argv0") {
            i += 2;
            continue;
        }
        if arg.starts_with('-') && !arg.starts_with("--") && arg.len() > 1 {
            let chars: Vec<char> = arg[1..].chars().collect();
            let mut k = 0usize;
            while k < chars.len() {
                match chars[k] {
                    'S' => {
                        let rest_inline: String = chars[k + 1..].iter().collect();
                        let (split_str, tail) = if !rest_inline.is_empty() {
                            (Some(rest_inline.as_str()), &args[i + 1..])
                        } else {
                            let tail = if i + 2 <= args.len() {
                                &args[i + 2..]
                            } else {
                                &[]
                            };
                            (args.get(i + 1).map(String::as_str), tail)
                        };
                        let Some(s) = split_str else {
                            return Err(GuardrailViolation::InvalidCommand {
                                command: raw_display.to_owned(),
                                reason: "env -S requires a command string".to_owned(),
                            });
                        };
                        return inspect_env_split_string(
                            s,
                            tail,
                            &env_pairs,
                            piped_in,
                            has_stdin_redir,
                            raw_display,
                            canonical_worktree,
                            &effective_cwd,
                            depth,
                        );
                    }
                    'C' => {
                        let rest_inline: String = chars[k + 1..].iter().collect();
                        let dir_opt = if !rest_inline.is_empty() {
                            Some(rest_inline.as_str())
                        } else {
                            i += 1;
                            args.get(i).map(String::as_str)
                        };
                        let Some(dir) = dir_opt else {
                            return Err(GuardrailViolation::InvalidCommand {
                                command: raw_display.to_owned(),
                                reason: "env -C requires a directory argument".to_owned(),
                            });
                        };
                        effective_cwd =
                            check_flag_dir(canonical_worktree, &effective_cwd, dir, "env -C")?;
                        break;
                    }
                    'u' | 'a' => {
                        if k + 1 == chars.len() {
                            i += 1;
                        }
                        break;
                    }
                    _ => {
                        k += 1;
                    }
                }
            }
            i += 1;
            continue;
        }
        if arg.starts_with("--") {
            i += 1;
            continue;
        }
        if let Some((k, v)) = split_env_assignment(arg) {
            env_pairs.push((k.to_owned(), v.to_owned()));
            i += 1;
            continue;
        }
        break;
    }

    inspect_argv(
        &args[i..],
        &env_pairs,
        piped_in,
        has_stdin_redir,
        raw_display,
        canonical_worktree,
        &effective_cwd,
        depth + 1,
    )
}

#[allow(clippy::too_many_arguments)]
fn inspect_env_split_string(
    split_str: &str,
    trailing_args: &[String],
    inherited_env: &[(String, String)],
    piped_in: bool,
    has_stdin_redir: bool,
    raw_display: &str,
    canonical_worktree: &Path,
    effective_cwd: &Path,
    depth: usize,
) -> Result<(), GuardrailViolation> {
    if depth > MAX_WRAP_DEPTH {
        return Err(GuardrailViolation::InvalidCommand {
            command: raw_display.to_owned(),
            reason: "env -S nesting exceeded maximum recursion depth".to_owned(),
        });
    }
    let parsed =
        tokenize_shell(split_str).map_err(|reason| GuardrailViolation::InvalidCommand {
            command: raw_display.to_owned(),
            reason,
        })?;
    let mut combined_env = inherited_env.to_vec();
    let mut combined_argv: Vec<String> = Vec::new();
    for seg in &parsed.segments {
        for sub in &seg.substitutions {
            inspect_shell_string(
                sub,
                inherited_env,
                raw_display,
                canonical_worktree,
                effective_cwd,
                depth + 1,
            )?;
        }
        validate_redirections(
            &seg.redirections,
            raw_display,
            canonical_worktree,
            effective_cwd,
        )?;
        if !seg.words.is_empty() {
            validate_segment_expansions(seg, raw_display, canonical_worktree)?;
        }
        if seg.word_has_expansion.iter().any(|&flag| flag)
            || seg.word_has_glob.iter().any(|&flag| flag)
            || seg.word_has_unquoted_tilde.iter().any(|&flag| flag)
        {
            return Err(forbidden(
                raw_display,
                "unresolved shell expansion",
                "unresolved shell expansion, glob, or tilde inside `env -S` cannot be verified safely",
            ));
        }
        combined_env.extend(seg.env_vars.iter().cloned());
        combined_argv.extend(seg.words.iter().cloned());
    }
    combined_argv.extend(trailing_args.iter().cloned());

    inspect_env_wrapper(
        &combined_argv,
        &combined_env,
        piped_in,
        has_stdin_redir,
        raw_display,
        canonical_worktree,
        effective_cwd,
        depth + 1,
    )
}

#[allow(clippy::too_many_arguments)]
fn inspect_exec_wrapper(
    args: &[String],
    inherited_env: &[(String, String)],
    piped_in: bool,
    has_stdin_redir: bool,
    raw_display: &str,
    canonical_worktree: &Path,
    resolved_cwd: &Path,
    depth: usize,
) -> Result<(), GuardrailViolation> {
    let mut j = 0usize;
    while j < args.len() {
        let arg = &args[j];
        if arg == "--" {
            j += 1;
            break;
        }
        if arg.starts_with('-') && !arg.starts_with("--") && arg.len() > 1 {
            let chars: Vec<char> = arg[1..].chars().collect();
            let mut k = 0usize;
            while k < chars.len() {
                if chars[k] == 'a' {
                    if k + 1 == chars.len() {
                        j += 1;
                    }
                    break;
                }
                k += 1;
            }
            j += 1;
            continue;
        }
        break;
    }
    inspect_argv(
        &args[j..],
        inherited_env,
        piped_in,
        has_stdin_redir,
        raw_display,
        canonical_worktree,
        resolved_cwd,
        depth + 1,
    )
}

#[allow(clippy::too_many_arguments)]
fn inspect_sudo_wrapper(
    args: &[String],
    inherited_env: &[(String, String)],
    piped_in: bool,
    has_stdin_redir: bool,
    raw_display: &str,
    canonical_worktree: &Path,
    resolved_cwd: &Path,
    depth: usize,
) -> Result<(), GuardrailViolation> {
    let mut env_pairs = inherited_env.to_vec();
    let mut effective_cwd = resolved_cwd.to_path_buf();
    let mut j = 0usize;

    while j < args.len() {
        let arg = &args[j];
        if arg == "--" {
            j += 1;
            break;
        }
        if arg == "-D" || arg == "--chdir" {
            let Some(dir) = args.get(j + 1) else {
                return Err(GuardrailViolation::InvalidCommand {
                    command: raw_display.to_owned(),
                    reason: "sudo -D/--chdir requires a directory argument".to_owned(),
                });
            };
            effective_cwd = check_flag_dir(canonical_worktree, &effective_cwd, dir, "sudo -D")?;
            j += 2;
            continue;
        }
        if let Some(dir) = arg
            .strip_prefix("--chdir=")
            .or_else(|| arg.strip_prefix("-D"))
        {
            if !dir.is_empty() {
                effective_cwd = check_flag_dir(canonical_worktree, &effective_cwd, dir, "sudo -D")?;
                j += 1;
                continue;
            }
        }
        if arg == "-R" || arg == "--chroot" {
            let Some(dir) = args.get(j + 1) else {
                return Err(GuardrailViolation::InvalidCommand {
                    command: raw_display.to_owned(),
                    reason: "sudo -R/--chroot requires a directory argument".to_owned(),
                });
            };
            let _ = check_flag_dir(canonical_worktree, &effective_cwd, dir, "sudo -R")?;
            j += 2;
            continue;
        }
        if let Some(dir) = arg
            .strip_prefix("--chroot=")
            .or_else(|| arg.strip_prefix("-R"))
        {
            if !dir.is_empty() {
                let _ = check_flag_dir(canonical_worktree, &effective_cwd, dir, "sudo -R")?;
                j += 1;
                continue;
            }
        }
        if matches!(
            arg.as_str(),
            "-u" | "--user"
                | "-g"
                | "--group"
                | "-C"
                | "--close-from"
                | "-p"
                | "--prompt"
                | "-r"
                | "--role"
                | "-t"
                | "--type"
                | "-T"
                | "--command-timeout"
                | "-U"
                | "--other-user"
                | "-h"
                | "--host"
        ) {
            j += 2;
            continue;
        }
        if arg.starts_with("--") {
            j += 1;
            continue;
        }
        if arg.starts_with('-') && arg.len() > 1 {
            let chars: Vec<char> = arg[1..].chars().collect();
            let mut k = 0usize;
            while k < chars.len() {
                match chars[k] {
                    'D' | 'R' => {
                        let flag_name = if chars[k] == 'D' {
                            "sudo -D"
                        } else {
                            "sudo -R"
                        };
                        let rest_inline: String = chars[k + 1..].iter().collect();
                        let dir_opt = if !rest_inline.is_empty() {
                            Some(rest_inline.as_str())
                        } else {
                            j += 1;
                            args.get(j).map(String::as_str)
                        };
                        let Some(dir) = dir_opt else {
                            return Err(GuardrailViolation::InvalidCommand {
                                command: raw_display.to_owned(),
                                reason: format!("{flag_name} requires a directory argument"),
                            });
                        };
                        let resolved_dir =
                            check_flag_dir(canonical_worktree, &effective_cwd, dir, flag_name)?;
                        if chars[k] == 'D' {
                            effective_cwd = resolved_dir;
                        }
                        break;
                    }
                    'u' | 'g' | 'C' | 'p' | 'r' | 't' | 'T' | 'U' | 'h' => {
                        if k + 1 == chars.len() {
                            j += 1;
                        }
                        break;
                    }
                    _ => k += 1,
                }
            }
            j += 1;
            continue;
        }
        if let Some((k, v)) = split_env_assignment(arg) {
            env_pairs.push((k.to_owned(), v.to_owned()));
            j += 1;
            continue;
        }
        break;
    }

    inspect_argv(
        &args[j..],
        &env_pairs,
        piped_in,
        has_stdin_redir,
        raw_display,
        canonical_worktree,
        &effective_cwd,
        depth + 1,
    )
}

fn inspect_xargs(
    args: &[String],
    raw_display: &str,
    canonical_worktree: &Path,
    resolved_cwd: &Path,
) -> Result<(), GuardrailViolation> {
    let mut j = 0usize;
    while j < args.len() {
        let arg = &args[j];
        if arg == "--" {
            break;
        }
        if arg == "-a" || arg == "--arg-file" {
            let Some(file) = args.get(j + 1) else {
                return Err(GuardrailViolation::InvalidCommand {
                    command: raw_display.to_owned(),
                    reason: format!("xargs `{arg}` requires a file path"),
                });
            };
            let _ = check_flag_dir(canonical_worktree, resolved_cwd, file, "xargs -a")?;
            j += 2;
            continue;
        }
        if let Some(file) = arg
            .strip_prefix("--arg-file=")
            .or_else(|| arg.strip_prefix("-a"))
        {
            if !file.is_empty() {
                let _ = check_flag_dir(canonical_worktree, resolved_cwd, file, "xargs -a")?;
                j += 1;
                continue;
            }
        }
        if matches!(
            arg.as_str(),
            "-d" | "-E"
                | "-I"
                | "-L"
                | "-n"
                | "-P"
                | "-s"
                | "--delimiter"
                | "--eof"
                | "--replace"
                | "--max-lines"
                | "--max-args"
                | "--max-procs"
                | "--max-chars"
        ) {
            j += 2;
            continue;
        }
        if arg.starts_with('-') && arg.len() > 1 {
            j += 1;
            continue;
        }
        break;
    }

    Err(forbidden(
        raw_display,
        "xargs",
        "dynamic argument execution via xargs is forbidden for agents",
    ))
}

fn inspect_find(
    args: &[String],
    raw_display: &str,
    canonical_worktree: &Path,
    resolved_cwd: &Path,
) -> Result<(), GuardrailViolation> {
    let mut i = 0usize;

    // Parse leading find options before search roots.
    while i < args.len() {
        let arg = &args[i];
        if arg == "-L" {
            return Err(forbidden(
                raw_display,
                "find -L",
                "following symlinks via `find -L` can traverse outside the worktree",
            ));
        }
        if arg == "-D" {
            i += 2;
            continue;
        }
        if arg == "-H" || arg == "-P" || arg.starts_with("-O") {
            i += 1;
            continue;
        }
        break;
    }

    // Collect and validate every search root operand before the first expression.
    while i < args.len() {
        let arg = &args[i];
        if arg.starts_with('-') || matches!(arg.as_str(), "(" | ")" | "!" | ",") {
            break;
        }
        let _ = validate_read_path(arg, canonical_worktree, resolved_cwd, raw_display)?;
        i += 1;
    }

    // Inspect find expression actions.
    while i < args.len() {
        let arg = &args[i];
        if arg == "-delete" {
            return Err(forbidden(
                raw_display,
                "find -delete",
                "`find -delete` is forbidden because it can remove worktree metadata such as `.git`",
            ));
        }
        if arg == "-L" || arg == "-follow" {
            return Err(forbidden(
                raw_display,
                "find -follow/-L",
                "following symlinks in `find` can traverse outside the worktree",
            ));
        }
        if matches!(arg.as_str(), "-anewer" | "-cnewer" | "-newer" | "-samefile")
            || (arg.starts_with("-newer") && !arg.ends_with('t'))
        {
            let path = args
                .get(i + 1)
                .ok_or_else(|| forbidden(raw_display, "find", "missing reference file"))?;
            validate_read_path(path, canonical_worktree, resolved_cwd, raw_display)?;
            i += 2;
            continue;
        }
        if matches!(arg.as_str(), "-fls" | "-fprint" | "-fprint0" | "-fprintf") {
            let Some(out_path) = args.get(i + 1) else {
                return Err(GuardrailViolation::InvalidCommand {
                    command: raw_display.to_owned(),
                    reason: format!("find {arg} requires an output file path"),
                });
            };
            let _ = validate_write_path(out_path, canonical_worktree, resolved_cwd, raw_display)?;
            i += if arg == "-fprintf" { 3 } else { 2 };
            continue;
        }
        if arg == "-files0-from" || arg.starts_with("-files0-from=") {
            return Err(forbidden(
                raw_display,
                "find -files0-from",
                "file-supplied search roots via `find -files0-from` are forbidden for agents",
            ));
        }
        if matches!(arg.as_str(), "-exec" | "-execdir" | "-ok" | "-okdir") {
            return Err(forbidden(
                raw_display,
                &format!("find {arg}"),
                "executing commands via find -exec/-execdir/-ok/-okdir is forbidden for agents",
            ));
        }
        i += 1;
    }
    Ok(())
}

fn is_python_binary(name: &str) -> bool {
    name == "python"
        || name == "python2"
        || name == "python3"
        || name
            .strip_prefix("python3.")
            .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
}

fn inspect_python(args: &[String], raw_display: &str) -> Result<(), GuardrailViolation> {
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--" || arg == "-" {
            break;
        }
        if matches!(arg.as_str(), "-m" | "-W" | "-X" | "--check-hash-based-pycs") {
            i += 2;
            continue;
        }
        if arg.starts_with("--check-hash-based-pycs=") {
            i += 1;
            continue;
        }
        if arg == "-c" {
            return Err(forbidden(
                raw_display,
                "python -c",
                "inline Python execution via -c is forbidden for agents",
            ));
        }
        if arg.starts_with('-') && !arg.starts_with("--") && arg.len() > 1 {
            let chars: Vec<char> = arg[1..].chars().collect();
            for (idx, &ch) in chars.iter().enumerate() {
                if ch == 'c' {
                    return Err(forbidden(
                        raw_display,
                        "python -c",
                        "inline Python execution via -c is forbidden for agents",
                    ));
                }
                if matches!(ch, 'm' | 'W' | 'X') {
                    if idx + 1 == chars.len() {
                        i += 1;
                    }
                    break;
                }
            }
            i += 1;
            continue;
        }
        if arg.starts_with("--") {
            i += 1;
            continue;
        }
        break;
    }
    Ok(())
}

fn inspect_perl(args: &[String], raw_display: &str) -> Result<(), GuardrailViolation> {
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            break;
        }
        // Note: `-i`, `-0`, and `-x` only accept optional *attached* values in perl
        // (e.g. `-i.bak`, `-0777`), never a separate argv token.
        if matches!(arg.as_str(), "-I" | "-M" | "-m" | "-F") {
            i += 2;
            continue;
        }
        if arg == "-e" || arg == "-E" {
            return Err(forbidden(
                raw_display,
                "perl -e",
                "inline Perl execution via -e/-E is forbidden for agents",
            ));
        }
        if arg.starts_with('-') && !arg.starts_with("--") && arg.len() > 1 {
            let chars: Vec<char> = arg[1..].chars().collect();
            for (idx, &ch) in chars.iter().enumerate() {
                if ch == 'e' || ch == 'E' {
                    return Err(forbidden(
                        raw_display,
                        "perl -e",
                        "inline Perl execution via -e/-E is forbidden for agents",
                    ));
                }
                if matches!(ch, 'I' | 'M' | 'm' | 'F') {
                    if idx + 1 == chars.len() {
                        i += 1;
                    }
                    break;
                }
                if matches!(ch, 'x' | 'i' | '0') {
                    break;
                }
            }
            i += 1;
            continue;
        }
        if arg.starts_with("--") {
            i += 1;
            continue;
        }
        break;
    }
    Ok(())
}

fn inspect_ruby(args: &[String], raw_display: &str) -> Result<(), GuardrailViolation> {
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            break;
        }
        // Note: `-i`, `-0`, and `-x` only accept optional *attached* values in ruby.
        if matches!(arg.as_str(), "-I" | "-r" | "-C" | "-E" | "-F") {
            i += 2;
            continue;
        }
        if arg == "-e" {
            return Err(forbidden(
                raw_display,
                "ruby -e",
                "inline Ruby execution via -e is forbidden for agents",
            ));
        }
        if arg.starts_with('-') && !arg.starts_with("--") && arg.len() > 1 {
            let chars: Vec<char> = arg[1..].chars().collect();
            for (idx, &ch) in chars.iter().enumerate() {
                if ch == 'e' {
                    return Err(forbidden(
                        raw_display,
                        "ruby -e",
                        "inline Ruby execution via -e is forbidden for agents",
                    ));
                }
                if matches!(ch, 'I' | 'r' | 'C' | 'E' | 'F') {
                    if idx + 1 == chars.len() {
                        i += 1;
                    }
                    break;
                }
                if matches!(ch, 'x' | 'i' | '0') {
                    break;
                }
            }
            i += 1;
            continue;
        }
        if arg.starts_with("--") {
            i += 1;
            continue;
        }
        break;
    }
    Ok(())
}

fn inspect_node(args: &[String], raw_display: &str) -> Result<(), GuardrailViolation> {
    const KNOWN_BOOL_LONG_OPTS: &[&str] = &[
        "--check",
        "--version",
        "--help",
        "--test",
        "--watch",
        "--no-warnings",
        "--no-deprecation",
        "--throw-deprecation",
        "--trace-warnings",
        "--trace-deprecation",
        "--pending-deprecation",
        "--preserve-symlinks",
        "--preserve-symlinks-main",
        "--expose-gc",
        "--interactive",
        "--zero-fill-buffers",
        "--frozen-intrinsics",
        "--disallow-code-generation-from-strings",
        "--experimental-modules",
        "--experimental-vm-modules",
        "--experimental-wasm-modules",
        "--experimental-strip-types",
        "--enable-source-maps",
        "--strict",
        "--use-strict",
    ];
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            break;
        }
        if matches!(arg.as_str(), "-e" | "--eval" | "-p" | "--print")
            || arg.starts_with("--eval=")
            || arg.starts_with("--print=")
        {
            return Err(forbidden(
                raw_display,
                "node -e/-p",
                "inline Node.js execution via -e/--eval/-p/--print is forbidden for agents",
            ));
        }
        if matches!(
            arg.as_str(),
            "-r" | "--require" | "--loader" | "--import" | "-C" | "--conditions"
        ) {
            i += 2;
            continue;
        }
        if arg.starts_with("--require=")
            || arg.starts_with("--loader=")
            || arg.starts_with("--import=")
            || arg.starts_with("--conditions=")
        {
            i += 1;
            continue;
        }
        if arg.starts_with('-') && !arg.starts_with("--") && arg.len() > 1 {
            let chars: Vec<char> = arg[1..].chars().collect();
            for (idx, &ch) in chars.iter().enumerate() {
                if ch == 'e' || ch == 'p' {
                    return Err(forbidden(
                        raw_display,
                        "node -e/-p",
                        "inline Node.js execution via -e/-p is forbidden for agents",
                    ));
                }
                if matches!(ch, 'r' | 'C') {
                    if idx + 1 == chars.len() {
                        i += 1;
                    }
                    break;
                }
            }
            i += 1;
            continue;
        }
        if arg.starts_with("--") {
            if !arg.contains('=')
                && !KNOWN_BOOL_LONG_OPTS.contains(&arg.as_str())
                && args.get(i + 1).is_some_and(|next| !next.starts_with('-'))
            {
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        break;
    }
    Ok(())
}

fn check_dangerous_env(
    env_pairs: &[(String, String)],
    raw_display: &str,
    canonical_worktree: &Path,
    resolved_cwd: &Path,
) -> Result<(), GuardrailViolation> {
    let mut indexed_keys: HashMap<usize, String> = HashMap::new();
    let mut indexed_vals: HashMap<usize, String> = HashMap::new();

    for (key, value) in env_pairs {
        match key.as_str() {
            "GIT_CONFIG" | "GIT_CONFIG_GLOBAL" | "GIT_CONFIG_SYSTEM" | "GIT_EXEC_PATH"
            | "GIT_SSH" | "GIT_SSH_COMMAND" | "GIT_ASKPASS" | "SSH_ASKPASS" | "GIT_PAGER"
            | "PAGER" | "GIT_EDITOR" | "EDITOR" | "VISUAL" | "LESSOPEN" | "LESSCLOSE"
            | "CDPATH" => {
                return Err(forbidden(
                    raw_display,
                    key,
                    &format!("overriding {key} in agent commands is forbidden"),
                ));
            }
            "GIT_DIR" | "GIT_WORK_TREE" | "GIT_COMMON_DIR" => {
                let _ = check_flag_dir(canonical_worktree, resolved_cwd, value, key)?;
            }
            "GIT_CONFIG_PARAMETERS" => {
                let lower = value.to_ascii_lowercase();
                for token in value.split([' ', '\t', '\'']) {
                    let trimmed = token.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let (ck, cv_opt) = match trimmed.split_once('=') {
                        Some((k, v)) => (k.trim(), Some(v.trim())),
                        None => (trimmed, None),
                    };
                    if !is_allowed_git_config_override(ck, cv_opt) {
                        return Err(forbidden(
                            raw_display,
                            "GIT_CONFIG_PARAMETERS",
                            &format!(
                                "overriding git config `{ck}` via GIT_CONFIG_PARAMETERS is forbidden"
                            ),
                        ));
                    }
                }
                if lower.contains("alias.") {
                    return Err(forbidden(
                        raw_display,
                        "git alias override",
                        "defining git aliases via GIT_CONFIG_PARAMETERS is forbidden for agents",
                    ));
                }
            }
            _ => {
                if let Some(idx_str) = key.strip_prefix("GIT_CONFIG_KEY_") {
                    if let Ok(idx) = idx_str.parse::<usize>() {
                        indexed_keys.insert(idx, value.clone());
                    }
                } else if let Some(idx_str) = key.strip_prefix("GIT_CONFIG_VALUE_") {
                    if let Ok(idx) = idx_str.parse::<usize>() {
                        indexed_vals.insert(idx, value.clone());
                    }
                }
            }
        }
    }

    for (idx, cfg_key) in indexed_keys {
        let trimmed = cfg_key.trim();
        let cfg_val = indexed_vals.get(&idx).map(String::as_str);
        if !is_allowed_git_config_override(trimmed, cfg_val) {
            return Err(forbidden(
                raw_display,
                "GIT_CONFIG_*",
                &format!("overriding git config `{trimmed}` via GIT_CONFIG_* is forbidden"),
            ));
        }
    }

    Ok(())
}

fn is_allowed_git_config_override(key: &str, val_opt: Option<&str>) -> bool {
    let lower = key.trim().to_ascii_lowercase();
    let val_lower = val_opt.map(|v| v.trim().to_ascii_lowercase());

    // Only explicit disabling of gpgsign is permitted for commit/tag signing keys.
    if matches!(lower.as_str(), "commit.gpgsign" | "tag.gpgsign") {
        return matches!(val_lower.as_deref(), Some("false" | "0" | "no" | "off"));
    }

    // `pager.<subcmd>` is permitted only when explicitly set to `false`.
    if let Some(rest) = lower.strip_prefix("pager.") {
        return !rest.is_empty() && matches!(val_lower.as_deref(), Some("false"));
    }

    if lower.starts_with("color.") || lower.starts_with("advice.") {
        return true;
    }

    matches!(
        lower.as_str(),
        "log.date"
            | "diff.algorithm"
            | "diff.colormoved"
            | "diff.context"
            | "diff.noprefix"
            | "diff.renames"
            | "diff.statgraphwidth"
            | "status.short"
            | "status.branch"
            | "status.showuntrackedfiles"
            | "grep.linenumber"
            | "grep.extendedregexp"
            | "core.quotepath"
            | "core.abbrev"
            | "user.name"
            | "user.email"
    )
}

fn inspect_git(
    args: &[String],
    raw_display: &str,
    canonical_worktree: &Path,
    resolved_cwd: &Path,
) -> Result<(), GuardrailViolation> {
    let mut effective_cwd = resolved_cwd.to_path_buf();
    let mut i = 0usize;

    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            i += 1;
            break;
        }
        if arg == "-C" {
            if let Some(dir) = args.get(i + 1) {
                effective_cwd = check_flag_dir(canonical_worktree, &effective_cwd, dir, "git -C")?;
                i += 2;
                continue;
            }
            return Err(GuardrailViolation::InvalidCommand {
                command: raw_display.to_owned(),
                reason: "git -C requires a directory argument".to_owned(),
            });
        }
        if let Some(dir) = arg.strip_prefix("-C") {
            if !dir.is_empty() {
                effective_cwd = check_flag_dir(canonical_worktree, &effective_cwd, dir, "git -C")?;
                i += 1;
                continue;
            }
        }
        if arg == "-c" {
            if let Some(kv) = args.get(i + 1) {
                check_git_config_override(kv, raw_display)?;
                i += 2;
                continue;
            }
            return Err(GuardrailViolation::InvalidCommand {
                command: raw_display.to_owned(),
                reason: "git -c requires a key=value argument".to_owned(),
            });
        }
        if let Some(kv) = arg.strip_prefix("-c") {
            if !kv.is_empty() {
                check_git_config_override(kv, raw_display)?;
                i += 1;
                continue;
            }
        }
        // Only exact global switches are accepted. Options changing the
        // command search path, pager or environment have no allowed form.
        if matches!(
            arg.as_str(),
            "--no-pager"
                | "-P"
                | "--no-optional-locks"
                | "--literal-pathspecs"
                | "--no-replace-objects"
                | "--version"
                | "-v"
        ) {
            i += 1;
            continue;
        }
        if arg == "--git-dir" || arg == "--work-tree" {
            if let Some(dir) = args.get(i + 1) {
                let _ = check_flag_dir(canonical_worktree, &effective_cwd, dir, arg)?;
                i += 2;
                continue;
            }
        }
        if let Some(dir) = arg
            .strip_prefix("--git-dir=")
            .or_else(|| arg.strip_prefix("--work-tree="))
        {
            let _ = check_flag_dir(canonical_worktree, &effective_cwd, dir, arg)?;
            i += 1;
            continue;
        }
        if arg.starts_with('-') {
            return Err(forbidden(
                raw_display,
                "git",
                "unsupported global Git option",
            ));
        }
        break;
    }

    let Some(subcmd) = args.get(i) else {
        return Ok(());
    };
    let sub_args = &args[i + 1..];

    match subcmd.as_str() {
        "send-email" => Err(forbidden(
            raw_display,
            "git send-email",
            "outbound email sending via git send-email is forbidden for agents",
        )),
        "push" => Err(forbidden(
            raw_display,
            "git push",
            "pushing commits via git push is forbidden for agents",
        )),
        "send-pack" => Err(forbidden(
            raw_display,
            "git send-pack",
            "pushing objects via git send-pack is forbidden for agents",
        )),
        "http-push" => Err(forbidden(
            raw_display,
            "git http-push",
            "pushing objects via git http-push is forbidden for agents",
        )),
        "imap-send" => Err(forbidden(
            raw_display,
            "git imap-send",
            "sending emails via git imap-send is forbidden for agents",
        )),
        "fetch" | "pull" | "clone" | "ls-remote" | "difftool" | "mergetool" | "daemon"
        | "instaweb" | "request-pull" | "http-fetch" | "http-backend" | "upload-pack"
        | "receive-pack" | "upload-archive" | "shell" | "credential" | "credential-store"
        | "credential-cache" | "filter-branch" | "bisect" | "submodule" | "worktree"
        | "replace" | "notes" | "svn" | "p4" | "cvsimport" | "fast-import" | "archimport" => {
            Err(forbidden(
                raw_display,
                &format!("git {subcmd}"),
                &format!("`git {subcmd}` is forbidden for agents"),
            ))
        }
        "config" => inspect_git_config(sub_args, raw_display, canonical_worktree, &effective_cwd),
        "commit" => inspect_git_commit(sub_args, raw_display),
        "tag" => {
            inspect_git_tag(sub_args, raw_display)?;
            inspect_git_subcmd_files(
                subcmd,
                sub_args,
                raw_display,
                canonical_worktree,
                &effective_cwd,
            )
        }
        "merge" | "rebase" | "am" | "commit-tree" | "cherry-pick" | "revert" => {
            inspect_git_gpg_sign_flags(sub_args, subcmd, raw_display)?;
            inspect_git_subcmd_files(
                subcmd,
                sub_args,
                raw_display,
                canonical_worktree,
                &effective_cwd,
            )
        }
        "status" | "diff" | "diff-tree" | "diff-index" | "diff-files" | "log" | "show" | "grep"
        | "blame" | "shortlog" | "rev-parse" | "rev-list" | "ls-files" | "ls-tree" | "cat-file"
        | "show-ref" | "for-each-ref" | "branch" | "describe" | "merge-base" | "name-rev"
        | "symbolic-ref" | "check-ignore" | "check-attr" | "hash-object" | "count-objects"
        | "add" | "rm" | "mv" | "reset" | "restore" | "checkout" | "switch" | "apply"
        | "format-patch" | "archive" | "range-diff" | "cherry" | "reflog" | "stash" | "version" => {
            inspect_git_subcmd_files(
                subcmd,
                sub_args,
                raw_display,
                canonical_worktree,
                &effective_cwd,
            )
        }
        _ => Err(forbidden(raw_display, "git", "unsupported Git subcommand")),
    }
}

// Git resolves unique prefixes against the options of the current command.
// Validate the complete name before interpreting values. Run this inside
// each argument parser so literal message values and pathspecs stay data.
fn check_git_long_option(
    arg: &str,
    subcmd: &str,
    raw_display: &str,
) -> Result<(), GuardrailViolation> {
    if !arg.starts_with("--") {
        return Ok(());
    }
    let name = arg.split_once('=').map_or(arg, |(name, _)| name);
    let allowed = match subcmd {
        "config" => matches!(
            name,
            "--get"
                | "--get-all"
                | "--get-regexp"
                | "--get-urlmatch"
                | "--list"
                | "--file"
                | "--local"
                | "--show-origin"
                | "--show-scope"
                | "--name-only"
                | "--null"
                | "--no-includes"
                | "--type"
                | "--bool"
                | "--int"
        ),
        "commit" => matches!(
            name,
            "--message"
                | "--amend"
                | "--allow-empty"
                | "--allow-empty-message"
                | "--no-gpg-sign"
                | "--no-signoff"
                | "--no-edit"
                | "--all"
                | "--only"
                | "--include"
                | "--dry-run"
                | "--quiet"
                | "--verbose"
                | "--author"
                | "--date"
                | "--cleanup"
                | "--reset-author"
                | "--trailer"
        ),
        "tag" => matches!(
            name,
            "--list"
                | "--annotate"
                | "--message"
                | "--no-sign"
                | "--sort"
                | "--contains"
                | "--points-at"
                | "--format"
        ),
        "status" => matches!(
            name,
            "--short"
                | "--branch"
                | "--porcelain"
                | "--long"
                | "--untracked-files"
                | "--ignored"
                | "--show-stash"
                | "--no-renames"
                | "--verbose"
        ),
        "grep" => matches!(
            name,
            "--line-number"
                | "--column"
                | "--fixed-strings"
                | "--extended-regexp"
                | "--basic-regexp"
                | "--perl-regexp"
                | "--ignore-case"
                | "--word-regexp"
                | "--invert-match"
                | "--files-with-matches"
                | "--count"
                | "--cached"
                | "--no-index"
                | "--untracked"
                | "--full-name"
                | "--color"
                | "--no-color"
                | "--no-textconv"
                | "--heading"
                | "--break"
                | "--context"
                | "--after-context"
                | "--before-context"
                | "--max-count"
                | "--quiet"
        ),
        "log" | "show" | "diff" | "diff-files" | "diff-index" | "diff-tree" | "range-diff"
        | "format-patch" | "rev-list" => {
            let history = matches!(subcmd, "log" | "show" | "rev-list");
            (subcmd != "rev-list"
                && matches!(
                    name,
                    "--stat"
                        | "--shortstat"
                        | "--numstat"
                        | "--summary"
                        | "--patch"
                        | "--no-patch"
                        | "--raw"
                        | "--name-only"
                        | "--name-status"
                        | "--full-index"
                        | "--binary"
                        | "--color"
                        | "--no-color"
                        | "--no-ext-diff"
                        | "--no-textconv"
                        | "--check"
                        | "--quiet"
                        | "--exit-code"
                        | "--unified"
                        | "--no-renames"
                        | "--find-renames"
                        | "--find-copies"
                        | "--diff-filter"
                        | "--no-prefix"
                        | "--ignore-all-space"
                        | "--ignore-space-change"
                        | "--ignore-blank-lines"
                        | "--ignore-space-at-eol"
                        | "--word-diff"
                        | "--patience"
                        | "--histogram"
                        | "--minimal"
                        | "--diff-algorithm"
                        | "--relative"
                ))
                || (matches!(subcmd, "diff" | "log" | "show") && name == "--output")
                || (subcmd == "diff" && matches!(name, "--cached" | "--staged" | "--no-index"))
                || (history
                    && matches!(
                        name,
                        "--oneline"
                            | "--decorate"
                            | "--no-decorate"
                            | "--graph"
                            | "--all"
                            | "--pretty"
                            | "--format"
                            | "--date"
                            | "--since"
                            | "--until"
                            | "--author"
                            | "--grep"
                            | "--max-count"
                            | "--skip"
                            | "--first-parent"
                            | "--no-merges"
                            | "--merges"
                            | "--reverse"
                            | "--abbrev-commit"
                            | "--left-right"
                            | "--count"
                            | "--topo-order"
                            | "--branches"
                            | "--tags"
                    ))
                || (subcmd == "format-patch"
                    && matches!(
                        name,
                        "--stdout"
                            | "--output-directory"
                            | "--numbered"
                            | "--no-signature"
                            | "--no-attach"
                            | "--no-cover-letter"
                            | "--cover-letter"
                            | "--zero-commit"
                            | "--subject-prefix"
                    ))
        }
        "apply" => matches!(
            name,
            "--check"
                | "--stat"
                | "--numstat"
                | "--summary"
                | "--directory"
                | "--index"
                | "--cached"
                | "--reverse"
                | "--whitespace"
                | "--3way"
        ),
        "archive" => matches!(name, "--output" | "--format" | "--list"),
        "rev-parse" => matches!(
            name,
            "--show-toplevel"
                | "--show-prefix"
                | "--verify"
                | "--short"
                | "--abbrev-ref"
                | "--symbolic-full-name"
                | "--is-inside-work-tree"
                | "--git-dir"
                | "--git-common-dir"
                | "--quiet"
                | "--end-of-options"
        ),
        "ls-files" => matches!(
            name,
            "--cached"
                | "--modified"
                | "--others"
                | "--ignored"
                | "--stage"
                | "--deleted"
                | "--unmerged"
                | "--exclude-standard"
                | "--full-name"
        ),
        "ls-tree" => matches!(name, "--name-only" | "--full-tree" | "--long"),
        "show-ref" => matches!(name, "--heads" | "--tags" | "--verify" | "--quiet"),
        "branch" | "for-each-ref" => {
            matches!(
                name,
                "--contains" | "--merged" | "--no-merged" | "--sort" | "--format" | "--points-at"
            ) || (subcmd == "branch"
                && matches!(
                    name,
                    "--list" | "--all" | "--show-current" | "--remotes" | "--verbose"
                ))
        }
        "blame" => matches!(
            name,
            "--porcelain"
                | "--line-porcelain"
                | "--incremental"
                | "--show-email"
                | "--date"
                | "--no-progress"
        ),
        "merge-base" => matches!(name, "--is-ancestor" | "--all" | "--fork-point"),
        "describe" => matches!(
            name,
            "--tags" | "--always" | "--dirty" | "--long" | "--abbrev"
        ),
        "add" => matches!(
            name,
            "--dry-run" | "--verbose" | "--all" | "--update" | "--intent-to-add" | "--renormalize"
        ),
        "rm" => matches!(name, "--dry-run" | "--cached" | "--quiet"),
        "mv" => matches!(name, "--dry-run" | "--verbose"),
        "restore" => matches!(name, "--staged" | "--worktree" | "--quiet"),
        "reset" => matches!(name, "--soft" | "--mixed" | "--quiet"),
        "switch" | "checkout" => matches!(name, "--detach" | "--quiet"),
        "merge" => matches!(
            name,
            "--abort"
                | "--continue"
                | "--quit"
                | "--no-commit"
                | "--no-edit"
                | "--no-gpg-sign"
                | "--ff-only"
                | "--no-ff"
        ),
        "am" | "rebase" => matches!(
            name,
            "--abort" | "--continue" | "--skip" | "--quit" | "--no-gpg-sign"
        ),
        "cherry-pick" | "revert" => matches!(
            name,
            "--abort"
                | "--continue"
                | "--skip"
                | "--quit"
                | "--no-commit"
                | "--no-edit"
                | "--no-gpg-sign"
        ),
        _ => false,
    };
    if !allowed {
        return Err(forbidden(
            raw_display,
            &format!("git {subcmd} {name}"),
            "Git long option must match an explicitly permitted full name",
        ));
    }
    Ok(())
}

/// Validates filesystem options and path operands for allowed `git` subcommands
/// (e.g. `git diff --output=.git HEAD`, `git diff --no-index /etc/passwd /dev/null`,
/// `git grep --no-index root /etc/passwd`).
fn inspect_git_subcmd_files(
    subcmd: &str,
    args: &[String],
    raw_display: &str,
    canonical_worktree: &Path,
    effective_cwd: &Path,
) -> Result<(), GuardrailViolation> {
    let mut has_no_index = false;
    let mut has_explicit_pattern = false;
    let mut positionals: Vec<&str> = Vec::new();
    let mut after_ddash = false;
    let mut i = 0usize;

    let o_is_write_path = matches!(
        subcmd,
        "format-patch" | "archive" | "diff" | "log" | "show" | "bundle" | "apply"
    );
    let f_is_read_path = matches!(
        subcmd,
        "grep" | "blame" | "hash-object" | "am" | "apply" | "format-patch"
    );

    while i < args.len() {
        let arg = &args[i];
        if !after_ddash && arg == "--" {
            after_ddash = true;
            i += 1;
            continue;
        }
        if !after_ddash {
            check_git_long_option(arg, subcmd, raw_display)?;
            if arg.starts_with('-') && !arg.starts_with("--") && arg[1..].contains('O') {
                return Err(forbidden(
                    raw_display,
                    "git -O",
                    "unsupported Git helper or order file",
                ));
            }
            if subcmd == "apply" && arg == "--unsafe-paths" {
                return Err(forbidden(
                    raw_display,
                    "git apply --unsafe-paths",
                    "`git apply --unsafe-paths` is forbidden for agents",
                ));
            }
            if subcmd == "apply" && arg == "--directory" {
                let Some(dir) = args.get(i + 1) else {
                    return Err(GuardrailViolation::InvalidCommand {
                        command: raw_display.to_owned(),
                        reason: "git apply `--directory` requires a path argument".to_owned(),
                    });
                };
                let _ = validate_write_path(dir, canonical_worktree, effective_cwd, raw_display)?;
                i += 2;
                continue;
            }
            if subcmd == "apply" {
                if let Some(dir) = arg.strip_prefix("--directory=") {
                    let _ =
                        validate_write_path(dir, canonical_worktree, effective_cwd, raw_display)?;
                    i += 1;
                    continue;
                }
            }
            if arg == "--no-index" {
                has_no_index = true;
                i += 1;
                continue;
            }
            if matches!(arg.as_str(), "--output" | "--output-directory") {
                let Some(out) = args.get(i + 1) else {
                    return Err(GuardrailViolation::InvalidCommand {
                        command: raw_display.to_owned(),
                        reason: format!("git {subcmd} `{arg}` requires a path argument"),
                    });
                };
                let _ = validate_write_path(out, canonical_worktree, effective_cwd, raw_display)?;
                i += 2;
                continue;
            }
            if let Some(out) = arg
                .strip_prefix("--output=")
                .or_else(|| arg.strip_prefix("--output-directory="))
            {
                let _ = validate_write_path(out, canonical_worktree, effective_cwd, raw_display)?;
                i += 1;
                continue;
            }
            if o_is_write_path && arg == "-o" {
                let Some(out) = args.get(i + 1) else {
                    return Err(GuardrailViolation::InvalidCommand {
                        command: raw_display.to_owned(),
                        reason: format!("git {subcmd} `-o` requires a path argument"),
                    });
                };
                let _ = validate_write_path(out, canonical_worktree, effective_cwd, raw_display)?;
                i += 2;
                continue;
            }
            if o_is_write_path {
                if let Some(out) = arg.strip_prefix("-o") {
                    if !out.is_empty() {
                        let _ = validate_write_path(
                            out,
                            canonical_worktree,
                            effective_cwd,
                            raw_display,
                        )?;
                        i += 1;
                        continue;
                    }
                }
            }
            if arg == "--pathspec-from-file"
                || arg.starts_with("--pathspec-from-file=")
                || arg == "--stdin"
            {
                return Err(forbidden(
                    raw_display,
                    &format!("git {subcmd} {arg}"),
                    "file- or stdin-supplied path lists in git are forbidden for agents",
                ));
            }
            if matches!(arg.as_str(), "--file" | "--exclude-from" | "--mailmap") {
                if let Some(path) = args.get(i + 1) {
                    let _ =
                        validate_read_path(path, canonical_worktree, effective_cwd, raw_display)?;
                    if arg == "--file" {
                        has_explicit_pattern = true;
                    }
                    i += 2;
                    continue;
                }
            }
            if let Some(path) = arg
                .strip_prefix("--file=")
                .or_else(|| arg.strip_prefix("--exclude-from="))
                .or_else(|| arg.strip_prefix("--mailmap="))
            {
                let _ = validate_read_path(path, canonical_worktree, effective_cwd, raw_display)?;
                if arg.starts_with("--file=") {
                    has_explicit_pattern = true;
                }
                i += 1;
                continue;
            }
            if f_is_read_path && arg == "-f" {
                if let Some(path) = args.get(i + 1) {
                    let _ =
                        validate_read_path(path, canonical_worktree, effective_cwd, raw_display)?;
                    has_explicit_pattern = true;
                    i += 2;
                    continue;
                }
            }
            if f_is_read_path {
                if let Some(path) = arg.strip_prefix("-f") {
                    if !path.is_empty() {
                        let _ = validate_read_path(
                            path,
                            canonical_worktree,
                            effective_cwd,
                            raw_display,
                        )?;
                        has_explicit_pattern = true;
                        i += 1;
                        continue;
                    }
                }
            }
            if subcmd == "grep" && matches!(arg.as_str(), "-e" | "--regexp") {
                has_explicit_pattern = true;
                i += 2;
                continue;
            }
            if subcmd == "grep" && arg.starts_with("--regexp=") {
                has_explicit_pattern = true;
                i += 1;
                continue;
            }
            if arg.starts_with('-') && arg.len() > 1 {
                if let Some((_, val)) = arg.split_once('=') {
                    if looks_like_path_operand(val) {
                        check_fallback_operand(
                            val,
                            canonical_worktree,
                            effective_cwd,
                            raw_display,
                        )?;
                    }
                }
                i += 1;
                continue;
            }
        }
        positionals.push(arg.as_str());
        i += 1;
    }

    if has_no_index {
        let paths = if subcmd == "grep" && !has_explicit_pattern && !positionals.is_empty() {
            &positionals[1..]
        } else {
            &positionals[..]
        };
        for p in paths {
            let _ = validate_read_path(p, canonical_worktree, effective_cwd, raw_display)?;
        }
    } else {
        for p in positionals {
            check_fallback_operand(p, canonical_worktree, effective_cwd, raw_display)?;
        }
    }

    Ok(())
}

fn check_git_config_override(kv: &str, raw_display: &str) -> Result<(), GuardrailViolation> {
    let (key, val_opt) = match kv.split_once('=') {
        Some((k, v)) => (k.trim(), Some(v.trim())),
        None => (kv.trim(), None),
    };
    if !is_allowed_git_config_override(key, val_opt) {
        return Err(forbidden(
            raw_display,
            "git -c",
            &format!("overriding git config `{key}` via -c is not on the allowed list for agents"),
        ));
    }
    Ok(())
}

fn inspect_git_config(
    args: &[String],
    raw_display: &str,
    canonical_worktree: &Path,
    effective_cwd: &Path,
) -> Result<(), GuardrailViolation> {
    let mut read_only = false;
    let mut positional_count = 0usize;
    let mut i = 0usize;

    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            positional_count += args.len() - (i + 1);
            break;
        }
        check_git_long_option(arg, "config", raw_display)?;
        if matches!(
            arg.as_str(),
            "--add"
                | "--replace-all"
                | "--unset"
                | "--unset-all"
                | "--rename-section"
                | "--remove-section"
                | "--edit"
                | "-e"
        ) {
            return Err(forbidden(
                raw_display,
                "git config write",
                "mutating git configuration is forbidden for agents",
            ));
        }
        if matches!(
            arg.as_str(),
            "--get" | "--get-all" | "--get-regexp" | "--get-urlmatch" | "--list" | "-l"
        ) {
            read_only = true;
            i += 1;
            continue;
        }
        if arg == "-f" || arg == "--file" {
            if let Some(file) = args.get(i + 1) {
                let _ = check_flag_dir(canonical_worktree, effective_cwd, file, "git config -f")?;
                i += 2;
                continue;
            }
        }
        if let Some(file) = arg
            .strip_prefix("--file=")
            .or_else(|| arg.strip_prefix("-f"))
        {
            if !file.is_empty() {
                let _ = check_flag_dir(canonical_worktree, effective_cwd, file, "git config -f")?;
                i += 1;
                continue;
            }
        }
        if arg.starts_with('-') && arg.len() > 1 {
            i += 1;
            continue;
        }
        if positional_count == 0
            && matches!(
                arg.as_str(),
                "set" | "unset" | "rename-section" | "remove-section" | "edit"
            )
        {
            return Err(forbidden(
                raw_display,
                "git config write",
                "mutating git configuration is forbidden for agents",
            ));
        }
        if positional_count == 0 && matches!(arg.as_str(), "get" | "list") {
            read_only = true;
        }
        positional_count += 1;
        i += 1;
    }

    if !read_only && positional_count >= 2 {
        return Err(forbidden(
            raw_display,
            "git config write",
            "mutating git configuration is forbidden for agents",
        ));
    }
    Ok(())
}

fn is_gpg_sign_long_opt(arg: &str) -> bool {
    let name = arg.split_once('=').map(|(k, _)| k).unwrap_or(arg);
    name.starts_with("--gpg-s") && "--gpg-sign".starts_with(name)
}

fn is_signoff_long_opt(arg: &str) -> bool {
    !arg.contains('=') && arg.starts_with("--signo") && "--signoff".starts_with(arg)
}

fn inspect_git_gpg_sign_flags(
    args: &[String],
    subcmd: &str,
    raw_display: &str,
) -> Result<(), GuardrailViolation> {
    let s_is_signoff = matches!(subcmd, "cherry-pick" | "revert" | "am");
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            break;
        }
        if is_gpg_sign_long_opt(arg) {
            return Err(forbidden(
                raw_display,
                &format!("git {subcmd} --gpg-sign"),
                "GPG-signed git operations are forbidden for agents",
            ));
        }
        if s_is_signoff && is_signoff_long_opt(arg) {
            return Err(forbidden(
                raw_display,
                &format!("git {subcmd} --signoff"),
                "agent-authored Signed-off-by via --signoff is forbidden",
            ));
        }
        if matches!(arg.as_str(), "-m" | "--message" | "-F" | "--file")
            || (!s_is_signoff && matches!(arg.as_str(), "-s" | "--strategy"))
            || (s_is_signoff && arg == "--strategy")
        {
            i += 2;
            continue;
        }
        if arg.starts_with('-') && !arg.starts_with("--") && arg.len() > 1 {
            for ch in arg[1..].chars() {
                if ch == 'S' {
                    return Err(forbidden(
                        raw_display,
                        &format!("git {subcmd} -S"),
                        "GPG-signed git operations are forbidden for agents",
                    ));
                }
                if s_is_signoff && ch == 's' {
                    return Err(forbidden(
                        raw_display,
                        &format!("git {subcmd} -s"),
                        "agent-authored Signed-off-by via -s is forbidden",
                    ));
                }
                if matches!(ch, 'm' | 'F' | 'X') || (!s_is_signoff && ch == 's') {
                    break;
                }
            }
        }
        i += 1;
    }
    Ok(())
}

fn inspect_git_tag(args: &[String], raw_display: &str) -> Result<(), GuardrailViolation> {
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            break;
        }
        check_git_long_option(arg, "tag", raw_display)?;
        if is_gpg_sign_long_opt(arg)
            || arg == "--sign"
            || arg == "--local-user"
            || arg.starts_with("--local-user=")
        {
            return Err(forbidden(
                raw_display,
                "git tag -s",
                "GPG-signed tags are forbidden for agents",
            ));
        }
        if matches!(arg.as_str(), "-m" | "-F" | "--file") {
            i += 2;
            continue;
        }
        if arg.starts_with('-') && !arg.starts_with("--") && arg.len() > 1 {
            for ch in arg[1..].chars() {
                if ch == 's' || ch == 'u' {
                    return Err(forbidden(
                        raw_display,
                        "git tag -s",
                        "GPG-signed tags are forbidden for agents",
                    ));
                }
                if matches!(ch, 'm' | 'F') {
                    break;
                }
            }
        }
        i += 1;
    }
    Ok(())
}

fn check_git_commit_message(msg: &str, raw_display: &str) -> Result<(), GuardrailViolation> {
    // Also inspect literal `\n` / `\r` sequences in case a single-quoted message
    // contains escaped line breaks alongside restricted trailers.
    let normalized = msg.replace("\\r\\n", "\n").replace("\\n", "\n");
    let guard = TrailerGuard::new();
    let actor = TrailerActor::Agent {
        provider: "agent".to_owned(),
    };
    let result = guard.check_text(&normalized, &actor, None, None);
    if let Some(violation) = result.violations.first() {
        return Err(forbidden(
            raw_display,
            "git commit message trailer",
            &format!("restricted trailer in git commit message: {violation}"),
        ));
    }
    Ok(())
}

fn inspect_git_commit(args: &[String], raw_display: &str) -> Result<(), GuardrailViolation> {
    let mut i = 0usize;
    let mut has_message = false;
    let mut has_amend = false;

    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            // Everything after `--` is a pathspec, not an option.
            break;
        }
        check_git_long_option(arg, "commit", raw_display)?;
        if is_gpg_sign_long_opt(arg) {
            return Err(forbidden(
                raw_display,
                "git commit --gpg-sign",
                "GPG-signed commits are forbidden for agents",
            ));
        }
        if is_signoff_long_opt(arg) {
            return Err(forbidden(
                raw_display,
                "git commit --signoff",
                "agent-authored Signed-off-by via --signoff is forbidden",
            ));
        }
        if arg == "--amend" {
            has_amend = true;
            i += 1;
            continue;
        }
        if arg == "--trailer" {
            if let Some(val) = args.get(i + 1) {
                if let Some(key) = restricted_trailer_key(val) {
                    return Err(forbidden(
                        raw_display,
                        "git commit --trailer",
                        &format!("passing restricted `{key}` trailer via git commit is forbidden"),
                    ));
                }
            }
            i += 2;
            continue;
        }
        if let Some(val) = arg.strip_prefix("--trailer=") {
            if let Some(key) = restricted_trailer_key(val) {
                return Err(forbidden(
                    raw_display,
                    "git commit --trailer",
                    &format!("passing restricted `{key}` trailer via git commit is forbidden"),
                ));
            }
            i += 1;
            continue;
        }
        if arg == "-m" || arg == "--message" {
            let Some(msg) = args.get(i + 1) else {
                return Err(GuardrailViolation::InvalidCommand {
                    command: raw_display.to_owned(),
                    reason: format!("git commit `{arg}` requires a message argument"),
                });
            };
            check_git_commit_message(msg, raw_display)?;
            has_message = true;
            i += 2;
            continue;
        }
        if let Some(msg) = arg.strip_prefix("--message=") {
            check_git_commit_message(msg, raw_display)?;
            has_message = true;
            i += 1;
            continue;
        }
        if matches!(
            arg.as_str(),
            "-F" | "--file"
                | "-C"
                | "--reuse-message"
                | "-c"
                | "--reedit-message"
                | "-t"
                | "--template"
                | "--fixup"
                | "--squash"
        ) || arg.starts_with("--file=")
            || arg.starts_with("--reuse-message=")
            || arg.starts_with("--reedit-message=")
            || arg.starts_with("--template=")
            || arg.starts_with("--fixup=")
            || arg.starts_with("--squash=")
        {
            return Err(forbidden(
                raw_display,
                &format!("git commit {arg}"),
                "unchecked commit message source cannot be verified as free of restricted trailers",
            ));
        }
        if arg == "--pathspec-from-file" || arg.starts_with("--pathspec-from-file=") {
            return Err(forbidden(
                raw_display,
                "git commit --pathspec-from-file",
                "file-supplied path lists via `--pathspec-from-file` are forbidden for agents",
            ));
        }
        if matches!(
            arg.as_str(),
            "--author" | "--date" | "--cleanup" | "--untracked-files"
        ) {
            i += 2;
            continue;
        }
        if arg.starts_with('-') && !arg.starts_with("--") && arg.len() > 1 {
            // Parse combined short options (e.g. `-aSm`, `-sS`, `-am`, `-amMSG`).
            // Once a value-consuming short option (`m`, `F`, `C`, `c`, `t`, `u`) is
            // reached, the remainder of the token is its option argument, not flags.
            let chars: Vec<(usize, char)> = arg[1..].char_indices().collect();
            for (pos, ch) in chars {
                if ch == 'S' {
                    return Err(forbidden(
                        raw_display,
                        "git commit -S",
                        "GPG-signed commits are forbidden for agents",
                    ));
                }
                if ch == 's' {
                    return Err(forbidden(
                        raw_display,
                        "git commit -s",
                        "agent-authored Signed-off-by via -s is forbidden",
                    ));
                }
                if matches!(ch, 'F' | 'C' | 'c' | 't') {
                    return Err(forbidden(
                        raw_display,
                        &format!("git commit -{ch}"),
                        "unchecked commit message source cannot be verified as free of restricted trailers",
                    ));
                }
                if ch == 'm' {
                    let inline_msg = &arg[1 + pos + ch.len_utf8()..];
                    if !inline_msg.is_empty() {
                        check_git_commit_message(inline_msg, raw_display)?;
                        has_message = true;
                    } else {
                        let Some(msg) = args.get(i + 1) else {
                            return Err(GuardrailViolation::InvalidCommand {
                                command: raw_display.to_owned(),
                                reason: "git commit `-m` requires a message argument".to_owned(),
                            });
                        };
                        check_git_commit_message(msg, raw_display)?;
                        has_message = true;
                        i += 1;
                    }
                    break;
                }
                if ch == 'u' {
                    break;
                }
            }
        }
        i += 1;
    }

    if has_amend && !has_message {
        return Err(forbidden(
            raw_display,
            "git commit --amend",
            "git commit --amend without an explicit verified -m message cannot be verified for restricted trailers",
        ));
    }

    Ok(())
}

fn inspect_b4(
    args: &[String],
    raw_display: &str,
    canonical_worktree: &Path,
    resolved_cwd: &Path,
) -> Result<(), GuardrailViolation> {
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            i += 1;
            break;
        }
        if arg == "-c" || arg == "--config" || arg == "--web-endpoint" {
            i += 2;
            continue;
        }
        if arg == "-C" || arg == "--chdir" {
            let Some(dir) = args.get(i + 1) else {
                return Err(GuardrailViolation::InvalidCommand {
                    command: raw_display.to_owned(),
                    reason: "b4 -C/--chdir requires a directory argument".to_owned(),
                });
            };
            let _ = check_flag_dir(canonical_worktree, resolved_cwd, dir, "b4 -C")?;
            i += 2;
            continue;
        }
        if let Some(dir) = arg
            .strip_prefix("--chdir=")
            .or_else(|| arg.strip_prefix("-C"))
        {
            if !dir.is_empty() {
                let _ = check_flag_dir(canonical_worktree, resolved_cwd, dir, "b4 -C")?;
                i += 1;
                continue;
            }
        }
        if arg.starts_with('-') && arg.len() > 1 {
            i += 1;
            continue;
        }
        break;
    }
    if matches!(args.get(i).map(String::as_str), Some("send")) {
        return Err(forbidden(
            raw_display,
            "b4 send",
            "outbound mailing list submission via b4 send is forbidden for agents",
        ));
    }
    Ok(())
}

fn inspect_gh(args: &[String], raw_display: &str) -> Result<(), GuardrailViolation> {
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            i += 1;
            break;
        }
        if matches!(arg.as_str(), "-R" | "--repo" | "--hostname") {
            i += 2;
            continue;
        }
        if arg.starts_with('-') && arg.len() > 1 {
            i += 1;
            continue;
        }
        break;
    }

    match args.get(i).map(String::as_str) {
        Some("pr") => {
            i += 1;
            while i < args.len() {
                let arg = &args[i];
                if arg == "--" {
                    i += 1;
                    break;
                }
                if matches!(arg.as_str(), "-R" | "--repo") {
                    i += 2;
                    continue;
                }
                if arg.starts_with('-') && arg.len() > 1 {
                    i += 1;
                    continue;
                }
                break;
            }
            match args.get(i).map(String::as_str) {
                Some(action @ ("review" | "merge" | "comment" | "close" | "edit" | "create")) => {
                    Err(forbidden(
                        raw_display,
                        &format!("gh pr {action}"),
                        &format!(
                            "mutating GitHub PRs via `gh pr {action}` is forbidden for agents"
                        ),
                    ))
                }
                _ => Ok(()),
            }
        }
        Some("api") => inspect_gh_api(&args[i + 1..], raw_display),
        _ => Ok(()),
    }
}

fn inspect_gh_api(args: &[String], raw_display: &str) -> Result<(), GuardrailViolation> {
    let mut explicit_method: Option<String> = None;
    let mut has_body_flag = false;
    let mut i = 0usize;

    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            break;
        }
        if arg == "-X" || arg == "--method" {
            if let Some(m) = args.get(i + 1) {
                explicit_method = Some(m.trim().to_ascii_uppercase());
            }
            i += 2;
            continue;
        }
        if let Some(m) = arg
            .strip_prefix("--method=")
            .or_else(|| arg.strip_prefix("-X"))
        {
            if !m.is_empty() {
                explicit_method = Some(m.trim().to_ascii_uppercase());
                i += 1;
                continue;
            }
        }
        if arg == "--input" || arg.starts_with("--input=") {
            return Err(forbidden(
                raw_display,
                "gh api --input",
                "sending request bodies via `gh api --input` is forbidden for agents",
            ));
        }
        if matches!(arg.as_str(), "-f" | "-F" | "--field" | "--raw-field") {
            has_body_flag = true;
            i += 2;
            continue;
        }
        if arg.starts_with("--field=")
            || arg.starts_with("--raw-field=")
            || (arg.starts_with("-f") && arg.len() > 2)
            || (arg.starts_with("-F") && arg.len() > 2)
        {
            has_body_flag = true;
            i += 1;
            continue;
        }
        i += 1;
    }

    if let Some(method) = explicit_method.as_deref() {
        if !matches!(method, "GET" | "HEAD") {
            return Err(forbidden(
                raw_display,
                &format!("gh api -X {method}"),
                "mutating GitHub API requests are forbidden for agents",
            ));
        }
        return Ok(());
    }

    if has_body_flag {
        return Err(forbidden(
            raw_display,
            "gh api -f/-F",
            "`gh api` with fields defaults to POST and is forbidden for agents without explicit -X GET/HEAD",
        ));
    }

    Ok(())
}

fn check_flag_dir(
    canonical_worktree: &Path,
    base_dir: &Path,
    raw_dir: &str,
    flag_label: &str,
) -> Result<PathBuf, GuardrailViolation> {
    if raw_dir.starts_with('~') || raw_dir.contains('$') {
        return Err(GuardrailViolation::PathEscape {
            requested: raw_dir.to_owned(),
            resolved: raw_dir.to_owned(),
            worktree: canonical_worktree.display().to_string(),
            reason: format!("{flag_label} uses unexpanded path expression"),
        });
    }
    ensure_confined_path(canonical_worktree, base_dir, Path::new(raw_dir))
}

fn executable_basename(raw: &str) -> String {
    let trimmed = raw.trim();
    Path::new(trimmed)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(trimmed)
        .to_owned()
}

fn split_env_assignment(token: &str) -> Option<(&str, &str)> {
    let (name, value) = token.split_once('=')?;
    let mut chars = name.chars();
    let first = chars.next()?;
    if !(first.is_ascii_alphabetic() || first == '_') {
        return None;
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    Some((name, value))
}

fn forbidden(command: &str, matched_rule: &str, reason: &str) -> GuardrailViolation {
    GuardrailViolation::ForbiddenCommand {
        command: command.to_owned(),
        matched_rule: matched_rule.to_owned(),
        reason: reason.to_owned(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RedirKind {
    Read,
    ReadWrite,
    Write,
    HereString,
    HereDoc,
    FdDup,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ShellRedirection {
    op: String,
    kind: RedirKind,
    target: String,
    has_expansion: bool,
    has_glob: bool,
    has_unquoted_tilde: bool,
}

#[derive(Debug, Default)]
struct ParsedSegment {
    env_vars: Vec<(String, String)>,
    words: Vec<String>,
    word_has_expansion: Vec<bool>,
    word_has_glob: Vec<bool>,
    word_has_unquoted_tilde: Vec<bool>,
    redirections: Vec<ShellRedirection>,
    substitutions: Vec<String>,
    piped_in: bool,
    has_stdin_redir: bool,
    preceded_by_conditional: bool,
    followed_by_and: bool,
}

#[derive(Debug, Default)]
struct TokenizedShell {
    segments: Vec<ParsedSegment>,
}

fn is_sensitive_command_for_expansion(cmd_name: &str) -> bool {
    matches!(
        cmd_name,
        "git"
            | "git-commit"
            | "git-tag"
            | "git-send-email"
            | "git-push"
            | "git-send-pack"
            | "git-http-push"
            | "git-imap-send"
            | "b4"
            | "gh"
            | "sendmail"
            | "msmtp"
            | "sh"
            | "bash"
            | "dash"
            | "zsh"
            | "ksh"
            | "ash"
            | "busybox"
            | "eval"
            | "env"
            | "exec"
            | "sudo"
            | "command"
            | "nohup"
            | "setsid"
            | "time"
            | "builtin"
            | "nice"
            | "stdbuf"
            | "timeout"
            | "xargs"
            | "find"
            | "cd"
            | "export"
            | "perl"
            | "ruby"
            | "node"
            | "nodejs"
            | "awk"
            | "gawk"
            | "mawk"
            | "nawk"
    ) || is_python_binary(cmd_name)
}

fn is_pure_text_builtin(cmd_name: &str) -> bool {
    matches!(
        cmd_name,
        "echo"
            | "printf"
            | "true"
            | "false"
            | "pwd"
            | "sleep"
            | "exit"
            | "return"
            | "basename"
            | "dirname"
            | "uname"
            | "date"
            | "seq"
            | "expr"
            | "yes"
            | "whoami"
            | "id"
    )
}

fn validate_segment_expansions(
    seg: &ParsedSegment,
    raw_display: &str,
    canonical_worktree: &Path,
) -> Result<(), GuardrailViolation> {
    let mut cmd_idx = 0usize;
    while cmd_idx < seg.words.len() && split_env_assignment(&seg.words[cmd_idx]).is_some() {
        cmd_idx += 1;
    }
    let Some(cmd_raw) = seg.words.get(cmd_idx) else {
        return Ok(());
    };
    if seg
        .word_has_expansion
        .get(cmd_idx)
        .copied()
        .unwrap_or(false)
        || seg.word_has_glob.get(cmd_idx).copied().unwrap_or(false)
        || seg
            .word_has_unquoted_tilde
            .get(cmd_idx)
            .copied()
            .unwrap_or(false)
    {
        return Err(forbidden(
            raw_display,
            "unresolved shell expansion",
            "unresolved command, glob, tilde, or parameter expansion in executable position is forbidden",
        ));
    }
    let cmd_name = executable_basename(cmd_raw);
    if is_sensitive_command_for_expansion(&cmd_name) {
        for (idx, has_exp) in seg.word_has_expansion.iter().enumerate().skip(cmd_idx + 1) {
            if *has_exp {
                let tok = &seg.words[idx];
                return Err(forbidden(
                    raw_display,
                    "unresolved shell expansion",
                    &format!(
                        "unresolved expansion `{tok}` in `{cmd_name}` argument cannot be verified safely"
                    ),
                ));
            }
        }
    }
    // Fail closed on unquoted shell pathname globs or unquoted tilde expansions
    // on non-text commands (e.g. `cat secret*`, `tee .g*`, `cat ~/.ssh/id_rsa`).
    if !is_pure_text_builtin(&cmd_name) {
        for idx in (cmd_idx + 1)..seg.words.len() {
            if seg.word_has_glob.get(idx).copied().unwrap_or(false) {
                let tok = &seg.words[idx];
                return Err(forbidden(
                    raw_display,
                    "unquoted shell glob",
                    &format!(
                        "unquoted pathname glob `{tok}` in `{cmd_name}` cannot be confined before expansion"
                    ),
                ));
            }
            if seg
                .word_has_unquoted_tilde
                .get(idx)
                .copied()
                .unwrap_or(false)
            {
                let tok = &seg.words[idx];
                return Err(GuardrailViolation::PathEscape {
                    requested: tok.clone(),
                    resolved: tok.clone(),
                    worktree: canonical_worktree.display().to_string(),
                    reason: format!(
                        "unquoted tilde expansion `{tok}` in `{cmd_name}` escapes the active worktree"
                    ),
                });
            }
        }
    }
    Ok(())
}

fn validate_redirections(
    redirections: &[ShellRedirection],
    raw_display: &str,
    canonical_worktree: &Path,
    current_cwd: &Path,
) -> Result<(), GuardrailViolation> {
    for redir in redirections {
        match redir.kind {
            RedirKind::HereString | RedirKind::HereDoc => continue,
            RedirKind::FdDup => {
                // Standard fd duplication (`>&1`, `2>&1`, `>&-`, `<&-`) has no file target.
                if !redir.has_expansion
                    && !redir.has_glob
                    && !redir.has_unquoted_tilde
                    && (redir.target == "-" || redir.target.chars().all(|c| c.is_ascii_digit()))
                {
                    continue;
                }
            }
            RedirKind::Read | RedirKind::ReadWrite | RedirKind::Write => {}
        }

        if redir.has_expansion || redir.has_glob || redir.has_unquoted_tilde {
            return Err(GuardrailViolation::PathEscape {
                requested: redir.target.clone(),
                resolved: redir.target.clone(),
                worktree: canonical_worktree.display().to_string(),
                reason: format!(
                    "redirection `{} {}` uses an unresolved expansion, glob, or tilde in `{raw_display}`",
                    redir.op, redir.target
                ),
            });
        }

        let is_write = matches!(
            redir.kind,
            RedirKind::Write | RedirKind::ReadWrite | RedirKind::FdDup
        );
        if matches!(
            redir.target.as_str(),
            "/dev/null" | "/dev/stdout" | "/dev/stderr"
        ) || (!is_write && redir.target == "/dev/stdin")
        {
            continue;
        }

        if redir.target.starts_with('~') {
            return Err(GuardrailViolation::PathEscape {
                requested: redir.target.clone(),
                resolved: redir.target.clone(),
                worktree: canonical_worktree.display().to_string(),
                reason: format!(
                    "redirection `{} {}` uses unexpanded home path",
                    redir.op, redir.target
                ),
            });
        }

        let resolved =
            ensure_confined_path(canonical_worktree, current_cwd, Path::new(&redir.target))?;
        if is_write && is_worktree_git_entry(canonical_worktree, &resolved) {
            return Err(GuardrailViolation::PathEscape {
                requested: redir.target.clone(),
                resolved: resolved.display().to_string(),
                worktree: canonical_worktree.display().to_string(),
                reason: format!(
                    "redirection `{} {}` cannot modify worktree `.git` entry",
                    redir.op, redir.target
                ),
            });
        }
    }
    Ok(())
}

fn is_shell_expansion_start(next: Option<char>) -> bool {
    matches!(
        next,
        Some(
            'a'..='z' | 'A'..='Z' | '0'..='9' | '_' | '{' | '?' | '#' | '*' | '@' | '!' | '-' | '(',
        )
    )
}

#[derive(Debug, Default)]
struct TokenWord {
    text: String,
    has_exp: bool,
    has_glob: bool,
    has_unquoted_tilde: bool,
}

fn has_unquoted_brace_expansion(chars: &[char], start: usize) -> bool {
    let mut depth = 0usize;
    let mut has_comma_or_range = false;
    let mut i = start;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '\\' {
            i += 2;
            continue;
        }
        if matches!(ch, ' ' | '\t' | '\r' | '\n' | ';' | '&' | '|' | ')') && depth == 1 {
            return false;
        }
        if ch == '{' {
            depth += 1;
        } else if ch == '}' {
            depth -= 1;
            if depth == 0 {
                return has_comma_or_range;
            }
        } else if depth == 1 && (ch == ',' || (ch == '.' && chars.get(i + 1) == Some(&'.'))) {
            has_comma_or_range = true;
        }
        i += 1;
    }
    false
}

/// Tokenizes a POSIX-like shell command string into chained command segments
/// while decoding ANSI-C `$'...'` quotes, extracting `$(...)` and backtick
/// command substitutions, preserving redirection targets (including `&>`, `&>>`,
/// and `>|`), tracking unresolved shell expansions / unquoted globs / tildes,
/// and tracking piped / stdin-redirected segments.
fn tokenize_shell(input: &str) -> Result<TokenizedShell, String> {
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0usize;
    let mut out = TokenizedShell::default();
    let mut current_words: Vec<TokenWord> = Vec::new();
    let mut current_redirs: Vec<ShellRedirection> = Vec::new();
    let mut current_subs: Vec<String> = Vec::new();
    let mut cur = TokenWord::default();
    let mut in_word = false;
    let mut pending_redir: Option<(String, RedirKind)> = None;
    let mut cur_seg_piped_in = false;
    let mut cur_seg_stdin_redir = false;
    let mut cur_seg_conditional = false;

    let flush_word = |words: &mut Vec<TokenWord>,
                      redirs: &mut Vec<ShellRedirection>,
                      cur_word: &mut TokenWord,
                      in_word_flag: &mut bool,
                      pending: &mut Option<(String, RedirKind)>| {
        if *in_word_flag {
            let taken = std::mem::take(cur_word);
            if let Some((op, kind)) = pending.take() {
                redirs.push(ShellRedirection {
                    op,
                    kind,
                    target: taken.text,
                    has_expansion: taken.has_exp,
                    has_glob: taken.has_glob,
                    has_unquoted_tilde: taken.has_unquoted_tilde,
                });
            } else {
                words.push(taken);
            }
            *in_word_flag = false;
        }
    };

    let flush_segment = |out: &mut TokenizedShell,
                         words: &mut Vec<TokenWord>,
                         redirs: &mut Vec<ShellRedirection>,
                         subs: &mut Vec<String>,
                         pending: &mut Option<(String, RedirKind)>,
                         piped_in: &mut bool,
                         stdin_redir: &mut bool,
                         preceded_cond: &mut bool,
                         upcoming_piped: bool,
                         upcoming_cond: bool|
     -> Result<(), String> {
        if let Some((op, _)) = pending.take() {
            return Err(format!("redirection `{op}` is missing a target operand"));
        }
        if !words.is_empty() || !redirs.is_empty() || !subs.is_empty() {
            let mut seg = ParsedSegment {
                piped_in: *piped_in,
                has_stdin_redir: *stdin_redir,
                preceded_by_conditional: *preceded_cond,
                redirections: std::mem::take(redirs),
                substitutions: std::mem::take(subs),
                ..ParsedSegment::default()
            };
            let drained = std::mem::take(words);
            let mut started_cmd = false;
            for w in drained {
                if !started_cmd
                    && !w.has_exp
                    && !w.has_glob
                    && split_env_assignment(&w.text).is_some()
                {
                    if let Some((k, v)) = split_env_assignment(&w.text) {
                        seg.env_vars.push((k.to_owned(), v.to_owned()));
                    }
                } else {
                    started_cmd = true;
                    seg.words.push(w.text);
                    seg.word_has_expansion.push(w.has_exp);
                    seg.word_has_glob.push(w.has_glob);
                    seg.word_has_unquoted_tilde.push(w.has_unquoted_tilde);
                }
            }
            out.segments.push(seg);
        }
        *piped_in = upcoming_piped;
        *stdin_redir = false;
        *preceded_cond = upcoming_cond;
        Ok(())
    };

    while i < chars.len() {
        let ch = chars[i];
        match ch {
            ' ' | '\t' | '\r' => {
                flush_word(
                    &mut current_words,
                    &mut current_redirs,
                    &mut cur,
                    &mut in_word,
                    &mut pending_redir,
                );
                i += 1;
            }
            '#' if !in_word => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
            }
            '\n' | ';' => {
                flush_word(
                    &mut current_words,
                    &mut current_redirs,
                    &mut cur,
                    &mut in_word,
                    &mut pending_redir,
                );
                flush_segment(
                    &mut out,
                    &mut current_words,
                    &mut current_redirs,
                    &mut current_subs,
                    &mut pending_redir,
                    &mut cur_seg_piped_in,
                    &mut cur_seg_stdin_redir,
                    &mut cur_seg_conditional,
                    false,
                    false,
                )?;
                if ch == ';' && chars.get(i + 1) == Some(&';') {
                    i += 2;
                } else {
                    i += 1;
                }
            }
            '(' | ')' => {
                if ch == '(' && in_word && chars.get(i + 1) == Some(&')') && pending_redir.is_none()
                {
                    return Err("shell function definition `name()` is forbidden".to_owned());
                }
                flush_word(
                    &mut current_words,
                    &mut current_redirs,
                    &mut cur,
                    &mut in_word,
                    &mut pending_redir,
                );
                flush_segment(
                    &mut out,
                    &mut current_words,
                    &mut current_redirs,
                    &mut current_subs,
                    &mut pending_redir,
                    &mut cur_seg_piped_in,
                    &mut cur_seg_stdin_redir,
                    &mut cur_seg_conditional,
                    false,
                    false,
                )?;
                i += 1;
            }
            '{' | '}'
                if !in_word
                    && chars.get(i + 1).is_none_or(|c| {
                        matches!(*c, ' ' | '\t' | '\r' | '\n' | ';' | '&' | '|' | ')')
                    }) =>
            {
                // Treat `{` and `}` as command-group delimiters only when standalone
                // reserved words so `{}` in `find ... -exec ... {} +` stays intact.
                flush_segment(
                    &mut out,
                    &mut current_words,
                    &mut current_redirs,
                    &mut current_subs,
                    &mut pending_redir,
                    &mut cur_seg_piped_in,
                    &mut cur_seg_stdin_redir,
                    &mut cur_seg_conditional,
                    false,
                    false,
                )?;
                i += 1;
            }
            '&' => {
                // Recognize bash `&>` and `&>>` redirections (NOT background `&` operator).
                if chars.get(i + 1) == Some(&'>') {
                    flush_word(
                        &mut current_words,
                        &mut current_redirs,
                        &mut cur,
                        &mut in_word,
                        &mut pending_redir,
                    );
                    if pending_redir.is_some() {
                        return Err("unexpected redirection operator `&>`".to_owned());
                    }
                    if chars.get(i + 2) == Some(&'>') {
                        pending_redir = Some(("&>>".to_owned(), RedirKind::Write));
                        i += 3;
                    } else {
                        pending_redir = Some(("&>".to_owned(), RedirKind::Write));
                        i += 2;
                    }
                } else {
                    flush_word(
                        &mut current_words,
                        &mut current_redirs,
                        &mut cur,
                        &mut in_word,
                        &mut pending_redir,
                    );
                    flush_segment(
                        &mut out,
                        &mut current_words,
                        &mut current_redirs,
                        &mut current_subs,
                        &mut pending_redir,
                        &mut cur_seg_piped_in,
                        &mut cur_seg_stdin_redir,
                        &mut cur_seg_conditional,
                        false,
                        true,
                    )?;
                    if chars.get(i + 1) == Some(&'&') {
                        if let Some(segment) = out.segments.last_mut() {
                            segment.followed_by_and = true;
                        }
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
            }
            '|' => {
                flush_word(
                    &mut current_words,
                    &mut current_redirs,
                    &mut cur,
                    &mut in_word,
                    &mut pending_redir,
                );
                let is_pipe = chars.get(i + 1) != Some(&'|');
                flush_segment(
                    &mut out,
                    &mut current_words,
                    &mut current_redirs,
                    &mut current_subs,
                    &mut pending_redir,
                    &mut cur_seg_piped_in,
                    &mut cur_seg_stdin_redir,
                    &mut cur_seg_conditional,
                    is_pipe,
                    true,
                )?;
                if matches!(chars.get(i + 1), Some('|' | '&')) {
                    i += 2;
                } else {
                    i += 1;
                }
            }
            '>' | '<' => {
                if in_word
                    && !cur.text.is_empty()
                    && !cur.has_exp
                    && !cur.has_glob
                    && cur.text.chars().all(|c| c.is_ascii_digit())
                {
                    cur = TokenWord::default();
                    in_word = false;
                } else {
                    flush_word(
                        &mut current_words,
                        &mut current_redirs,
                        &mut cur,
                        &mut in_word,
                        &mut pending_redir,
                    );
                }
                if pending_redir.is_some() {
                    return Err(format!("unexpected redirection operator `{ch}`"));
                }
                if ch == '<' {
                    cur_seg_stdin_redir = true;
                }
                if ch == '<' && chars.get(i + 1) == Some(&'<') {
                    if chars.get(i + 2) == Some(&'<') {
                        pending_redir = Some(("<<<".to_owned(), RedirKind::HereString));
                        i += 3;
                    } else {
                        pending_redir = Some(("<<".to_owned(), RedirKind::HereDoc));
                        i += 2;
                    }
                } else if ch == '>' && chars.get(i + 1) == Some(&'>') {
                    pending_redir = Some((">>".to_owned(), RedirKind::Write));
                    i += 2;
                } else if ch == '>' && chars.get(i + 1) == Some(&'|') {
                    pending_redir = Some((">|".to_owned(), RedirKind::Write));
                    i += 2;
                } else if chars.get(i + 1) == Some(&'&') {
                    pending_redir = Some((format!("{ch}&"), RedirKind::FdDup));
                    i += 2;
                } else if ch == '<' && chars.get(i + 1) == Some(&'>') {
                    pending_redir = Some(("<>".to_owned(), RedirKind::ReadWrite));
                    i += 2;
                } else {
                    let kind = if ch == '<' {
                        RedirKind::Read
                    } else {
                        RedirKind::Write
                    };
                    pending_redir = Some((ch.to_string(), kind));
                    i += 1;
                }
            }
            '$' if chars.get(i + 1) == Some(&'\'') => {
                in_word = true;
                let (decoded, next_idx) = decode_ansi_c_quote(&chars, i)?;
                cur.text.push_str(&decoded);
                i = next_idx;
            }
            '\'' => {
                in_word = true;
                i += 1;
                let mut closed = false;
                while i < chars.len() {
                    if chars[i] == '\'' {
                        closed = true;
                        i += 1;
                        break;
                    }
                    cur.text.push(chars[i]);
                    i += 1;
                }
                if !closed {
                    return Err("unclosed single quote".to_owned());
                }
            }
            '"' => {
                in_word = true;
                i += 1;
                let mut closed = false;
                while i < chars.len() {
                    match chars[i] {
                        '"' => {
                            closed = true;
                            i += 1;
                            break;
                        }
                        '\\' => {
                            let Some(&next) = chars.get(i + 1) else {
                                return Err("dangling backslash inside double quotes".to_owned());
                            };
                            if next == '\n' {
                                i += 2;
                            } else if matches!(next, '"' | '\\' | '$' | '`') {
                                cur.text.push(next);
                                i += 2;
                            } else {
                                cur.text.push('\\');
                                cur.text.push(next);
                                i += 2;
                            }
                        }
                        '$' if chars.get(i + 1) == Some(&'(') => {
                            let (sub, next_idx) = extract_dollar_paren(&chars, i)?;
                            current_subs.push(sub);
                            cur.text.push_str("$(...)");
                            cur.has_exp = true;
                            i = next_idx;
                        }
                        '$' if is_shell_expansion_start(chars.get(i + 1).copied()) => {
                            cur.text.push('$');
                            cur.has_exp = true;
                            i += 1;
                        }
                        '`' => {
                            let (sub, next_idx) = extract_backtick(&chars, i)?;
                            current_subs.push(sub);
                            cur.text.push_str("`...`");
                            cur.has_exp = true;
                            i = next_idx;
                        }
                        other => {
                            cur.text.push(other);
                            i += 1;
                        }
                    }
                }
                if !closed {
                    return Err("unclosed double quote".to_owned());
                }
            }
            '\\' => {
                let Some(&next) = chars.get(i + 1) else {
                    return Err("dangling trailing backslash".to_owned());
                };
                if next == '\n' {
                    i += 2;
                } else {
                    in_word = true;
                    cur.text.push(next);
                    i += 2;
                }
            }
            '$' if chars.get(i + 1) == Some(&'(') => {
                in_word = true;
                let (sub, next_idx) = extract_dollar_paren(&chars, i)?;
                current_subs.push(sub);
                cur.text.push_str("$(...)");
                cur.has_exp = true;
                i = next_idx;
            }
            '$' if is_shell_expansion_start(chars.get(i + 1).copied()) => {
                in_word = true;
                cur.text.push('$');
                cur.has_exp = true;
                i += 1;
            }
            '`' => {
                in_word = true;
                let (sub, next_idx) = extract_backtick(&chars, i)?;
                current_subs.push(sub);
                cur.text.push_str("`...`");
                cur.has_exp = true;
                i = next_idx;
            }
            '*' | '?' | '[' => {
                in_word = true;
                cur.has_glob = true;
                cur.text.push(ch);
                i += 1;
            }
            '{' => {
                if has_unquoted_brace_expansion(&chars, i) {
                    cur.has_glob = true;
                }
                in_word = true;
                cur.text.push(ch);
                i += 1;
            }
            '~' => {
                if !in_word || cur.text.ends_with('=') || cur.text.ends_with(':') {
                    cur.has_unquoted_tilde = true;
                }
                in_word = true;
                cur.text.push(ch);
                i += 1;
            }
            other => {
                in_word = true;
                cur.text.push(other);
                i += 1;
            }
        }
    }

    flush_word(
        &mut current_words,
        &mut current_redirs,
        &mut cur,
        &mut in_word,
        &mut pending_redir,
    );
    flush_segment(
        &mut out,
        &mut current_words,
        &mut current_redirs,
        &mut current_subs,
        &mut pending_redir,
        &mut cur_seg_piped_in,
        &mut cur_seg_stdin_redir,
        &mut cur_seg_conditional,
        false,
        false,
    )?;
    Ok(out)
}

/// Decodes bash/zsh ANSI-C quoting `$'...'`, including hex (`\xHH`), Unicode
/// (`\uHHHH`, `\UHHHHHHHH`), octal (`\NNN`), and standard escape sequences.
fn decode_ansi_c_quote(chars: &[char], start: usize) -> Result<(String, usize), String> {
    let mut i = start + 2; // skip `$'`
    let mut out = String::new();
    while i < chars.len() {
        let ch = chars[i];
        if ch == '\'' {
            return Ok((out, i + 1));
        }
        if ch == '\\' {
            let Some(&esc) = chars.get(i + 1) else {
                return Err("dangling escape inside ANSI-C quote `$'...'`".to_owned());
            };
            match esc {
                'a' => {
                    out.push('\x07');
                    i += 2;
                }
                'b' => {
                    out.push('\x08');
                    i += 2;
                }
                'e' | 'E' => {
                    out.push('\x1b');
                    i += 2;
                }
                'f' => {
                    out.push('\x0c');
                    i += 2;
                }
                'n' => {
                    out.push('\n');
                    i += 2;
                }
                'r' => {
                    out.push('\r');
                    i += 2;
                }
                't' => {
                    out.push('\t');
                    i += 2;
                }
                'v' => {
                    out.push('\x0b');
                    i += 2;
                }
                '\\' => {
                    out.push('\\');
                    i += 2;
                }
                '\'' => {
                    out.push('\'');
                    i += 2;
                }
                '"' => {
                    out.push('"');
                    i += 2;
                }
                '?' => {
                    out.push('?');
                    i += 2;
                }
                'x' => {
                    let (val, consumed) = parse_radix_digits(&chars[i + 2..], 16, 2)
                        .ok_or_else(|| "invalid hex escape in ANSI-C quote".to_owned())?;
                    let c = char::from_u32(val)
                        .ok_or_else(|| "invalid scalar value in ANSI-C hex escape".to_owned())?;
                    out.push(c);
                    i += 2 + consumed;
                }
                'u' => {
                    let (val, consumed) = parse_radix_digits(&chars[i + 2..], 16, 4)
                        .ok_or_else(|| "invalid \\u escape in ANSI-C quote".to_owned())?;
                    let c = char::from_u32(val)
                        .ok_or_else(|| "invalid Unicode scalar in ANSI-C \\u escape".to_owned())?;
                    out.push(c);
                    i += 2 + consumed;
                }
                'U' => {
                    let (val, consumed) = parse_radix_digits(&chars[i + 2..], 16, 8)
                        .ok_or_else(|| "invalid \\U escape in ANSI-C quote".to_owned())?;
                    let c = char::from_u32(val)
                        .ok_or_else(|| "invalid Unicode scalar in ANSI-C \\U escape".to_owned())?;
                    out.push(c);
                    i += 2 + consumed;
                }
                '0'..='7' => {
                    let (val, consumed) = parse_radix_digits(&chars[i + 1..], 8, 3)
                        .ok_or_else(|| "invalid octal escape in ANSI-C quote".to_owned())?;
                    let c = char::from_u32(val)
                        .ok_or_else(|| "invalid scalar value in ANSI-C octal escape".to_owned())?;
                    out.push(c);
                    i += 1 + consumed;
                }
                other => {
                    // Fail closed on unknown escape sequences that could hide command characters.
                    return Err(format!("unsupported escape `\\{other}` in ANSI-C quote"));
                }
            }
        } else {
            out.push(ch);
            i += 1;
        }
    }
    Err("unclosed ANSI-C quote `$'...'`".to_owned())
}

fn parse_radix_digits(chars: &[char], radix: u32, max_digits: usize) -> Option<(u32, usize)> {
    let mut val = 0u32;
    let mut count = 0usize;
    for &ch in chars.iter().take(max_digits) {
        let Some(d) = ch.to_digit(radix) else {
            break;
        };
        val = val.checked_mul(radix)?.checked_add(d)?;
        count += 1;
    }
    if count == 0 {
        None
    } else {
        Some((val, count))
    }
}

/// Extracts the contents of a `$(...)` command substitution while tracking
/// `case ... in ... ) ... ;; esac` nesting so unbalanced `)` in `case` patterns
/// cannot prematurely terminate the substitution.
fn extract_dollar_paren(chars: &[char], start: usize) -> Result<(String, usize), String> {
    let mut i = start + 2; // skip `$(`
    let mut paren_depth = 1usize;
    let mut case_depth = 0usize;
    let mut in_case_pattern = false;
    let mut in_single = false;
    let mut in_ansi_single = false;
    let mut in_double = false;
    let mut sub = String::new();
    let mut word_buf = String::new();

    let flush_keyword = |word: &mut String, case_depth: &mut usize, in_pattern: &mut bool| {
        if !word.is_empty() {
            match word.as_str() {
                "case" => {
                    *case_depth += 1;
                }
                "in" if *case_depth > 0 => {
                    *in_pattern = true;
                }
                "esac" if *case_depth > 0 => {
                    *case_depth -= 1;
                    *in_pattern = false;
                }
                _ => {}
            }
            word.clear();
        }
    };

    while i < chars.len() {
        let ch = chars[i];
        if in_ansi_single {
            if ch == '\\' {
                if let Some(&next) = chars.get(i + 1) {
                    sub.push(ch);
                    sub.push(next);
                    i += 2;
                    continue;
                }
                return Err("dangling backslash inside ANSI-C quote in substitution".to_owned());
            }
            if ch == '\'' {
                in_ansi_single = false;
            }
            sub.push(ch);
            i += 1;
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            sub.push(ch);
            i += 1;
            continue;
        }
        if in_double {
            if ch == '\\' {
                if let Some(&next) = chars.get(i + 1) {
                    sub.push(ch);
                    sub.push(next);
                    i += 2;
                    continue;
                }
                return Err("dangling backslash inside command substitution".to_owned());
            }
            if ch == '"' {
                in_double = false;
            }
            sub.push(ch);
            i += 1;
            continue;
        }
        match ch {
            '$' if chars.get(i + 1) == Some(&'\'') => {
                flush_keyword(&mut word_buf, &mut case_depth, &mut in_case_pattern);
                in_ansi_single = true;
                sub.push('$');
                sub.push('\'');
                i += 2;
            }
            '\'' => {
                flush_keyword(&mut word_buf, &mut case_depth, &mut in_case_pattern);
                in_single = true;
                sub.push(ch);
                i += 1;
            }
            '"' => {
                flush_keyword(&mut word_buf, &mut case_depth, &mut in_case_pattern);
                in_double = true;
                sub.push(ch);
                i += 1;
            }
            '\\' => {
                flush_keyword(&mut word_buf, &mut case_depth, &mut in_case_pattern);
                if let Some(&next) = chars.get(i + 1) {
                    sub.push(ch);
                    sub.push(next);
                    i += 2;
                } else {
                    return Err("dangling backslash inside command substitution".to_owned());
                }
            }
            ';' if chars.get(i + 1) == Some(&';') => {
                flush_keyword(&mut word_buf, &mut case_depth, &mut in_case_pattern);
                if case_depth > 0 {
                    in_case_pattern = true;
                }
                sub.push(';');
                sub.push(';');
                i += 2;
            }
            '(' => {
                flush_keyword(&mut word_buf, &mut case_depth, &mut in_case_pattern);
                if !in_case_pattern {
                    paren_depth += 1;
                }
                sub.push(ch);
                i += 1;
            }
            ')' => {
                flush_keyword(&mut word_buf, &mut case_depth, &mut in_case_pattern);
                if in_case_pattern {
                    // This `)` closes a `case` pattern rather than `$(`.
                    in_case_pattern = false;
                    sub.push(ch);
                    i += 1;
                    continue;
                }
                paren_depth -= 1;
                if paren_depth == 0 {
                    if case_depth > 0 {
                        return Err("unclosed `case` block inside command substitution".to_owned());
                    }
                    return Ok((sub, i + 1));
                }
                sub.push(ch);
                i += 1;
            }
            c if c.is_ascii_alphanumeric() || c == '_' => {
                word_buf.push(c);
                sub.push(c);
                i += 1;
            }
            other => {
                flush_keyword(&mut word_buf, &mut case_depth, &mut in_case_pattern);
                sub.push(other);
                i += 1;
            }
        }
    }
    Err("unclosed command substitution `$(...)`".to_owned())
}

fn extract_backtick(chars: &[char], start: usize) -> Result<(String, usize), String> {
    let mut i = start + 1;
    let mut sub = String::new();
    while i < chars.len() {
        let ch = chars[i];
        if ch == '\\' {
            let Some(&next) = chars.get(i + 1) else {
                return Err("dangling backslash inside backtick substitution".to_owned());
            };
            if matches!(next, '`' | '\\' | '$') {
                sub.push(next);
            } else {
                sub.push('\\');
                sub.push(next);
            }
            i += 2;
            continue;
        }
        if ch == '`' {
            return Ok((sub, i + 1));
        }
        sub.push(ch);
        i += 1;
    }
    Err("unclosed backtick command substitution".to_owned())
}
