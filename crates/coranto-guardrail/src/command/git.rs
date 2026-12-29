use super::*;
use crate::trailer::{TrailerActor, TrailerGuard};

/// Dangerous `git -c <key>=<value>` / `git config` keys blocked across all
/// agent workflows regardless of value (matched case-insensitively).
const FORBIDDEN_GIT_CONFIG_KEYS: &[&str] = &[
    "commit.gpgsign",
    "tag.gpgsign",
    "format.signoff",
    "core.hookspath",
    "core.pager",
    "core.sshcommand",
    "core.editor",
    "core.fsmonitor",
    "core.askpass",
    "core.gitproxy",
    "diff.external",
    "protocol.ext.allow",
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
    "filter.",
];

/// Returns `true` when `raw_key` matches a dangerous Git configuration key or
/// prefix (trimmed, ASCII case-insensitive).
pub fn is_dangerous_git_config_key(raw_key: &str) -> bool {
    let lower = raw_key.trim().to_ascii_lowercase();
    FORBIDDEN_GIT_CONFIG_KEYS.contains(&lower.as_str())
        || FORBIDDEN_GIT_CONFIG_PREFIXES
            .iter()
            .any(|p| lower.starts_with(p))
}

/// Maps a `git-<subcmd>` helper binary basename (e.g. `git-send-email`) to its
/// canonical Git subcommand name (e.g. `send-email`).
pub fn git_helper_subcommand(program_basename: &str) -> Option<&str> {
    let sub = program_basename.strip_prefix("git-")?;
    if sub.is_empty() {
        return None;
    }
    if sub == "sendemail" {
        Some("send-email")
    } else {
        Some(sub)
    }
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
            "Git message trailer",
            &format!("restricted trailer in Git message: {violation}"),
        ));
    }
    Ok(())
}

// All supported message writers share the same parser. Consume literal
// messages exactly once so option-looking text is never parsed as a flag.
fn inspect_git_messages(
    subcmd: &str,
    args: &[String],
    raw: &str,
    root: &Path,
    cwd: &Path,
) -> Result<(), GuardrailViolation> {
    let reject = || {
        forbidden(
            raw,
            subcmd,
            "expected supported Git options and an explicit inline message",
        )
    };
    let mut args = args.iter().map(String::as_str);
    let mut has_message = false;
    let mut requires_message = subcmd != "tag";
    let mut paths_only = false;
    while let Some(arg) = args.next() {
        if paths_only || !arg.starts_with('-') {
            validate_read_path(arg, root, cwd, raw)?;
            continue;
        }
        if arg == "--" {
            paths_only = true;
            continue;
        }
        if arg.starts_with("--") {
            check_git_long_option(arg, subcmd, raw)?;
            let (name, value) = arg
                .split_once('=')
                .map_or((arg, None), |(n, v)| (n, Some(v)));
            match name {
                "--message" => {
                    let msg = value.or_else(|| args.next()).ok_or_else(reject)?;
                    check_git_commit_message(msg, raw)?;
                    has_message = true;
                }
                "--author" | "--date" | "--cleanup" | "--sort" | "--format" | "--points-at" => {
                    value.or_else(|| args.next()).ok_or_else(reject)?;
                }
                "--contains" => {}
                _ if value.is_some() => return Err(reject()),
                "--annotate" => requires_message = true,
                "--dry-run" | "--no-commit" | "--abort" | "--quit" => requires_message = false,
                _ => {}
            }
            continue;
        }
        let flags = arg
            .strip_prefix('-')
            .filter(|s| !s.is_empty())
            .ok_or_else(reject)?;
        for (offset, flag) in flags.char_indices() {
            match (subcmd, flag) {
                (_, 'm') => {
                    let tail = &flags[offset + 1..];
                    let msg = if tail.is_empty() {
                        args.next().ok_or_else(reject)?
                    } else {
                        tail
                    };
                    check_git_commit_message(msg, raw)?;
                    has_message = true;
                    break;
                }
                ("commit", 'a' | 'i' | 'o' | 'q' | 'v') | ("merge", 'q' | 'v') | ("tag", 'l') => {}
                ("tag", 'a') => requires_message = true,
                _ => return Err(reject()),
            }
        }
    }
    if requires_message && !has_message {
        return Err(reject());
    }
    Ok(())
}

