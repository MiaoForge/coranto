use std::any::Any;
use std::ffi::OsStr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, Command};
use tokio::task::JoinHandle;
use tokio::time::Instant;

/// Default grace period between `SIGTERM` and `SIGKILL` during ACP process-group teardown.
pub const DEFAULT_KILL_GRACE: Duration = Duration::from_millis(250);

/// Default maximum bytes retained in the bounded stderr capture buffer.
pub const DEFAULT_MAX_STDERR_BYTES: usize = 64 * 1024;

const GROUP_POLL_INTERVAL: Duration = Duration::from_millis(10);
const POST_SIGKILL_POLL_LIMIT: Duration = Duration::from_millis(200);

/// Environment variables unconditionally stripped from spawned agent and probe processes.
pub const SCRUBBED_ENV_KEYS: &[&str] = &[
    "GH_TOKEN",
    "GH_ENTERPRISE_TOKEN",
    "GITHUB_TOKEN",
    "SSH_AUTH_SOCK",
    "SSH_ASKPASS",
    "GPG_AGENT_INFO",
    "GIT_ASKPASS",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_SYSTEM",
    "SMTP_HOST",
    "SMTP_PORT",
    "SMTP_USER",
    "SMTP_USERNAME",
    "SMTP_PASS",
    "SMTP_PASSWORD",
    "SMTP_FROM",
    "GIT_SEND_EMAIL_PASSWORD",
    "GIT_SMTP_PASS",
    "GIT_SMTP_USER",
    "GIT_SMTP_SERVER",
    "GIT_SMTP_SERVER_PORT",
    "GIT_SMTP_SERVER_USER",
    "GIT_SMTP_ENCRYPTION",
    "GIT_SMTP_SSL_CERT_PATH",
    "CORANTO_SESSION_SECRET",
    "CORANTO_BOOTSTRAP_SECRET",
    "AWS_SECRET_ACCESS_KEY",
    "AWS_SESSION_TOKEN",
];

/// Returns `true` if `key` names a credential or SMTP secret that must be stripped
/// from agent and discovery subprocess environments.
pub fn is_scrubbed_env_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    SCRUBBED_ENV_KEYS.iter().any(|k| *k == upper)
        || upper.starts_with("SMTP_")
        || upper.starts_with("GIT_SMTP_")
        || upper.starts_with("MSMTP_")
        || upper.starts_with("SENDEMAIL_")
        || upper.starts_with("GIT_CONFIG_KEY_")
        || upper.starts_with("GIT_CONFIG_VALUE_")
        || upper.ends_with("ASKPASS")
        || (upper.starts_with("CORANTO_")
            && (upper.ends_with("_TOKEN") || upper.ends_with("_SECRET")))
}

/// Strips GitHub tokens, SSH/GPG agent sockets, SMTP settings, and Coranto secrets
/// from a `tokio::process::Command` (covering both inherited parent env and any
/// keys previously added via `cmd.env(...)`).
pub fn scrub_agent_env(cmd: &mut Command) {
    for key in SCRUBBED_ENV_KEYS {
        cmd.env_remove(key);
    }
    for (key, _) in std::env::vars_os() {
        if let Some(key_str) = key.to_str() {
            if is_scrubbed_env_key(key_str) {
                cmd.env_remove(key);
            }
        }
    }
    let cmd_keys_to_remove: Vec<std::ffi::OsString> = cmd
        .as_std()
        .get_envs()
        .filter_map(|(k, _)| {
            k.to_str()
                .filter(|s| is_scrubbed_env_key(s))
                .map(|_| k.to_os_string())
        })
        .collect();
    for key in cmd_keys_to_remove {
        cmd.env_remove(key);
    }
}

/// Strips sensitive environment variables from a `coranto_cli::CliSpec`.
pub fn scrub_cli_spec_env(mut spec: coranto_cli::CliSpec) -> coranto_cli::CliSpec {
    for key in SCRUBBED_ENV_KEYS {
        spec = spec.env_remove(*key);
    }
    for (key, _) in std::env::vars_os() {
        if let Some(key_str) = key.to_str() {
            if is_scrubbed_env_key(key_str) {
                spec = spec.env_remove(key);
            }
        }
    }
    spec
}

/// Places a spawned command in its own OS process group (`pgid == pid`) on Unix.
pub(crate) fn configure_process_group(cmd: &mut Command) {
    #[cfg(unix)]
    {
        cmd.process_group(0);
    }
    #[cfg(not(unix))]
    {
        let _ = cmd;
    }
}

/// Bounded ring-like stderr collector that retains the tail up to `max_bytes`
/// so noisy agents cannot exhaust daemon memory.
#[derive(Clone)]
pub(crate) struct StderrCapture {
    inner: Arc<Mutex<Vec<u8>>>,
    max_bytes: usize,
}

