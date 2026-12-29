use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use portable_pty::{MasterPty, PtySize};
use tokio::sync::{mpsc, oneshot, Notify};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::error::PtyError;
use crate::manager::{ActiveSlotGuard, SessionCleanupHandle};

pub const MIN_COLS: u16 = 1;
pub const MAX_COLS: u16 = 500;
pub const DEFAULT_COLS: u16 = 80;

pub const MIN_ROWS: u16 = 1;
pub const MAX_ROWS: u16 = 500;
pub const DEFAULT_ROWS: u16 = 24;

const GROUP_POLL_INTERVAL: Duration = Duration::from_millis(10);
const POST_SIGKILL_POLL_LIMIT: Duration = Duration::from_millis(300);
const READER_EXIT_WAIT_LIMIT: Duration = Duration::from_millis(200);
const EXITED_RETRY_INTERVAL: Duration = Duration::from_millis(5);

/// Clamps terminal dimensions to sane bounds (`1..=500` for both columns and rows).
pub fn clamp_pty_size(cols: u16, rows: u16) -> PtySize {
    PtySize {
        cols: cols.clamp(MIN_COLS, MAX_COLS),
        rows: rows.clamp(MIN_ROWS, MAX_ROWS),
        pixel_width: 0,
        pixel_height: 0,
    }
}

/// Process exit outcome emitted once the PTY leader exits and output drains.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PtyExitStatus {
    pub exit_code: Option<i32>,
    pub signal: Option<String>,
}

/// Events streamed from a running PTY session to its owning human WebSocket task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PtyEvent {
    Output(String),
    Exited(PtyExitStatus),
}

pub(crate) enum PtyInputCommand {
    Write(Vec<u8>),
    Shutdown,
}

/// RAII self-pipe used on Unix to wake `coranto-pty-read` out of `poll()`
/// immediately on session termination so its duplicated master fd is released
/// and the kernel delivers `SIGHUP` to job-control children.
#[cfg(unix)]
pub(crate) struct WakePipe {
    read_fd: i32,
    write_fd: i32,
    woken: AtomicBool,
}

#[cfg(unix)]
impl WakePipe {
    pub(crate) fn new() -> Result<Self, PtyError> {
        let mut fds = [0i32; 2];
        // SAFETY: valid 2-element stack buffer.
        let rc = unsafe { libc::pipe(fds.as_mut_ptr()) };
        if rc != 0 {
            return Err(PtyError::Io(std::io::Error::last_os_error()));
        }
        for fd in fds {
            set_cloexec_and_nonblock(fd);
        }
        Ok(Self {
            read_fd: fds[0],
            write_fd: fds[1],
            woken: AtomicBool::new(false),
        })
    }

    pub(crate) fn read_fd(&self) -> i32 {
        self.read_fd
    }

    pub(crate) fn wake(&self) {
        if self.woken.swap(true, Ordering::AcqRel) {
            return;
        }
        let byte: u8 = 1;
        // SAFETY: `write_fd` stays open for the lifetime of `WakePipe` (held by
        // `Arc` until Drop) and is non-blocking.
        unsafe {
            let _ = libc::write(self.write_fd, (&byte as *const u8).cast(), 1);
        }
    }
}

#[cfg(unix)]
impl Drop for WakePipe {
    fn drop(&mut self) {
        // SAFETY: `WakePipe` uniquely owns both pipe descriptors.
        unsafe {
            let _ = libc::close(self.read_fd);
            let _ = libc::close(self.write_fd);
        }
    }
}

#[cfg(unix)]
pub(crate) struct OwnedFd {
    fd: i32,
}

#[cfg(unix)]
impl OwnedFd {
    pub(crate) fn dup_master(master: &dyn MasterPty) -> Result<Self, PtyError> {
        let raw = master.as_raw_fd().ok_or_else(|| {
            PtyError::SpawnFailed("PTY master lacks raw file descriptor".to_owned())
        })?;
        // SAFETY: `raw` is borrowed from live `master`.
        let dup = unsafe { libc::dup(raw) };
        if dup < 0 {
            return Err(PtyError::Io(std::io::Error::last_os_error()));
        }
        // Only set FD_CLOEXEC (per-fd). Do NOT set O_NONBLOCK because `dup()` shares
        // the open file description with `master`/`writer`, and making `writer`
        // non-blocking causes `write_all()` to fail spuriously with EAGAIN on large writes.
        // `coranto-pty-read` relies on `poll([read_fd, wake_pipe])` to stay interruptible.
        set_cloexec(dup);
        Ok(Self { fd: dup })
    }

    pub(crate) fn raw(&self) -> i32 {
        self.fd
    }
}

#[cfg(unix)]
impl Drop for OwnedFd {
    fn drop(&mut self) {
        // SAFETY: `OwnedFd` uniquely owns `self.fd`.
        unsafe {
            let _ = libc::close(self.fd);
        }
    }
}

#[cfg(unix)]
fn set_cloexec(fd: i32) {
    // SAFETY: standard fcntl operation on a valid descriptor owned by this process.
    unsafe {
        let fd_flags = libc::fcntl(fd, libc::F_GETFD);
        if fd_flags >= 0 {
            let _ = libc::fcntl(fd, libc::F_SETFD, fd_flags | libc::FD_CLOEXEC);
        }
    }
}

