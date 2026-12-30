use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

pub mod process_group;

pub use process_group::{configure_process_group, terminate_group_and_reap};
#[cfg(unix)]
pub use process_group::{process_group_alive, send_signal_to_group};

use process_group::{ActiveTracker, ProcessGuard};

/// Default grace period between `SIGTERM` and `SIGKILL` during process-group cleanup.
pub const DEFAULT_KILL_GRACE: Duration = Duration::from_millis(250);

/// Maximum time to wait for stdout/stderr pipe readers to drain after terminating a process group.
const POST_KILL_DRAIN_TIMEOUT: Duration = Duration::from_millis(150);

/// Declarative specification for invoking an external system CLI command.
#[derive(Debug, Clone)]
pub struct CliSpec {
    pub program: OsString,
    pub args: Vec<OsString>,
    pub cwd: Option<PathBuf>,
    pub env_clear: bool,
    pub env_set: BTreeMap<OsString, OsString>,
    pub env_remove: BTreeSet<OsString>,
    pub stdin: Option<Vec<u8>>,
    pub timeout: Option<Duration>,
    pub kill_grace: Duration,
    /// Optional per-stream byte cap for captured stdout/stderr. Pipes continue
    /// draining to EOF so children never deadlock on a full pipe, while memory
    /// stays bounded (retaining the tail bytes with a truncation marker).
    pub max_output_bytes: Option<usize>,
}

impl CliSpec {
    pub fn new(program: impl Into<OsString>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            cwd: None,
            env_clear: false,
            env_set: BTreeMap::new(),
            env_remove: BTreeSet::new(),
            stdin: None,
            timeout: None,
            kill_grace: DEFAULT_KILL_GRACE,
            max_output_bytes: None,
        }
    }

    pub fn arg(mut self, arg: impl Into<OsString>) -> Self {
        self.args.push(arg.into());
        self
    }

    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    pub fn cwd(mut self, dir: impl Into<PathBuf>) -> Self {
        self.cwd = Some(dir.into());
        self
    }

    pub fn env_clear(mut self) -> Self {
        self.env_clear = true;
        self
    }

    pub fn env(mut self, key: impl Into<OsString>, value: impl Into<OsString>) -> Self {
        let key = key.into();
        self.env_remove.remove(&key);
        self.env_set.insert(key, value.into());
        self
    }

    pub fn env_remove(mut self, key: impl Into<OsString>) -> Self {
        let key = key.into();
        self.env_set.remove(&key);
        self.env_remove.insert(key);
        self
    }

    /// Passes raw bytes to the child process stdin pipe instead of `/dev/null`.
    /// Useful for passing structured payloads without exposing them in `argv`.
    pub fn stdin_bytes(mut self, bytes: impl Into<Vec<u8>>) -> Self {
        self.stdin = Some(bytes.into());
        self
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    pub fn kill_grace(mut self, grace: Duration) -> Self {
        self.kill_grace = grace;
        self
    }

    /// Bounds per-stream in-memory output capture to `limit` bytes (retaining
    /// the tail while continuing to drain stdout/stderr to EOF).
    pub fn max_output_bytes(mut self, limit: usize) -> Self {
        self.max_output_bytes = Some(limit);
        self
    }

    pub fn program_display(&self) -> String {
        self.program.to_string_lossy().into_owned()
    }
}

/// Output stream identifier for live CLI output callbacks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliStream {
    Stdout,
    Stderr,
}

/// Optional callback invoked as stdout/stderr chunks are read from a child process.
pub type LogCallback = Arc<dyn Fn(CliStream, &[u8]) + Send + Sync>;

/// Captured result of a completed CLI process invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliOutput {
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub duration: Duration,
}

impl CliOutput {
    pub fn success(&self) -> bool {
        self.exit_code == Some(0) && self.signal.is_none()
    }

    pub fn stdout_lossy(&self) -> std::borrow::Cow<'_, str> {
        String::from_utf8_lossy(&self.stdout)
    }

    pub fn stderr_lossy(&self) -> std::borrow::Cow<'_, str> {
        String::from_utf8_lossy(&self.stderr)
    }
}

