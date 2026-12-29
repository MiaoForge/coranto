use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use coranto_cli::CliRunner;
use coranto_core::{MailTrailer, SeriesCommitDto, SeriesToolAvailabilityDto, SeriesToolStatusDto};
use tempfile::TempDir;

use crate::checkpatch::CHECKPATCH_REL_PATH;
use crate::error::SeriesError;
use crate::maintainers::GET_MAINTAINER_REL_PATH;
use crate::path::{
    base_cli_spec, build_hardened_git_spec, resolve_confined_script, validate_commit_oid,
    validate_git_ref_strict,
};
use crate::SeriesConfig;

/// Result of reordering commits in an isolated detached worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReorderOutcome {
    pub commits: Vec<SeriesCommitDto>,
    pub method: String,
    pub b4_prep_detected: bool,
    pub previous_oids: Vec<String>,
}

/// Probes availability of `b4`, `scripts/get_maintainer.pl`, and
/// `scripts/checkpatch.pl` without executing arbitrary scripts.
pub async fn probe_tools(
    runner: &CliRunner,
    config: &SeriesConfig,
    canonical_worktree: Option<&Path>,
) -> SeriesToolAvailabilityDto {
    let b4 = probe_b4(runner, config, canonical_worktree).await;

    let get_maintainer = if config.get_maintainer_override.is_some() {
        SeriesToolStatusDto {
            available: true,
            source: Some("override".to_owned()),
            reason: None,
        }
    } else if let Some(wt) = canonical_worktree {
        match resolve_confined_script(wt, GET_MAINTAINER_REL_PATH) {
            Ok(Some(_)) => SeriesToolStatusDto {
                available: true,
                source: Some("worktree".to_owned()),
                reason: None,
            },
            Ok(None) => SeriesToolStatusDto {
                available: false,
                source: None,
                reason: Some(format!("{GET_MAINTAINER_REL_PATH} not found in worktree")),
            },
            Err(err) => SeriesToolStatusDto {
                available: false,
                source: None,
                reason: Some(err.to_string()),
            },
        }
    } else {
        SeriesToolStatusDto {
            available: false,
            source: None,
            reason: Some("worktree not prepared".to_owned()),
        }
    };

    let checkpatch = if config.checkpatch_override.is_some() {
        SeriesToolStatusDto {
            available: true,
            source: Some("override".to_owned()),
            reason: None,
        }
    } else if let Some(wt) = canonical_worktree {
        match resolve_confined_script(wt, CHECKPATCH_REL_PATH) {
            Ok(Some(_)) => SeriesToolStatusDto {
                available: true,
                source: Some("worktree".to_owned()),
                reason: None,
            },
            Ok(None) => SeriesToolStatusDto {
                available: false,
                source: None,
                reason: Some(format!("{CHECKPATCH_REL_PATH} not found in worktree")),
            },
            Err(err) => SeriesToolStatusDto {
                available: false,
                source: None,
                reason: Some(err.to_string()),
            },
        }
    } else {
        SeriesToolStatusDto {
            available: false,
            source: None,
            reason: Some("worktree not prepared".to_owned()),
        }
    };

    SeriesToolAvailabilityDto {
        b4,
        get_maintainer,
        checkpatch,
    }
}

async fn probe_b4(
    runner: &CliRunner,
    config: &SeriesConfig,
    canonical_worktree: Option<&Path>,
) -> SeriesToolStatusDto {
    let cwd = canonical_worktree.unwrap_or_else(|| Path::new("/"));
    let spec = base_cli_spec(&config.b4_bin, cwd, config.timeout).arg("--version");
    match runner.run(&spec).await {
        Ok(out) if out.success() => SeriesToolStatusDto {
            available: true,
            source: Some("system".to_owned()),
            reason: None,
        },
        Ok(out) => SeriesToolStatusDto {
            available: false,
            source: None,
            reason: Some(format!("b4 --version exited with code {:?}", out.exit_code)),
        },
        Err(err) => SeriesToolStatusDto {
            available: false,
            source: None,
            reason: Some(format!("b4 unavailable: {err}")),
        },
    }
}