#[cfg(unix)]
fn set_cloexec_and_nonblock(fd: i32) {
    set_cloexec(fd);
    // SAFETY: standard fcntl operations on a valid descriptor owned by this process.
    unsafe {
        let status_flags = libc::fcntl(fd, libc::F_GETFL);
        if status_flags >= 0 {
            let _ = libc::fcntl(fd, libc::F_SETFL, status_flags | libc::O_NONBLOCK);
        }
    }
}

/// Shared byte-budget tracker bounding total queued/in-flight input bytes per session.
#[derive(Debug)]
pub(crate) struct InputBudget {
    queued_bytes: AtomicUsize,
    max_bytes: usize,
}

impl InputBudget {
    pub(crate) fn new(max_bytes: usize) -> Arc<Self> {
        Arc::new(Self {
            queued_bytes: AtomicUsize::new(0),
            max_bytes: max_bytes.max(1),
        })
    }

    pub(crate) fn try_reserve(&self, len: usize) -> bool {
        if len > self.max_bytes {
            return false;
        }
        let mut current = self.queued_bytes.load(Ordering::Acquire);
        loop {
            let Some(next) = current.checked_add(len) else {
                return false;
            };
            if next > self.max_bytes {
                return false;
            }
            match self.queued_bytes.compare_exchange_weak(
                current,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return true,
                Err(observed) => current = observed,
            }
        }
    }