/// Typed errors emitted by [`CliRunner`].
#[derive(Debug, thiserror::Error)]
pub enum CliError {
    #[error("failed to spawn `{program}`: {source}")]
    Spawn {
        program: String,
        #[source]
        source: std::io::Error,
    },
    #[error("i/o error while executing `{program}`: {source}")]
    Io {
        program: String,
        #[source]
        source: std::io::Error,
    },
    #[error("command `{program}` timed out after {timeout:?}")]
    Timeout {
        program: String,
        timeout: Duration,
        stdout: Vec<u8>,
        stderr: Vec<u8>,
    },
    #[error("command `{program}` was cancelled")]
    Cancelled {
        program: String,
        stdout: Vec<u8>,
        stderr: Vec<u8>,
    },
    #[error("command `{program}` failed (exit_code={exit_code:?}, signal={signal:?})")]
    NonZeroExit {
        program: String,
        exit_code: Option<i32>,
        signal: Option<i32>,
        stdout: Vec<u8>,
        stderr: Vec<u8>,
    },
}

/// Reusable runner that executes external CLI commands with process-group
/// isolation, timeout/cancellation enforcement, and coordinated shutdown.
#[derive(Debug, Clone)]
pub struct CliRunner {
    shutdown: CancellationToken,
    tracker: Arc<ActiveTracker>,
}

impl Default for CliRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl CliRunner {
    pub fn new() -> Self {
        Self {
            shutdown: CancellationToken::new(),
            tracker: Arc::new(ActiveTracker::new()),
        }
    }

    pub fn with_shutdown_token(shutdown: CancellationToken) -> Self {
        Self {
            shutdown,
            tracker: Arc::new(ActiveTracker::new()),
        }
    }