impl StderrCapture {
    pub(crate) fn new(max_bytes: usize) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Vec::new())),
            max_bytes,
        }
    }

    pub(crate) fn spawn_reader<R>(&self, pipe: Option<R>) -> Option<JoinHandle<()>>
    where
        R: AsyncRead + Unpin + Send + 'static,
    {
        let buf = Arc::clone(&self.inner);
        let max_bytes = self.max_bytes;
        pipe.map(|mut reader| {
            tokio::spawn(async move {
                let mut chunk = [0u8; 4096];
                loop {
                    match reader.read(&mut chunk).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let mut guard = buf.lock().unwrap_or_else(|p| p.into_inner());
                            if max_bytes == 0 {
                                continue;
                            }
                            if n >= max_bytes {
                                guard.clear();
                                guard.extend_from_slice(&chunk[n - max_bytes..n]);
                            } else {
                                let overflow = (guard.len() + n).saturating_sub(max_bytes);
                                if overflow > 0 {
                                    guard.drain(..overflow);
                                }
                                guard.extend_from_slice(&chunk[..n]);
                            }
                        }
                    }
                }
            })
        })
    }

    pub(crate) fn snapshot(&self) -> String {
        let guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        String::from_utf8_lossy(&guard).into_owned()
    }
}

/// Ensures an ACP child process and its entire OS process group are terminated
/// (`SIGTERM`, grace period, then `SIGKILL`) and reaped on cancellation, shutdown,
/// or drop.
///
/// Cleanup runs inside an independent Tokio task owning `(child, pgid)` so
/// dropping a caller Future during the grace period cannot abort teardown.
pub(crate) struct AcpProcessGuard {
    child: Option<Child>,
    #[cfg(unix)]
    pgid: Option<i32>,
    pid: Option<u32>,
    kill_grace: Duration,
    runtime_handle: Option<tokio::runtime::Handle>,
    lifetime_guards: Vec<Box<dyn Any + Send + Sync>>,
    cleanup_task: Option<JoinHandle<()>>,
    stderr_task: Option<JoinHandle<()>>,
}

impl AcpProcessGuard {
    pub(crate) fn new(
        child: Child,
        kill_grace: Duration,
        stderr_task: Option<JoinHandle<()>>,
        lifetime_guards: Vec<Box<dyn Any + Send + Sync>>,
    ) -> Self {
        let pid = child.id();
        #[cfg(unix)]
        let pgid = pid.and_then(|id| i32::try_from(id).ok());
        let runtime_handle = tokio::runtime::Handle::try_current().ok();
        Self {
            child: Some(child),
            #[cfg(unix)]
            pgid,
            pid,
            kill_grace,
            runtime_handle,
            lifetime_guards,
            cleanup_task: None,
            stderr_task,
        }
    }

    pub(crate) fn attach_lifetime_guard(&mut self, guard: Box<dyn Any + Send + Sync>) {
        self.lifetime_guards.push(guard);
    }

    pub(crate) fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// Initiates (if not already started) process-group termination and awaits completion.
    pub(crate) async fn terminate_and_reap(&mut self) {
        if self.cleanup_task.is_none() {
            self.cleanup_task = self.spawn_cleanup_task();
        }
        if let Some(handle) = self.cleanup_task.take() {
            let _ = handle.await;
        }
        if let Some(mut stderr_task) = self.stderr_task.take() {
            if tokio::time::timeout(Duration::from_millis(100), &mut stderr_task)
                .await
                .is_err()
            {
                stderr_task.abort();
                let _ = stderr_task.await;
            }
        }
        // Any guards attached after spawn_cleanup_task started are dropped only
        // once the child process group has been terminated and reaped.
        self.lifetime_guards.clear();
    }

    fn spawn_cleanup_task(&mut self) -> Option<JoinHandle<()>> {
        let child = self.child.take();
        #[cfg(unix)]
        let pgid = self.pgid.take();
        #[cfg(not(unix))]
        let pgid = None;

        if child.is_none() && pgid.is_none() {
            return None;
        }

        let kill_grace = self.kill_grace;
        let lifetime_guards = std::mem::take(&mut self.lifetime_guards);

        // Deliver SIGTERM synchronously before the background cleanup task is polled.
        #[cfg(unix)]
        if let Some(pgid) = pgid {
            send_signal_to_group(pgid, libc::SIGTERM);
        }

        let handle = tokio::runtime::Handle::try_current()
            .ok()
            .or_else(|| self.runtime_handle.clone());
        if let Some(handle) = handle {
            Some(handle.spawn(async move {
                // Keep sandbox temp dirs, RO mask files, and external leases
                // alive until AFTER the child process group has been reaped.
                let _lifetime_guards = lifetime_guards;
                terminate_group_and_reap(child, pgid, kill_grace).await;
                drop(_lifetime_guards);
            }))
        } else {
            #[cfg(unix)]
            if let Some(pgid) = pgid {
                send_signal_to_group(pgid, libc::SIGKILL);
            }
            #[cfg(not(unix))]
            if let Some(mut child) = child {
                let _ = child.start_kill();
            }
            drop(lifetime_guards);
            None
        }
    }
}

impl Drop for AcpProcessGuard {
    fn drop(&mut self) {
        if let Some(stderr_task) = self.stderr_task.take() {
            stderr_task.abort();
        }
        if self.cleanup_task.is_some() {
            return;
        }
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
    // SAFETY: signal 0 checks process-group existence without delivering a signal.
    let rc = unsafe { libc::kill(-pgid, 0) };
    if rc == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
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
        Some(c) => tokio::time::timeout_at(deadline, c.wait()).await.is_ok(),
        None => true,
    };

    if leader_reaped {
        if let Some(pgid) = pgid {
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

/// Checks whether a given env key name is removed explicitly by our scrubber.
pub fn is_explicitly_scrubbed(key: &OsStr) -> bool {
    key.to_str().is_some_and(is_scrubbed_env_key)
}
