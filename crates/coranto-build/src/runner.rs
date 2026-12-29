use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use coranto_cli::{CliError, CliRunner, CliSpec, CliStream, LogCallback};
use coranto_core::{
    is_credential_env_key, BuildLogStream, BuildRecipeStepDto, VerificationRunStatus,
    VerificationStepStatus,
};
use coranto_sandbox::{SandboxConfig, SandboxSpec};
use coranto_worktree::{normalize_lease_path, ActiveWorktreeLeases};
use tokio_util::sync::CancellationToken;

use crate::digest::{compute_worktree_fingerprint, strip_credentials};
use crate::error::BuildError;

/// Maximum per-stream output bytes retained in SQLite per step.
pub const MAX_CAPTURED_LOG_BYTES: usize = 512 * 1024;

/// Maximum timeout allowed for a single recipe step (2 hours).
pub const MAX_STEP_TIMEOUT_SECS: u64 = 7200;

/// Maximum number of steps permitted in a single build recipe.
pub const MAX_RECIPE_STEPS: usize = 32;

const LIVE_TRUNCATION_NOTICE: &str = "\n...[live log truncated]...\n";

#[derive(Debug)]
struct ActiveBuildEntry {
    repo_id: String,
    worktree_path: PathBuf,
    cancel: CancellationToken,
}

/// Registry tracking active build runs, cancellation tokens, repo ownership,
/// and per-worktree exclusivity.
#[derive(Debug, Clone, Default)]
pub struct ActiveBuildRegistry {
    entries: Arc<Mutex<HashMap<String, ActiveBuildEntry>>>,
}

impl ActiveBuildRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers an active build run if no other build is currently executing
    /// on the same normalized `worktree_path`.
    pub fn try_register(
        &self,
        run_id: &str,
        repo_id: &str,
        worktree_path: &Path,
        token: CancellationToken,
    ) -> bool {
        let norm = normalize_lease_path(worktree_path);
        let mut guard = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        if guard.values().any(|entry| {
            entry.worktree_path == norm
                || entry.worktree_path.starts_with(&norm)
                || norm.starts_with(&entry.worktree_path)
        }) {
            return false;
        }
        guard.insert(
            run_id.to_owned(),
            ActiveBuildEntry {
                repo_id: repo_id.to_owned(),
                worktree_path: norm,
                cancel: token,
            },
        );
        true
    }

    pub fn has_active_for_repo(&self, repo_id: &str) -> bool {
        let guard = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        guard.values().any(|entry| entry.repo_id == repo_id)
    }

    pub fn cancel(&self, run_id: &str) -> bool {
        let guard = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(entry) = guard.get(run_id) {
            entry.cancel.cancel();
            true
        } else {
            false
        }
    }

    pub fn unregister(&self, run_id: &str) {
        let mut guard = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        guard.remove(run_id);
    }
}

/// Validates a recipe name before persistence.
pub fn validate_recipe_name(name: &str) -> Result<String, BuildError> {
    if name.contains('\0') {
        return Err(BuildError::InvalidRecipe(
            "recipe name must not contain NUL bytes".to_owned(),
        ));
    }
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(BuildError::InvalidRecipe(
            "recipe name must not be empty".to_owned(),
        ));
    }
    Ok(trimmed.to_owned())
}