    /// Keep stdin open between request/response pairs for a short-lived stdio RPC
    /// probe. The provider owns framing. This runner owns admission and teardown.
    pub async fn probe_stdio<T, F, Fut>(&self, spec: &CliSpec, exchange: F) -> std::io::Result<T>
    where
        F: FnOnce(tokio::process::ChildStdin, tokio::process::ChildStdout) -> Fut,
        Fut: std::future::Future<Output = std::io::Result<T>>,
    {
        use std::io::{Error, ErrorKind};
        let active = self.tracker.try_acquire().ok_or(ErrorKind::Interrupted)?;
        if self.shutdown.is_cancelled() {
            return Err(ErrorKind::Interrupted.into());
        }
        let child = build_command(spec)
            .stdin(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut guard = ProcessGuard::new(child, spec.kill_grace, active);
        let child = guard.child_mut().ok_or(ErrorKind::BrokenPipe)?;
        let input = child.stdin.take().ok_or(ErrorKind::BrokenPipe)?;
        let output = child.stdout.take().ok_or(ErrorKind::BrokenPipe)?;
        let result = tokio::select! {
            _ = self.shutdown.cancelled() => Err(Error::from(ErrorKind::Interrupted)),
            result = tokio::time::timeout(spec.timeout.unwrap_or(Duration::from_secs(10)), exchange(input,output)) =>
                result.unwrap_or_else(|_| Err(Error::from(ErrorKind::TimedOut))),
        };
        guard.terminate_and_reap().await;
        result
    }
    /// Returns a child cancellation token linked to the runner's shutdown token.
    pub fn shutdown_token(&self) -> CancellationToken {
        self.shutdown.child_token()
    }

    /// Number of currently tracked active subprocesses (including ones shutting down).
    pub fn active_count(&self) -> usize {
        self.tracker.active_count()
    }

    /// Closes admission atomically, signals all running commands to terminate
    /// their process groups, and waits until every admitted command has exited
    /// and been reaped.
    pub async fn shutdown(&self) {
        self.tracker.begin_shutdown();
        self.shutdown.cancel();
        self.tracker.wait_idle().await;
    }

    /// Runs `spec`, returning [`CliOutput`] for any normal process termination
    /// including non-zero exit codes.
    pub async fn run(&self, spec: &CliSpec) -> Result<CliOutput, CliError> {
        self.run_with_cancel(spec, CancellationToken::new()).await
    }

    /// Runs `spec` and converts non-zero exit codes or signals into [`CliError::NonZeroExit`].
    pub async fn run_checked(&self, spec: &CliSpec) -> Result<CliOutput, CliError> {
        self.run_checked_with_cancel(spec, CancellationToken::new())
            .await
    }

    /// Runs `spec` with an external per-call [`CancellationToken`].
    pub async fn run_with_cancel(
        &self,
        spec: &CliSpec,
        cancel: CancellationToken,
    ) -> Result<CliOutput, CliError> {
        self.run_with_cancel_streaming(spec, cancel, None).await
    }

    /// Runs `spec` with an external per-call [`CancellationToken`] and an
    /// optional live stdout/stderr chunk callback.
    pub async fn run_with_cancel_streaming(
        &self,
        spec: &CliSpec,
        cancel: CancellationToken,
        on_log: Option<LogCallback>,
    ) -> Result<CliOutput, CliError> {
        let program = spec.program_display();
        // Acquire active admission BEFORE checking cancellation/shutdown so
        // `shutdown()` cannot observe `active == 0` while we proceed to spawn.
        let Some(active_guard) = self.tracker.try_acquire() else {
            return Err(CliError::Cancelled {
                program,
                stdout: Vec::new(),
                stderr: Vec::new(),
            });
        };
        if self.shutdown.is_cancelled() || cancel.is_cancelled() {
            return Err(CliError::Cancelled {
                program,
                stdout: Vec::new(),
                stderr: Vec::new(),
            });
        }

        let started = Instant::now();
        let deadline = spec.timeout.map(|limit| started + limit);
        let mut cmd = build_command(spec);
        let mut child = cmd.spawn().map_err(|source| CliError::Spawn {
            program: program.clone(),
            source,
        })?;

        let _stdin_writer = spec.stdin.as_ref().and_then(|bytes| {
            child
                .stdin
                .take()
                .map(|pipe| StdinWriter::spawn(pipe, bytes.clone()))
        });
        let mut readers = ReaderHandles {
            stdout: PipeReader::spawn(
                child.stdout.take(),
                CliStream::Stdout,
                on_log.clone(),
                spec.max_output_bytes,
            ),
            stderr: PipeReader::spawn(
                child.stderr.take(),
                CliStream::Stderr,
                on_log,
                spec.max_output_bytes,
            ),
        };
        let mut guard = ProcessGuard::new(child, spec.kill_grace, active_guard);

        wait_for_outcome(
            &mut guard,
            &self.shutdown,
            &cancel,
            spec.timeout,
            deadline,
            spec.kill_grace,
            &program,
            started,
            &mut readers,
        )
        .await
    }

    /// Runs `spec` with cancellation, returning [`CliError::NonZeroExit`] when unsuccessful.
    pub async fn run_checked_with_cancel(
        &self,
        spec: &CliSpec,
        cancel: CancellationToken,
    ) -> Result<CliOutput, CliError> {
        let output = self.run_with_cancel(spec, cancel).await?;
        if output.success() {
            Ok(output)
        } else {
            Err(CliError::NonZeroExit {
                program: spec.program_display(),
                exit_code: output.exit_code,
                signal: output.signal,
                stdout: output.stdout,
                stderr: output.stderr,
            })
        }
    }
}

const TRUNCATION_MARKER: &[u8] = b"\n...[output truncated]...\n";

struct PipeBuffer {
    bytes: Vec<u8>,
    truncated: bool,
    max_bytes: Option<usize>,
}

impl PipeBuffer {
    fn new(max_bytes: Option<usize>) -> Self {
        Self {
            bytes: Vec::new(),
            truncated: false,
            max_bytes,
        }
    }

    fn push(&mut self, chunk: &[u8]) {
        match self.max_bytes {
            None => self.bytes.extend_from_slice(chunk),
            Some(0) => {
                if !chunk.is_empty() {
                    self.truncated = true;
                }
            }
            Some(limit) => {
                let tail_budget = limit.saturating_sub(TRUNCATION_MARKER.len()).max(1);
                if !self.truncated && self.bytes.len().saturating_add(chunk.len()) <= limit {
                    self.bytes.extend_from_slice(chunk);
                    return;
                }
                self.truncated = true;
                if chunk.len() >= tail_budget {
                    self.bytes.clear();
                    self.bytes
                        .extend_from_slice(&chunk[chunk.len() - tail_budget..]);
                } else {
                    let keep_existing = tail_budget.saturating_sub(chunk.len());
                    if self.bytes.len() > keep_existing {
                        let drop_count = self.bytes.len() - keep_existing;
                        self.bytes.drain(..drop_count);
                    }
                    self.bytes.extend_from_slice(chunk);
                }
                // Advance past any leading UTF-8 continuation bytes so tail-truncated
                // multi-byte output (e.g. CJK diagnostics) never begins with U+FFFD.
                let leading_cont = self
                    .bytes
                    .iter()
                    .take(3)
                    .take_while(|&&b| (b & 0b1100_0000) == 0b1000_0000)
                    .count();
                if leading_cont > 0 {
                    self.bytes.drain(..leading_cont);
                }
            }
        }
    }

