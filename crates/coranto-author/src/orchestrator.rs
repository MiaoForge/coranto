use std::collections::HashSet;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::Duration;

use coranto_acp::{AcpClient, SessionNewParams, SessionPromptParams, WorktreeIsolation};
use coranto_build::{
    compute_worktree_fingerprint_sandboxed, execute_recipe_steps_with_exclusive_guard,
    BuildExecutionEvent, RunRecipeParams,
};
use coranto_cli::{CliError, CliRunner, CliSpec};
use coranto_core::{
    AcpPermissionDecision, AcpSessionEvent, AuthorFeedbackSelectionDto,
    AuthorVerificationOutcomeDto, AuthorVersionBumpDto, BuildRecipeStepDto, ProtocolKind,
    TrailerProvenance, VerificationRunStatus, VerificationStepStatus,
};
use coranto_guardrail::redact_string_secrets;
use coranto_sandbox::{SandboxConfig, SandboxSpec};
use coranto_worktree::{ActiveWorktreeLeases, ExclusiveWorktreeGuard};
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

/// Maximum duration allowed for each best-effort rollback git command.
const ROLLBACK_TIMEOUT: Duration = Duration::from_secs(15);

/// Hardened git `-c` overrides passed to every host-side git invocation so
/// attacker-controlled repository configs can never trigger `fsmonitor`, hooks,
/// external diff tools, SSH/askpass wrappers, or credential helpers.
const HARDENED_GIT_CONFIG_FLAGS: &[&str] = &[
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.untrackedCache=false",
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "core.sshCommand=/bin/false",
    "-c",
    "core.askPass=/bin/false",
    "-c",
    "core.editor=/bin/false",
    "-c",
    "core.pager=cat",
    "-c",
    "diff.external=",
    "-c",
    "credential.helper=",
    "-c",
    "protocol.ext.allow=never",
];

/// Trusted pre-agent Git metadata snapshot captured before the author agent runs.
#[derive(Debug, Clone)]
struct TrustedGitMetadata {
    gitdir: PathBuf,
    commondir: Option<PathBuf>,
    kind: TrustedGitKind,
}

#[derive(Debug, Clone)]
enum TrustedGitKind {
    /// Linked detached worktree `.git` file (`gitdir: <path>`).
    GitFile { raw_bytes: Vec<u8> },
    /// Regular repository `.git` directory (used mainly in unit fixtures).
    GitDir,
}

impl TrustedGitMetadata {
    fn ro_binds(&self) -> Vec<PathBuf> {
        let mut out = vec![self.gitdir.clone()];
        if let Some(ref common) = self.commondir {
            if common != &self.gitdir {
                out.push(common.clone());
            }
        }
        out
    }
}

/// Captures and validates `<worktree>/.git` before invoking the author agent.
fn capture_trusted_git_metadata(worktree_path: &Path) -> Result<TrustedGitMetadata, AuthorError> {
    let dot_git = worktree_path.join(".git");
    let meta = std::fs::symlink_metadata(&dot_git).map_err(|err| AuthorError::InvalidWorktree {
        path: worktree_path.to_path_buf(),
        reason: format!("failed to inspect `.git` metadata: {err}"),
    })?;

    if meta.file_type().is_symlink() {
        return Err(AuthorError::InvalidWorktree {
            path: worktree_path.to_path_buf(),
            reason: "worktree `.git` must not be a symlink".to_owned(),
        });
    }

    if meta.is_file() {
        let raw_bytes = std::fs::read(&dot_git).map_err(|err| AuthorError::InvalidWorktree {
            path: worktree_path.to_path_buf(),
            reason: format!("failed to read `.git` gitfile: {err}"),
        })?;
        let text = std::str::from_utf8(&raw_bytes).map_err(|_| AuthorError::InvalidWorktree {
            path: worktree_path.to_path_buf(),
            reason: "worktree `.git` gitfile must be valid UTF-8".to_owned(),
        })?;
        let trimmed = text.trim_end_matches(['\r', '\n']);
        let raw_target = trimmed
            .strip_prefix("gitdir:")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| AuthorError::InvalidWorktree {
                path: worktree_path.to_path_buf(),
                reason: "worktree `.git` gitfile missing `gitdir:` target".to_owned(),
            })?;
        let candidate = if Path::new(raw_target).is_absolute() {
            PathBuf::from(raw_target)
        } else {
            worktree_path.join(raw_target)
        };
        let target_meta =
            std::fs::symlink_metadata(&candidate).map_err(|err| AuthorError::InvalidWorktree {
                path: candidate.clone(),
                reason: format!("gitdir target is inaccessible: {err}"),
            })?;
        if target_meta.file_type().is_symlink() || !target_meta.is_dir() {
            return Err(AuthorError::InvalidWorktree {
                path: candidate,
                reason: "gitdir target must be a real non-symlink directory".to_owned(),
            });
        }
        let canon_gitdir =
            std::fs::canonicalize(&candidate).map_err(|err| AuthorError::InvalidWorktree {
                path: candidate,
                reason: format!("failed to canonicalize gitdir: {err}"),
            })?;
        if canon_gitdir.starts_with(worktree_path) {
            return Err(AuthorError::InvalidWorktree {
                path: canon_gitdir,
                reason: "detached worktree gitdir must reside strictly outside the worktree"
                    .to_owned(),
            });
        }
        let commondir = resolve_commondir(&canon_gitdir, worktree_path)?;
        return Ok(TrustedGitMetadata {
            gitdir: canon_gitdir,
            commondir,
            kind: TrustedGitKind::GitFile { raw_bytes },
        });
    }

    if meta.is_dir() {
        let canon_gitdir =
            std::fs::canonicalize(&dot_git).map_err(|err| AuthorError::InvalidWorktree {
                path: dot_git,
                reason: format!("failed to canonicalize `.git` directory: {err}"),
            })?;
        return Ok(TrustedGitMetadata {
            gitdir: canon_gitdir,
            commondir: None,
            kind: TrustedGitKind::GitDir,
        });
    }

    Err(AuthorError::InvalidWorktree {
        path: dot_git,
        reason: "worktree `.git` must be a regular gitfile or directory".to_owned(),
    })
}