/// Resolves a git ref strictly to a full commit OID inside `canonical_worktree`.
pub async fn resolve_commit_oid(
    runner: &CliRunner,
    config: &SeriesConfig,
    canonical_worktree: &Path,
    git_ref: &str,
) -> Result<String, SeriesError> {
    let safe_ref = validate_git_ref_strict(git_ref)?;
    let target = format!("{safe_ref}^{{commit}}");
    let spec = build_hardened_git_spec(config, canonical_worktree)?.args([
        "rev-parse",
        "--verify",
        "--end-of-options",
        &target,
    ]);
    let out = runner.run(&spec).await?;
    if !out.success() {
        return Err(SeriesError::GitFailed(format!(
            "cannot resolve commit `{safe_ref}`: {}",
            out.stderr_lossy().trim()
        )));
    }
    let oid = out.stdout_lossy().trim().to_ascii_lowercase();
    validate_commit_oid(&oid)
}

async fn resolve_tree_oid(
    runner: &CliRunner,
    config: &SeriesConfig,
    canonical_worktree: &Path,
    commit_oid: &str,
) -> Result<String, SeriesError> {
    let target = format!("{commit_oid}^{{tree}}");
    let spec = build_hardened_git_spec(config, canonical_worktree)?.args([
        "rev-parse",
        "--verify",
        "--end-of-options",
        &target,
    ]);
    let out = runner.run(&spec).await?;
    if !out.success() {
        return Err(SeriesError::GitFailed(format!(
            "cannot resolve tree for `{commit_oid}`: {}",
            out.stderr_lossy().trim()
        )));
    }
    Ok(out.stdout_lossy().trim().to_ascii_lowercase())
}

async fn ensure_clean_worktree(
    runner: &CliRunner,
    config: &SeriesConfig,
    canonical_worktree: &Path,
) -> Result<(), SeriesError> {
    let spec = build_hardened_git_spec(config, canonical_worktree)?.args([
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=normal",
    ]);
    let out = runner.run(&spec).await?;
    if !out.success() {
        return Err(SeriesError::GitFailed(format!(
            "git status failed: {}",
            out.stderr_lossy().trim()
        )));
    }
    if !out.stdout.is_empty() {
        return Err(SeriesError::DirtyWorktree);
    }
    Ok(())
}

async fn ensure_is_ancestor(
    runner: &CliRunner,
    config: &SeriesConfig,
    canonical_worktree: &Path,
    base_oid: &str,
    head_oid: &str,
) -> Result<(), SeriesError> {
    let spec = build_hardened_git_spec(config, canonical_worktree)?.args([
        "merge-base",
        "--is-ancestor",
        "--end-of-options",
        base_oid,
        head_oid,
    ]);
    let out = runner.run(&spec).await?;
    match out.exit_code {
        Some(0) => Ok(()),
        Some(1) => Err(SeriesError::InvalidGitRef {
            git_ref: base_oid.to_owned(),
            reason: "base commit is not an ancestor of HEAD".to_owned(),
        }),
        _ => Err(SeriesError::GitFailed(format!(
            "git merge-base --is-ancestor failed: {}",
            out.stderr_lossy().trim()
        ))),
    }
}

