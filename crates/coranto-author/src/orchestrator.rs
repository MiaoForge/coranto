use std::collections::HashSet;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::Duration;

use coranto_acp::{AcpClient, SessionNewParams, SessionPromptParams, WorktreeIsolation};
use coranto_cli::{CliError, CliRunner};
use coranto_core::{
    AcpPermissionDecision, AcpSessionEvent, AuthorFeedbackSelectionDto,
    AuthorVerificationOutcomeDto, AuthorVersionBumpDto, ProtocolKind, TrailerProvenance,
};
use coranto_sandbox::{SandboxConfig, SandboxSpec};
use coranto_worktree::ActiveWorktreeLeases;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::error::AuthorError;
use crate::guard::{
    scan_diff_for_forbidden_trailers, scan_text_for_forbidden_trailers, AuthorPermissionGuard,
};
use crate::trailers::build_sanitized_cli_spec;
use crate::version::{compute_version_bump, generate_changelog};

/// Well-known git empty tree SHA used when scanning an initial commit (`pre_head == None`).
const EMPTY_TREE_SHA: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// Daemon-configured local verification hook executed strictly inside the isolated worktree.
#[derive(Debug, Clone, Default)]
pub enum VerifyHook {
    /// No verification command configured.
    #[default]
    None,
    /// Execute a fixed Rust-configured binary and arguments inside the detached worktree.
    Command {
        program: PathBuf,
        args: Vec<String>,
        label: String,
        timeout: Duration,
    },
}

/// Input parameters for [`run_author_iteration`].
#[derive(Debug, Clone)]
pub struct AuthorIterationInput {
    pub item_id: String,
    pub protocol: ProtocolKind,
    pub current_revision: String,
    pub current_commit_index: Option<u32>,
    pub worktree_id: String,
    pub worktree_root: PathBuf,
    pub worktree_path: PathBuf,
    pub selected_feedback: Vec<AuthorFeedbackSelectionDto>,
    pub extra_instruction: Option<String>,
    pub git_bin: PathBuf,
    pub verify_hook: VerifyHook,
    pub sandbox: SandboxConfig,
    pub cli_timeout: Duration,
}

/// Structured outcome of a completed author iteration (never pushed or sent).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorIterationOutput {
    pub item_id: String,
    pub protocol: ProtocolKind,
    pub version_bump: AuthorVersionBumpDto,
    pub changelog_text: String,
    pub worktree_path: PathBuf,
    pub modified_files: Vec<String>,
    pub verification: Option<AuthorVerificationOutcomeDto>,
    pub agent_summary: String,
    pub addressed_feedback_count: u32,
    pub rejected_actions: Vec<String>,
    pub never_pushed_or_sent: bool,
}

/// Formats the coding-agent prompt from selected reviewer feedback and hard safety rules.
pub fn build_author_prompt(
    item_id: &str,
    protocol: ProtocolKind,
    current_revision: &str,
    feedback: &[AuthorFeedbackSelectionDto],
    extra_instruction: Option<&str>,
) -> String {
    let mut prompt = String::new();
    prompt.push_str(&format!(
        "Coranto author iteration for item `{item_id}` ({protocol}, current revision `{current_revision}`).\n"
    ));
    prompt.push_str("Strict rules:\n");
    prompt.push_str("- Edit files ONLY inside the current detached worktree.\n");
    prompt.push_str("- NEVER run `git push`, `git send-email`, `b4 send`, or `git commit -S`.\n");
    prompt.push_str("- NEVER write `Signed-off-by:` or `Tested-by:` trailers.\n\n");
    prompt.push_str("Selected feedback items to address:\n");
    for (idx, entry) in feedback.iter().enumerate() {
        prompt.push_str(&format!("{}. [{}] {}", idx + 1, entry.id, entry.title));
        if let Some(author) = entry.author.as_deref().filter(|s| !s.is_empty()) {
            prompt.push_str(&format!(" — by {author}"));
        }
        if let Some(path) = entry.file_path.as_deref().filter(|s| !s.is_empty()) {
            match (entry.start_line, entry.end_line) {
                (Some(s), Some(e)) if e != s => prompt.push_str(&format!(" ({path}:{s}-{e})")),
                (Some(s), _) => prompt.push_str(&format!(" ({path}:{s})")),
                _ => prompt.push_str(&format!(" ({path})")),
            }
        }
        prompt.push('\n');
        if let Some(body) = entry
            .body
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            prompt.push_str(&format!("   Detail: {body}\n"));
        }
    }
    if let Some(extra) = extra_instruction.map(str::trim).filter(|s| !s.is_empty()) {
        prompt.push_str(&format!("\nAdditional author instruction:\n{extra}\n"));
    }
    prompt
}