/// Validates a recipe's ordered steps before persistence or execution.
pub fn validate_recipe_steps(steps: &[BuildRecipeStepDto]) -> Result<(), BuildError> {
    if steps.is_empty() {
        return Err(BuildError::InvalidRecipe(
            "recipe must define at least one step".to_owned(),
        ));
    }
    if steps.len() > MAX_RECIPE_STEPS {
        return Err(BuildError::InvalidRecipe(format!(
            "recipe exceeds maximum of {MAX_RECIPE_STEPS} steps"
        )));
    }
    let mut seen_ids = HashSet::with_capacity(steps.len());
    for (idx, step) in steps.iter().enumerate() {
        if step.id.contains('\0') || step.id.trim().is_empty() {
            return Err(BuildError::InvalidRecipe(format!(
                "step {idx} has an invalid or empty id"
            )));
        }
        if !seen_ids.insert(step.id.as_str()) {
            return Err(BuildError::InvalidRecipe(format!(
                "duplicate step id `{}`",
                step.id
            )));
        }
        if step.name.contains('\0') || step.name.trim().is_empty() {
            return Err(BuildError::InvalidRecipe(format!(
                "step {idx} has an invalid or empty name"
            )));
        }
        if step.program.contains('\0') || step.program.trim().is_empty() {
            return Err(BuildError::InvalidRecipe(format!(
                "step {idx} has an invalid or empty program"
            )));
        }
        if step.args.iter().any(|arg| arg.contains('\0')) {
            return Err(BuildError::InvalidRecipe(format!(
                "step `{}` args must not contain NUL bytes",
                step.name
            )));
        }
        for (k, v) in &step.env {
            if k.is_empty() || k.contains('=') || k.contains('\0') {
                return Err(BuildError::InvalidRecipe(format!(
                    "step `{}` has invalid env key `{k}`",
                    step.name
                )));
            }
            if v.contains('\0') {
                return Err(BuildError::InvalidRecipe(format!(
                    "step `{}` env value for `{k}` must not contain NUL bytes",
                    step.name
                )));
            }
        }
        if step.timeout_secs == 0 || step.timeout_secs > MAX_STEP_TIMEOUT_SECS {
            return Err(BuildError::InvalidRecipe(format!(
                "step `{}` timeout_secs must be between 1 and {MAX_STEP_TIMEOUT_SECS}",
                step.name
            )));
        }
    }
    Ok(())
}

/// Incremental UTF-8 decoder buffering incomplete trailing multi-byte sequences
/// across chunk boundaries so characters split across `read()` calls decode cleanly.
#[derive(Debug, Default)]
pub struct StreamingUtf8Decoder {
    pending: Vec<u8>,
}

impl StreamingUtf8Decoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, input: &[u8]) -> String {
        if input.is_empty() {
            return String::new();
        }
        let mut combined;
        let slice: &[u8] = if self.pending.is_empty() {
            input
        } else {
            combined = Vec::with_capacity(self.pending.len() + input.len());
            combined.extend_from_slice(&self.pending);
            combined.extend_from_slice(input);
            self.pending.clear();
            &combined
        };

        let mut out = String::new();
        let mut remaining = slice;
        loop {
            match std::str::from_utf8(remaining) {
                Ok(valid) => {
                    out.push_str(valid);
                    break;
                }
                Err(err) => {
                    let valid_up_to = err.valid_up_to();
                    if let Ok(valid) = std::str::from_utf8(&remaining[..valid_up_to]) {
                        out.push_str(valid);
                    }
                    match err.error_len() {
                        Some(invalid_len) => {
                            out.push('\u{FFFD}');
                            remaining = &remaining[valid_up_to + invalid_len..];
                        }
                        None => {
                            self.pending.extend_from_slice(&remaining[valid_up_to..]);
                            break;
                        }
                    }
                }
            }
        }
        out
    }

    pub fn finish(&mut self) -> String {
        if self.pending.is_empty() {
            return String::new();
        }
        let leftover = std::mem::take(&mut self.pending);
        String::from_utf8_lossy(&leftover).into_owned()
    }
}

struct LiveStreamForwarder {
    decoder: StreamingUtf8Decoder,
    bytes_sent: usize,
    truncated_emitted: bool,
}

impl LiveStreamForwarder {
    fn new() -> Self {
        Self {
            decoder: StreamingUtf8Decoder::new(),
            bytes_sent: 0,
            truncated_emitted: false,
        }
    }