/// Lists commits in `base_ref..HEAD` in chronological patch order (`1..=N`).
pub async fn list_series_commits(
    runner: &CliRunner,
    config: &SeriesConfig,
    canonical_worktree: &Path,
    base_ref: &str,
) -> Result<Vec<SeriesCommitDto>, SeriesError> {
    let base_oid = resolve_commit_oid(runner, config, canonical_worktree, base_ref).await?;
    let head_oid = resolve_commit_oid(runner, config, canonical_worktree, "HEAD").await?;
    ensure_is_ancestor(runner, config, canonical_worktree, &base_oid, &head_oid).await?;
    if base_oid == head_oid {
        return Ok(Vec::new());
    }
    let range = format!("{base_oid}..{head_oid}");
    // Use NUL (`%x00`) for both field separation and `-z` record termination so
    // subjects/bodies containing ASCII control bytes such as `0x1F` never mis-split.
    let spec = build_hardened_git_spec(config, canonical_worktree)?.args([
        "log",
        "--reverse",
        "--no-decorate",
        "-z",
        "--format=%H%x00%s%x00%an <%ae>%x00%B",
        &range,
        "--",
    ]);
    let out = runner.run(&spec).await?;
    if !out.success() {
        return Err(SeriesError::GitFailed(format!(
            "git log failed: {}",
            out.stderr_lossy().trim()
        )));
    }

    let raw = String::from_utf8_lossy(&out.stdout);
    let mut parts: Vec<&str> = raw.split('\0').collect();
    if parts.last() == Some(&"") {
        parts.pop();
    }
    let mut records = Vec::new();
    let mut iter = parts.into_iter();
    while let (Some(oid_raw), Some(subject_raw), Some(author_raw), Some(body_raw)) =
        (iter.next(), iter.next(), iter.next(), iter.next())
    {
        let oid = oid_raw.trim().to_ascii_lowercase();
        let subject = subject_raw.trim().to_owned();
        let author = author_raw.trim().to_owned();
        if oid.is_empty() {
            continue;
        }
        records.push((oid, subject, author, parse_commit_trailers(body_raw)));
    }

    let total = u32::try_from(records.len()).unwrap_or(u32::MAX);
    Ok(records
        .into_iter()
        .enumerate()
        .map(|(idx, (oid, subject, author, trailers))| SeriesCommitDto {
            oid,
            index: u32::try_from(idx + 1).unwrap_or(u32::MAX),
            total,
            subject,
            author,
            trailers,
        })
        .collect())
}

