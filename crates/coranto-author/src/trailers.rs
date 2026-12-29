use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use coranto_acp::WorktreeIsolation;
use coranto_cli::{CliError, CliRunner, CliSpec};
use coranto_core::{CollectedTrailerDto, TrailerProvenance};
use coranto_sandbox::SanitizedEnv;
use coranto_worktree::{validate_git_ref, ActiveWorktreeLeases};
use tokio_util::sync::CancellationToken;

use crate::error::AuthorError;

/// Rust-only configuration for invoking `b4 trailers -u`.
///
/// `b4_bin` and `git_bin` MUST NEVER be exposed as HTTP request parameters.
#[derive(Debug, Clone)]
pub struct B4TrailersConfig {
    pub b4_bin: PathBuf,
    pub git_bin: PathBuf,
    pub timeout: Duration,
}

impl B4TrailersConfig {
    pub fn new(b4_bin: PathBuf, git_bin: PathBuf, timeout: Duration) -> Self {
        Self {
            b4_bin,
            git_bin,
            timeout,
        }
    }
}

/// Result returned by [`collect_b4_trailers`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct B4TrailersCollection {
    pub worktree_path: PathBuf,
    pub trailers: Vec<CollectedTrailerDto>,
    pub raw_output_summary: String,
}

/// Builds a [`CliSpec`] with `env_clear()` plus `coranto_sandbox::SanitizedEnv`
/// and explicit removal of `GIT_SEND_EMAIL_*`, `SENDEMAIL_*`, and git directory/config
/// overrides so credentials and host git/SMTP settings never leak into author subprocesses.
pub fn build_sanitized_cli_spec(program: &Path, cwd: &Path, timeout: Duration) -> CliSpec {
    let sanitized = SanitizedEnv::from_current_env();
    let mut spec = CliSpec::new(program.as_os_str())
        .cwd(cwd)
        .env_clear()
        .timeout(timeout);

    for (key, value) in sanitized.vars() {
        let upper = key.to_string_lossy().to_ascii_uppercase();
        if upper.starts_with("GIT_SEND_EMAIL_") || upper.starts_with("SENDEMAIL_") {
            continue;
        }
        spec = spec.env(key.clone(), value.clone());
    }

    for git_override in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_CONFIG_COUNT",
        "GIT_CONFIG_GLOBAL",
        "GIT_CONFIG_SYSTEM",
        "GIT_CONFIG_PARAMETERS",
        "GIT_ASKPASS",
        "SSH_ASKPASS",
        "GH_TOKEN",
        "GITHUB_TOKEN",
        "SSH_AUTH_SOCK",
        "GPG_AGENT_INFO",
    ] {
        spec = spec.env_remove(git_override);
    }

    spec.env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
}

/// Parses `Reviewed-by:`, `Acked-by:`, and `Tested-by:` trailers from a git
/// trailer block or `b4 trailers -u` output and stamps every trailer with explicit
/// `provenance`.
///
/// Community-supplied `Tested-by:` collected via `b4 trailers -u` ALWAYS keeps
/// [`TrailerProvenance::CommunityCollectedViaB4`].
pub fn parse_trailers_with_provenance(
    text: &str,
    provenance: TrailerProvenance,
    commit_sha: Option<&str>,
    source_detail: Option<&str>,
) -> Vec<CollectedTrailerDto> {
    let mut out = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        let Some((raw_key, raw_val)) = trimmed.split_once(':') else {
            continue;
        };
        let key_clean = raw_key.trim().to_ascii_lowercase();
        let canonical_key = match key_clean.as_str() {
            "reviewed-by" => "Reviewed-by",
            "acked-by" => "Acked-by",
            "tested-by" => "Tested-by",
            _ => continue,
        };
        let value = raw_val.trim();
        if value.is_empty() {
            continue;
        }
        out.push(CollectedTrailerDto {
            key: canonical_key.to_owned(),
            value: value.to_owned(),
            provenance,
            commit_sha: commit_sha.map(str::to_owned),
            source_detail: source_detail.map(str::to_owned),
        });
    }
    out
}