    fn push(&mut self, bytes: &[u8]) -> Option<String> {
        if self.truncated_emitted {
            return None;
        }
        if self.bytes_sent.saturating_add(bytes.len()) > MAX_CAPTURED_LOG_BYTES {
            let remaining = MAX_CAPTURED_LOG_BYTES.saturating_sub(self.bytes_sent);
            let mut text = if remaining > 0 {
                let mut combined =
                    Vec::with_capacity(self.decoder.pending.len().saturating_add(remaining));
                combined.extend_from_slice(&self.decoder.pending);
                combined.extend_from_slice(&bytes[..remaining]);
                self.decoder.pending.clear();
                let cut = utf8_safe_prefix_len(&combined);
                if cut > 0 {
                    self.decoder.push(&combined[..cut])
                } else {
                    String::new()
                }
            } else {
                String::new()
            };
            // Drop any trailing incomplete sequence at truncation instead of emitting U+FFFD.
            self.decoder.pending.clear();
            text.push_str(LIVE_TRUNCATION_NOTICE);
            self.bytes_sent = MAX_CAPTURED_LOG_BYTES;
            self.truncated_emitted = true;
            return Some(text);
        }
        self.bytes_sent += bytes.len();
        let text = self.decoder.push(bytes);
        if text.is_empty() {
            None
        } else {
            Some(text)
        }
    }

    fn finish(&mut self) -> Option<String> {
        if self.truncated_emitted {
            return None;
        }
        let tail = self.decoder.finish();
        if tail.is_empty() {
            None
        } else {
            Some(tail)
        }
    }
}

/// Structured lifecycle events emitted during a recipe execution.
#[derive(Debug, Clone)]
pub enum BuildExecutionEvent {
    StepStarted {
        step_index: u32,
        step_id: String,
        started_at: i64,
    },
    StepLog {
        step_index: u32,
        step_id: String,
        stream: BuildLogStream,
        chunk: String,
        timestamp: i64,
    },
    StepFinished {
        step_index: u32,
        step_id: String,
        status: VerificationStepStatus,
        exit_code: Option<i32>,
        duration_ms: u64,
        stdout: String,
        stderr: String,
        started_at: Option<i64>,
        completed_at: i64,
    },
}

/// Final outcome produced by [`execute_recipe_steps`].
///
/// Never overwrites the pre-run `initial_tree_digest`: if the post-run worktree
/// fingerprint differs from `(initial_head_sha, initial_tree_digest)` or cannot
/// be computed, `worktree_mutated_during_run` is set to `true` so `Tested-by:`
/// eligibility fails closed.
#[derive(Debug, Clone)]
pub struct BuildExecutionOutcome {
    pub status: VerificationRunStatus,
    pub post_tree_digest: Option<String>,
    pub worktree_mutated_during_run: bool,
    pub completed_at: i64,
    pub summary_text: String,
    pub failure_attribution: Option<String>,
}

/// Request describing a daemon-executed build recipe run.
#[derive(Debug, Clone)]
pub struct RunRecipeParams {
    pub run_id: String,
    pub worktree_id: String,
    pub wt_root: PathBuf,
    pub worktree_path: PathBuf,
    pub sandbox: SandboxConfig,
    pub git_bin: PathBuf,
    pub git_timeout: Duration,
    pub initial_head_sha: String,
    pub initial_tree_digest: String,
    pub steps: Vec<BuildRecipeStepDto>,
}

fn unix_secs_i64() -> i64 {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs();
    i64::try_from(secs).unwrap_or(i64::MAX)
}