fn check_git_long_option(arg: &str, op: &str, raw: &str) -> Checked {
    let name = arg.split_once('=').map_or(arg, |(n, _)| n);
    let allowed = name == "--message"
        || match op {
            "commit" => matches!(
                name,
                "--amend"
                    | "--allow-empty"
                    | "--allow-empty-message"
                    | "--no-gpg-sign"
                    | "--no-signoff"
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
                    | "--no-edit"
            ),
            "merge" => matches!(
                name,
                "--abort"
                    | "--quit"
                    | "--no-commit"
                    | "--no-edit"
                    | "--no-gpg-sign"
                    | "--ff-only"
                    | "--no-ff"
            ),
            "tag" => matches!(
                name,
                "--list"
                    | "--annotate"
                    | "--no-sign"
                    | "--sort"
                    | "--contains"
                    | "--points-at"
                    | "--format"
            ),
            _ => false,
        };
    if allowed {
        Ok(())
    } else {
        Err(forbidden(raw, op, "unsupported Git option"))
    }
}

pub(super) fn inspect(ctx: Context<'_>, tool: &str, args: &[String]) -> Checked {
    let deny = || ctx.deny(tool);
    let words: Vec<_> = args.iter().map(String::as_str).collect();
    let mut rest = words.as_slice();
    let mut cwd = ctx.cwd.to_owned();
    let op = match tool {
        "gh" => {
            return match rest {
                ["pr", "view" | "diff" | "checks", n] if n.parse::<u64>().is_ok() => Ok(()),
                _ => Err(deny()),
            }
        }
        "b4" => {
            return match rest {
                ["status"] => Ok(()),
                ["am", id]
                    if id.contains('@')
                        && !id.starts_with('-')
                        && id
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"@._+-".contains(&b)) =>
                {
                    Ok(())
                }
                _ => Err(deny()),
            }
        }
        tool if git_helper_subcommand(tool).is_some() => {
            git_helper_subcommand(tool).ok_or_else(deny)?
        }
        _ => loop {
            match rest {
                ["--no-pager" | "-P" | "--no-optional-locks", tail @ ..] => rest = tail,
                ["-C", dir, tail @ ..] => {
                    cwd = shell::directory(Context { cwd: &cwd, ..ctx }, dir)?;
                    rest = tail;
                }
                ["-c", "commit.gpgsign=false" | "tag.gpgsign=false" | "color.ui=false", tail @ ..] => {
                    rest = tail
                }
                [op, tail @ ..] => {
                    rest = tail;
                    break *op;
                }
                [] => return Err(deny()),
            }
        },
    };
    let ctx = Context { cwd: &cwd, ..ctx };
    if matches!(op, "commit" | "tag" | "merge") {
        return inspect_git_messages(
            op,
            &args[args.len() - rest.len()..],
            ctx.raw,
            ctx.root,
            &cwd,
        );
    }
    // Exact names only: Git itself may accept an unambiguous prefix.
    let flags=match op{
        "status"=>"-s -b -sb --short --branch --porcelain --porcelain=v1 --porcelain=v2 --long --ignored --untracked-files",
        "log"|"show"=>"--oneline --decorate --graph --all --no-patch --patch --stat --name-only --name-status --no-color --no-ext-diff --no-textconv --format=short --format=fuller -p -1",
        "diff"=>"--stat --shortstat --numstat --patch --check --cached --staged --name-only --name-status --no-index --no-color --no-ext-diff --no-textconv --quiet --exit-code -p -w",
        "grep"=>"-n -i -F -E -l --line-number --fixed-strings --ignore-case --cached --no-index --no-textconv",
        "ls-files"=>"--cached --modified --others --exclude-standard --stage",
        "rev-parse"=>"--show-toplevel --short --abbrev-ref --verify --is-inside-work-tree",
        "branch"=>"--list --show-current --all -a",
        "add"=>"-A -u --all --update --dry-run",
        "blame"=>"--porcelain --line-porcelain",
        "config"=>return match rest{
            ["--list"]|["--get",_]=>Ok(()),
            _=>Err(deny())
        },
        _=>return Err(deny()),
    };
    let mut options = true;
    while let Some((arg, tail)) = rest.split_first() {
        rest = tail;
        if !options || !arg.starts_with('-') {
            ctx.read(arg)?;
            continue;
        }
        if *arg == "--" {
            options = false;
            continue;
        }
        if flags.split_ascii_whitespace().any(|s| s == *arg) {
            continue;
        }
        if op == "diff" {
            if *arg == "--output" {
                let (path, tail) = rest.split_first().ok_or_else(deny)?;
                ctx.write(path)?;
                rest = tail;
                continue;
            }
            if let Some(path) = arg.strip_prefix("--output=") {
                ctx.write(path)?;
                continue;
            }
        }
        if matches!(op, "log" | "show")
            && arg
                .strip_prefix("--max-count=")
                .is_some_and(|n| n.parse::<u32>().is_ok())
        {
            continue;
        }
        return Err(deny());
    }
    Ok(())
}