/// Merges trailers while preserving strict provenance separation and deduplicating
/// unattributed stdout trailers against commit-attributed entries.
///
/// A `CommunityCollectedViaB4` `Tested-by:` and a `LocalDaemonVerified` `Tested-by:`
/// are kept strictly separate by `provenance`. Within the same
/// `(key_lower, value_trimmed, provenance)`:
/// - Entries with distinct `commit_sha: Some(sha)` values are all preserved.
/// - An entry with `commit_sha: None` (e.g. echoed by `b4 trailers -u` stdout)
///   is deduplicated against any `commit_sha: Some(_)` entry, preferring the
///   commit-attributed record regardless of input order.
pub fn merge_trailers_preserving_provenance(
    lists: impl IntoIterator<Item = Vec<CollectedTrailerDto>>,
) -> Vec<CollectedTrailerDto> {
    let mut seen_attributed: HashSet<(String, String, TrailerProvenance, String)> = HashSet::new();
    let mut seen_base_with_commit: HashSet<(String, String, TrailerProvenance)> = HashSet::new();
    let mut seen_unattributed: HashSet<(String, String, TrailerProvenance)> = HashSet::new();
    let mut out: Vec<CollectedTrailerDto> = Vec::new();

    // Pass 1: collect all commit-attributed entries first (preserving original relative order)
    // and buffer unattributed entries so commit attribution always wins regardless of list order.
    let mut unattributed: Vec<CollectedTrailerDto> = Vec::new();
    for list in lists {
        for t in list {
            let base_key = (
                t.key.to_ascii_lowercase(),
                t.value.trim().to_owned(),
                t.provenance,
            );
            match &t.commit_sha {
                Some(sha) => {
                    let attr_key = (
                        base_key.0.clone(),
                        base_key.1.clone(),
                        base_key.2,
                        sha.clone(),
                    );
                    if seen_attributed.insert(attr_key) {
                        seen_base_with_commit.insert(base_key);
                        out.push(t);
                    }
                }
                None => unattributed.push(t),
            }
        }
    }

    for t in unattributed {
        let base_key = (
            t.key.to_ascii_lowercase(),
            t.value.trim().to_owned(),
            t.provenance,
        );
        if !seen_base_with_commit.contains(&base_key) && seen_unattributed.insert(base_key) {
            out.push(t);
        }
    }

    out
}

