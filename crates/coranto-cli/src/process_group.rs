use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::process::{Child, Command};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

const GROUP_POLL_INTERVAL: Duration = Duration::from_millis(10);
const POST_SIGKILL_POLL_LIMIT: Duration = Duration::from_millis(200);

#[derive(Debug, Default)]
struct TrackerState {
    active: usize,
    closing: bool,
}

/// Serializes command admission against `CliRunner::shutdown` so no child can
/// be spawned after shutdown begins and `wait_idle` cannot return before every
/// admitted process group has been terminated and reaped.
#[derive(Debug)]
pub(crate) struct ActiveTracker {
    state: Mutex<TrackerState>,
    idle: Notify,
}

impl ActiveTracker {
    pub(crate) fn new() -> Self {
        Self {
            state: Mutex::new(TrackerState::default()),
            idle: Notify::new(),
        }
    }

    pub(crate) fn try_acquire(self: &Arc<Self>) -> Option<ActiveGuard> {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if state.closing {
            return None;
        }
        state.active += 1;
        Some(ActiveGuard {
            tracker: Arc::clone(self),
        })
    }

    pub(crate) fn begin_shutdown(&self) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        state.closing = true;
    }

    pub(crate) fn active_count(&self) -> usize {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).active
    }

    pub(crate) async fn wait_idle(&self) {
        loop {
            let notified = self.idle.notified();
            tokio::pin!(notified);
            // Register interest before reading `state.active` so no wakeup can be lost.
            notified.as_mut().enable();
            {
                let state = self.state.lock().unwrap_or_else(|p| p.into_inner());
                if state.active == 0 {
                    return;
                }
            }
            notified.await;
        }
    }
}

pub(crate) struct ActiveGuard {
    tracker: Arc<ActiveTracker>,
}

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        let should_notify = {
            let mut state = self.tracker.state.lock().unwrap_or_else(|p| p.into_inner());
            state.active = state.active.saturating_sub(1);
            state.active == 0
        };
        if should_notify {
            self.tracker.idle.notify_waiters();
        }
    }
}

/// Ensures the spawned child and its entire OS process group are terminated
/// (`SIGTERM`, grace period, then `SIGKILL`) and reaped on timeout, cancel,
/// shutdown, post-exit lingering descendants, or future drop.
///
/// Cleanup executes inside an independent Tokio task owning `(child, pgid,
/// active_guard)` so dropping the caller's Future at any point (including during
/// the `SIGTERM` grace period) cannot abort cleanup or release active tracking
/// prematurely.
pub(crate) struct ProcessGuard {
    child: Option<Child>,
    #[cfg(unix)]
    pgid: Option<i32>,
    kill_grace: Duration,
    active_guard: Option<ActiveGuard>,
    cleanup_task: Option<JoinHandle<()>>,
}

impl ProcessGuard {
    pub(crate) fn new(child: Child, kill_grace: Duration, active_guard: ActiveGuard) -> Self {
        #[cfg(unix)]
        let pgid = child.id().and_then(|id| i32::try_from(id).ok());
        Self {
            child: Some(child),
            #[cfg(unix)]
            pgid,
            kill_grace,
            active_guard: Some(active_guard),
            cleanup_task: None,
        }
    }

    pub(crate) fn child_mut(&mut self) -> Option<&mut Child> {
        self.child.as_mut()
    }

    /// Records that the leader process has been reaped while retaining `pgid`
    /// and `active_guard` until output pipes are drained and no descendants linger.
    pub(crate) fn mark_leader_reaped(&mut self) {
        self.child = None;
    }

    /// Checks whether any process still belongs to the isolated process group.
    pub(crate) fn group_still_alive(&self) -> bool {
        #[cfg(unix)]
        {
            self.pgid.is_some_and(process_group_alive)
        }
        #[cfg(not(unix))]
        {
            false
        }
    }

    /// Releases tracking after the leader has exited and no residual process
    /// group remains.
    pub(crate) fn finish_clean(&mut self) {
        self.child = None;
        #[cfg(unix)]
        {
            self.pgid = None;
        }
        self.active_guard = None;
    }

    /// Starts (if not already started) an independent cleanup task and waits for
    /// it to terminate and reap the entire process group. Dropping the caller
    /// Future while awaiting this method detaches the cleanup task instead of
    /// aborting it.
    pub(crate) async fn terminate_and_reap(&mut self) {
        if self.cleanup_task.is_none() {
            let task = self.spawn_cleanup_task();
            self.cleanup_task = task;
        }
        if let Some(handle) = self.cleanup_task.take() {
            let _ = handle.await;
        }
    }