/// Reorders the commits in `base_ref..HEAD` inside the isolated detached
/// worktree according to `ordered_oids`, failing closed on:
/// - dirty worktree,
/// - non-ancestor `base_ref`,
/// - invalid/duplicate/missing/injected commit OIDs (strict permutation check),
/// - cherry-pick conflict (aborts and restores original `HEAD`, reporting any rollback error),
/// - unexpected commit set or tree mismatch after reorder (restores original `HEAD`).
///
/// Uses non-interactive `git cherry-pick` with hooks and signing disabled,
/// zero shell scripts, and zero outbound commands.
pub async fn reorder_series_commits(
    runner: &CliRunner,
    config: &SeriesConfig,
    canonical_worktree: &Path,
    base_ref: &str,
    ordered_oids: &[String],
) -> Result<ReorderOutcome, SeriesError> {
    ensure_clean_worktree(runner, config, canonical_worktree).await?;
    let base_oid = resolve_commit_oid(runner, config, canonical_worktree, base_ref).await?;
    let original_head = resolve_commit_oid(runner, config, canonical_worktree, "HEAD").await?;
    ensure_is_ancestor(
        runner,
        config,
        canonical_worktree,
        &base_oid,
        &original_head,
    )
    .await?;
    let original_tree =
        resolve_tree_oid(runner, config, canonical_worktree, &original_head).await?;

    let original_commits =
        list_series_commits(runner, config, canonical_worktree, &base_oid).await?;
    if original_commits.is_empty() {
        return Err(SeriesError::InvalidReorder(
            "series has no commits above base_commit".to_owned(),
        ));
    }

    let normalized_order = validate_strict_permutation(&original_commits, ordered_oids)?;
    let original_oids: Vec<String> = original_commits.iter().map(|c| c.oid.clone()).collect();

    if normalized_order == original_oids {
        return Ok(ReorderOutcome {
            commits: original_commits,
            method: "unchanged".to_owned(),
            b4_prep_detected: false,
            previous_oids: original_oids,
        });
    }

    let orig_by_oid: BTreeMap<&str, &SeriesCommitDto> = original_commits
        .iter()
        .map(|c| (c.oid.as_str(), c))
        .collect();
    let expected_identities: Vec<(&str, &str)> = normalized_order
        .iter()
        .filter_map(|oid| {
            orig_by_oid
                .get(oid.as_str())
                .map(|c| (c.subject.as_str(), c.author.as_str()))
        })
        .collect();

    // Optional read-only `b4 prep --show-info` probe; report actual mutation method honestly.
    let b4_prep_detected = has_b4_prep_metadata(runner, config, canonical_worktree).await;
    let original_branch = detect_current_branch_ref(runner, config, canonical_worktree).await?;

    let checkout_spec = build_hardened_git_spec(config, canonical_worktree)?.args([
        "checkout",
        "--detach",
        "--end-of-options",
        &base_oid,
    ]);
    let checkout_out = runner.run(&checkout_spec).await?;
    if !checkout_out.success() {
        return Err(SeriesError::GitFailed(format!(
            "failed to detach at base commit: {}",
            checkout_out.stderr_lossy().trim()
        )));
    }

    let mut cp_spec =
        build_hardened_git_spec(config, canonical_worktree)?.args(["cherry-pick", "--"]);
    for oid in &normalized_order {
        cp_spec = cp_spec.arg(oid);
    }
    let cp_out = match runner.run(&cp_spec).await {
        Ok(out) => out,
        Err(cli_err) => {
            let cause = cli_err.to_string();
            if let Err(rollback_error) = abort_and_restore(
                runner,
                config,
                canonical_worktree,
                &original_head,
                original_branch.as_deref(),
                true,
            )
            .await
            {
                return Err(SeriesError::ReorderRollbackFailed {
                    cause,
                    rollback_error,
                });
            }
            return Err(SeriesError::Cli(cli_err));
        }
    };
    if !cp_out.success() {
        let stderr = cp_out.stderr_lossy().trim().to_owned();
        if let Err(rollback_error) = abort_and_restore(
            runner,
            config,
            canonical_worktree,
            &original_head,
            original_branch.as_deref(),
            true,
        )
        .await
        {
            return Err(SeriesError::ReorderRollbackFailed {
                cause: stderr,
                rollback_error,
            });
        }
        return Err(SeriesError::ReorderConflict(stderr));
    }

    // Verify reordered commit list is an exact permutation with identical tree.
    let new_head = match resolve_commit_oid(runner, config, canonical_worktree, "HEAD").await {
        Ok(oid) => oid,
        Err(err) => {
            return Err(restore_or_report_failure(
                runner,
                config,
                canonical_worktree,
                &original_head,
                original_branch.as_deref(),
                err,
            )
            .await);
        }
    };
    let new_tree = match resolve_tree_oid(runner, config, canonical_worktree, &new_head).await {
        Ok(oid) => oid,
        Err(err) => {
            return Err(restore_or_report_failure(
                runner,
                config,
                canonical_worktree,
                &original_head,
                original_branch.as_deref(),
                err,
            )
            .await);
        }
    };
    let new_commits = match list_series_commits(runner, config, canonical_worktree, &base_oid).await
    {
        Ok(c) => c,
        Err(err) => {
            return Err(restore_or_report_failure(
                runner,
                config,
                canonical_worktree,
                &original_head,
                original_branch.as_deref(),
                err,
            )
            .await);
        }
    };

    let actual_identities: Vec<(&str, &str)> = new_commits
        .iter()
        .map(|c| (c.subject.as_str(), c.author.as_str()))
        .collect();
    if actual_identities != expected_identities || new_tree != original_tree {
        let cause = "reordered commits failed permutation or tree-equivalence check".to_owned();
        if let Err(rollback_error) = abort_and_restore(
            runner,
            config,
            canonical_worktree,
            &original_head,
            original_branch.as_deref(),
            false,
        )
        .await
        {
            return Err(SeriesError::ReorderRollbackFailed {
                cause,
                rollback_error,
            });
        }
        return Err(SeriesError::InvalidReorder(format!(
            "{cause}; restored original HEAD"
        )));
    }

    // If HEAD was on a named branch (such as a `b4 prep` branch), advance that
    // branch ref via CAS and re-attach HEAD so subsequent `b4` commands stay in sync.
    if let Some(branch_ref) = original_branch.as_deref() {
        if let Err(attach_err) = attach_branch_at_commit(
            runner,
            config,
            canonical_worktree,
            branch_ref,
            &new_head,
            &original_head,
        )
        .await
        {
            let cause =
                format!("failed to update and re-attach branch `{branch_ref}`: {attach_err}");
            if let Err(rollback_error) = abort_and_restore(
                runner,
                config,
                canonical_worktree,
                &original_head,
                Some(branch_ref),
                false,
            )
            .await
            {
                return Err(SeriesError::ReorderRollbackFailed {
                    cause,
                    rollback_error,
                });
            }
            return Err(SeriesError::GitFailed(cause));
        }
    }

    Ok(ReorderOutcome {
        commits: new_commits,
        method: "git_cherry_pick".to_owned(),
        b4_prep_detected,
        previous_oids: original_oids,
    })
}