/// Runs `b4 trailers -u` inside the isolated detached worktree under a held
/// `WorktreeLease`, verified [`WorktreeIsolation`], clean-worktree precondition,
/// and stripped environment.
///
/// Inspects only the actual git trailer block via `%(trailers:unfold)` bounded to
/// `since_commit..HEAD` or `series_commit_count` commits (defaulting to `1`),
/// failing closed on any git error.
#[allow(clippy::too_many_arguments)]
pub async fn collect_b4_trailers(
    config: &B4TrailersConfig,
    runner: &CliRunner,
    leases: &ActiveWorktreeLeases,
    worktree_id: &str,
    worktree_root: &Path,
    worktree_path: &Path,
    since_commit: Option<&str>,
    series_commit_count: Option<u32>,
    cancel: CancellationToken,
) -> Result<B4TrailersCollection, AuthorError> {
    let isolation = WorktreeIsolation::new(worktree_root, worktree_path).map_err(|err| {
        AuthorError::InvalidWorktree {
            path: worktree_path.to_path_buf(),
            reason: err.to_string(),
        }
    })?;
    let canon_wt = isolation.worktree_path().to_path_buf();

    let validated_since = match since_commit.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => Some(validate_git_ref(raw)?),
        None => None,
    };

    // Hold an exclusive worktree guard across dirty check, `b4 trailers -u`,
    // and commit trailer inspection so builds, PTYs, or concurrent mutations cannot race.
    let _guard = leases.try_acquire_exclusive(worktree_id, &canon_wt)?;

    // Reject dirty worktrees before `b4 trailers -u` can rewrite history.
    let status_spec = build_sanitized_cli_spec(&config.git_bin, &canon_wt, config.timeout)
        .args(["-C"])
        .arg(&canon_wt)
        .args(["status", "--porcelain=v1", "-z"]);
    let status_out = match runner.run_with_cancel(&status_spec, cancel.clone()).await {
        Ok(out) => out,
        Err(CliError::Cancelled { .. }) => return Err(AuthorError::Cancelled),
        Err(err) => return Err(AuthorError::Cli(err)),
    };
    if !status_out.success() {
        return Err(AuthorError::GitFailed(format!(
            "git status failed before b4 trailers -u: {}",
            status_out.stderr_lossy().trim()
        )));
    }
    if !status_out.stdout.is_empty() {
        return Err(AuthorError::DirtyWorktree { path: canon_wt });
    }

    let mut b4_spec = build_sanitized_cli_spec(&config.b4_bin, &canon_wt, config.timeout);
    b4_spec = b4_spec.args(["trailers", "-u"]);

    let b4_output = match runner.run_with_cancel(&b4_spec, cancel.clone()).await {
        Ok(out) => out,
        Err(CliError::Cancelled { .. }) => return Err(AuthorError::Cancelled),
        Err(err) => return Err(AuthorError::Cli(err)),
    };

    if !b4_output.success() {
        let stderr = b4_output.stderr_lossy().trim().to_owned();
        let stdout = b4_output.stdout_lossy().trim().to_owned();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        return Err(AuthorError::B4TrailersFailed {
            exit_code: b4_output.exit_code,
            detail,
        });
    }

    let stdout_str = b4_output.stdout_lossy().into_owned();
    let stderr_str = b4_output.stderr_lossy().into_owned();

    // Parse any trailers echoed directly by `b4 trailers -u`.
    let from_stdout = parse_trailers_with_provenance(
        &stdout_str,
        TrailerProvenance::CommunityCollectedViaB4,
        None,
        Some("b4 trailers -u"),
    );

    // Inspect ONLY actual git trailer blocks bounded to the series range (never 20 unrelated commits).
    let mut git_spec = build_sanitized_cli_spec(&config.git_bin, &canon_wt, config.timeout);
    git_spec = git_spec.args(["-C"]).arg(&canon_wt);
    git_spec = git_spec.args(["log", "--format=%x1e%H%x00%(trailers:unfold)"]);
    if let Some(ref since) = validated_since {
        git_spec = git_spec.arg(format!("{since}..HEAD"));
    } else {
        let limit = series_commit_count.unwrap_or(1).max(1);
        git_spec = git_spec.args(["-n", &limit.to_string()]);
    }

    let git_out = match runner.run_with_cancel(&git_spec, cancel).await {
        Ok(out) => out,
        Err(CliError::Cancelled { .. }) => return Err(AuthorError::Cancelled),
        Err(err) => return Err(AuthorError::Cli(err)),
    };
    if !git_out.success() {
        return Err(AuthorError::GitFailed(format!(
            "git log trailer inspection failed: {}",
            git_out.stderr_lossy().trim()
        )));
    }

    let mut from_commits = Vec::new();
    let raw_log = git_out.stdout_lossy();
    for record in raw_log.split('\x1e') {
        let trimmed = record.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some((sha, trailer_block)) = trimmed.split_once('\x00') {
            let sha_clean = sha.trim();
            let parsed = parse_trailers_with_provenance(
                trailer_block,
                TrailerProvenance::CommunityCollectedViaB4,
                if sha_clean.is_empty() {
                    None
                } else {
                    Some(sha_clean)
                },
                Some("b4 trailers -u"),
            );
            from_commits.extend(parsed);
        }
    }

    let trailers = merge_trailers_preserving_provenance([from_commits, from_stdout]);
    let raw_output_summary = build_output_summary(&stdout_str, &stderr_str, trailers.len());

    Ok(B4TrailersCollection {
        worktree_path: canon_wt,
        trailers,
        raw_output_summary,
    })
}

fn build_output_summary(stdout: &str, stderr: &str, count: usize) -> String {
    let combined = if !stdout.trim().is_empty() {
        stdout.trim()
    } else {
        stderr.trim()
    };
    if combined.is_empty() {
        return format!("b4 trailers -u completed; {count} community trailer(s) collected");
    }
    let first_lines: Vec<&str> = combined.lines().take(6).collect();
    let snippet = first_lines.join("\n");
    if snippet.chars().count() <= 400 {
        snippet
    } else {
        let mut out: String = snippet.chars().take(397).collect();
        out.push_str("...");
        out
    }
}