/// Runs the complete local author iteration loop strictly inside the detached worktree:
/// 1. Validates worktree containment and acquires a `WorktreeLease` held for the full run.
/// 2. Drives `client` (`AcpClient`) with `guard` enforcing Gate 1 & Gate 2 permissions.
/// 3. Fails closed if any forbidden action or agent-written `Signed-off-by:`/`Tested-by:`
///    is detected, rolling back any agent-created commit so it cannot be laundered later.
/// 4. Executes the configured local `VerifyHook` and records a SHA-256 digest with
///    `LocalDaemonVerified` provenance.
/// 5. Computes the version bump (`vN -> v(N+1)` or `Commit #N -> #(N+1)`) and changelog.
/// 6. Never pushes or sends anything.
pub async fn run_author_iteration(
    input: &AuthorIterationInput,
    client: &mut AcpClient,
    guard: &AuthorPermissionGuard,
    leases: &ActiveWorktreeLeases,
    runner: &CliRunner,
    cancel: CancellationToken,
) -> Result<AuthorIterationOutput, AuthorError> {
    if cancel.is_cancelled() {
        return Err(AuthorError::Cancelled);
    }

    let isolation = WorktreeIsolation::new(&input.worktree_root, &input.worktree_path)?;
    let canon_wt = isolation.worktree_path().to_path_buf();
    if canon_wt != guard.worktree_root() {
        return Err(AuthorError::InvalidWorktree {
            path: canon_wt,
            reason: "AuthorPermissionGuard worktree root does not match target worktree".to_owned(),
        });
    }

    // Hold WorktreeLease across cleanliness check, agent edits, diff scanning,
    // rollback, verification, and commit inspection.
    let _lease = leases.acquire(&input.worktree_id, &canon_wt)?;

    // Reject dirty worktrees BEFORE invoking the agent so rollback (`git reset --hard`)
    // can never discard pre-existing human edits.
    let pre_status = run_git_checked(
        &input.git_bin,
        &canon_wt,
        &[
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
            "status",
            "--porcelain",
            "--untracked-files=all",
        ],
        input.cli_timeout,
        runner,
        cancel.clone(),
        "git status cleanliness check",
    )
    .await?;
    if !pre_status.stdout.is_empty() {
        return Err(AuthorError::DirtyWorktree { path: canon_wt });
    }

    // Fail closed if `git rev-parse` errors for any reason other than an unborn initial branch.
    let pre_head = git_head_sha_checked(
        &input.git_bin,
        &canon_wt,
        input.cli_timeout,
        runner,
        cancel.clone(),
    )
    .await?;

    let prompt_text = build_author_prompt(
        &input.item_id,
        input.protocol,
        &input.current_revision,
        &input.selected_feedback,
        input.extra_instruction.as_deref(),
    );

    let event_rx = client.take_event_receiver();
    let event_task = event_rx.map(|mut rx| {
        tokio::spawn(async move {
            let mut summary = String::new();
            let mut denied = Vec::new();
            while let Some(ev) = rx.recv().await {
                match ev {
                    AcpSessionEvent::TextChunk {
                        text,
                        is_thought: false,
                        ..
                    } => {
                        summary.push_str(&text);
                    }
                    AcpSessionEvent::PermissionRequested {
                        decision: AcpPermissionDecision::Deny { reason, .. },
                        ..
                    } => {
                        denied.push(reason);
                    }
                    AcpSessionEvent::PermissionRequested {
                        decision: AcpPermissionDecision::Cancel { reason },
                        ..
                    } => {
                        denied.push(
                            reason
                                .unwrap_or_else(|| "permission cancelled by guardrail".to_owned()),
                        );
                    }
                    _ => {}
                }
            }
            (summary, denied)
        })
    });

    client
        .initialize("coranto-author", env!("CARGO_PKG_VERSION"))
        .await?;
    let session = client
        .session_new(SessionNewParams {
            cwd: canon_wt.display().to_string(),
            mcp_servers: Vec::new(),
            model: None,
        })
        .await?;

    let prompt_res = tokio::select! {
        res = client.session_prompt(SessionPromptParams::text(&session.session_id, prompt_text)) => res,
        _ = cancel.cancelled() => {
            let _ = client.session_cancel(&session.session_id).await;
            client.shutdown().await;
            if let Some(t) = event_task {
                let _ = t.await;
            }
            return Err(AuthorError::Cancelled);
        }
    };

    client.shutdown().await;
    let (agent_summary, event_denials) = match event_task {
        Some(task) => task.await.unwrap_or_default(),
        None => (String::new(), Vec::new()),
    };

    let post_head = git_head_sha_checked(
        &input.git_bin,
        &canon_wt,
        input.cli_timeout,
        runner,
        cancel.clone(),
    )
    .await?;

    // Always inspect Gate 1/2 rejections before returning; roll back any bad commit.
    let mut rejected_actions = guard.rejected_actions();
    for d in event_denials {
        if !rejected_actions.contains(&d) {
            rejected_actions.push(d);
        }
    }
    if !rejected_actions.is_empty() {
        rollback_agent_commits_if_changed(
            &input.git_bin,
            &canon_wt,
            pre_head.as_deref(),
            post_head.as_deref(),
            input.cli_timeout,
            runner,
        )
        .await;
        return Err(AuthorError::GateBlocked {
            reasons: rejected_actions,
        });
    }

    prompt_res?;

    // Gate 2: fail closed on forbidden trailers in summary, diff, new commits (including
    // initial commit when pre_head == None), and ALL untracked files.
    let scan_res = async {
        scan_text_for_forbidden_trailers(&agent_summary, "agent summary")?;
        scan_worktree_for_forbidden_trailers(
            &input.git_bin,
            &canon_wt,
            pre_head.as_deref(),
            post_head.as_deref(),
            input.cli_timeout,
            runner,
            cancel.clone(),
        )
        .await
    }
    .await;

    if let Err(err) = scan_res {
        // Prevent laundering: roll back any commit the agent created during this rejected run.
        rollback_agent_commits_if_changed(
            &input.git_bin,
            &canon_wt,
            pre_head.as_deref(),
            post_head.as_deref(),
            input.cli_timeout,
            runner,
        )
        .await;
        return Err(err);
    }

    let verification = run_verify_hook(
        &input.verify_hook,
        &input.sandbox,
        &input.worktree_root,
        &canon_wt,
        runner,
        cancel.clone(),
    )
    .await?;

    let modified_files = collect_modified_files(
        &input.git_bin,
        &canon_wt,
        pre_head.as_deref(),
        post_head.as_deref(),
        input.cli_timeout,
        runner,
        cancel,
    )
    .await?;

    let head_changed = match (pre_head.as_deref(), post_head.as_deref()) {
        (Some(pre), Some(post)) => pre != post,
        (None, Some(_)) => true,
        _ => false,
    };
    let new_head_sha = if head_changed || input.protocol == ProtocolKind::GithubPr {
        post_head
    } else {
        None
    };

    let version_bump = compute_version_bump(
        input.protocol,
        &input.current_revision,
        input.current_commit_index,
        new_head_sha,
    );
    let changelog_text = generate_changelog(
        &version_bump,
        &input.selected_feedback,
        &modified_files,
        verification.as_ref(),
        &agent_summary,
    );
    scan_text_for_forbidden_trailers(&changelog_text, "generated changelog")?;

    Ok(AuthorIterationOutput {
        item_id: input.item_id.clone(),
        protocol: input.protocol,
        version_bump,
        changelog_text,
        worktree_path: canon_wt,
        modified_files,
        verification,
        agent_summary,
        addressed_feedback_count: u32::try_from(input.selected_feedback.len()).unwrap_or(u32::MAX),
        rejected_actions,
        never_pushed_or_sent: true,
    })
}