    fn spawn_cleanup_task(&mut self) -> Option<JoinHandle<()>> {
        let child = self.child.take();
        #[cfg(unix)]
        let pgid = self.pgid.take();
        #[cfg(not(unix))]
        let pgid = None;
        let active_guard = self.active_guard.take();

        if child.is_none() && pgid.is_none() {
            return None;
        }

        let kill_grace = self.kill_grace;

        // Deliver SIGTERM synchronously before the spawned task is even polled.
        #[cfg(unix)]
        if let Some(pgid) = pgid {
            send_signal_to_group(pgid, libc::SIGTERM);
        }

        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            Some(handle.spawn(async move {
                terminate_group_and_reap(child, pgid, kill_grace).await;
                drop(active_guard);
            }))
        } else {
            // No active Tokio runtime during drop: escalate immediately to avoid orphans.
            #[cfg(unix)]
            if let Some(pgid) = pgid {
                send_signal_to_group(pgid, libc::SIGKILL);
            }
            #[cfg(not(unix))]
            if let Some(mut child) = child {
                let _ = child.start_kill();
            }
            drop(active_guard);
            None
        }
    }
}

impl Drop for ProcessGuard {
    fn drop(&mut self) {
        // If `cleanup_task` is already running, dropping its JoinHandle detaches
        // it so cleanup finishes in the background with `active_guard` still held.
        if self.cleanup_task.is_some() {
            return;
        }
        // Only escalate if leader or process group ownership hasn't been finished cleanly.
        let has_work = {
            #[cfg(unix)]
            {
                self.child.is_some() || self.pgid.is_some_and(process_group_alive)
            }
            #[cfg(not(unix))]
            {
                self.child.is_some()
            }
        };
        if has_work {
            let _ = self.spawn_cleanup_task();
        }
    }
}

pub(crate) fn configure_process_group(cmd: &mut Command) {
    #[cfg(unix)]
    {
        // Put the spawned command in its own process group (pgid == pid) so
        // signals sent to `-pgid` reach all descendant processes.
        cmd.process_group(0);
    }
    #[cfg(not(unix))]
    {
        let _ = cmd;
    }
}

#[cfg(unix)]
fn send_signal_to_group(pgid: i32, signal: i32) {
    if pgid <= 0 {
        return;
    }
    // SAFETY: `pgid > 0`, so `-pgid` targets only the isolated child process group.
    unsafe {
        let _ = libc::kill(-pgid, signal);
    }
}

#[cfg(unix)]
pub(crate) fn process_group_alive(pgid: i32) -> bool {
    if pgid <= 0 {
        return false;
    }
    // SAFETY: signal 0 performs an existence/permission check without delivering a signal.
    let rc = unsafe { libc::kill(-pgid, 0) };
    if rc == 0 {
        return true;
    }
    let err = std::io::Error::last_os_error();
    err.raw_os_error() == Some(libc::EPERM)
}

#[cfg(unix)]
async fn terminate_group_and_reap(
    mut child: Option<Child>,
    pgid: Option<i32>,
    kill_grace: Duration,
) {
    if let Some(pgid) = pgid {
        send_signal_to_group(pgid, libc::SIGTERM);
    } else if let Some(c) = child.as_mut() {
        let _ = c.start_kill();
    }

    let deadline = Instant::now() + kill_grace;
    let mut leader_reaped = match child.as_mut() {
        Some(c) => tokio::time::timeout_at(deadline.into(), c.wait())
            .await
            .is_ok(),
        None => true,
    };

    if leader_reaped {
        if let Some(pgid) = pgid {
            // Wait for any remaining descendants in the group to exit before escalating.
            while process_group_alive(pgid) && Instant::now() < deadline {
                tokio::time::sleep(GROUP_POLL_INTERVAL).await;
            }
        }
    }

    let need_sigkill = !leader_reaped || pgid.is_some_and(process_group_alive);
    if need_sigkill {
        if let Some(pgid) = pgid {
            send_signal_to_group(pgid, libc::SIGKILL);
        } else if let Some(c) = child.as_mut() {
            let _ = c.start_kill();
        }
        if !leader_reaped {
            if let Some(c) = child.as_mut() {
                let _ = c.wait().await;
                leader_reaped = true;
            }
        }
        if let Some(pgid) = pgid {
            let kill_deadline = Instant::now() + POST_SIGKILL_POLL_LIMIT;
            while process_group_alive(pgid) && Instant::now() < kill_deadline {
                tokio::time::sleep(GROUP_POLL_INTERVAL).await;
            }
        }
    }

    if !leader_reaped {
        if let Some(c) = child.as_mut() {
            let _ = c.wait().await;
        }
    }
}

#[cfg(not(unix))]
async fn terminate_group_and_reap(child: Option<Child>, _pgid: Option<i32>, _kill_grace: Duration) {
    if let Some(mut c) = child {
        let _ = c.kill().await;
        let _ = c.wait().await;
    }
}