fn resolve_commondir(
    canon_gitdir: &Path,
    worktree_path: &Path,
) -> Result<Option<PathBuf>, AuthorError> {
    let commondir_file = canon_gitdir.join("commondir");
    if !commondir_file.is_file() {
        return Ok(None);
    }
    let raw =
        std::fs::read_to_string(&commondir_file).map_err(|err| AuthorError::InvalidWorktree {
            path: commondir_file.clone(),
            reason: format!("failed to read gitdir commondir file: {err}"),
        })?;
    let rel = raw.trim();
    if rel.is_empty() {
        return Ok(None);
    }
    let candidate = if Path::new(rel).is_absolute() {
        PathBuf::from(rel)
    } else {
        canon_gitdir.join(rel)
    };
    let canon = std::fs::canonicalize(&candidate).map_err(|err| AuthorError::InvalidWorktree {
        path: candidate,
        reason: format!("failed to canonicalize git commondir: {err}"),
    })?;
    if !canon.is_dir() || canon.starts_with(worktree_path) {
        return Err(AuthorError::InvalidWorktree {
            path: canon,
            reason: "git commondir must be a real directory outside the worktree".to_owned(),
        });
    }
    Ok(Some(canon))
}

/// Checks `<worktree>/.git` against the trusted pre-agent snapshot. If tampered
/// with (symlink, deletion, directory replacement, or altered gitfile bytes),
/// safely removes the tampered entry without following symlinks, restores the
/// trusted gitfile bytes, and returns a security violation message.
fn verify_or_restore_git_metadata(
    worktree_path: &Path,
    trusted: &TrustedGitMetadata,
) -> Result<Option<String>, AuthorError> {
    let dot_git = worktree_path.join(".git");
    match &trusted.kind {
        TrustedGitKind::GitFile { raw_bytes } => {
            let meta = match std::fs::symlink_metadata(&dot_git) {
                Ok(m) => m,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    std::fs::write(&dot_git, raw_bytes)?;
                    return Ok(Some(
                        "worktree `.git` gitfile was deleted by agent; restored".to_owned(),
                    ));
                }
                Err(err) => return Err(AuthorError::Io(err)),
            };
            if meta.file_type().is_symlink() {
                std::fs::remove_file(&dot_git)?;
                std::fs::write(&dot_git, raw_bytes)?;
                return Ok(Some(
                    "worktree `.git` was replaced with a symlink; restored".to_owned(),
                ));
            }
            if meta.is_dir() {
                std::fs::remove_dir_all(&dot_git)?;
                std::fs::write(&dot_git, raw_bytes)?;
                return Ok(Some(
                    "worktree `.git` was replaced with a directory; restored".to_owned(),
                ));
            }
            let current_bytes = std::fs::read(&dot_git)?;
            if current_bytes != *raw_bytes {
                std::fs::write(&dot_git, raw_bytes)?;
                return Ok(Some(
                    "worktree `.git` gitfile was tampered with by agent; restored".to_owned(),
                ));
            }
            Ok(None)
        }
        TrustedGitKind::GitDir => {
            let Ok(meta) = std::fs::symlink_metadata(&dot_git) else {
                return Ok(Some("worktree `.git` directory was deleted".to_owned()));
            };
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Ok(Some("worktree `.git` directory was replaced".to_owned()));
            }
            let canon = std::fs::canonicalize(&dot_git)?;
            if canon != trusted.gitdir {
                return Ok(Some("worktree `.git` directory path changed".to_owned()));
            }
            Ok(None)
        }
    }
}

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
    /// Execute a repository-configured build recipe's steps inside the detached worktree.
    Recipe {
        label: String,
        steps: Vec<BuildRecipeStepDto>,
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

/// Validated and exclusively locked detached worktree prepared before spawning
/// an author ACP client.
pub struct PreparedAuthorWorktree {
    _guard: ExclusiveWorktreeGuard,
    canon_wt: PathBuf,
    trusted_git: TrustedGitMetadata,
    pre_head: Option<String>,
}

impl PreparedAuthorWorktree {
    /// Returns the canonicalized detached worktree path covered by this lock.
    pub fn worktree_path(&self) -> &Path {
        &self.canon_wt
    }
}

/// Validates worktree containment, acquires an exclusive worktree guard, pins
/// trusted pre-agent `.git` metadata, verifies the worktree is clean, and
/// captures `pre_head` BEFORE spawning any external author ACP client.
#[allow(clippy::too_many_arguments)]
pub async fn prepare_author_worktree(
    worktree_id: &str,
    worktree_root: &Path,
    worktree_path: &Path,
    git_bin: &Path,
    cli_timeout: Duration,
    leases: &ActiveWorktreeLeases,
    runner: &CliRunner,
    cancel: CancellationToken,
) -> Result<PreparedAuthorWorktree, AuthorError> {
    if cancel.is_cancelled() {
        return Err(AuthorError::Cancelled);
    }

    let isolation = WorktreeIsolation::new(worktree_root, worktree_path).map_err(|err| {
        AuthorError::InvalidWorktree {
            path: worktree_path.to_path_buf(),
            reason: err.to_string(),
        }
    })?;
    let canon_wt = isolation.worktree_path().to_path_buf();

    // Hold an exclusive worktree guard across cleanliness check, metadata pinning,
    // agent edits, sandboxed diff scanning, rollback, verification, and commit inspection.
    let guard = leases.try_acquire_exclusive(worktree_id, &canon_wt)?;

    // Capture and pin trusted `.git` metadata BEFORE invoking the agent.
    let trusted_git = capture_trusted_git_metadata(&canon_wt)?;

    // Reject dirty worktrees BEFORE invoking the agent so rollback (`git reset --hard`)
    // can never discard pre-existing human edits.
    let pre_status = run_git_pinned_checked(
        git_bin,
        &canon_wt,
        &trusted_git,
        &["status", "--porcelain", "--untracked-files=all"],
        cli_timeout,
        runner,
        cancel.clone(),
        "git status cleanliness check",
    )
    .await?;
    if !pre_status.stdout.is_empty() {
        return Err(AuthorError::DirtyWorktree { path: canon_wt });
    }

    // Fail closed if `git rev-parse` errors for any reason other than an unborn initial branch.
    let pre_head = git_head_sha_pinned(
        git_bin,
        &canon_wt,
        &trusted_git,
        None,
        cli_timeout,
        runner,
        cancel,
    )
    .await?;

    Ok(PreparedAuthorWorktree {
        _guard: guard,
        canon_wt,
        trusted_git,
        pre_head,
    })
}

/// Runs the complete local author iteration loop strictly inside the detached worktree:
/// 1. Validates worktree containment, acquires an exclusive worktree guard, pins trusted
///    pre-agent git metadata, and rejects dirty worktrees before invoking the agent.
/// 2. Drives `client` (`AcpClient`) with `guard` enforcing Gate 1 & Gate 2 permissions.
/// 3. Immediately verifies/restores `<worktree>/.git` and runs ALL post-agent read-only
///    git inspection commands sandboxed with pinned `--git-dir`/`--work-tree` and hardened
///    `-c` overrides (never reading attacker-controlled `.git`).
/// 4. Fails closed if `.git` was tampered with, any forbidden action was attempted, any
///    agent-written `Signed-off-by:`/`Tested-by:` is detected, ACP errors, or cancellation
///    occurs — unconditionally rolling back to `pre_head` + `git clean -fd`.
/// 5. Executes the configured `VerifyHook` inside `coranto-sandbox`.
/// 6. Computes the version bump and changelog without ever pushing or sending.
pub async fn run_author_iteration(
    input: &AuthorIterationInput,
    client: &mut AcpClient,
    guard: &AuthorPermissionGuard,
    leases: &ActiveWorktreeLeases,
    runner: &CliRunner,
    cancel: CancellationToken,
) -> Result<AuthorIterationOutput, AuthorError> {
    let prepared = prepare_author_worktree(
        &input.worktree_id,
        &input.worktree_root,
        &input.worktree_path,
        &input.git_bin,
        input.cli_timeout,
        leases,
        runner,
        cancel.clone(),
    )
    .await?;
    run_author_iteration_with_prepared(prepared, input, client, guard, runner, cancel).await
}

/// Variant of [`run_author_iteration`] consuming a [`PreparedAuthorWorktree`]
/// validated and locked before spawning the external ACP client.
pub async fn run_author_iteration_with_prepared(
    prepared: PreparedAuthorWorktree,
    input: &AuthorIterationInput,
    client: &mut AcpClient,
    guard: &AuthorPermissionGuard,
    runner: &CliRunner,
    cancel: CancellationToken,
) -> Result<AuthorIterationOutput, AuthorError> {
    let PreparedAuthorWorktree {
        _guard: _exclusive_guard,
        canon_wt,
        trusted_git,
        pre_head,
    } = prepared;

    if canon_wt != guard.worktree_root() {
        return Err(AuthorError::InvalidWorktree {
            path: canon_wt,
            reason: "AuthorPermissionGuard worktree root does not match target worktree".to_owned(),
        });
    }
    if cancel.is_cancelled() {
        return Err(AuthorError::Cancelled);
    }

    let cleanup_timeout = input.cli_timeout.min(ROLLBACK_TIMEOUT);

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

    if let Err(err) = client
        .initialize("coranto-author", env!("CARGO_PKG_VERSION"))
        .await
    {
        client.shutdown().await;
        if let Some(t) = event_task {
            let _ = t.await;
        }
        rollback_with_fallback_post_head(
            &input.git_bin,
            &canon_wt,
            &trusted_git,
            pre_head.as_deref(),
            cleanup_timeout,
            runner,
        )
        .await;
        return Err(err.into());
    }
    let session = match client
        .session_new(SessionNewParams {
            cwd: canon_wt.display().to_string(),
            mcp_servers: Vec::new(),
            model: None,
        })
        .await
    {
        Ok(session) => session,
        Err(err) => {
            client.shutdown().await;
            if let Some(t) = event_task {
                let _ = t.await;
            }
            rollback_with_fallback_post_head(
                &input.git_bin,
                &canon_wt,
                &trusted_git,
                pre_head.as_deref(),
                cleanup_timeout,
                runner,
            )
            .await;
            return Err(err.into());
        }
    };

    let prompt_res = tokio::select! {
        res = client.session_prompt(SessionPromptParams::text(&session.session_id, prompt_text)) => res,
        _ = cancel.cancelled() => {
            let _ = client.session_cancel(&session.session_id).await;
            client.shutdown().await;
            if let Some(t) = event_task {
                let _ = t.await;
            }
            rollback_with_fallback_post_head(
                &input.git_bin,
                &canon_wt,
                &trusted_git,
                pre_head.as_deref(),
                cleanup_timeout,
                runner,
            )
            .await;
            return Err(AuthorError::Cancelled);
        }
    };

    client.shutdown().await;
    let (agent_summary, event_denials) = match event_task {
        Some(task) => task.await.unwrap_or_default(),
        None => (String::new(), Vec::new()),
    };

    // Layer 1: Immediately verify/restore `<worktree>/.git` BEFORE any post-agent git command!
    let tamper_reason = match verify_or_restore_git_metadata(&canon_wt, &trusted_git) {
        Ok(reason) => reason,
        Err(err) => {
            rollback_with_fallback_post_head(
                &input.git_bin,
                &canon_wt,
                &trusted_git,
                pre_head.as_deref(),
                cleanup_timeout,
                runner,
            )
            .await;
            return Err(err);
        }
    };

    let mut rejected_actions = guard.rejected_actions();
    for d in event_denials {
        if !rejected_actions.contains(&d) {
            rejected_actions.push(d);
        }
    }
    if let Some(reason) = tamper_reason {
        rejected_actions.push(reason);
    }

    // Layer 2: Run ALL post-agent read-only git inspection sandboxed with pinned trusted gitdir.
    let sandbox_ctx = SandboxedGitContext {
        sandbox_config: &input.sandbox,
        worktree_root: &input.worktree_root,
        worktree_path: &canon_wt,
        trusted: &trusted_git,
    };

    let post_head = match git_head_sha_pinned(
        &input.git_bin,
        &canon_wt,
        &trusted_git,
        Some(&sandbox_ctx),
        input.cli_timeout,
        runner,
        cancel.clone(),
    )
    .await
    {
        Ok(head) => head,
        Err(err) => {
            rollback_with_fallback_post_head(
                &input.git_bin,
                &canon_wt,
                &trusted_git,
                pre_head.as_deref(),
                cleanup_timeout,
                runner,
            )
            .await;
            return Err(err);
        }
    };

    if !rejected_actions.is_empty() {
        rollback_worktree_to_pre_head(
            &input.git_bin,
            &canon_wt,
            &trusted_git,
            pre_head.as_deref(),
            post_head.as_deref(),
            cleanup_timeout,
            runner,
        )
        .await;
        return Err(AuthorError::GateBlocked {
            reasons: rejected_actions,
        });
    }

    if let Err(err) = prompt_res {
        rollback_worktree_to_pre_head(
            &input.git_bin,
            &canon_wt,
            &trusted_git,
            pre_head.as_deref(),
            post_head.as_deref(),
            cleanup_timeout,
            runner,
        )
        .await;
        return Err(err.into());
    }

    // Gate 2: fail closed on forbidden trailers in summary, diff, new commits (including
    // initial commit when pre_head == None), and ALL untracked files.
    let scan_res = async {
        scan_text_for_forbidden_trailers(&agent_summary, "agent summary")?;
        scan_worktree_for_forbidden_trailers(
            &input.git_bin,
            &sandbox_ctx,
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
        // Prevent laundering: roll back any commit, staged index entry, or worktree
        // edit created during this rejected run.
        rollback_worktree_to_pre_head(
            &input.git_bin,
            &canon_wt,
            &trusted_git,
            pre_head.as_deref(),
            post_head.as_deref(),
            cleanup_timeout,
            runner,
        )
        .await;
        return Err(err);
    }

    let verification = match run_verify_hook(
        &input.verify_hook,
        &input.worktree_id,
        &_exclusive_guard,
        &input.sandbox,
        &input.worktree_root,
        &canon_wt,
        &input.git_bin,
        input.cli_timeout,
        runner,
        cancel.clone(),
    )
    .await
    {
        Ok(v) => v,
        Err(err) => {
            rollback_worktree_to_pre_head(
                &input.git_bin,
                &canon_wt,
                &trusted_git,
                pre_head.as_deref(),
                post_head.as_deref(),
                cleanup_timeout,
                runner,
            )
            .await;
            return Err(err);
        }
    };

    // Reapply `.git` integrity check and Gate 2 forbidden-trailer scan after the
    // verification hook runs, because the hook executes with in-worktree write access.
    let mut post_head = post_head;
    if verification.is_some() {
        let post_hook_tamper = match verify_or_restore_git_metadata(&canon_wt, &trusted_git) {
            Ok(reason) => reason,
            Err(err) => {
                rollback_with_fallback_post_head(
                    &input.git_bin,
                    &canon_wt,
                    &trusted_git,
                    pre_head.as_deref(),
                    cleanup_timeout,
                    runner,
                )
                .await;
                return Err(err);
            }
        };
        post_head = match git_head_sha_pinned(
            &input.git_bin,
            &canon_wt,
            &trusted_git,
            Some(&sandbox_ctx),
            input.cli_timeout,
            runner,
            cancel.clone(),
        )
        .await
        {
            Ok(head) => head,
            Err(err) => {
                rollback_with_fallback_post_head(
                    &input.git_bin,
                    &canon_wt,
                    &trusted_git,
                    pre_head.as_deref(),
                    cleanup_timeout,
                    runner,
                )
                .await;
                return Err(err);
            }
        };

        if let Some(reason) = post_hook_tamper {
            rollback_worktree_to_pre_head(
                &input.git_bin,
                &canon_wt,
                &trusted_git,
                pre_head.as_deref(),
                post_head.as_deref(),
                cleanup_timeout,
                runner,
            )
            .await;
            return Err(AuthorError::GateBlocked {
                reasons: vec![reason],
            });
        }

        if let Err(err) = scan_worktree_for_forbidden_trailers(
            &input.git_bin,
            &sandbox_ctx,
            pre_head.as_deref(),
            post_head.as_deref(),
            input.cli_timeout,
            runner,
            cancel.clone(),
        )
        .await
        {
            rollback_worktree_to_pre_head(
                &input.git_bin,
                &canon_wt,
                &trusted_git,
                pre_head.as_deref(),
                post_head.as_deref(),
                cleanup_timeout,
                runner,
            )
            .await;
            return Err(AuthorError::GateBlocked {
                reasons: vec![format!("post-hook guardrail violation: {err}")],
            });
        }
    }

    let modified_files = match collect_modified_files(
        &input.git_bin,
        &sandbox_ctx,
        pre_head.as_deref(),
        post_head.as_deref(),
        input.cli_timeout,
        runner,
        cancel,
    )
    .await
    {
        Ok(files) => files,
        Err(err) => {
            rollback_worktree_to_pre_head(
                &input.git_bin,
                &canon_wt,
                &trusted_git,
                pre_head.as_deref(),
                post_head.as_deref(),
                cleanup_timeout,
                runner,
            )
            .await;
            return Err(err);
        }
    };

    let head_changed = match (pre_head.as_deref(), post_head.as_deref()) {
        (Some(pre), Some(post)) => pre != post,
        (None, Some(_)) => true,
        _ => false,
    };
    let new_head_sha = if head_changed || input.protocol == ProtocolKind::GithubPr {
        post_head.clone()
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
    if let Err(err) = scan_text_for_forbidden_trailers(&changelog_text, "generated changelog") {
        rollback_worktree_to_pre_head(
            &input.git_bin,
            &canon_wt,
            &trusted_git,
            pre_head.as_deref(),
            post_head.as_deref(),
            cleanup_timeout,
            runner,
        )
        .await;
        return Err(err);
    }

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

struct SandboxedGitContext<'a> {
    sandbox_config: &'a SandboxConfig,
    worktree_root: &'a Path,
    worktree_path: &'a Path,
    trusted: &'a TrustedGitMetadata,
}

fn build_pinned_git_spec(
    git_bin: &Path,
    worktree_path: &Path,
    trusted: &TrustedGitMetadata,
    args: &[&str],
    timeout: Duration,
) -> CliSpec {
    let mut spec = build_sanitized_cli_spec(git_bin, worktree_path, timeout);
    spec = spec
        .arg(format!("--git-dir={}", trusted.gitdir.display()))
        .arg(format!("--work-tree={}", worktree_path.display()))
        .args(HARDENED_GIT_CONFIG_FLAGS)
        .args(args);
    spec
}

fn allocate_private_temp_dir(prefix: &str) -> Result<tempfile::TempDir, AuthorError> {
    let temp_dir = tempfile::Builder::new()
        .prefix(prefix)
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
    Ok(temp_dir)
}

#[allow(clippy::too_many_arguments)]
async fn run_git_pinned_checked(
    git_bin: &Path,
    worktree_path: &Path,
    trusted: &TrustedGitMetadata,
    args: &[&str],
    timeout: Duration,
    runner: &CliRunner,
    cancel: CancellationToken,
    context: &str,
) -> Result<coranto_cli::CliOutput, AuthorError> {
    let spec = build_pinned_git_spec(git_bin, worktree_path, trusted, args, timeout);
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

#[allow(clippy::too_many_arguments)]
async fn run_git_sandboxed(
    git_bin: &Path,
    ctx: &SandboxedGitContext<'_>,
    args: &[&str],
    timeout: Duration,
    runner: &CliRunner,
    cancel: CancellationToken,
) -> Result<coranto_cli::CliOutput, AuthorError> {
    let inner_spec = build_pinned_git_spec(git_bin, ctx.worktree_path, ctx.trusted, args, timeout);
    let temp_dir = allocate_private_temp_dir("coranto-author-git-")?;
    let mut builder = SandboxSpec::new(
        ctx.sandbox_config.clone(),
        ctx.worktree_root,
        ctx.worktree_path,
    )
    .temp_dir(temp_dir.path())
    .cwd(ctx.worktree_path);
    for ro in ctx.trusted.ro_binds() {
        builder = builder.ro_bind(ro);
    }
    let prepared =
        builder
            .wrap_cli_spec(&inner_spec)
            .map_err(|err| AuthorError::SandboxUnavailable {
                reason: err.to_string(),
            })?;
    let out = match runner.run_with_cancel(&prepared.cli_spec, cancel).await {
        Ok(out) => out,
        Err(CliError::Cancelled { .. }) => return Err(AuthorError::Cancelled),
        Err(err) => return Err(AuthorError::Cli(err)),
    };
    drop(prepared);
    drop(temp_dir);
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
async fn run_git_sandboxed_checked(
    git_bin: &Path,
    ctx: &SandboxedGitContext<'_>,
    args: &[&str],
    timeout: Duration,
    runner: &CliRunner,
    cancel: CancellationToken,
    context: &str,
) -> Result<coranto_cli::CliOutput, AuthorError> {
    let out = run_git_sandboxed(git_bin, ctx, args, timeout, runner, cancel).await?;
    if !out.success() {
        return Err(AuthorError::GitFailed(format!(
            "{context} failed (exit {:?}): {}",
            out.exit_code,
            out.stderr_lossy().trim()
        )));
    }
    Ok(out)
}

async fn rollback_with_fallback_post_head(
    git_bin: &Path,
    worktree_path: &Path,
    trusted: &TrustedGitMetadata,
    pre_head: Option<&str>,
    timeout: Duration,
    runner: &CliRunner,
) {
    // Re-restore `.git` gitfile before inspecting HEAD or resetting so a tampered
    // `.git` cannot hijack cleanup.
    if let Err(err) = verify_or_restore_git_metadata(worktree_path, trusted) {
        tracing::error!(
            component = "author",
            worktree = %worktree_path.display(),
            target_head = pre_head.unwrap_or("unborn"),
            error = %redact_string_secrets(&err.to_string()),
            "failed to restore `.git` before rollback"
        );
    }
    let post_head = if pre_head.is_none() {
        git_head_sha_pinned(
            git_bin,
            worktree_path,
            trusted,
            None,
            timeout,
            runner,
            CancellationToken::new(),
        )
        .await
        .ok()
        .flatten()
    } else {
        None
    };
    rollback_worktree_to_pre_head(
        git_bin,
        worktree_path,
        trusted,
        pre_head,
        post_head.as_deref(),
        timeout,
        runner,
    )
    .await;
}

async fn rollback_worktree_to_pre_head(
    git_bin: &Path,
    worktree_path: &Path,
    trusted: &TrustedGitMetadata,
    pre_head: Option<&str>,
    post_head: Option<&str>,
    timeout: Duration,
    runner: &CliRunner,
) {
    // Re-restore `.git` gitfile before running rollback git commands.
    if let Err(err) = verify_or_restore_git_metadata(worktree_path, trusted) {
        tracing::error!(
            component = "author",
            worktree = %worktree_path.display(),
            target_head = pre_head.unwrap_or("unborn"),
            error = %redact_string_secrets(&err.to_string()),
            "failed to restore `.git` before rollback"
        );
    }
    let fresh = CancellationToken::new();
    match pre_head {
        Some(pre) => {
            // Reset unconditionally (even when `pre_head == post_head`) because the
            // pre-agent worktree was verified clean, so any tracked edits came from
            // this rejected iteration or its verification hook.
            let spec = build_pinned_git_spec(
                git_bin,
                worktree_path,
                trusted,
                &["reset", "--hard", pre],
                timeout,
            );
            match runner.run_with_cancel(&spec, fresh.clone()).await {
                Ok(out) if out.success() => {}
                Ok(out) => {
                    tracing::warn!(
                        component = "author",
                        worktree = %worktree_path.display(),
                        target_head = %pre,
                        exit_code = ?out.exit_code,
                        error = %redact_string_secrets(out.stderr_lossy().trim()),
                        "failed to reset worktree during rollback"
                    );
                }
                Err(err) => {
                    tracing::error!(
                        component = "author",
                        worktree = %worktree_path.display(),
                        target_head = %pre,
                        error = %redact_string_secrets(&err.to_string()),
                        "error resetting worktree during rollback"
                    );
                }
            }
        }
        None => {
            if let Some(post) = post_head {
                let spec = build_pinned_git_spec(
                    git_bin,
                    worktree_path,
                    trusted,
                    &["update-ref", "-d", "HEAD"],
                    timeout,
                );
                match runner.run_with_cancel(&spec, fresh.clone()).await {
                    Ok(out) if out.success() => {}
                    Ok(out) => {
                        tracing::warn!(
                            component = "author",
                            worktree = %worktree_path.display(),
                            target_head = %post,
                            exit_code = ?out.exit_code,
                            error = %redact_string_secrets(out.stderr_lossy().trim()),
                            "failed to delete unborn HEAD commit during rollback"
                        );
                    }
                    Err(err) => {
                        tracing::error!(
                            component = "author",
                            worktree = %worktree_path.display(),
                            target_head = %post,
                            error = %redact_string_secrets(&err.to_string()),
                            "error deleting unborn HEAD commit during rollback"
                        );
                    }
                }
            }
        }
    }

    // Also remove untracked files/directories created during the rejected iteration/hook.
    let clean_spec =
        build_pinned_git_spec(git_bin, worktree_path, trusted, &["clean", "-fd"], timeout);
    match runner.run_with_cancel(&clean_spec, fresh).await {
        Ok(out) if out.success() => {}
        Ok(out) => {
            tracing::warn!(
                component = "author",
                worktree = %worktree_path.display(),
                target_head = pre_head.unwrap_or("unborn"),
                exit_code = ?out.exit_code,
                error = %redact_string_secrets(out.stderr_lossy().trim()),
                "failed to clean untracked files during rollback"
            );
        }
        Err(err) => {
            tracing::error!(
                component = "author",
                worktree = %worktree_path.display(),
                target_head = pre_head.unwrap_or("unborn"),
                error = %redact_string_secrets(&err.to_string()),
                "error cleaning untracked files during rollback"
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_verify_hook(
    hook: &VerifyHook,
    worktree_id: &str,
    exclusive_guard: &ExclusiveWorktreeGuard,
    sandbox_config: &SandboxConfig,
    worktree_root: &Path,
    worktree_path: &Path,
    git_bin: &Path,
    git_timeout: Duration,
    runner: &CliRunner,
    cancel: CancellationToken,
) -> Result<Option<AuthorVerificationOutcomeDto>, AuthorError> {
    match hook {
        VerifyHook::None => Ok(None),
        VerifyHook::Command {
            program,
            args,
            label,
            timeout,
        } => {
            let mut inner_spec = build_sanitized_cli_spec(program, worktree_path, *timeout);
            inner_spec = inner_spec.args(args.iter().map(String::as_str));

            let temp_dir = allocate_private_temp_dir("coranto-author-verify-")?;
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
                    redact_string_secrets(first_err.trim())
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
        VerifyHook::Recipe { label, steps } => {
            let fp = compute_worktree_fingerprint_sandboxed(
                runner,
                git_bin,
                worktree_root,
                worktree_path,
                sandbox_config,
                git_timeout,
                cancel.child_token(),
            )
            .await
            .map_err(|err| AuthorError::GitFailed(err.to_string()))?;

            let params = RunRecipeParams {
                run_id: format!("author-verify-{worktree_id}"),
                worktree_id: worktree_id.to_owned(),
                wt_root: worktree_root.to_path_buf(),
                worktree_path: worktree_path.to_path_buf(),
                sandbox: sandbox_config.clone(),
                git_bin: git_bin.to_path_buf(),
                git_timeout,
                initial_head_sha: fp.head_sha,
                initial_tree_digest: fp.tree_digest,
                steps: steps.clone(),
            };

            let step_results = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(
                u32,
                String,
                VerificationStepStatus,
                Option<i32>,
                String,
                String,
            )>::new()));
            let step_results_cb = std::sync::Arc::clone(&step_results);
            let outcome = execute_recipe_steps_with_exclusive_guard(
                runner,
                exclusive_guard,
                &params,
                cancel.clone(),
                move |event| {
                    if let BuildExecutionEvent::StepFinished {
                        step_index,
                        step_id,
                        status,
                        exit_code,
                        stdout,
                        stderr,
                        ..
                    } = event
                    {
                        step_results_cb
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .push((step_index, step_id, status, exit_code, stdout, stderr));
                    }
                },
            )
            .await
            .map_err(|err| AuthorError::InvalidConfig(err.to_string()))?;

            if outcome.status == VerificationRunStatus::Cancelled && cancel.is_cancelled() {
                return Err(AuthorError::Cancelled);
            }

            let mut recorded = step_results.lock().unwrap_or_else(|p| p.into_inner());
            recorded.sort_by_key(|(idx, _, _, _, _, _)| *idx);

            let mut hasher = Sha256::new();
            hasher.update(format!("status={}\n", outcome.status).as_bytes());
            let mut last_exit_code = None;
            let mut failing_exit_code = None;
            for (_idx, step_id, status, exit_code, stdout, stderr) in recorded.iter() {
                hasher.update(
                    format!("step={step_id};status={status};exit={exit_code:?}\n").as_bytes(),
                );
                hasher.update(b"---stdout---\n");
                hasher.update(stdout.as_bytes());
                hasher.update(b"---stderr---\n");
                hasher.update(stderr.as_bytes());
                if exit_code.is_some() {
                    last_exit_code = *exit_code;
                }
                if failing_exit_code.is_none()
                    && matches!(
                        status,
                        VerificationStepStatus::Failed | VerificationStepStatus::Error
                    )
                {
                    failing_exit_code = *exit_code;
                }
            }
            let digest_sha256 = hex::encode(hasher.finalize());
            let passed = outcome.status == VerificationRunStatus::Passed;
            let summary = redact_string_secrets(&format!("{label}: {}", outcome.summary_text));

            Ok(Some(AuthorVerificationOutcomeDto {
                passed,
                exit_code: if passed {
                    last_exit_code.or(Some(0))
                } else {
                    failing_exit_code.or(last_exit_code)
                },
                command_label: label.clone(),
                digest_sha256,
                summary,
                provenance: TrailerProvenance::LocalDaemonVerified,
            }))
        }
    }
}

/// Resolves `HEAD^{commit}`, returning `Ok(None)` ONLY when the repository genuinely
/// has no commits yet (unborn branch) and failing closed on any other git error.
async fn git_head_sha_pinned(
    git_bin: &Path,
    worktree_path: &Path,
    trusted: &TrustedGitMetadata,
    sandbox_ctx: Option<&SandboxedGitContext<'_>>,
    timeout: Duration,
    runner: &CliRunner,
    cancel: CancellationToken,
) -> Result<Option<String>, AuthorError> {
    let args = ["rev-parse", "--verify", "HEAD^{commit}"];
    let out = match sandbox_ctx {
        Some(ctx) => run_git_sandboxed(git_bin, ctx, &args, timeout, runner, cancel).await?,
        None => {
            let spec = build_pinned_git_spec(git_bin, worktree_path, trusted, &args, timeout);
            match runner.run_with_cancel(&spec, cancel).await {
                Ok(out) => out,
                Err(CliError::Cancelled { .. }) => return Err(AuthorError::Cancelled),
                Err(err) => return Err(AuthorError::Cli(err)),
            }
        }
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
        let chunk = String::from_utf8_lossy(&buf);
        scan_text_for_forbidden_trailers(&chunk, label)?;
    }
    Ok(())
}

async fn scan_worktree_for_forbidden_trailers(
    git_bin: &Path,
    ctx: &SandboxedGitContext<'_>,
    pre_head: Option<&str>,
    post_head: Option<&str>,
    timeout: Duration,
    runner: &CliRunner,
    cancel: CancellationToken,
) -> Result<(), AuthorError> {
    if post_head.is_some() {
        // Scan index vs HEAD independently so a staged forbidden trailer cannot
        // hide behind a restored working-tree file (where `git diff HEAD` is empty).
        let cached_head_out = run_git_sandboxed_checked(
            git_bin,
            ctx,
            &[
                "diff",
                "--cached",
                "--text",
                "--no-ext-diff",
                "--no-color",
                "HEAD",
            ],
            timeout,
            runner,
            cancel.clone(),
            "git diff --cached HEAD",
        )
        .await?;
        scan_diff_for_forbidden_trailers(&cached_head_out.stdout_lossy())?;

        // Scan working tree vs index so unstaged trailers cannot hide when the
        // index differs from HEAD.
        let unstaged_out = run_git_sandboxed_checked(
            git_bin,
            ctx,
            &["diff", "--text", "--no-ext-diff", "--no-color"],
            timeout,
            runner,
            cancel.clone(),
            "git diff unstaged",
        )
        .await?;
        scan_diff_for_forbidden_trailers(&unstaged_out.stdout_lossy())?;

        // Belt-and-suspenders: scan working tree vs HEAD as well.
        let diff_out = run_git_sandboxed_checked(
            git_bin,
            ctx,
            &["diff", "--text", "--no-ext-diff", "--no-color", "HEAD"],
            timeout,
            runner,
            cancel.clone(),
            "git diff HEAD",
        )
        .await?;
        scan_diff_for_forbidden_trailers(&diff_out.stdout_lossy())?;
    } else {
        let cached_out = run_git_sandboxed_checked(
            git_bin,
            ctx,
            &["diff", "--text", "--no-ext-diff", "--no-color", "--cached"],
            timeout,
            runner,
            cancel.clone(),
            "git diff --cached",
        )
        .await?;
        scan_diff_for_forbidden_trailers(&cached_out.stdout_lossy())?;

        let unstaged_out = run_git_sandboxed_checked(
            git_bin,
            ctx,
            &["diff", "--text", "--no-ext-diff", "--no-color"],
            timeout,
            runner,
            cancel.clone(),
            "git diff unstaged",
        )
        .await?;
        scan_diff_for_forbidden_trailers(&unstaged_out.stdout_lossy())?;
    }

    match (pre_head, post_head) {
        (Some(pre), Some(post)) if pre != post => {
            let range = format!("{pre}..{post}");
            let log_out = run_git_sandboxed_checked(
                git_bin,
                ctx,
                &["log", "--format=%B", &range],
                timeout,
                runner,
                cancel.clone(),
                "git log",
            )
            .await?;
            scan_text_for_forbidden_trailers(&log_out.stdout_lossy(), "new commit message")?;

            let commit_diff_out = run_git_sandboxed_checked(
                git_bin,
                ctx,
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
            let log_out = run_git_sandboxed_checked(
                git_bin,
                ctx,
                &["log", "--format=%B", post],
                timeout,
                runner,
                cancel.clone(),
                "git log initial commit",
            )
            .await?;
            scan_text_for_forbidden_trailers(&log_out.stdout_lossy(), "initial commit message")?;

            let tree_diff_out = run_git_sandboxed_checked(
                git_bin,
                ctx,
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

    let status_out = run_git_sandboxed_checked(
        git_bin,
        ctx,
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
        let full = ctx.worktree_path.join(&rel);
        let meta = std::fs::symlink_metadata(&full)?;
        if meta.file_type().is_symlink() {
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
    ctx: &SandboxedGitContext<'_>,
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
            let out = run_git_sandboxed_checked(
                git_bin,
                ctx,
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
            let out = run_git_sandboxed_checked(
                git_bin,
                ctx,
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

    let status_out = run_git_sandboxed_checked(
        git_bin,
        ctx,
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