async fn rollback_agent_commits_if_changed(
    git_bin: &Path,
    worktree_path: &Path,
    pre_head: Option<&str>,
    post_head: Option<&str>,
    timeout: Duration,
    runner: &CliRunner,
) {
    let fresh = CancellationToken::new();
    match (pre_head, post_head) {
        (Some(pre), Some(post)) if pre != post => {
            let spec = build_sanitized_cli_spec(git_bin, worktree_path, timeout)
                .args(["-C"])
                .arg(worktree_path)
                .args(["-c", "core.hooksPath=/dev/null", "reset", "--hard", pre]);
            match runner.run_with_cancel(&spec, fresh).await {
                Ok(out) if out.success() => {}
                Ok(out) => {
                    eprintln!(
                        "coranto-author: failed to roll back HEAD from {post} to {pre} (exit {:?}): {}",
                        out.exit_code,
                        out.stderr_lossy().trim()
                    );
                }
                Err(err) => {
                    eprintln!(
                        "coranto-author: error rolling back HEAD from {post} to {pre}: {err}"
                    );
                }
            }
        }
        (None, Some(post)) => {
            // Agent created an initial commit on an unborn HEAD; detach/delete HEAD ref.
            let spec = build_sanitized_cli_spec(git_bin, worktree_path, timeout)
                .args(["-C"])
                .arg(worktree_path)
                .args(["update-ref", "-d", "HEAD"]);
            match runner.run_with_cancel(&spec, fresh).await {
                Ok(out) if out.success() => {}
                Ok(out) => {
                    eprintln!(
                        "coranto-author: failed to delete unborn HEAD commit {post} (exit {:?}): {}",
                        out.exit_code,
                        out.stderr_lossy().trim()
                    );
                }
                Err(err) => {
                    eprintln!("coranto-author: error deleting unborn HEAD commit {post}: {err}");
                }
            }
        }
        _ => {}
    }
}

