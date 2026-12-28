use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use portable_pty::{native_pty_system, CommandBuilder};
use tokio::sync::{mpsc, Notify};
use tokio_util::sync::CancellationToken;

use crate::error::PtyError;
use crate::session::{
    clamp_pty_size, spawn_io_threads, terminate_spawned_child_blocking, InputBudget, PtyEvent,
    PtySession, SessionTermination,
};
#[cfg(unix)]
use crate::session::{OwnedFd, WakePipe};

pub const DEFAULT_MAX_SESSIONS: usize = 8;
pub const DEFAULT_KILL_GRACE: Duration = Duration::from_millis(500);
pub const DEFAULT_OUTPUT_CAPACITY: usize = 256;
pub const DEFAULT_INPUT_CAPACITY: usize = 128;
pub const DEFAULT_MAX_INPUT_BYTES: usize = 256 * 1024;
const SHUTDOWN_IDLE_EXTRA_TIMEOUT: Duration = Duration::from_secs(2);

/// Configuration for [`PtyManager`].
#[derive(Debug, Clone)]
pub struct PtyConfig {
    /// Root directory under which all interactive human PTY sessions are confined.
    pub root: PathBuf,
    /// Optional shell executable override. When `None`, uses `$SHELL` or `/bin/sh`.
    pub shell: Option<PathBuf>,
    /// Maximum number of concurrent active PTY sessions.
    pub max_sessions: usize,
    /// Grace period between `SIGTERM` and `SIGKILL` during process-group cleanup.
    pub kill_grace: Duration,
    /// Bounded output event channel capacity per session.
    pub output_capacity: usize,
    /// Bounded input command channel capacity per session.
    pub input_capacity: usize,
    /// Maximum total queued/in-flight input bytes buffered per session.
    pub max_input_bytes: usize,
}

impl PtyConfig {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            shell: None,
            max_sessions: DEFAULT_MAX_SESSIONS,
            kill_grace: DEFAULT_KILL_GRACE,
            output_capacity: DEFAULT_OUTPUT_CAPACITY,
            input_capacity: DEFAULT_INPUT_CAPACITY,
            max_input_bytes: DEFAULT_MAX_INPUT_BYTES,
        }
    }
}

enum SessionSlot {
    Starting {
        cancel: CancellationToken,
    },
    Running {
        termination: Arc<SessionTermination>,
    },
}

struct ManagerState {
    closing: bool,
    sessions: HashMap<String, SessionSlot>,
}

struct ManagerInner {
    config: PtyConfig,
    shutdown: CancellationToken,
    state: Mutex<ManagerState>,
    idle: Notify,
}

impl ManagerInner {
    fn remove_session(&self, id: &str) {
        let should_notify = {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            state.sessions.remove(id);
            state.sessions.is_empty()
        };
        if should_notify {
            self.idle.notify_waiters();
        }
    }

    async fn wait_idle(&self) {
        loop {
            let notified = self.idle.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let state = self.state.lock().unwrap_or_else(|p| p.into_inner());
                if state.sessions.is_empty() {
                    return;
                }
            }
            notified.await;
        }
    }
}

/// Drops a reserved manager slot if spawn fails or once termination completes.
pub(crate) struct ActiveSlotGuard {
    id: String,
    inner: Arc<ManagerInner>,
}

impl Drop for ActiveSlotGuard {
    fn drop(&mut self) {
        self.inner.remove_session(&self.id);
    }
}

pub(crate) struct SessionCleanupHandle {
    _marker: (),
}

struct PreparedSpawn {
    cwd: Option<PathBuf>,
    master: Option<Box<dyn portable_pty::MasterPty + Send>>,
    child: Option<Box<dyn portable_pty::Child + Send + Sync>>,
    #[cfg(unix)]
    read_fd: Option<OwnedFd>,
    #[cfg(unix)]
    wake_pipe: Option<Arc<WakePipe>>,
    #[cfg(not(unix))]
    reader: Option<Box<dyn std::io::Read + Send>>,
    writer: Option<Box<dyn std::io::Write + Send>>,
    slot_guard: Option<ActiveSlotGuard>,
    kill_grace: Duration,
}