    pub(crate) fn release(&self, len: usize) {
        let mut current = self.queued_bytes.load(Ordering::Acquire);
        loop {
            let next = current.saturating_sub(len);
            match self.queued_bytes.compare_exchange_weak(
                current,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return,
                Err(observed) => current = observed,
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn queued(&self) -> usize {
        self.queued_bytes.load(Ordering::Acquire)
    }
}

/// Shared termination controller used by both `PtySession` and `PtyManager::shutdown`.
///
/// Guarantees idempotent process-group termination (including interactive job-control
/// foreground and session process groups), unblocks `coranto-pty-read` via its wakeup
/// pipe so the master fd closes promptly, and releases the manager slot only after
/// the leader is reaped and target groups have terminated.
pub(crate) struct SessionTermination {
    #[cfg(unix)]
    pgid: Option<i32>,
    #[cfg(unix)]
    wake_pipe: Option<Arc<WakePipe>>,
    kill_grace: Duration,
    cancel: CancellationToken,
    runtime_handle: Option<tokio::runtime::Handle>,
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    input_tx: Mutex<Option<mpsc::Sender<PtyInputCommand>>>,
    exit_status: Mutex<Option<PtyExitStatus>>,
    leader_exited: AtomicBool,
    leader_notify: Notify,
    reaper_active: AtomicBool,
    reader_exited: AtomicBool,
    reader_notify: Notify,
    termination_started: AtomicBool,
    cleanup_task: Mutex<Option<JoinHandle<()>>>,
    cleanup_done: Arc<Notify>,
    finished: AtomicBool,
    slot_guard: Mutex<Option<ActiveSlotGuard>>,
    cleanup_handle: Mutex<Option<SessionCleanupHandle>>,
}

impl SessionTermination {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        #[cfg(unix)] pgid: Option<i32>,
        #[cfg(unix)] wake_pipe: Arc<WakePipe>,
        kill_grace: Duration,
        cancel: CancellationToken,
        master: Box<dyn MasterPty + Send>,
        input_tx: mpsc::Sender<PtyInputCommand>,
        slot_guard: ActiveSlotGuard,
        cleanup_handle: SessionCleanupHandle,
    ) -> Arc<Self> {
        let runtime_handle = tokio::runtime::Handle::try_current().ok();
        Arc::new(Self {
            #[cfg(unix)]
            pgid,
            #[cfg(unix)]
            wake_pipe: Some(wake_pipe),
            kill_grace,
            cancel,
            runtime_handle,
            master: Mutex::new(Some(master)),
            input_tx: Mutex::new(Some(input_tx)),
            exit_status: Mutex::new(None),
            leader_exited: AtomicBool::new(false),
            leader_notify: Notify::new(),
            reaper_active: AtomicBool::new(false),
            reader_exited: AtomicBool::new(false),
            reader_notify: Notify::new(),
            termination_started: AtomicBool::new(false),
            cleanup_task: Mutex::new(None),
            cleanup_done: Arc::new(Notify::new()),
            finished: AtomicBool::new(false),
            slot_guard: Mutex::new(Some(slot_guard)),
            cleanup_handle: Mutex::new(Some(cleanup_handle)),
        })
    }

    pub(crate) fn mark_reaper_active(&self) {
        self.reaper_active.store(true, Ordering::Release);
    }

    pub(crate) fn mark_leader_exited(&self, status: PtyExitStatus) {
        *self.exit_status.lock().unwrap_or_else(|p| p.into_inner()) = Some(status);
        self.leader_exited.store(true, Ordering::Release);
        self.leader_notify.notify_waiters();
    }

    pub(crate) fn mark_reaper_done(&self) {
        self.leader_exited.store(true, Ordering::Release);
        self.leader_notify.notify_waiters();
    }

    pub(crate) fn exit_status(&self) -> Option<PtyExitStatus> {
        self.exit_status
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub(crate) fn is_leader_exited(&self) -> bool {
        self.leader_exited.load(Ordering::Acquire)
    }

    pub(crate) fn mark_reader_exited(&self) {
        self.reader_exited.store(true, Ordering::Release);
        self.reader_notify.notify_waiters();
    }

    pub(crate) fn is_termination_started(&self) -> bool {
        self.termination_started.load(Ordering::Acquire)
    }

    pub(crate) fn resize(&self, cols: u16, rows: u16) -> Result<(u16, u16), PtyError> {
        let size = clamp_pty_size(cols, rows);
        let guard = self.master.lock().unwrap_or_else(|p| p.into_inner());
        let Some(master) = guard.as_ref() else {
            return Err(PtyError::SessionClosed);
        };
        master
            .resize(size)
            .map_err(|err| PtyError::ResizeFailed(err.to_string()))?;
        Ok((size.cols, size.rows))
    }

    #[cfg(unix)]
    fn collect_target_pgids(&self) -> Vec<i32> {
        let fg_pgid = {
            let guard = self.master.lock().unwrap_or_else(|p| p.into_inner());
            guard.as_ref().and_then(|m| m.process_group_leader())
        };
        collect_pgids_for_session(self.pgid, fg_pgid)
    }

    pub(crate) fn drop_io_handles(&self) {
        #[cfg(unix)]
        if let Some(pipe) = self.wake_pipe.as_ref() {
            pipe.wake();
        }
        if let Some(tx) = self
            .input_tx
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
        {
            let _ = tx.try_send(PtyInputCommand::Shutdown);
        }
        let _ = self.master.lock().unwrap_or_else(|p| p.into_inner()).take();
    }

    /// Triggers idempotent termination and waits until target process groups are
    /// dead, the leader is reaped, and the manager slot has been released.
    pub(crate) async fn terminate_and_wait(self: &Arc<Self>) {
        self.start_termination();
        loop {
            let notified = self.cleanup_done.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.finished.load(Ordering::Acquire) {
                return;
            }
            notified.await;
        }
    }

    /// Terminates and reaps a child that was never handed off to a reaper thread
    /// (for example when `spawn_io_threads` fails to spawn an OS thread).
    pub(crate) async fn terminate_unowned_child_and_wait(
        self: &Arc<Self>,
        child: Box<dyn portable_pty::Child + Send + Sync>,
    ) {
        if self.termination_started.swap(true, Ordering::AcqRel) {
            return;
        }
        self.cancel.cancel();
        #[cfg(unix)]
        if let Some(pipe) = self.wake_pipe.as_ref() {
            pipe.wake();
        }
        if let Some(tx) = self
            .input_tx
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
        {
            let _ = tx.try_send(PtyInputCommand::Shutdown);
        }
        let master = self.master.lock().unwrap_or_else(|p| p.into_inner()).take();
        let kill_grace = self.kill_grace;
        let this = Arc::clone(self);
        let _ = tokio::task::spawn_blocking(move || {
            if let Some(m) = master {
                terminate_spawned_child_blocking(child, m, kill_grace);
            } else {
                let mut child = child;
                let _ = child.kill();
                let _ = child.wait();
            }
            this.finish_tracking();
        })
        .await;
    }

    /// Synchronously delivers `SIGHUP` + `SIGTERM` to the child session's process
    /// groups (including any interactive job-control foreground/background groups),
    /// wakes the reader thread, and ensures an independent Tokio cleanup task
    /// finishes `SIGKILL` escalation and slot release.
    pub(crate) fn start_termination(self: &Arc<Self>) {
        if self.termination_started.swap(true, Ordering::AcqRel) {
            return;
        }
        self.cancel.cancel();

        #[cfg(unix)]
        let initial_pgids = self.collect_target_pgids();

        // Wake the reader thread immediately so its duplicated master fd closes promptly.
        #[cfg(unix)]
        if let Some(pipe) = self.wake_pipe.as_ref() {
            pipe.wake();
        }

        #[cfg(unix)]
        for &pgid in &initial_pgids {
            send_signal_to_group(pgid, libc::SIGHUP);
            send_signal_to_group(pgid, libc::SIGTERM);
        }

        let this = Arc::clone(self);
        let rt_handle = tokio::runtime::Handle::try_current()
            .ok()
            .or_else(|| self.runtime_handle.clone());
        if let Some(handle) = rt_handle {
            let task = handle.spawn(async move {
                this.run_cleanup(
                    #[cfg(unix)]
                    initial_pgids,
                )
                .await;
            });
            *self.cleanup_task.lock().unwrap_or_else(|p| p.into_inner()) = Some(task);
        } else {
            // No Tokio runtime active: run grace-period escalation and reap wait
            // on a helper OS thread so `coranto-pty-read` releases its master fd
            // immediately while honoring `kill_grace` and waiting for `child.wait()`.
            #[cfg(unix)]
            let fallback_pgids = initial_pgids.clone();
            let thread_term = Arc::clone(&this);
            let spawned = std::thread::Builder::new()
                .name("coranto-pty-cleanup".to_owned())
                .spawn(move || {
                    thread_term.run_cleanup_blocking(
                        #[cfg(unix)]
                        fallback_pgids,
                    );
                });
            if spawned.is_err() {
                this.run_cleanup_blocking(
                    #[cfg(unix)]
                    initial_pgids,
                );
            }
        }
    }

    fn run_cleanup_blocking(self: &Arc<Self>, #[cfg(unix)] initial_pgids: Vec<i32>) {
        let deadline = std::time::Instant::now() + self.kill_grace;
        self.drop_io_handles();

        let reader_deadline = std::time::Instant::now() + READER_EXIT_WAIT_LIMIT;
        while !self.reader_exited.load(Ordering::Acquire)
            && std::time::Instant::now() < reader_deadline
        {
            std::thread::sleep(GROUP_POLL_INTERVAL);
        }

        while !self.is_leader_exited() && std::time::Instant::now() < deadline {
            std::thread::sleep(GROUP_POLL_INTERVAL);
        }
        let leader_done = self.is_leader_exited();

        #[cfg(unix)]
        let mut pgids = initial_pgids;
        #[cfg(unix)]
        {
            for p in collect_pgids_for_session(self.pgid, None) {
                if !pgids.contains(&p) {
                    pgids.push(p);
                }
            }
            if leader_done {
                while pgids.iter().copied().any(process_group_alive)
                    && std::time::Instant::now() < deadline
                {
                    std::thread::sleep(GROUP_POLL_INTERVAL);
                }
            }
        }

        #[cfg(unix)]
        let need_sigkill = !leader_done || pgids.iter().copied().any(process_group_alive);
        #[cfg(not(unix))]
        let need_sigkill = !leader_done;

        if need_sigkill {
            #[cfg(unix)]
            {
                for p in collect_pgids_for_session(self.pgid, None) {
                    if !pgids.contains(&p) {
                        pgids.push(p);
                    }
                }
                for &pgid in &pgids {
                    send_signal_to_group(pgid, libc::SIGKILL);
                }
            }
            if !leader_done && self.reaper_active.load(Ordering::Acquire) {
                while !self.is_leader_exited() {
                    std::thread::sleep(GROUP_POLL_INTERVAL);
                }
            }
            #[cfg(unix)]
            {
                let kill_deadline = std::time::Instant::now() + POST_SIGKILL_POLL_LIMIT;
                while pgids.iter().copied().any(process_group_alive)
                    && std::time::Instant::now() < kill_deadline
                {
                    std::thread::sleep(GROUP_POLL_INTERVAL);
                }
            }
        }

        self.finish_tracking();
    }

    async fn run_cleanup(self: &Arc<Self>, #[cfg(unix)] initial_pgids: Vec<i32>) {
        let deadline = Instant::now() + self.kill_grace;

        // Release master/writer fds and wake the reader thread so the kernel closes
        // the master side of the PTY and sends SIGHUP to the controlling session.
        self.drop_io_handles();
        let _ = self
            .wait_reader_until(Instant::now() + READER_EXIT_WAIT_LIMIT)
            .await;

        let leader_done = self.wait_leader_until(deadline).await;

        #[cfg(unix)]
        let mut pgids = initial_pgids;
        #[cfg(unix)]
        {
            for p in collect_pgids_for_session(self.pgid, None) {
                if !pgids.contains(&p) {
                    pgids.push(p);
                }
            }
            if leader_done {
                while pgids.iter().copied().any(process_group_alive) && Instant::now() < deadline {
                    tokio::time::sleep(GROUP_POLL_INTERVAL).await;
                }
            }
        }

        #[cfg(unix)]
        let need_sigkill = !leader_done || pgids.iter().copied().any(process_group_alive);
        #[cfg(not(unix))]
        let need_sigkill = !leader_done;

        if need_sigkill {
            #[cfg(unix)]
            {
                for p in collect_pgids_for_session(self.pgid, None) {
                    if !pgids.contains(&p) {
                        pgids.push(p);
                    }
                }
                for &pgid in &pgids {
                    send_signal_to_group(pgid, libc::SIGKILL);
                }
            }
            if !leader_done && self.reaper_active.load(Ordering::Acquire) {
                // Wait until `coranto-pty-reap` finishes `child.wait()` (or unwinds
                // via `ReaperDoneGuard`) so the session slot is never released early.
                self.wait_leader_reaped().await;
            }
            #[cfg(unix)]
            {
                let kill_deadline = Instant::now() + POST_SIGKILL_POLL_LIMIT;
                while pgids.iter().copied().any(process_group_alive)
                    && Instant::now() < kill_deadline
                {
                    tokio::time::sleep(GROUP_POLL_INTERVAL).await;
                }
            }
        }

        self.finish_tracking();
    }

    async fn wait_leader_reaped(&self) {
        loop {
            let notified = self.leader_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.is_leader_exited() {
                return;
            }
            notified.await;
        }
    }

    async fn wait_leader_until(&self, deadline: Instant) -> bool {
        loop {
            let notified = self.leader_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.is_leader_exited() {
                return true;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return self.is_leader_exited();
            }
        }
    }

    async fn wait_reader_until(&self, deadline: Instant) -> bool {
        loop {
            let notified = self.reader_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.reader_exited.load(Ordering::Acquire) {
                return true;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return self.reader_exited.load(Ordering::Acquire);
            }
        }
    }

    fn finish_tracking(&self) {
        if self.finished.swap(true, Ordering::AcqRel) {
            return;
        }
        let _ = self
            .cleanup_handle
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        let _ = self
            .slot_guard
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        self.cleanup_done.notify_waiters();
    }
}

/// Handle to an active human-only interactive PTY session.
///
/// Dropping this handle without calling [`PtySession::close`] automatically
/// terminates the spawned shell's session and job-control process groups.
pub struct PtySession {
    id: String,
    cwd: PathBuf,
    size: Mutex<(u16, u16)>,
    input_tx: mpsc::Sender<PtyInputCommand>,
    input_budget: Arc<InputBudget>,
    termination: Arc<SessionTermination>,
}

impl PtySession {
    pub(crate) fn new(
        id: String,
        cwd: PathBuf,
        initial_size: (u16, u16),
        input_tx: mpsc::Sender<PtyInputCommand>,
        input_budget: Arc<InputBudget>,
        termination: Arc<SessionTermination>,
    ) -> Self {
        Self {
            id,
            cwd,
            size: Mutex::new(initial_size),
            input_tx,
            input_budget,
            termination,
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    pub fn size(&self) -> (u16, u16) {
        *self.size.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn exit_status(&self) -> Option<PtyExitStatus> {
        self.termination.exit_status()
    }

    #[cfg(unix)]
    pub fn process_group_id(&self) -> Option<i32> {
        self.termination.pgid
    }

    /// Non-blocking input enqueue respecting both channel capacity and the
    /// session's total byte budget. Never stalls the caller's `select!` loop.
    pub fn try_write_input(&self, data: &str) -> Result<(), PtyError> {
        if data.is_empty() {
            return Ok(());
        }
        let len = data.len();
        if !self.input_budget.try_reserve(len) {
            return Err(PtyError::InputBufferFull);
        }
        match self
            .input_tx
            .try_send(PtyInputCommand::Write(data.as_bytes().to_vec()))
        {
            Ok(()) => Ok(()),
            Err(mpsc::error::TrySendError::Full(_)) => {
                self.input_budget.release(len);
                Err(PtyError::InputBufferFull)
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                self.input_budget.release(len);
                Err(PtyError::SessionClosed)
            }
        }
    }

    /// Writes UTF-8 input bytes to the PTY master without blocking Tokio workers.
    /// Rejects immediately with [`PtyError::InputBufferFull`] if `data` exceeds the
    /// configured input byte budget. Releases the reserved budget if the future is
    /// cancelled while awaiting channel capacity.
    pub async fn write_input(&self, data: &str) -> Result<(), PtyError> {
        if data.is_empty() {
            return Ok(());
        }
        let len = data.len();
        if !self.input_budget.try_reserve(len) {
            return Err(PtyError::InputBufferFull);
        }
        let mut guard = InputBudgetGuard {
            budget: &self.input_budget,
            len,
            armed: true,
        };
        if self
            .input_tx
            .send(PtyInputCommand::Write(data.as_bytes().to_vec()))
            .await
            .is_err()
        {
            return Err(PtyError::SessionClosed);
        }
        guard.armed = false;
        Ok(())
    }

    /// Resizes the PTY window, clamping dimensions to `1..=500`.
    pub async fn resize(&self, cols: u16, rows: u16) -> Result<(u16, u16), PtyError> {
        let term = Arc::clone(&self.termination);
        let applied = tokio::task::spawn_blocking(move || term.resize(cols, rows))
            .await
            .map_err(|err| PtyError::ResizeFailed(err.to_string()))??;
        *self.size.lock().unwrap_or_else(|p| p.into_inner()) = applied;
        Ok(applied)
    }

    /// Terminates the PTY process groups, reaps the leader process, and releases
    /// the session slot in `PtyManager`.
    pub async fn close(self) -> Result<(), PtyError> {
        self.termination.terminate_and_wait().await;
        Ok(())
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        self.termination.start_termination();
    }
}

/// Incremental UTF-8 decoder that buffers trailing incomplete multi-byte
/// sequences across arbitrary PTY `read()` chunk boundaries.
#[derive(Default)]
pub(crate) struct Utf8StreamDecoder {
    pending: Vec<u8>,
}

impl Utf8StreamDecoder {
    pub(crate) fn push(&mut self, bytes: &[u8]) -> String {
        let mut combined;
        let slice: &[u8] = if self.pending.is_empty() {
            bytes
        } else {
            combined = Vec::with_capacity(self.pending.len() + bytes.len());
            combined.extend_from_slice(&self.pending);
            combined.extend_from_slice(bytes);
            self.pending.clear();
            &combined
        };

        let mut out = String::new();
        let mut remaining = slice;
        while !remaining.is_empty() {
            match std::str::from_utf8(remaining) {
                Ok(valid) => {
                    out.push_str(valid);
                    break;
                }
                Err(err) => {
                    let valid_up_to = err.valid_up_to();
                    if valid_up_to > 0 {
                        // SAFETY: `valid_up_to` is guaranteed to lie on a UTF-8 boundary.
                        let valid =
                            unsafe { std::str::from_utf8_unchecked(&remaining[..valid_up_to]) };
                        out.push_str(valid);
                    }
                    match err.error_len() {
                        Some(invalid_len) => {
                            out.push(char::REPLACEMENT_CHARACTER);
                            remaining = &remaining[valid_up_to + invalid_len..];
                        }
                        None => {
                            // Incomplete UTF-8 sequence at chunk end: hold for next read.
                            self.pending.extend_from_slice(&remaining[valid_up_to..]);
                            break;
                        }
                    }
                }
            }
        }
        out
    }

    pub(crate) fn finish(&mut self) -> Option<String> {
        if self.pending.is_empty() {
            return None;
        }
        let leftover = std::mem::take(&mut self.pending);
        Some(String::from_utf8_lossy(&leftover).into_owned())
    }
}

struct InputBudgetGuard<'a> {
    budget: &'a InputBudget,
    len: usize,
    armed: bool,
}

impl Drop for InputBudgetGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.budget.release(self.len);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_io_threads(
    #[cfg(unix)] read_fd: OwnedFd,
    #[cfg(unix)] wake_pipe: Arc<WakePipe>,
    #[cfg(not(unix))] mut reader: Box<dyn std::io::Read + Send>,
    mut writer: Box<dyn Write + Send>,
    mut input_rx: mpsc::Receiver<PtyInputCommand>,
    input_budget: Arc<InputBudget>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    event_tx: mpsc::Sender<PtyEvent>,
    termination: Arc<SessionTermination>,
) -> Result<(), (PtyError, Box<dyn portable_pty::Child + Send + Sync>)> {
    let (reader_done_tx, reader_done_rx) = oneshot::channel::<()>();

    let writer_term = Arc::clone(&termination);
    let writer_budget = Arc::clone(&input_budget);
    if let Err(err) = std::thread::Builder::new()
        .name("coranto-pty-write".to_owned())
        .spawn(move || {
            while let Some(cmd) = input_rx.blocking_recv() {
                match cmd {
                    PtyInputCommand::Write(bytes) => {
                        let len = bytes.len();
                        let res = writer.write_all(&bytes).and_then(|()| writer.flush());
                        writer_budget.release(len);
                        if res.is_err() {
                            break;
                        }
                    }
                    PtyInputCommand::Shutdown => break,
                }
            }
            // Close receiver before draining so no concurrent send can leak accounted bytes.
            input_rx.close();
            while let Ok(cmd) = input_rx.try_recv() {
                if let PtyInputCommand::Write(bytes) = cmd {
                    writer_budget.release(bytes.len());
                }
            }
            drop(writer);
            drop(writer_term);
        })
    {
        return Err((
            PtyError::SpawnFailed(format!("failed to spawn PTY writer thread: {err}")),
            child,
        ));
    }

    let reader_term = Arc::clone(&termination);
    let reader_event_tx = event_tx.clone();
    if let Err(err) = std::thread::Builder::new()
        .name("coranto-pty-read".to_owned())
        .spawn(move || {
            let mut decoder = Utf8StreamDecoder::default();
            #[cfg(unix)]
            run_unix_reader_loop(
                &read_fd,
                &wake_pipe,
                &mut decoder,
                &reader_event_tx,
                &reader_term,
            );

            #[cfg(not(unix))]
            {
                let mut buf = [0u8; 8192];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            let text = decoder.push(&buf[..n]);
                            if !text.is_empty()
                                && !send_output_interruptible(&reader_event_tx, text, &reader_term)
                            {
                                reader_term.start_termination();
                                break;
                            }
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
            }

            if let Some(tail) = decoder.finish() {
                let _ = reader_event_tx.try_send(PtyEvent::Output(tail));
            }
            // Drop `read_fd` before notifying so the kernel sees all master fds closed.
            #[cfg(unix)]
            drop(read_fd);
            reader_term.mark_reader_exited();
            let _ = reader_done_tx.send(());
        })
    {
        return Err((
            PtyError::SpawnFailed(format!("failed to spawn PTY reader thread: {err}")),
            child,
        ));
    }

    let reaper_term = Arc::clone(&termination);
    let reaper_child = Arc::new(Mutex::new(Some(child)));
    let thread_child = Arc::clone(&reaper_child);
    termination.mark_reaper_active();
    struct ReaperDoneGuard(Arc<SessionTermination>);
    impl Drop for ReaperDoneGuard {
        fn drop(&mut self) {
            self.0.mark_reaper_done();
        }
    }
    if let Err(err) = std::thread::Builder::new()
        .name("coranto-pty-reap".to_owned())
        .spawn(move || {
            let _done_guard = ReaperDoneGuard(Arc::clone(&reaper_term));
            let Some(mut child) = thread_child
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .take()
            else {
                return;
            };
            let exit_status = match child.wait() {
                Ok(status) => {
                    if let Some(sig) = status.signal() {
                        PtyExitStatus {
                            exit_code: None,
                            signal: Some(sig.to_owned()),
                        }
                    } else {
                        PtyExitStatus {
                            exit_code: i32::try_from(status.exit_code()).ok(),
                            signal: None,
                        }
                    }
                }
                Err(_) => PtyExitStatus {
                    exit_code: None,
                    signal: None,
                },
            };

            reaper_term.mark_leader_exited(exit_status.clone());

            // Wait briefly for the reader thread to flush buffered output before `Exited`.
            let drain_deadline = std::time::Instant::now() + Duration::from_millis(100);
            let mut reader_done_rx = reader_done_rx;
            while std::time::Instant::now() < drain_deadline {
                match reader_done_rx.try_recv() {
                    Ok(()) | Err(oneshot::error::TryRecvError::Closed) => break,
                    Err(oneshot::error::TryRecvError::Empty) => {
                        std::thread::sleep(EXITED_RETRY_INTERVAL);
                    }
                }
            }

            // Deliver `Exited` reliably while consumer is active (do not silently drop
            // when `event_tx` is temporarily full). Abort immediately if consumer closed
            // or explicit termination started so shutdown can never deadlock.
            let mut pending_exit = Some(PtyEvent::Exited(exit_status));
            while let Some(ev) = pending_exit.take() {
                match event_tx.try_send(ev) {
                    Ok(()) => break,
                    Err(mpsc::error::TrySendError::Closed(_)) => break,
                    Err(mpsc::error::TrySendError::Full(returned)) => {
                        if reaper_term.is_termination_started() {
                            break;
                        }
                        pending_exit = Some(returned);
                        std::thread::sleep(EXITED_RETRY_INTERVAL);
                    }
                }
            }

            // Ensure any residual job-control/session process-group members are cleaned up.
            reaper_term.start_termination();
        })
    {
        termination.mark_reaper_done();
        if let Some(child) = reaper_child
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
        {
            return Err((
                PtyError::SpawnFailed(format!("failed to spawn PTY reaper thread: {err}")),
                child,
            ));
        }
    }

    Ok(())
}

fn send_output_interruptible(
    event_tx: &mpsc::Sender<PtyEvent>,
    text: String,
    term: &SessionTermination,
) -> bool {
    let mut pending = Some(PtyEvent::Output(text));
    while let Some(ev) = pending.take() {
        match event_tx.try_send(ev) {
            Ok(()) => return true,
            Err(mpsc::error::TrySendError::Closed(_)) => return false,
            Err(mpsc::error::TrySendError::Full(returned)) => {
                if term.is_termination_started() {
                    return false;
                }
                pending = Some(returned);
                std::thread::sleep(EXITED_RETRY_INTERVAL);
            }
        }
    }
    true
}

#[cfg(unix)]
fn run_unix_reader_loop(
    read_fd: &OwnedFd,
    wake_pipe: &WakePipe,
    decoder: &mut Utf8StreamDecoder,
    event_tx: &mpsc::Sender<PtyEvent>,
    term: &Arc<SessionTermination>,
) {
    let mut buf = [0u8; 8192];
    loop {
        let mut poll_fds = [
            libc::pollfd {
                fd: read_fd.raw(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: wake_pipe.read_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
        ];

        // SAFETY: `poll_fds` points to 2 valid stack-allocated descriptors kept alive
        // for the entire duration of the call.
        let rc = unsafe { libc::poll(poll_fds.as_mut_ptr(), 2, -1) };
        if rc < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            break;
        }

        // Shutdown wakeup takes immediate priority so we release `read_fd` without blocking.
        if (poll_fds[1].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR | libc::POLLNVAL))
            != 0
            || term.is_termination_started()
        {
            break;
        }

        let revents = poll_fds[0].revents;
        if (revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0 {
            // `read_fd` is blocking (shared file description with `writer`), so perform
            // exactly one `read()` per `POLLIN` wakeup and return to `poll()` so the
            // shutdown wake pipe is checked between chunks. When `POLLIN | POLLHUP`
            // arrive together, keep looping through `poll()` while `POLLIN` yields data
            // until EOF/`EIO` or wake pipe so trailing output >8 KiB is never truncated.
            // SAFETY: `buf` is valid writable memory of length `buf.len()`.
            let n = unsafe { libc::read(read_fd.raw(), buf.as_mut_ptr().cast(), buf.len()) };
            if n > 0 {
                let count = usize::try_from(n).unwrap_or(0);
                let text = decoder.push(&buf[..count]);
                if !text.is_empty() && !send_output_interruptible(event_tx, text, term) {
                    term.start_termination();
                    return;
                }
                if term.is_termination_started() {
                    return;
                }
                continue;
            } else if n == 0 {
                return;
            } else {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                if err.kind() != std::io::ErrorKind::WouldBlock {
                    // Linux returns EIO on the PTY master once all slave fds close.
                    return;
                }
            }
            if (revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL)) != 0 {
                return;
            }
        }
    }
}

/// Synchronously terminates and reaps a spawned child process group without
/// requiring a Tokio runtime (used when `spawn()` is cancelled or thread spawn fails).
pub(crate) fn terminate_spawned_child_blocking(
    mut child: Box<dyn portable_pty::Child + Send + Sync>,
    master: Box<dyn MasterPty + Send>,
    kill_grace: Duration,
) {
    #[cfg(unix)]
    let pgid = child.process_id().and_then(|pid| i32::try_from(pid).ok());
    #[cfg(unix)]
    let fg_pgid = master.process_group_leader();
    #[cfg(unix)]
    let mut pgids = collect_pgids_for_session(pgid, fg_pgid);

    #[cfg(unix)]
    for &p in &pgids {
        send_signal_to_group(p, libc::SIGHUP);
        send_signal_to_group(p, libc::SIGTERM);
    }
    #[cfg(not(unix))]
    let _ = child.kill();

    drop(master);

    let deadline = std::time::Instant::now() + kill_grace;
    let mut leader_reaped = false;
    while std::time::Instant::now() < deadline {
        if matches!(child.try_wait(), Ok(Some(_)) | Err(_)) {
            leader_reaped = true;
            break;
        }
        std::thread::sleep(GROUP_POLL_INTERVAL);
    }

    #[cfg(unix)]
    {
        for p in collect_pgids_for_session(pgid, None) {
            if !pgids.contains(&p) {
                pgids.push(p);
            }
        }
        if !leader_reaped || pgids.iter().copied().any(process_group_alive) {
            for &p in &pgids {
                send_signal_to_group(p, libc::SIGKILL);
            }
            let _ = child.kill();
        }
        if !leader_reaped {
            let _ = child.wait();
        }
        let kill_deadline = std::time::Instant::now() + POST_SIGKILL_POLL_LIMIT;
        while pgids.iter().copied().any(process_group_alive)
            && std::time::Instant::now() < kill_deadline
        {
            std::thread::sleep(GROUP_POLL_INTERVAL);
        }
    }
    #[cfg(not(unix))]
    if !leader_reaped {
        let _ = child.kill();
        let _ = child.wait();
    }
}

#[cfg(unix)]
pub(crate) fn collect_pgids_for_session(
    session_pgid: Option<i32>,
    fg_pgid: Option<i32>,
) -> Vec<i32> {
    // SAFETY: `getpgrp` is always safe and cannot fail.
    let self_pgid = unsafe { libc::getpgrp() };
    let mut pgids = Vec::new();
    let mut push_unique = |candidate: i32| {
        if candidate > 0 && candidate != self_pgid && !pgids.contains(&candidate) {
            pgids.push(candidate);
        }
    };

    if let Some(p) = session_pgid {
        push_unique(p);
        #[cfg(target_os = "linux")]
        for session_member_pgid in collect_linux_session_pgids(p) {
            push_unique(session_member_pgid);
        }
    }
    if let Some(p) = fg_pgid {
        push_unique(p);
    }
    pgids
}

#[cfg(target_os = "linux")]
fn collect_linux_session_pgids(target_sid: i32) -> Vec<i32> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        // Process `comm` field is enclosed in parentheses and may contain spaces or `)`.
        let Some(close_idx) = stat.rfind(')') else {
            continue;
        };
        let rest = &stat[close_idx + 1..];
        let mut fields = rest.split_whitespace();
        // Fields after `)`: 0=state, 1=ppid, 2=pgrp, 3=session.
        let (Some(_state), Some(_ppid), Some(pgrp_s), Some(sid_s)) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        if let (Ok(pgrp), Ok(sid)) = (pgrp_s.parse::<i32>(), sid_s.parse::<i32>()) {
            if sid == target_sid && pgrp > 0 && !found.contains(&pgrp) {
                found.push(pgrp);
            }
        }
    }
    found
}

#[cfg(unix)]
pub(crate) fn send_signal_to_group(pgid: i32, signal: i32) {
    if pgid <= 0 {
        return;
    }
    // SAFETY: `pgid > 0`, so `-pgid` targets only the isolated PTY process group.
    unsafe {
        let _ = libc::kill(-pgid, signal);
    }
}

#[cfg(unix)]
pub fn process_group_alive(pgid: i32) -> bool {
    if pgid <= 0 {
        return false;
    }
    // SAFETY: signal 0 probes existence/permission without delivering a signal.
    let rc = unsafe { libc::kill(-pgid, 0) };
    if rc == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(not(unix))]
pub fn process_group_alive(_pgid: i32) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::{InputBudget, Utf8StreamDecoder};

    #[test]
    fn utf8_stream_decoder_preserves_split_multibyte_chars() {
        let mut decoder = Utf8StreamDecoder::default();
        let text = "构建终端✓";
        let bytes = text.as_bytes();
        let mut rebuilt = String::new();
        for chunk in bytes.chunks(2) {
            rebuilt.push_str(&decoder.push(chunk));
        }
        if let Some(tail) = decoder.finish() {
            rebuilt.push_str(&tail);
        }
        assert_eq!(rebuilt, text);
    }

    #[test]
    fn utf8_stream_decoder_replaces_invalid_bytes_without_dropping_valid_text() {
        let mut decoder = Utf8StreamDecoder::default();
        let out = decoder.push(&[b'a', 0xFF, b'b']);
        assert_eq!(out, "a\u{FFFD}b");
        assert_eq!(decoder.finish(), None);
    }

    #[test]
    fn input_budget_enforces_exact_cap_and_releases_cleanly() {
        let budget = InputBudget::new(16);
        assert!(budget.try_reserve(10));
        assert!(!budget.try_reserve(7));
        assert!(budget.try_reserve(6));
        assert_eq!(budget.queued(), 16);
        assert!(!budget.try_reserve(1));
        budget.release(10);
        assert_eq!(budget.queued(), 6);
        assert!(budget.try_reserve(10));
        budget.release(20);
        assert_eq!(budget.queued(), 0);
    }
}