async fn run_verify_hook(
    hook: &VerifyHook,
    sandbox_config: &SandboxConfig,
    worktree_root: &Path,
    worktree_path: &Path,
    runner: &CliRunner,
    cancel: CancellationToken,
) -> Result<Option<AuthorVerificationOutcomeDto>, AuthorError> {
    let VerifyHook::Command {
        program,
        args,
        label,
        timeout,
    } = hook
    else {
        return Ok(None);
    };

    let mut inner_spec = build_sanitized_cli_spec(program, worktree_path, *timeout);
    inner_spec = inner_spec.args(args.iter().map(String::as_str));

    // Allocate a private 0700 temp dir and wrap the hook in `coranto-sandbox`.
    // Fail closed if OS write confinement (`bwrap` or Landlock) is unavailable —
    // never execute a worktree-controlled build/check script unconfined.
    let temp_dir = tempfile::Builder::new()
        .prefix("coranto-author-verify-")
        .tempdir()
        .map_err(|err| AuthorError::SandboxUnavailable {
            reason: format!("failed to create isolated temp directory: {err}"),
        })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(temp_dir.path(), std::fs::Permissions::from_mode(0o700)).map_err(
            |err| AuthorError::SandboxUnavailable {
                reason: format!("failed to set 0700 permissions on temp directory: {err}"),
            },
        )?;
    }

    let prepared = SandboxSpec::new(sandbox_config.clone(), worktree_root, worktree_path)
        .temp_dir(temp_dir.path())
        .cwd(worktree_path)
        .wrap_cli_spec(&inner_spec)
        .map_err(|err| AuthorError::SandboxUnavailable {
            reason: err.to_string(),
        })?;

    // Hold `prepared` and `temp_dir` alive for the full duration of execution.
    let output = match runner.run_with_cancel(&prepared.cli_spec, cancel).await {
        Ok(out) => out,
        Err(CliError::Cancelled { .. }) => return Err(AuthorError::Cancelled),
        Err(err) => return Err(AuthorError::Cli(err)),
    };
    drop(prepared);
    drop(temp_dir);

    let passed = output.success();
    let mut hasher = Sha256::new();
    hasher.update(format!("exit={:?}\n", output.exit_code).as_bytes());
    hasher.update(b"---stdout---\n");
    hasher.update(&output.stdout);
    hasher.update(b"---stderr---\n");
    hasher.update(&output.stderr);
    let digest_sha256 = hex::encode(hasher.finalize());

    let stderr = output.stderr_lossy();
    let stdout = output.stdout_lossy();
    let summary = if passed {
        format!("{label} passed (exit {})", output.exit_code.unwrap_or(0))
    } else {
        let first_err = stderr
            .lines()
            .chain(stdout.lines())
            .find(|l| !l.trim().is_empty())
            .unwrap_or("verification failed");
        format!(
            "{label} failed (exit {:?}): {}",
            output.exit_code,
            first_err.trim()
        )
    };

    Ok(Some(AuthorVerificationOutcomeDto {
        passed,
        exit_code: output.exit_code,
        command_label: label.clone(),
        digest_sha256,
        summary,
        provenance: TrailerProvenance::LocalDaemonVerified,
    }))
}