impl Drop for PreparedSpawn {
    fn drop(&mut self) {
        let child = self.child.take();
        let master = self.master.take();
        let slot_guard = self.slot_guard.take();
        let kill_grace = self.kill_grace;

        // Release duplicated I/O descriptors promptly before signaling.
        let _ = self.writer.take();
        #[cfg(unix)]
        {
            if let Some(pipe) = self.wake_pipe.take() {
                pipe.wake();
            }
            let _ = self.read_fd.take();
        }
        #[cfg(not(unix))]
        let _ = self.reader.take();

        if let (Some(child), Some(master)) = (child, master) {
            // Deliver SIGHUP/SIGTERM synchronously so signals are guaranteed sent
            // even before the cleanup thread is scheduled.
            #[cfg(unix)]
            {
                let pgid = child.process_id().and_then(|pid| i32::try_from(pid).ok());
                let fg_pgid = master.process_group_leader();
                for p in crate::session::collect_pgids_for_session(pgid, fg_pgid) {
                    crate::session::send_signal_to_group(p, libc::SIGHUP);
                    crate::session::send_signal_to_group(p, libc::SIGTERM);
                }
            }
            let cleanup_payload = Arc::new(Mutex::new(Some((child, master, slot_guard))));
            let thread_payload = Arc::clone(&cleanup_payload);
            // Run blocking reap on a dedicated OS thread holding `slot_guard` so
            // `Drop` never stalls a Tokio worker while still preventing `wait_idle()`
            // from returning before the child is terminated and reaped.
            let cleanup = std::thread::Builder::new()
                .name("coranto-pty-cleanup".to_owned())
                .spawn(move || {
                    let payload = thread_payload
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .take();
                    if let Some((child, master, slot_guard)) = payload {
                        terminate_spawned_child_blocking(child, master, kill_grace);
                        drop(slot_guard);
                    }
                });
            if cleanup.is_err() {
                // Fallback if OS thread creation fails: reap synchronously before releasing slot.
                let payload = cleanup_payload
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .take();
                if let Some((child, master, slot_guard)) = payload {
                    terminate_spawned_child_blocking(child, master, kill_grace);
                    drop(slot_guard);
                }
            }
        }
    }
}

/// Marks a concurrent `spawn_blocking` attempt cancelled if the awaiting async
/// future is dropped mid-flight (for example inside `tokio::select!`).
struct SpawnCancelGuard {
    cancelled: Arc<AtomicBool>,
    armed: bool,
}