    fn take(&mut self) -> Vec<u8> {
        let raw = std::mem::take(&mut self.bytes);
        if !self.truncated {
            return raw;
        }
        self.truncated = false;
        let mut out = Vec::with_capacity(TRUNCATION_MARKER.len() + raw.len());
        out.extend_from_slice(TRUNCATION_MARKER);
        out.extend_from_slice(&raw);
        if let Some(limit) = self.max_bytes {
            if limit > 0 && out.len() > limit {
                out.truncate(limit);
            }
        }
        out
    }
}

struct StdinWriter {
    task: Option<JoinHandle<()>>,
}

impl StdinWriter {
    fn spawn(mut pipe: tokio::process::ChildStdin, bytes: Vec<u8>) -> Self {
        let task = tokio::spawn(async move {
            let _ = pipe.write_all(&bytes).await;
            let _ = pipe.shutdown().await;
            drop(pipe);
        });
        Self { task: Some(task) }
    }
}

impl Drop for StdinWriter {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

struct PipeReader {
    task: Option<JoinHandle<()>>,
    buf: Arc<Mutex<PipeBuffer>>,
}

impl PipeReader {
    fn spawn<R>(
        pipe: Option<R>,
        stream: CliStream,
        on_log: Option<LogCallback>,
        max_bytes: Option<usize>,
    ) -> Self
    where
        R: tokio::io::AsyncRead + Unpin + Send + 'static,
    {
        let buf = Arc::new(Mutex::new(PipeBuffer::new(max_bytes)));
        let buf_clone = Arc::clone(&buf);
        let task = pipe.map(|mut reader| {
            tokio::spawn(async move {
                let mut chunk = [0u8; 4096];
                loop {
                    match reader.read(&mut chunk).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let bytes = &chunk[..n];
                            {
                                let mut guard = buf_clone.lock().unwrap_or_else(|p| p.into_inner());
                                guard.push(bytes);
                            }
                            if let Some(cb) = &on_log {
                                cb(stream, bytes);
                            }
                        }
                    }
                }
            })
        });
        Self { task, buf }
    }

    async fn join(&mut self) {
        // Await by mutable reference so cancelling `join_both()` in `tokio::select!`
        // never drops the task handle before `drain_bounded()` completes.
        if let Some(task) = self.task.as_mut() {
            let _ = task.await;
            self.task = None;
        }
    }

    async fn drain_until(&mut self, deadline: Instant) {
        if let Some(task) = self.task.as_mut() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if tokio::time::timeout(remaining, task).await.is_err() {
                if let Some(t) = self.task.take() {
                    t.abort();
                }
            } else {
                self.task = None;
            }
        }
    }

    fn take_bytes(&self) -> Vec<u8> {
        let mut guard = self.buf.lock().unwrap_or_else(|p| p.into_inner());
        guard.take()
    }
}

impl Drop for PipeReader {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

struct ReaderHandles {
    stdout: PipeReader,
    stderr: PipeReader,
}

impl ReaderHandles {
    async fn join_both(&mut self) -> (Vec<u8>, Vec<u8>) {
        self.stdout.join().await;
        self.stderr.join().await;
        (self.stdout.take_bytes(), self.stderr.take_bytes())
    }