async fn run_git_checked(
    git_bin: &Path,
    worktree_path: &Path,
    args: &[&str],
    timeout: Duration,
    runner: &CliRunner,
    cancel: CancellationToken,
    context: &str,
) -> Result<coranto_cli::CliOutput, AuthorError> {
    let spec = build_sanitized_cli_spec(git_bin, worktree_path, timeout)
        .args(["-C"])
        .arg(worktree_path)
        .args(args);
    let out = match runner.run_with_cancel(&spec, cancel).await {
        Ok(out) => out,
        Err(CliError::Cancelled { .. }) => return Err(AuthorError::Cancelled),
        Err(err) => return Err(AuthorError::Cli(err)),
    };
    if !out.success() {
        return Err(AuthorError::GitFailed(format!(
            "{context} failed (exit {:?}): {}",
            out.exit_code,
            out.stderr_lossy().trim()
        )));
    }
    Ok(out)
}

/// Resolves `HEAD^{commit}`, returning `Ok(None)` ONLY when the repository genuinely
/// has no commits yet (unborn branch) and failing closed on any other git error.
async fn git_head_sha_checked(
    git_bin: &Path,
    worktree_path: &Path,
    timeout: Duration,
    runner: &CliRunner,
    cancel: CancellationToken,
) -> Result<Option<String>, AuthorError> {
    let spec = build_sanitized_cli_spec(git_bin, worktree_path, timeout)
        .args(["-C"])
        .arg(worktree_path)
        .args(["rev-parse", "--verify", "HEAD^{commit}"]);
    let out = match runner.run_with_cancel(&spec, cancel).await {
        Ok(out) => out,
        Err(CliError::Cancelled { .. }) => return Err(AuthorError::Cancelled),
        Err(err) => return Err(AuthorError::Cli(err)),
    };
    if out.success() {
        let sha = out.stdout_lossy().trim().to_owned();
        if sha.is_empty() {
            return Err(AuthorError::GitFailed(
                "git rev-parse returned empty HEAD SHA".to_owned(),
            ));
        }
        return Ok(Some(sha));
    }

    let stderr_lower = out.stderr_lossy().to_ascii_lowercase();
    if stderr_lower.contains("needed a single revision")
        || stderr_lower.contains("not a valid object name")
        || stderr_lower.contains("does not have any commits yet")
    {
        return Ok(None);
    }

    Err(AuthorError::GitFailed(format!(
        "git rev-parse HEAD failed (exit {:?}): {}",
        out.exit_code,
        out.stderr_lossy().trim()
    )))
}