async fn detect_current_branch_ref(
    runner: &CliRunner,
    config: &SeriesConfig,
    canonical_worktree: &Path,
) -> Result<Option<String>, SeriesError> {
    let spec =
        build_hardened_git_spec(config, canonical_worktree)?.args(["symbolic-ref", "-q", "HEAD"]);
    let out = runner.run(&spec).await?;
    match out.exit_code {
        Some(0) => {
            let branch_ref = out.stdout_lossy().trim().to_owned();
            if branch_ref.is_empty() {
                Ok(None)
            } else {
                Ok(Some(branch_ref))
            }
        }
        Some(1) => Ok(None),
        _ => Err(SeriesError::GitFailed(format!(
            "git symbolic-ref HEAD failed: {}",
            out.stderr_lossy().trim()
        ))),
    }
}

async fn attach_branch_at_commit(
    runner: &CliRunner,
    config: &SeriesConfig,
    canonical_worktree: &Path,
    branch_ref: &str,
    new_oid: &str,
    expected_old_oid: &str,
) -> Result<(), String> {
    let update_spec = build_hardened_git_spec(config, canonical_worktree)
        .map_err(|err| format!("git metadata validation failed: {err}"))?
        .args(["update-ref", branch_ref, new_oid, expected_old_oid]);
    let update_out = runner
        .run(&update_spec)
        .await
        .map_err(|err| format!("git update-ref failed: {err}"))?;
    if !update_out.success() {
        return Err(format!(
            "git update-ref exited {:?}: {}",
            update_out.exit_code,
            update_out.stderr_lossy().trim()
        ));
    }

    let sym_spec = build_hardened_git_spec(config, canonical_worktree)
        .map_err(|err| format!("git metadata validation failed: {err}"))?
        .args(["symbolic-ref", "HEAD", branch_ref]);
    let sym_out = runner
        .run(&sym_spec)
        .await
        .map_err(|err| format!("git symbolic-ref failed: {err}"))?;
    if !sym_out.success() {
        // Best-effort restore of the branch ref so it does not stay advanced while HEAD is detached.
        if let Ok(revert_spec) = build_hardened_git_spec(config, canonical_worktree) {
            let _ = runner
                .run(&revert_spec.args(["update-ref", branch_ref, expected_old_oid, new_oid]))
                .await;
        }
        return Err(format!(
            "git symbolic-ref exited {:?}: {}",
            sym_out.exit_code,
            sym_out.stderr_lossy().trim()
        ));
    }
    Ok(())
}

async fn restore_or_report_failure(
    runner: &CliRunner,
    config: &SeriesConfig,
    canonical_worktree: &Path,
    original_head: &str,
    original_branch: Option<&str>,
    err: SeriesError,
) -> SeriesError {
    if let Err(rollback_error) = abort_and_restore(
        runner,
        config,
        canonical_worktree,
        original_head,
        original_branch,
        false,
    )
    .await
    {
        return SeriesError::ReorderRollbackFailed {
            cause: err.to_string(),
            rollback_error,
        };
    }
    err
}

async fn has_b4_prep_metadata(
    runner: &CliRunner,
    config: &SeriesConfig,
    canonical_worktree: &Path,
) -> bool {
    let spec = base_cli_spec(&config.b4_bin, canonical_worktree, config.timeout)
        .args(["prep", "--show-info"]);
    runner.run(&spec).await.is_ok_and(|out| out.success())
}