fn format_captured_log(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn concise_error_tail(stdout: &str, stderr: &str) -> String {
    let source = if !stderr.trim().is_empty() {
        stderr
    } else {
        stdout
    };
    let tail_lines: Vec<&str> = source
        .lines()
        .rev()
        .filter(|line| !line.trim().is_empty())
        .take(3)
        .collect();
    tail_lines.into_iter().rev().collect::<Vec<_>>().join(" | ")
}

/// Executes every recipe step sequentially inside the isolated worktree while
/// holding an active [`ActiveWorktreeLeases`] lease.
///
/// Never evaluates shell strings: every step is invoked via explicit argv using
/// the shared [`CliRunner`] with credential env stripping, bounded log capture,
/// per-step timeout, cancellation, and process-group cleanup.
pub async fn execute_recipe_steps<F>(
    runner: &CliRunner,
    leases: &ActiveWorktreeLeases,
    params: &RunRecipeParams,
    cancel: CancellationToken,
    on_event: F,
) -> Result<BuildExecutionOutcome, BuildError>
where
    F: Fn(BuildExecutionEvent) + Send + Sync + 'static,
{
    validate_recipe_steps(&params.steps)?;

    // Acquire an active lease for the entire run so concurrent worktree deletion
    // fails with `409 Conflict` while a build is executing.
    let _lease = leases.acquire(&params.worktree_id, &params.worktree_path)?;

    // Probe sandbox availability once per recipe on a blocking worker thread
    // (using the cached probe result) so multi-step builds never stall Tokio
    // workers or spawn redundant `bwrap`/Landlock probe subprocesses.
    let probe_cfg = params.sandbox.clone();
    let sandbox_probe =
        tokio::task::spawn_blocking(move || coranto_sandbox::probe_sandbox_cached(&probe_cfg))
            .await
            .ok();

    let callback = Arc::new(on_event);
    let total = params.steps.len();
    let mut passed_count = 0usize;
    let mut failed_step_desc: Option<String> = None;
    let mut saw_error = false;
    let mut saw_failure = false;
    let mut cancelled = false;
    let mut aborted_early = false;

    for (idx, step) in params.steps.iter().enumerate() {
        let step_index = u32::try_from(idx).unwrap_or(u32::MAX);
        if aborted_early {
            let now = unix_secs_i64();
            callback(BuildExecutionEvent::StepFinished {
                step_index,
                step_id: step.id.clone(),
                status: if cancelled {
                    VerificationStepStatus::Cancelled
                } else {
                    VerificationStepStatus::Skipped
                },
                exit_code: None,
                duration_ms: 0,
                stdout: String::new(),
                stderr: String::new(),
                started_at: None,
                completed_at: now,
            });
            continue;
        }

        if cancel.is_cancelled() {
            cancelled = true;
            aborted_early = true;
            let now = unix_secs_i64();
            callback(BuildExecutionEvent::StepFinished {
                step_index,
                step_id: step.id.clone(),
                status: VerificationStepStatus::Cancelled,
                exit_code: None,
                duration_ms: 0,
                stdout: String::new(),
                stderr: String::new(),
                started_at: None,
                completed_at: now,
            });
            continue;
        }

        let started_at = unix_secs_i64();
        let started_instant = std::time::Instant::now();
        callback(BuildExecutionEvent::StepStarted {
            step_index,
            step_id: step.id.clone(),
            started_at,
        });

        let inner_spec = build_step_spec(&params.worktree_path, step);
        // Wrap EVERY recipe step with `coranto-sandbox` (fail-closed: never fall
        // back to unsandboxed execution when Linux write confinement is unavailable).
        let mut spec = SandboxSpec::new(
            params.sandbox.clone(),
            &params.wt_root,
            &params.worktree_path,
        );
        if let Some(ref probe) = sandbox_probe {
            spec = spec.with_probe(probe.clone());
        }
        let prepared = match spec.wrap_cli_spec(&inner_spec) {
            Ok(mut p) => {
                // `SandboxSpec::wrap_cli_spec` preserves timeout/kill_grace; keep
                // bounded per-stream output capture enforced on the wrapped spec.
                p.cli_spec.max_output_bytes = inner_spec.max_output_bytes;
                p
            }
            Err(sandbox_err) => {
                let completed_at = unix_secs_i64();
                let duration_ms =
                    u64::try_from(started_instant.elapsed().as_millis()).unwrap_or(u64::MAX);
                saw_error = true;
                let msg = format!("sandbox confinement failed: {sandbox_err}");
                if failed_step_desc.is_none() {
                    failed_step_desc = Some(format!("step '{}' error: {msg}", step.name));
                }
                callback(BuildExecutionEvent::StepFinished {
                    step_index,
                    step_id: step.id.clone(),
                    status: VerificationStepStatus::Error,
                    exit_code: None,
                    duration_ms,
                    stdout: String::new(),
                    stderr: msg,
                    started_at: Some(started_at),
                    completed_at,
                });
                if !step.continue_on_error {
                    aborted_early = true;
                }
                continue;
            }
        };

        let cb_log = Arc::clone(&callback);
        let step_id_for_log = step.id.clone();
        let forwarders = Arc::new(Mutex::new((
            LiveStreamForwarder::new(),
            LiveStreamForwarder::new(),
        )));
        let forwarders_cb = Arc::clone(&forwarders);
        let log_cb: LogCallback = Arc::new(move |stream, bytes| {
            let mapped = match stream {
                CliStream::Stdout => BuildLogStream::Stdout,
                CliStream::Stderr => BuildLogStream::Stderr,
            };
            let chunk_opt = {
                let mut guard = forwarders_cb.lock().unwrap_or_else(|p| p.into_inner());
                match stream {
                    CliStream::Stdout => guard.0.push(bytes),
                    CliStream::Stderr => guard.1.push(bytes),
                }
            };
            if let Some(chunk) = chunk_opt {
                cb_log(BuildExecutionEvent::StepLog {
                    step_index,
                    step_id: step_id_for_log.clone(),
                    stream: mapped,
                    chunk,
                    timestamp: unix_secs_i64(),
                });
            }
        });

        let step_result = runner
            .run_with_cancel_streaming(&prepared.cli_spec, cancel.child_token(), Some(log_cb))
            .await;
        // Keep `prepared` (private temp_dir + bwrap ro mask file) alive for the
        // entire subprocess execution and clean it up immediately after exit.
        drop(prepared);

        // Flush any trailing buffered multi-byte UTF-8 fragments.
        {
            let (out_tail, err_tail) = {
                let mut guard = forwarders.lock().unwrap_or_else(|p| p.into_inner());
                (guard.0.finish(), guard.1.finish())
            };
            let ts = unix_secs_i64();
            if let Some(chunk) = out_tail {
                callback(BuildExecutionEvent::StepLog {
                    step_index,
                    step_id: step.id.clone(),
                    stream: BuildLogStream::Stdout,
                    chunk,
                    timestamp: ts,
                });
            }
            if let Some(chunk) = err_tail {
                callback(BuildExecutionEvent::StepLog {
                    step_index,
                    step_id: step.id.clone(),
                    stream: BuildLogStream::Stderr,
                    chunk,
                    timestamp: ts,
                });
            }
        }

        let completed_at = unix_secs_i64();
        let duration_ms = u64::try_from(started_instant.elapsed().as_millis()).unwrap_or(u64::MAX);

        match step_result {
            Ok(out) if out.success() => {
                passed_count += 1;
                callback(BuildExecutionEvent::StepFinished {
                    step_index,
                    step_id: step.id.clone(),
                    status: VerificationStepStatus::Passed,
                    exit_code: out.exit_code,
                    duration_ms,
                    stdout: format_captured_log(&out.stdout),
                    stderr: format_captured_log(&out.stderr),
                    started_at: Some(started_at),
                    completed_at,
                });
            }
            Ok(out) => {
                let stdout = format_captured_log(&out.stdout);
                let stderr = format_captured_log(&out.stderr);
                saw_failure = true;
                let tail = concise_error_tail(&stdout, &stderr);
                let code_desc = match (out.exit_code, out.signal) {
                    (Some(code), _) => format!("exit {code}"),
                    (None, Some(sig)) => format!("signal {sig}"),
                    (None, None) => "non-zero exit".to_owned(),
                };
                if failed_step_desc.is_none() {
                    failed_step_desc = Some(if tail.is_empty() {
                        format!("step '{}' failed ({code_desc})", step.name)
                    } else {
                        format!("step '{}' failed ({code_desc}): {tail}", step.name)
                    });
                }
                callback(BuildExecutionEvent::StepFinished {
                    step_index,
                    step_id: step.id.clone(),
                    status: VerificationStepStatus::Failed,
                    exit_code: out.exit_code,
                    duration_ms,
                    stdout,
                    stderr,
                    started_at: Some(started_at),
                    completed_at,
                });
                if !step.continue_on_error {
                    aborted_early = true;
                }
            }
            Err(CliError::Cancelled { stdout, stderr, .. }) => {
                cancelled = true;
                aborted_early = true;
                callback(BuildExecutionEvent::StepFinished {
                    step_index,
                    step_id: step.id.clone(),
                    status: VerificationStepStatus::Cancelled,
                    exit_code: None,
                    duration_ms,
                    stdout: format_captured_log(&stdout),
                    stderr: format_captured_log(&stderr),
                    started_at: Some(started_at),
                    completed_at,
                });
            }
            Err(CliError::Timeout {
                timeout,
                stdout,
                stderr,
                ..
            }) => {
                saw_error = true;
                if failed_step_desc.is_none() {
                    failed_step_desc = Some(format!(
                        "step '{}' timed out after {}s",
                        step.name,
                        timeout.as_secs()
                    ));
                }
                let mut err_text = format_captured_log(&stderr);
                if !err_text.is_empty() && !err_text.ends_with('\n') {
                    err_text.push('\n');
                }
                err_text.push_str(&format!("[timed out after {}s]\n", timeout.as_secs()));
                callback(BuildExecutionEvent::StepFinished {
                    step_index,
                    step_id: step.id.clone(),
                    status: VerificationStepStatus::Error,
                    exit_code: None,
                    duration_ms,
                    stdout: format_captured_log(&stdout),
                    stderr: err_text,
                    started_at: Some(started_at),
                    completed_at,
                });
                if !step.continue_on_error {
                    aborted_early = true;
                }
            }
            Err(err) => {
                saw_error = true;
                if failed_step_desc.is_none() {
                    failed_step_desc = Some(format!("step '{}' error: {err}", step.name));
                }
                callback(BuildExecutionEvent::StepFinished {
                    step_index,
                    step_id: step.id.clone(),
                    status: VerificationStepStatus::Error,
                    exit_code: None,
                    duration_ms,
                    stdout: String::new(),
                    stderr: err.to_string(),
                    started_at: Some(started_at),
                    completed_at,
                });
                if !step.continue_on_error {
                    aborted_early = true;
                }
            }
        }
    }

    let final_status = if cancelled {
        VerificationRunStatus::Cancelled
    } else if saw_error {
        VerificationRunStatus::Error
    } else if saw_failure {
        VerificationRunStatus::Failed
    } else {
        VerificationRunStatus::Passed
    };

    // Recompute post-run fingerprint and compare strictly against the pre-run
    // snapshot. NEVER overwrite `initial_tree_digest`: any mid-run modification,
    // HEAD move, or digest failure sets `worktree_mutated_during_run = true`.
    let post_fp = compute_worktree_fingerprint(
        runner,
        &params.git_bin,
        &params.worktree_path,
        params.git_timeout,
        CancellationToken::new(),
    )
    .await
    .ok();

    let (post_tree_digest, worktree_mutated_during_run) = match post_fp {
        Some(fp) => {
            let mutated = fp.head_sha != params.initial_head_sha
                || fp.tree_digest != params.initial_tree_digest;
            (Some(fp.tree_digest), mutated)
        }
        None => (None, true),
    };

    let (summary_text, failure_attribution) = match final_status {
        VerificationRunStatus::Passed => {
            if worktree_mutated_during_run {
                (
                    format!("{passed_count}/{total} steps passed (worktree modified during run)"),
                    None,
                )
            } else {
                (format!("{passed_count}/{total} steps passed"), None)
            }
        }
        VerificationRunStatus::Cancelled => (
            format!("Cancelled ({passed_count}/{total} steps passed)"),
            Some("Run was cancelled before completion.".to_owned()),
        ),
        VerificationRunStatus::Failed | VerificationRunStatus::Error => {
            let reason = failed_step_desc
                .clone()
                .unwrap_or_else(|| "one or more build steps failed".to_owned());
            (
                format!("{passed_count}/{total} passed; {reason}"),
                Some(reason),
            )
        }
        VerificationRunStatus::Running => ("Running".to_owned(), None),
    };

    Ok(BuildExecutionOutcome {
        status: final_status,
        post_tree_digest,
        worktree_mutated_during_run,
        completed_at: unix_secs_i64(),
        summary_text,
        failure_attribution,
    })
}

fn build_step_spec(worktree_path: &Path, step: &BuildRecipeStepDto) -> CliSpec {
    let mut spec = strip_credentials(
        CliSpec::new(&step.program)
            .args(&step.args)
            .cwd(worktree_path)
            .timeout(Duration::from_secs(step.timeout_secs))
            .max_output_bytes(MAX_CAPTURED_LOG_BYTES),
    );
    for (key, value) in &step.env {
        // Never allow recipes to re-inject stripped credentials into build subprocesses.
        if is_credential_env_key(key)
            || coranto_sandbox::is_sensitive_env_key(std::ffi::OsStr::new(key))
        {
            continue;
        }
        spec = spec.env(key, value);
    }
    spec
}

/// Returns the longest prefix length of `bytes` that does not end inside an
/// incomplete trailing multi-byte UTF-8 sequence.
fn utf8_safe_prefix_len(bytes: &[u8]) -> usize {
    let len = bytes.len();
    let mut idx = len;
    let mut steps = 0;
    while idx > 0 && steps < 4 && (bytes[idx - 1] & 0b1000_0000) != 0 {
        idx -= 1;
        steps += 1;
        let b = bytes[idx];
        if (b & 0b1100_0000) == 0b1100_0000 {
            let width = match b {
                0xC2..=0xDF => 2,
                0xE0..=0xEF => 3,
                0xF0..=0xF4 => 4,
                _ => 1,
            };
            if idx + width > len {
                return idx;
            }
            return len;
        }
    }
    len
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_stream_forwarder_preserves_complete_and_trims_split_multibyte_chars_at_limit() {
        // 3-byte complete CJK char exactly fitting `remaining = 4` ("a构")
        let mut fwd = LiveStreamForwarder::new();
        fwd.bytes_sent = MAX_CAPTURED_LOG_BYTES - 4;
        let out = fwd.push("a构X".as_bytes()).expect("emits truncated chunk");
        assert_eq!(out, format!("a构{LIVE_TRUNCATION_NOTICE}"));
        assert!(!out.contains('\u{FFFD}'));
        assert!(fwd.push(b"more").is_none());

        // 3-byte CJK char split at `remaining = 3` (only 2 of 3 bytes fit)
        let mut fwd = LiveStreamForwarder::new();
        fwd.bytes_sent = MAX_CAPTURED_LOG_BYTES - 3;
        let out = fwd.push("a构X".as_bytes()).expect("emits truncated chunk");
        assert_eq!(out, format!("a{LIVE_TRUNCATION_NOTICE}"));
        assert!(!out.contains('\u{FFFD}'));

        // 2-byte char complete (`remaining = 3`, "aé") and split (`remaining = 2`)
        let mut fwd = LiveStreamForwarder::new();
        fwd.bytes_sent = MAX_CAPTURED_LOG_BYTES - 3;
        let out = fwd.push("aéZ".as_bytes()).expect("emits truncated chunk");
        assert_eq!(out, format!("aé{LIVE_TRUNCATION_NOTICE}"));

        let mut fwd = LiveStreamForwarder::new();
        fwd.bytes_sent = MAX_CAPTURED_LOG_BYTES - 2;
        let out = fwd.push("aéZ".as_bytes()).expect("emits truncated chunk");
        assert_eq!(out, format!("a{LIVE_TRUNCATION_NOTICE}"));

        // 4-byte emoji complete (`remaining = 5`, "a🚀") and split (`remaining = 4`)
        let mut fwd = LiveStreamForwarder::new();
        fwd.bytes_sent = MAX_CAPTURED_LOG_BYTES - 5;
        let out = fwd.push("a🚀Z".as_bytes()).expect("emits truncated chunk");
        assert_eq!(out, format!("a🚀{LIVE_TRUNCATION_NOTICE}"));

        let mut fwd = LiveStreamForwarder::new();
        fwd.bytes_sent = MAX_CAPTURED_LOG_BYTES - 4;
        let out = fwd.push("a🚀Z".as_bytes()).expect("emits truncated chunk");
        assert_eq!(out, format!("a{LIVE_TRUNCATION_NOTICE}"));

        // Cross-chunk completion right at truncation boundary
        let mut fwd = LiveStreamForwarder::new();
        fwd.bytes_sent = MAX_CAPTURED_LOG_BYTES - 3;
        let cjk = "构".as_bytes();
        assert!(fwd.push(&cjk[..1]).is_none()); // 1 byte buffered in pending, remaining = 2
        let mut rest = Vec::from(&cjk[1..]);
        rest.push(b'X');
        let out = fwd.push(&rest).expect("completes cross-chunk char");
        assert_eq!(out, format!("构{LIVE_TRUNCATION_NOTICE}"));
        assert!(!out.contains('\u{FFFD}'));
    }
}