/// Parses raw NUL-separated `git status --porcelain=v1 -z` entries without C-quoting.
fn parse_porcelain_v1_z(bytes: &[u8]) -> Vec<(u8, u8, String)> {
    let mut out = Vec::new();
    let mut iter = bytes.split(|b| *b == 0);
    while let Some(entry) = iter.next() {
        if entry.len() < 4 {
            continue;
        }
        let x = entry[0];
        let y = entry[1];
        // Format is `XY path`. For renames/copies (`R` or `C`), git appends the source path next.
        let path_bytes = &entry[3..];
        let path = String::from_utf8_lossy(path_bytes).into_owned();
        if x == b'R' || x == b'C' || y == b'R' || y == b'C' {
            let _orig_path = iter.next();
        }
        if !path.is_empty() {
            out.push((x, y, path));
        }
    }
    out
}

fn scan_file_streaming_for_forbidden_trailers(path: &Path, label: &str) -> Result<(), AuthorError> {
    let file = std::fs::File::open(path)?;
    let mut reader = BufReader::new(file);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        let n = reader.read_until(b'\n', &mut buf)?;
        if n == 0 {
            break;
        }
        // Decode lossily so NUL bytes or large files cannot bypass trailer scanning.
        let chunk = String::from_utf8_lossy(&buf);
        scan_text_for_forbidden_trailers(&chunk, label)?;
    }
    Ok(())
}

async fn scan_worktree_for_forbidden_trailers(
    git_bin: &Path,
    worktree_path: &Path,
    pre_head: Option<&str>,
    post_head: Option<&str>,
    timeout: Duration,
    runner: &CliRunner,
    cancel: CancellationToken,
) -> Result<(), AuthorError> {
    // 1. Scan unstaged + staged diff with `--text` so binary NUL bytes cannot hide trailers.
    if post_head.is_some() {
        let diff_out = run_git_checked(
            git_bin,
            worktree_path,
            &["diff", "--text", "--no-ext-diff", "--no-color", "HEAD"],
            timeout,
            runner,
            cancel.clone(),
            "git diff HEAD",
        )
        .await?;
        scan_diff_for_forbidden_trailers(&diff_out.stdout_lossy())?;
    } else {
        // Unborn HEAD: scan BOTH staged changes and unstaged edits to staged files.
        let cached_out = run_git_checked(
            git_bin,
            worktree_path,
            &["diff", "--text", "--no-ext-diff", "--no-color", "--cached"],
            timeout,
            runner,
            cancel.clone(),
            "git diff --cached",
        )
        .await?;
        scan_diff_for_forbidden_trailers(&cached_out.stdout_lossy())?;

        let unstaged_out = run_git_checked(
            git_bin,
            worktree_path,
            &["diff", "--text", "--no-ext-diff", "--no-color"],
            timeout,
            runner,
            cancel.clone(),
            "git diff unstaged",
        )
        .await?;
        scan_diff_for_forbidden_trailers(&unstaged_out.stdout_lossy())?;
    }

    // 2. Scan any newly created commits (including initial commit when pre_head == None).
    match (pre_head, post_head) {
        (Some(pre), Some(post)) if pre != post => {
            let range = format!("{pre}..{post}");
            let log_out = run_git_checked(
                git_bin,
                worktree_path,
                &["log", "--format=%B", &range],
                timeout,
                runner,
                cancel.clone(),
                "git log",
            )
            .await?;
            scan_text_for_forbidden_trailers(&log_out.stdout_lossy(), "new commit message")?;

            let commit_diff_out = run_git_checked(
                git_bin,
                worktree_path,
                &["diff", "--text", "--no-ext-diff", "--no-color", &range],
                timeout,
                runner,
                cancel.clone(),
                "git diff commit range",
            )
            .await?;
            scan_diff_for_forbidden_trailers(&commit_diff_out.stdout_lossy())?;
        }
        (None, Some(post)) => {
            let log_out = run_git_checked(
                git_bin,
                worktree_path,
                &["log", "--format=%B", post],
                timeout,
                runner,
                cancel.clone(),
                "git log initial commit",
            )
            .await?;
            scan_text_for_forbidden_trailers(&log_out.stdout_lossy(), "initial commit message")?;

            let tree_diff_out = run_git_checked(
                git_bin,
                worktree_path,
                &[
                    "diff",
                    "--text",
                    "--no-ext-diff",
                    "--no-color",
                    EMPTY_TREE_SHA,
                    post,
                ],
                timeout,
                runner,
                cancel.clone(),
                "git diff initial commit",
            )
            .await?;
            scan_diff_for_forbidden_trailers(&tree_diff_out.stdout_lossy())?;
        }
        _ => {}
    }

    // 3. Scan ALL untracked files (both pre-existing and newly created) using raw `-z` paths
    //    and streaming reads so neither C-quoting, NUL bytes, nor >1 MiB size bypasses Gate 2.
    let status_out = run_git_checked(
        git_bin,
        worktree_path,
        &["status", "--porcelain=v1", "-z", "-uall"],
        timeout,
        runner,
        cancel,
        "git status",
    )
    .await?;
    for (x, y, rel) in parse_porcelain_v1_z(&status_out.stdout) {
        if x != b'?' || y != b'?' {
            continue;
        }
        let full = worktree_path.join(&rel);
        let meta = std::fs::symlink_metadata(&full)?;
        if meta.file_type().is_symlink() {
            // Check symlink target string itself for unexpected escape? Leave file scanning for regular files.
            continue;
        }
        if meta.is_file() {
            scan_file_streaming_for_forbidden_trailers(&full, &format!("untracked file `{rel}`"))?;
        }
    }

    Ok(())
}