async fn has_active_cherry_pick_state(
    runner: &CliRunner,
    config: &SeriesConfig,
    canonical_worktree: &Path,
) -> bool {
    let Ok(head_check) = build_hardened_git_spec(config, canonical_worktree) else {
        return false;
    };
    let head_check = head_check.args(["rev-parse", "--verify", "-q", "CHERRY_PICK_HEAD"]);
    if runner.run(&head_check).await.is_ok_and(|out| out.success()) {
        return true;
    }

    let Ok(seq_check) = build_hardened_git_spec(config, canonical_worktree) else {
        return false;
    };
    let seq_check = seq_check.args(["rev-parse", "--git-path", "sequencer"]);
    if let Ok(out) = runner.run(&seq_check).await {
        if out.success() {
            let rel = out.stdout_lossy().trim().to_owned();
            if !rel.is_empty() {
                let p = Path::new(&rel);
                let full = if p.is_absolute() {
                    p.to_path_buf()
                } else {
                    canonical_worktree.join(p)
                };
                if full.exists() {
                    return true;
                }
            }
        }
    }
    false
}

async fn abort_and_restore(
    runner: &CliRunner,
    config: &SeriesConfig,
    canonical_worktree: &Path,
    original_head: &str,
    original_branch: Option<&str>,
    abort_cherry_pick: bool,
) -> Result<(), String> {
    let mut errors = Vec::new();
    if abort_cherry_pick && has_active_cherry_pick_state(runner, config, canonical_worktree).await {
        match build_hardened_git_spec(config, canonical_worktree) {
            Ok(spec) => {
                let abort_spec = spec.args(["cherry-pick", "--abort"]);
                match runner.run(&abort_spec).await {
                    Ok(out) if out.success() => {}
                    Ok(out) => errors.push(format!(
                        "cherry-pick --abort exited {:?}: {}",
                        out.exit_code,
                        out.stderr_lossy().trim()
                    )),
                    Err(err) => errors.push(format!("cherry-pick --abort failed: {err}")),
                }
            }
            Err(err) => errors.push(format!("git metadata validation failed: {err}")),
        }
    }

    match build_hardened_git_spec(config, canonical_worktree) {
        Ok(spec) => {
            let restore_spec = spec.args([
                "checkout",
                "--detach",
                "--force",
                "--end-of-options",
                original_head,
            ]);
            match runner.run(&restore_spec).await {
                Ok(out) if out.success() => {}
                Ok(out) => errors.push(format!(
                    "checkout --detach --force exited {:?}: {}",
                    out.exit_code,
                    out.stderr_lossy().trim()
                )),
                Err(err) => errors.push(format!("checkout --detach --force failed: {err}")),
            }
        }
        Err(err) => errors.push(format!("git metadata validation failed: {err}")),
    }

    if let Some(branch_ref) = original_branch {
        match build_hardened_git_spec(config, canonical_worktree) {
            Ok(spec) => {
                let update_spec = spec.args(["update-ref", branch_ref, original_head]);
                match runner.run(&update_spec).await {
                    Ok(out) if out.success() => {}
                    Ok(out) => errors.push(format!(
                        "update-ref {branch_ref} exited {:?}: {}",
                        out.exit_code,
                        out.stderr_lossy().trim()
                    )),
                    Err(err) => errors.push(format!("update-ref {branch_ref} failed: {err}")),
                }
            }
            Err(err) => errors.push(format!("git metadata validation failed: {err}")),
        }
        match build_hardened_git_spec(config, canonical_worktree) {
            Ok(spec) => {
                let sym_spec = spec.args(["symbolic-ref", "HEAD", branch_ref]);
                match runner.run(&sym_spec).await {
                    Ok(out) if out.success() => {}
                    Ok(out) => errors.push(format!(
                        "symbolic-ref HEAD {branch_ref} exited {:?}: {}",
                        out.exit_code,
                        out.stderr_lossy().trim()
                    )),
                    Err(err) => {
                        errors.push(format!("symbolic-ref HEAD {branch_ref} failed: {err}"))
                    }
                }
            }
            Err(err) => errors.push(format!("git metadata validation failed: {err}")),
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

/// Verifies `ordered_oids` is a strict 1-to-1 permutation of `original_commits`.
pub fn validate_strict_permutation(
    original_commits: &[SeriesCommitDto],
    ordered_oids: &[String],
) -> Result<Vec<String>, SeriesError> {
    if ordered_oids.len() != original_commits.len() {
        return Err(SeriesError::InvalidReorder(format!(
            "expected {} commit OIDs, got {}",
            original_commits.len(),
            ordered_oids.len()
        )));
    }

    let original_set: BTreeSet<&str> = original_commits.iter().map(|c| c.oid.as_str()).collect();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut normalized = Vec::with_capacity(ordered_oids.len());

    for raw in ordered_oids {
        let oid = validate_commit_oid(raw)?;
        if !original_set.contains(oid.as_str()) {
            return Err(SeriesError::InvalidReorder(format!(
                "commit `{oid}` is not part of the current series"
            )));
        }
        if !seen.insert(oid.clone()) {
            return Err(SeriesError::InvalidReorder(format!(
                "duplicate commit `{oid}` in reorder request"
            )));
        }
        normalized.push(oid);
    }

    Ok(normalized)
}

/// Formats commits in `base_ref..HEAD` as patch files inside a temporary
/// directory, returning the owned `TempDir` and sorted `.patch` file paths.
pub async fn format_patches_to_dir(
    runner: &CliRunner,
    config: &SeriesConfig,
    canonical_worktree: &Path,
    base_ref: &str,
    version: u32,
) -> Result<(TempDir, Vec<PathBuf>), SeriesError> {
    let base_oid = resolve_commit_oid(runner, config, canonical_worktree, base_ref).await?;
    let head_oid = resolve_commit_oid(runner, config, canonical_worktree, "HEAD").await?;
    ensure_is_ancestor(runner, config, canonical_worktree, &base_oid, &head_oid).await?;
    let temp_dir = TempDir::new()?;

    if base_oid == head_oid {
        return Ok((temp_dir, Vec::new()));
    }

    let range = format!("{base_oid}..{head_oid}");
    let mut spec = build_hardened_git_spec(config, canonical_worktree)?.args([
        "format-patch",
        "--numbered",
        "--zero-commit",
        // TrustedPatch stores UTF-8 text. Convert the commit message before
        // capture, independently of the repository's preferred log encoding.
        "--encoding=UTF-8",
        "--no-attach",
        "--no-signature",
        "--no-cover-letter",
        "--no-signoff",
        "-o",
    ]);
    spec = spec.arg(temp_dir.path());
    if version > 1 {
        spec = spec.arg("-v").arg(version.to_string());
    }
    spec = spec.args([range.as_str(), "--"]);

    let out = runner.run(&spec).await?;
    if !out.success() {
        return Err(SeriesError::GitFailed(format!(
            "git format-patch failed: {}",
            out.stderr_lossy().trim()
        )));
    }

    let mut patch_files = Vec::new();
    for entry in fs::read_dir(temp_dir.path())? {
        let path = entry?.path();
        if path.extension().and_then(|e| e.to_str()) == Some("patch") && path.is_file() {
            patch_files.push(path);
        }
    }
    patch_files.sort();
    Ok((temp_dir, patch_files))
}

/// Extracts git trailers from the final paragraph of a commit message body.
pub fn parse_commit_trailers(body: &str) -> Vec<MailTrailer> {
    let normalized = body.replace("\r\n", "\n");
    let paragraphs: Vec<&str> = normalized
        .trim_end()
        .split("\n\n")
        .filter(|p| !p.trim().is_empty())
        .collect();
    let Some(last) = paragraphs.last() else {
        return Vec::new();
    };

    let mut trailers = Vec::new();
    for line in last.lines() {
        let trimmed = line.trim();
        let Some((key, value)) = trimmed.split_once(':') else {
            return Vec::new();
        };
        let k = key.trim();
        let v = value.trim();
        if k.is_empty()
            || v.is_empty()
            || !k.contains('-')
            || !k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Vec::new();
        }
        trailers.push(MailTrailer {
            key: k.to_owned(),
            value: v.to_owned(),
        });
    }
    trailers
}