impl SpawnCancelGuard {
    fn new(cancelled: Arc<AtomicBool>) -> Self {
        Self {
            cancelled,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for SpawnCancelGuard {
    fn drop(&mut self) {
        if self.armed {
            self.cancelled.store(true, Ordering::Release);
        }
    }
}

type AfterSpawnHook = Arc<dyn Fn(Option<u32>) + Send + Sync>;

/// Daemon-managed registry of human-only interactive PTY sessions.
///
/// Enforces strict CWD confinement inside `config.root`, bounded concurrent
/// sessions, race-free shutdown/cancel admission, and guaranteed process-group cleanup.
#[derive(Clone)]
pub struct PtyManager {
    inner: Arc<ManagerInner>,
}

impl PtyManager {
    pub fn new(config: PtyConfig) -> Self {
        Self::with_shutdown_token(config, CancellationToken::new())
    }

    pub fn with_shutdown_token(config: PtyConfig, shutdown: CancellationToken) -> Self {
        Self {
            inner: Arc::new(ManagerInner {
                config,
                shutdown,
                state: Mutex::new(ManagerState {
                    closing: false,
                    sessions: HashMap::new(),
                }),
                idle: Notify::new(),
            }),
        }
    }

    pub fn root(&self) -> &Path {
        &self.inner.config.root
    }

    pub fn active_count(&self) -> usize {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .sessions
            .len()
    }

    /// Validates `requested_cwd` against `config.root` and spawns an interactive
    /// shell session confined to that canonicalized directory.
    pub async fn spawn(
        &self,
        requested_cwd: Option<&str>,
        cols: u16,
        rows: u16,
    ) -> Result<(PtySession, mpsc::Receiver<PtyEvent>), PtyError> {
        self.spawn_with_hook(requested_cwd, cols, rows, None).await
    }

    async fn spawn_with_hook(
        &self,
        requested_cwd: Option<&str>,
        cols: u16,
        rows: u16,
        after_spawn_hook: Option<AfterSpawnHook>,
    ) -> Result<(PtySession, mpsc::Receiver<PtyEvent>), PtyError> {
        let session_id = generate_session_id()?;
        let cancel = self.inner.shutdown.child_token();

        // Reserve a slot atomically against `shutdown` and `max_sessions`.
        let slot_guard = {
            let mut state = self.inner.state.lock().unwrap_or_else(|p| p.into_inner());
            if state.closing || self.inner.shutdown.is_cancelled() {
                return Err(PtyError::ShuttingDown);
            }
            let max = self.inner.config.max_sessions.max(1);
            if state.sessions.len() >= max {
                return Err(PtyError::SessionLimitReached { max });
            }
            state.sessions.insert(
                session_id.clone(),
                SessionSlot::Starting {
                    cancel: cancel.clone(),
                },
            );
            ActiveSlotGuard {
                id: session_id.clone(),
                inner: Arc::clone(&self.inner),
            }
        };

        let cancelled = Arc::new(AtomicBool::new(false));
        let mut cancel_guard = SpawnCancelGuard::new(Arc::clone(&cancelled));

        let root = self.inner.config.root.clone();
        let requested_owned = requested_cwd.map(str::to_owned);
        let shell_override = self.inner.config.shell.clone();
        let size = clamp_pty_size(cols, rows);
        let kill_grace = self.inner.config.kill_grace;
        let output_cap = self.inner.config.output_capacity.max(1);
        let input_cap = self.inner.config.input_capacity.max(1);
        let max_input_bytes = self.inner.config.max_input_bytes.max(1);
        let blocking_cancel = cancel.clone();
        let blocking_cancelled = Arc::clone(&cancelled);

        // Move `slot_guard` into `spawn_blocking` so cancelling this future can
        // never release the slot before any in-flight child is terminated and reaped.
        let spawn_result = tokio::task::spawn_blocking(move || {
            if blocking_cancelled.load(Ordering::Acquire) || blocking_cancel.is_cancelled() {
                return Err(PtyError::ShuttingDown);
            }

            let cwd = validate_cwd(&root, requested_owned.as_deref())?;
            let shell = resolve_shell(shell_override.as_deref());

            if blocking_cancelled.load(Ordering::Acquire) || blocking_cancel.is_cancelled() {
                return Err(PtyError::ShuttingDown);
            }

            let pty_system = native_pty_system();
            let pair = pty_system
                .openpty(size)
                .map_err(|err| PtyError::SpawnFailed(err.to_string()))?;

            let mut cmd = CommandBuilder::new(&shell);
            cmd.cwd(&cwd);
            cmd.env_remove("CORANTO_BOOTSTRAP_SECRET");
            cmd.env_remove("CORANTO_BOOTSTRAP_SECRET_FILE");
            if should_override_term(std::env::var("TERM").ok().as_deref()) {
                cmd.env("TERM", "xterm-256color");
            }

            let child = pair
                .slave
                .spawn_command(cmd)
                .map_err(|err| PtyError::SpawnFailed(err.to_string()))?;

            // Drop the slave handle immediately so the reader sees EOF/EIO when the child exits.
            drop(pair.slave);

            if let Some(hook) = after_spawn_hook {
                hook(child.process_id());
            }

            if blocking_cancelled.load(Ordering::Acquire) || blocking_cancel.is_cancelled() {
                terminate_spawned_child_blocking(child, pair.master, kill_grace);
                return Err(PtyError::ShuttingDown);
            }

            #[cfg(unix)]
            let read_fd = match OwnedFd::dup_master(pair.master.as_ref()) {
                Ok(fd) => fd,
                Err(err) => {
                    terminate_spawned_child_blocking(child, pair.master, kill_grace);
                    return Err(err);
                }
            };
            #[cfg(unix)]
            let wake_pipe = match WakePipe::new() {
                Ok(pipe) => Arc::new(pipe),
                Err(err) => {
                    drop(read_fd);
                    terminate_spawned_child_blocking(child, pair.master, kill_grace);
                    return Err(err);
                }
            };
            #[cfg(not(unix))]
            let reader = match pair.master.try_clone_reader() {
                Ok(r) => r,
                Err(err) => {
                    terminate_spawned_child_blocking(child, pair.master, kill_grace);
                    return Err(PtyError::SpawnFailed(err.to_string()));
                }
            };

            let writer = match pair.master.take_writer() {
                Ok(w) => w,
                Err(err) => {
                    #[cfg(unix)]
                    drop(read_fd);
                    terminate_spawned_child_blocking(child, pair.master, kill_grace);
                    return Err(PtyError::SpawnFailed(err.to_string()));
                }
            };

            if blocking_cancelled.load(Ordering::Acquire) || blocking_cancel.is_cancelled() {
                drop(writer);
                #[cfg(unix)]
                drop(read_fd);
                terminate_spawned_child_blocking(child, pair.master, kill_grace);
                return Err(PtyError::ShuttingDown);
            }

            Ok::<_, PtyError>(PreparedSpawn {
                cwd: Some(cwd),
                master: Some(pair.master),
                child: Some(child),
                #[cfg(unix)]
                read_fd: Some(read_fd),
                #[cfg(unix)]
                wake_pipe: Some(wake_pipe),
                #[cfg(not(unix))]
                reader: Some(reader),
                writer: Some(writer),
                slot_guard: Some(slot_guard),
                kill_grace,
            })
        })
        .await
        .map_err(|err| PtyError::SpawnFailed(err.to_string()))?;

        let mut prepared = spawn_result?;
        let cwd = prepared
            .cwd
            .take()
            .ok_or_else(|| PtyError::SpawnFailed("missing prepared cwd".to_owned()))?;
        let master = prepared
            .master
            .take()
            .ok_or_else(|| PtyError::SpawnFailed("missing prepared master".to_owned()))?;
        let child = prepared
            .child
            .take()
            .ok_or_else(|| PtyError::SpawnFailed("missing prepared child".to_owned()))?;
        #[cfg(unix)]
        let read_fd = prepared
            .read_fd
            .take()
            .ok_or_else(|| PtyError::SpawnFailed("missing prepared read_fd".to_owned()))?;
        #[cfg(unix)]
        let wake_pipe = prepared
            .wake_pipe
            .take()
            .ok_or_else(|| PtyError::SpawnFailed("missing prepared wake_pipe".to_owned()))?;
        #[cfg(not(unix))]
        let reader = prepared
            .reader
            .take()
            .ok_or_else(|| PtyError::SpawnFailed("missing prepared reader".to_owned()))?;
        let writer = prepared
            .writer
            .take()
            .ok_or_else(|| PtyError::SpawnFailed("missing prepared writer".to_owned()))?;
        let slot_guard = prepared
            .slot_guard
            .take()
            .ok_or_else(|| PtyError::SpawnFailed("missing prepared slot_guard".to_owned()))?;

        #[cfg(unix)]
        let pgid = child.process_id().and_then(|pid| i32::try_from(pid).ok());

        let (input_tx, input_rx) = mpsc::channel(input_cap);
        let (event_tx, event_rx) = mpsc::channel(output_cap);
        let input_budget = InputBudget::new(max_input_bytes);

        let termination = SessionTermination::new(
            #[cfg(unix)]
            pgid,
            #[cfg(unix)]
            Arc::clone(&wake_pipe),
            kill_grace,
            cancel.clone(),
            master,
            input_tx.clone(),
            slot_guard,
            SessionCleanupHandle { _marker: () },
        );

        if let Err((err, unreaped_child)) = spawn_io_threads(
            #[cfg(unix)]
            read_fd,
            #[cfg(unix)]
            wake_pipe,
            #[cfg(not(unix))]
            reader,
            writer,
            input_rx,
            Arc::clone(&input_budget),
            child,
            event_tx,
            Arc::clone(&termination),
        ) {
            termination
                .terminate_unowned_child_and_wait(unreaped_child)
                .await;
            return Err(err);
        }

        // Register the running termination handle unless shutdown won the race.
        let aborted_by_shutdown = {
            let mut state = self.inner.state.lock().unwrap_or_else(|p| p.into_inner());
            if state.closing || cancel.is_cancelled() || cancelled.load(Ordering::Acquire) {
                true
            } else {
                state.sessions.insert(
                    session_id.clone(),
                    SessionSlot::Running {
                        termination: Arc::clone(&termination),
                    },
                );
                false
            }
        };

        if aborted_by_shutdown {
            termination.terminate_and_wait().await;
            return Err(PtyError::ShuttingDown);
        }

        cancel_guard.disarm();
        let session = PtySession::new(
            session_id,
            cwd,
            (size.cols, size.rows),
            input_tx,
            input_budget,
            termination,
        );
        Ok((session, event_rx))
    }

    /// Rejects all future spawns, cancels and terminates every active PTY process
    /// group, and waits (up to a safety upper bound) until all sessions are reaped.
    pub async fn shutdown(&self) {
        self.inner.shutdown.cancel();

        let running_terminations = {
            let mut state = self.inner.state.lock().unwrap_or_else(|p| p.into_inner());
            state.closing = true;
            let mut terms = Vec::new();
            for slot in state.sessions.values() {
                match slot {
                    SessionSlot::Starting { cancel } => cancel.cancel(),
                    SessionSlot::Running { termination } => terms.push(Arc::clone(termination)),
                }
            }
            terms
        };

        for term in running_terminations {
            term.start_termination();
        }

        let upper_bound = self
            .inner
            .config
            .kill_grace
            .saturating_add(SHUTDOWN_IDLE_EXTRA_TIMEOUT);
        let _ = tokio::time::timeout(upper_bound, self.inner.wait_idle()).await;
    }
}

fn should_override_term(term: Option<&str>) -> bool {
    match term {
        None => true,
        Some(val) => {
            let trimmed = val.trim();
            trimmed.is_empty() || trimmed.eq_ignore_ascii_case("dumb")
        }
    }
}

/// Strictly validates that `requested` resolves to an existing directory inside
/// the canonicalized `root` directory.
pub fn validate_cwd(root: &Path, requested: Option<&str>) -> Result<PathBuf, PtyError> {
    let canonical_root = std::fs::canonicalize(root).map_err(|err| PtyError::InvalidRoot {
        path: root.to_path_buf(),
        message: err.to_string(),
    })?;
    let root_meta = std::fs::metadata(&canonical_root).map_err(|err| PtyError::InvalidRoot {
        path: root.to_path_buf(),
        message: err.to_string(),
    })?;
    if !root_meta.is_dir() {
        return Err(PtyError::InvalidRoot {
            path: root.to_path_buf(),
            message: "root path is not a directory".to_owned(),
        });
    }

    let Some(raw) = requested else {
        return Ok(canonical_root);
    };

    if raw.is_empty() || raw.contains('\0') {
        return Err(PtyError::InvalidCwd {
            requested: raw.to_owned(),
            reason: "path must not be empty or contain NUL bytes".to_owned(),
        });
    }

    let requested_path = Path::new(raw);
    if requested_path
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(PtyError::InvalidCwd {
            requested: raw.to_owned(),
            reason: "parent directory traversal (`..`) is not allowed".to_owned(),
        });
    }

    let candidate = if requested_path.is_absolute() {
        requested_path.to_path_buf()
    } else {
        canonical_root.join(requested_path)
    };

    let canonical_candidate =
        std::fs::canonicalize(&candidate).map_err(|err| PtyError::InvalidCwd {
            requested: raw.to_owned(),
            reason: format!("directory does not exist or is inaccessible: {err}"),
        })?;

    let meta = std::fs::metadata(&canonical_candidate).map_err(|err| PtyError::InvalidCwd {
        requested: raw.to_owned(),
        reason: err.to_string(),
    })?;
    if !meta.is_dir() {
        return Err(PtyError::InvalidCwd {
            requested: raw.to_owned(),
            reason: "path is not a directory".to_owned(),
        });
    }

    if !canonical_candidate.starts_with(&canonical_root) {
        return Err(PtyError::InvalidCwd {
            requested: raw.to_owned(),
            reason: "path escapes configured worktree root".to_owned(),
        });
    }

    Ok(canonical_candidate)
}

fn resolve_shell(override_shell: Option<&Path>) -> PathBuf {
    if let Some(shell) = override_shell {
        return shell.to_path_buf();
    }
    if let Some(shell) = std::env::var_os("SHELL") {
        if !shell.is_empty() {
            return PathBuf::from(shell);
        }
    }
    #[cfg(windows)]
    {
        PathBuf::from("cmd.exe")
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("/bin/sh")
    }
}

fn generate_session_id() -> Result<String, PtyError> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|err| PtyError::Rng(err.to_string()))?;
    Ok(hex::encode(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;

    #[test]
    fn overrides_missing_empty_and_dumb_term() {
        assert!(should_override_term(None));
        assert!(should_override_term(Some("")));
        assert!(should_override_term(Some("   ")));
        assert!(should_override_term(Some("dumb")));
        assert!(should_override_term(Some("DUMB")));
        assert!(!should_override_term(Some("xterm-256color")));
        assert!(!should_override_term(Some("screen-256color")));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancelling_spawn_mid_flight_reaps_child_before_releasing_slot() {
        let root_dir = tempfile::tempdir().expect("root dir");
        let mut cfg = PtyConfig::new(root_dir.path().to_path_buf());
        cfg.shell = Some(PathBuf::from("/bin/sh"));
        cfg.kill_grace = Duration::from_millis(150);
        let manager = PtyManager::new(cfg);

        let spawned_pid = Arc::new(std::sync::Mutex::new(None::<i32>));
        let pid_slot = Arc::clone(&spawned_pid);
        let entered_barrier = Arc::new(Barrier::new(2));
        let resume_barrier = Arc::new(Barrier::new(2));
        let entered_hook = Arc::clone(&entered_barrier);
        let resume_hook = Arc::clone(&resume_barrier);

        let hook: AfterSpawnHook = Arc::new(move |pid| {
            *pid_slot.lock().unwrap_or_else(|p| p.into_inner()) =
                pid.and_then(|p| i32::try_from(p).ok());
            entered_hook.wait();
            resume_hook.wait();
        });

        let cancel = CancellationToken::new();
        let spawn_manager = manager.clone();
        let spawn_cancel = cancel.clone();
        let spawn_task = tokio::spawn(async move {
            tokio::select! {
                biased;
                _ = spawn_cancel.cancelled() => Err(PtyError::ShuttingDown),
                res = spawn_manager.spawn_with_hook(None, 80, 24, Some(hook)) => res,
            }
        });

        // Wait until `spawn_command` has definitely forked the child process.
        tokio::task::spawn_blocking(move || entered_barrier.wait())
            .await
            .expect("entered barrier");

        let child_pid = spawned_pid
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .expect("child pid recorded");

        // Cancel `spawn()` while `spawn_blocking` is paused after `spawn_command`.
        cancel.cancel();
        let outcome = spawn_task.await.expect("spawn task join");
        assert!(matches!(outcome, Err(PtyError::ShuttingDown)));

        // Slot MUST still be held while blocking thread is paused so shutdown cannot return early.
        assert_eq!(manager.active_count(), 1);

        // Start shutdown concurrently while releasing the blocking hook.
        let shutdown_manager = manager.clone();
        let shutdown_task = tokio::spawn(async move {
            shutdown_manager.shutdown().await;
        });

        tokio::task::spawn_blocking(move || resume_barrier.wait())
            .await
            .expect("resume barrier");

        shutdown_task.await.expect("shutdown join");

        assert_eq!(manager.active_count(), 0);
        // SAFETY: signal 0 probes existence without delivering a signal.
        let rc = unsafe { libc::kill(child_pid, 0) };
        assert_ne!(
            rc, 0,
            "child {child_pid} must be dead after cancelled spawn + shutdown"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn dropping_unclaimed_prepared_spawn_reaps_child_before_releasing_slot() {
        let root_dir = tempfile::tempdir().expect("root dir");
        let mut cfg = PtyConfig::new(root_dir.path().to_path_buf());
        cfg.shell = Some(PathBuf::from("/bin/sh"));
        cfg.kill_grace = Duration::from_millis(150);
        let manager = PtyManager::new(cfg);

        // Reserve a manager slot just like `spawn_with_hook` does.
        let slot_id = "unclaimed-test-slot".to_owned();
        let slot_guard = {
            let mut state = manager
                .inner
                .state
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            state.sessions.insert(
                slot_id.clone(),
                SessionSlot::Starting {
                    cancel: CancellationToken::new(),
                },
            );
            ActiveSlotGuard {
                id: slot_id,
                inner: Arc::clone(&manager.inner),
            }
        };

        let pty_system = native_pty_system();
        let pair = pty_system.openpty(clamp_pty_size(80, 24)).expect("openpty");
        let mut cmd = CommandBuilder::new("/bin/sh");
        cmd.cwd(root_dir.path());
        cmd.args(["-c", "trap '' TERM; sleep 60"]);
        let child = pair.slave.spawn_command(cmd).expect("spawn child");
        drop(pair.slave);
        let child_pid = i32::try_from(child.process_id().expect("child pid")).expect("pid i32");
        let read_fd = OwnedFd::dup_master(pair.master.as_ref()).expect("dup master");
        let wake_pipe = Arc::new(WakePipe::new().expect("wake pipe"));
        let writer = pair.master.take_writer().expect("take writer");

        let prepared = PreparedSpawn {
            cwd: Some(root_dir.path().to_path_buf()),
            master: Some(pair.master),
            child: Some(child),
            read_fd: Some(read_fd),
            wake_pipe: Some(wake_pipe),
            writer: Some(writer),
            slot_guard: Some(slot_guard),
            kill_grace: Duration::from_millis(150),
        };

        // Drop without claiming (simulates `JoinHandle` dropped after `spawn_blocking` returned).
        drop(prepared);

        // `shutdown()` MUST wait until the cleanup thread finishes reaping the child.
        manager.shutdown().await;
        assert_eq!(manager.active_count(), 0);
        // SAFETY: signal 0 probes existence without delivering a signal.
        let rc = unsafe { libc::kill(child_pid, 0) };
        assert_ne!(
            rc, 0,
            "SIGTERM-ignoring child {child_pid} must be reaped when unclaimed PreparedSpawn drops"
        );
    }
}