async fn collect_modified_files(
    git_bin: &Path,
    worktree_path: &Path,
    pre_head: Option<&str>,
    post_head: Option<&str>,
    timeout: Duration,
    runner: &CliRunner,
    cancel: CancellationToken,
) -> Result<Vec<String>, AuthorError> {
    let mut files = HashSet::new();

    match (pre_head, post_head) {
        (Some(pre), Some(post)) if pre != post => {
            let range = format!("{pre}..{post}");
            let out = run_git_checked(
                git_bin,
                worktree_path,
                &["diff", "--name-only", "-z", &range],
                timeout,
                runner,
                cancel.clone(),
                "git diff --name-only",
            )
            .await?;
            for entry in out.stdout.split(|b| *b == 0) {
                if !entry.is_empty() {
                    files.insert(String::from_utf8_lossy(entry).into_owned());
                }
            }
        }
        (None, Some(post)) => {
            let out = run_git_checked(
                git_bin,
                worktree_path,
                &["diff", "--name-only", "-z", EMPTY_TREE_SHA, post],
                timeout,
                runner,
                cancel.clone(),
                "git diff --name-only initial",
            )
            .await?;
            for entry in out.stdout.split(|b| *b == 0) {
                if !entry.is_empty() {
                    files.insert(String::from_utf8_lossy(entry).into_owned());
                }
            }
        }
        _ => {}
    }

    let status_out = run_git_checked(
        git_bin,
        worktree_path,
        &["status", "--porcelain=v1", "-z"],
        timeout,
        runner,
        cancel,
        "git status modified files",
    )
    .await?;
    for (_x, _y, path) in parse_porcelain_v1_z(&status_out.stdout) {
        files.insert(path);
    }

    let mut sorted: Vec<String> = files.into_iter().collect();
    sorted.sort();
    Ok(sorted)
}