    async fn drain_bounded(&mut self, timeout: Duration) -> (Vec<u8>, Vec<u8>) {
        let deadline = Instant::now() + timeout;
        self.stdout.drain_until(deadline).await;
        self.stderr.drain_until(deadline).await;
        (self.stdout.take_bytes(), self.stderr.take_bytes())
    }
}

fn build_command(spec: &CliSpec) -> Command {
    let mut cmd = Command::new(&spec.program);
    cmd.args(&spec.args);
    if let Some(cwd) = spec.cwd.as_deref() {
        apply_cwd(&mut cmd, cwd);
    }
    if spec.env_clear {
        cmd.env_clear();
    }
    for key in &spec.env_remove {
        cmd.env_remove(key);
    }
    for (key, value) in &spec.env_set {
        cmd.env(key, value);
    }
    if spec.stdin.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    // Disable tokio's leader-only kill_on_drop so ProcessGuard handles full process-group cleanup.
    cmd.kill_on_drop(false);
    process_group::configure_process_group(&mut cmd);
    cmd
}

fn apply_cwd(cmd: &mut Command, cwd: &Path) {
    cmd.current_dir(cwd);
}

enum DrainOutcome {
    Complete(Vec<u8>, Vec<u8>),
    Timeout,
    Cancelled,
    PostExitGraceElapsed,
}

async fn drain_after_leader_exit(
    readers: &mut ReaderHandles,
    shutdown: &CancellationToken,
    cancel: &CancellationToken,
    command_deadline: Option<Instant>,
    post_exit_grace: Duration,
    has_lingering_group: bool,
) -> DrainOutcome {
    // If descendants remain in the process group after the leader exits, cap
    // how long we wait for pipe EOF so a lingering background child cannot hang
    // the caller indefinitely even when no overall command timeout was set.
    let (drain_deadline, is_command_timeout) = match (command_deadline, has_lingering_group) {
        (Some(cmd_dl), true) => {
            let grace_dl = Instant::now() + post_exit_grace;
            if cmd_dl <= grace_dl {
                (Some(cmd_dl), true)
            } else {
                (Some(grace_dl), false)
            }
        }
        (Some(cmd_dl), false) => (Some(cmd_dl), true),
        (None, true) => (Some(Instant::now() + post_exit_grace), false),
        (None, false) => (None, false),
    };

    match drain_deadline {
        Some(dl) => {
            let sleep = tokio::time::sleep_until(dl.into());
            tokio::pin!(sleep);
            tokio::select! {
                (stdout, stderr) = readers.join_both() => DrainOutcome::Complete(stdout, stderr),
                _ = &mut sleep => {
                    if is_command_timeout {
                        DrainOutcome::Timeout
                    } else {
                        DrainOutcome::PostExitGraceElapsed
                    }
                }
                _ = shutdown.cancelled() => DrainOutcome::Cancelled,
                _ = cancel.cancelled() => DrainOutcome::Cancelled,
            }
        }
        None => {
            tokio::select! {
                (stdout, stderr) = readers.join_both() => DrainOutcome::Complete(stdout, stderr),
                _ = shutdown.cancelled() => DrainOutcome::Cancelled,
                _ = cancel.cancelled() => DrainOutcome::Cancelled,
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn wait_for_outcome(
    guard: &mut ProcessGuard,
    shutdown: &CancellationToken,
    cancel: &CancellationToken,
    timeout: Option<Duration>,
    deadline: Option<Instant>,
    kill_grace: Duration,
    program: &str,
    started: Instant,
    readers: &mut ReaderHandles,
) -> Result<CliOutput, CliError> {
    let child: &mut Child = match guard.child_mut() {
        Some(child) => child,
        None => {
            return Err(CliError::Io {
                program: program.to_owned(),
                source: std::io::Error::other("process guard missing child handle"),
            });
        }
    };

    enum StopReason {
        Exited(std::io::Result<std::process::ExitStatus>),
        Timeout(Duration),
        Cancelled,
    }

    let reason = match (timeout, deadline) {
        (Some(limit), Some(dl)) => {
            let sleep = tokio::time::sleep_until(dl.into());
            tokio::pin!(sleep);
            tokio::select! {
                status = child.wait() => StopReason::Exited(status),
                _ = &mut sleep => StopReason::Timeout(limit),
                _ = shutdown.cancelled() => StopReason::Cancelled,
                _ = cancel.cancelled() => StopReason::Cancelled,
            }
        }
        _ => {
            tokio::select! {
                status = child.wait() => StopReason::Exited(status),
                _ = shutdown.cancelled() => StopReason::Cancelled,
                _ = cancel.cancelled() => StopReason::Cancelled,
            }
        }
    };

    match reason {
        StopReason::Exited(Ok(status)) => {
            // Leader is reaped, but retain `pgid` and `active_guard` until pipes
            // drain and any lingering process-group members are cleaned up.
            guard.mark_leader_reaped();
            let has_lingering_group = guard.group_still_alive();
            let drain = drain_after_leader_exit(
                readers,
                shutdown,
                cancel,
                deadline,
                kill_grace,
                has_lingering_group,
            )
            .await;

            match drain {
                DrainOutcome::Complete(stdout, stderr) => {
                    if guard.group_still_alive() {
                        guard.terminate_and_reap().await;
                    } else {
                        guard.finish_clean();
                    }
                    Ok(CliOutput {
                        exit_code: status.code(),
                        signal: exit_signal(&status),
                        stdout,
                        stderr,
                        duration: started.elapsed(),
                    })
                }
                DrainOutcome::PostExitGraceElapsed => {
                    guard.terminate_and_reap().await;
                    let (stdout, stderr) = readers.drain_bounded(POST_KILL_DRAIN_TIMEOUT).await;
                    Ok(CliOutput {
                        exit_code: status.code(),
                        signal: exit_signal(&status),
                        stdout,
                        stderr,
                        duration: started.elapsed(),
                    })
                }
                DrainOutcome::Timeout => {
                    guard.terminate_and_reap().await;
                    let (stdout, stderr) = readers.drain_bounded(POST_KILL_DRAIN_TIMEOUT).await;
                    Err(CliError::Timeout {
                        program: program.to_owned(),
                        timeout: timeout.unwrap_or(Duration::ZERO),
                        stdout,
                        stderr,
                    })
                }
                DrainOutcome::Cancelled => {
                    guard.terminate_and_reap().await;
                    let (stdout, stderr) = readers.drain_bounded(POST_KILL_DRAIN_TIMEOUT).await;
                    Err(CliError::Cancelled {
                        program: program.to_owned(),
                        stdout,
                        stderr,
                    })
                }
            }
        }
        StopReason::Exited(Err(source)) => {
            guard.terminate_and_reap().await;
            let _ = readers.drain_bounded(POST_KILL_DRAIN_TIMEOUT).await;
            Err(CliError::Io {
                program: program.to_owned(),
                source,
            })
        }
        StopReason::Timeout(limit) => {
            guard.terminate_and_reap().await;
            let (stdout, stderr) = readers.drain_bounded(POST_KILL_DRAIN_TIMEOUT).await;
            Err(CliError::Timeout {
                program: program.to_owned(),
                timeout: limit,
                stdout,
                stderr,
            })
        }
        StopReason::Cancelled => {
            guard.terminate_and_reap().await;
            let (stdout, stderr) = readers.drain_bounded(POST_KILL_DRAIN_TIMEOUT).await;
            Err(CliError::Cancelled {
                program: program.to_owned(),
                stdout,
                stderr,
            })
        }
    }
}

#[cfg(unix)]
fn exit_signal(status: &std::process::ExitStatus) -> Option<i32> {
    use std::os::unix::process::ExitStatusExt;
    status.signal()
}

#[cfg(not(unix))]
fn exit_signal(_status: &std::process::ExitStatus) -> Option<i32> {
    None
}

/// Helper for checking whether a specific env var name is excluded by `spec`.
pub fn spec_has_env_override(spec: &CliSpec, key: &OsStr) -> bool {
    spec.env_set.contains_key(key)
}

#[cfg(test)]
mod tests {
    use super::PipeBuffer;

    #[test]
    fn pipe_buffer_tail_truncation_aligns_utf8_cjk_boundaries() {
        // Test multiple odd byte limits so truncation lands on every byte offset
        // inside a 3-byte CJK UTF-8 character.
        let sample = "构建失败诊断日志".repeat(20);
        for limit in [64usize, 65, 66, 67, 68, 69] {
            let mut buf = PipeBuffer::new(Some(limit));
            for chunk in sample.as_bytes().chunks(17) {
                buf.push(chunk);
            }
            let out = buf.take();
            assert!(out.len() <= limit, "limit={limit} exceeded: {}", out.len());
            let decoded = String::from_utf8_lossy(&out);
            assert!(
                !decoded.contains('\u{FFFD}'),
                "limit={limit} produced U+FFFD replacement char: {decoded:?}"
            );
            assert!(decoded.contains("[output truncated]"));
        }
    }
}
