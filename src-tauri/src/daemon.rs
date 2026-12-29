use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::shell_path::find_executable_in_path;

/// Default Tauri webview origins explicitly passed to `corantod --trusted-origin`.
pub const DEFAULT_TRUSTED_ORIGINS: &[&str] = &["tauri://localhost", "http://tauri.localhost"];

/// Default loopback ephemeral bind address so desktop launches never collide on port 3737.
pub const DEFAULT_DESKTOP_BIND_ADDR: SocketAddr =
    SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);

pub const DEFAULT_READINESS_TIMEOUT: Duration = Duration::from_secs(15);
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_millis(25);
pub const DEFAULT_SHUTDOWN_GRACE: Duration = Duration::from_secs(5);
const HEALTH_IO_TIMEOUT: Duration = Duration::from_millis(500);
const POST_SIGKILL_POLL_LIMIT: Duration = Duration::from_millis(250);
const SHUTDOWN_POLL_INTERVAL: Duration = Duration::from_millis(15);
const MAX_HEALTH_RESPONSE_BYTES: u64 = 16 * 1024;

/// Typed errors emitted by the thin Tauri desktop daemon launcher.
#[derive(Debug, thiserror::Error)]
pub enum ShellError {
    #[error("invalid desktop launcher configuration: {0}")]
    InvalidConfig(String),
    #[error("refusing to bind non-loopback address `{0}` in desktop shell")]
    NonLoopbackBind(SocketAddr),
    #[error("failed to spawn corantod `{program}`: {source}")]
    Spawn {
        program: String,
        #[source]
        source: std::io::Error,
    },
    #[error("corantod exited before becoming ready (status={status:?})")]
    DaemonExitedEarly { status: Option<i32> },
    #[error("timed out waiting for corantod to report its listen address after {0:?}")]
    ListenAddrTimeout(Duration),
    #[error("timed out waiting for corantod /api/v1/health at {addr} after {timeout:?}")]
    ReadinessTimeout { addr: SocketAddr, timeout: Duration },
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
}

/// Configuration used by the desktop shell to launch `corantod`.
#[derive(Debug, Clone)]
pub struct DaemonLaunchConfig {
    pub corantod_bin: PathBuf,
    pub bind_addr: SocketAddr,
    pub static_dir: PathBuf,
    pub bootstrap_secret_file: PathBuf,
    pub ready_file: Option<PathBuf>,
    pub db_path: Option<PathBuf>,
    pub trusted_origins: Vec<String>,
    pub merged_path: Option<String>,
    pub readiness_timeout: Duration,
    pub poll_interval: Duration,
    pub shutdown_grace: Duration,
}

impl DaemonLaunchConfig {
    pub fn new(corantod_bin: PathBuf, static_dir: PathBuf, bootstrap_secret_file: PathBuf) -> Self {
        Self {
            corantod_bin,
            bind_addr: DEFAULT_DESKTOP_BIND_ADDR,
            static_dir,
            bootstrap_secret_file,
            ready_file: None,
            db_path: None,
            trusted_origins: DEFAULT_TRUSTED_ORIGINS
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
            merged_path: None,
            readiness_timeout: DEFAULT_READINESS_TIMEOUT,
            poll_interval: DEFAULT_POLL_INTERVAL,
            shutdown_grace: DEFAULT_SHUTDOWN_GRACE,
        }
    }
}

fn is_absolute_env_dir(raw: &OsStr) -> bool {
    let path = Path::new(raw);
    if path.is_absolute() {
        return true;
    }
    let text = raw.to_string_lossy();
    let bytes = text.as_bytes();
    (bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/'))
        || text.starts_with(r"\\")
}

/// Pure resolver for the desktop bootstrap secret file path across Unix and
/// Windows environment variables (`XDG_RUNTIME_DIR` -> `HOME` -> `LOCALAPPDATA`
/// -> `USERPROFILE`).
pub fn resolve_desktop_bootstrap_secret_file_from(
    xdg_runtime_dir: Option<&OsStr>,
    home_dir: Option<&OsStr>,
    local_appdata: Option<&OsStr>,
    userprofile: Option<&OsStr>,
) -> Result<PathBuf, ShellError> {
    if let Some(runtime_dir) = xdg_runtime_dir.filter(|s| !s.is_empty()) {
        if is_absolute_env_dir(runtime_dir) {
            return Ok(PathBuf::from(runtime_dir)
                .join("coranto")
                .join("desktop")
                .join("bootstrap-secret"));
        }
    }
    if let Some(home) = home_dir.filter(|s| !s.is_empty()) {
        if is_absolute_env_dir(home) {
            return Ok(PathBuf::from(home)
                .join(".coranto")
                .join("run")
                .join("desktop")
                .join("bootstrap-secret"));
        }
    }
    if let Some(local) = local_appdata.filter(|s| !s.is_empty()) {
        if is_absolute_env_dir(local) {
            return Ok(PathBuf::from(local)
                .join("Coranto")
                .join("run")
                .join("desktop")
                .join("bootstrap-secret"));
        }
    }
    if let Some(profile) = userprofile.filter(|s| !s.is_empty()) {
        if is_absolute_env_dir(profile) {
            return Ok(PathBuf::from(profile)
                .join(".coranto")
                .join("run")
                .join("desktop")
                .join("bootstrap-secret"));
        }
    }
    Err(ShellError::InvalidConfig(
        "cannot determine private runtime directory for bootstrap secret; set XDG_RUNTIME_DIR, HOME, LOCALAPPDATA, or USERPROFILE"
            .to_owned(),
    ))
}

/// Resolves the default private bootstrap secret file path for desktop launches.
pub fn default_bootstrap_secret_file() -> Result<PathBuf, ShellError> {
    resolve_desktop_bootstrap_secret_file_from(
        std::env::var_os("XDG_RUNTIME_DIR").as_deref(),
        std::env::var_os("HOME").as_deref(),
        std::env::var_os("LOCALAPPDATA").as_deref(),
        std::env::var_os("USERPROFILE").as_deref(),
    )
}

/// Ensures `dir` exists as a real (non-symlink) directory with mode `0700` on Unix.
pub fn ensure_private_dir(dir: &Path) -> Result<(), ShellError> {
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(ShellError::InvalidConfig(format!(
                    "refusing to use symlink runtime directory `{}`",
                    dir.display()
                )));
            }
            if !meta.is_dir() {
                return Err(ShellError::InvalidConfig(format!(
                    "runtime directory path `{}` is not a directory",
                    dir.display()
                )));
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(dir)?;
        }
        Err(err) => return Err(ShellError::Io(err)),
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Resolves the `corantod` binary path:
/// 1. Explicit `CORANTO_DAEMON_BIN` override.
/// 2. Sibling binary in the desktop executable's directory.
/// 3. Lookup in `path_env`.
/// 4. Bare `corantod` fallback.
pub fn resolve_corantod_bin(exe_dir: Option<&Path>, path_env: Option<&str>) -> PathBuf {
    if let Some(explicit) = std::env::var_os("CORANTO_DAEMON_BIN") {
        if !explicit.is_empty() {
            return PathBuf::from(explicit);
        }
    }

    let bin_name = if cfg!(windows) {
        "corantod.exe"
    } else {
        "corantod"
    };

    if let Some(dir) = exe_dir {
        let sibling = dir.join(bin_name);
        if sibling.is_file() {
            return sibling;
        }
        // Also accept Tauri sidecar target-triple naming (`corantod-<triple>[.exe]`)
        // when unambiguous inside the same directory.
        if let Ok(entries) = fs::read_dir(dir) {
            let matches: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    if !p.is_file() {
                        return false;
                    }
                    let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
                        return false;
                    };
                    if cfg!(windows) {
                        name.starts_with("corantod-") && name.ends_with(".exe")
                    } else {
                        name.starts_with("corantod-")
                    }
                })
                .collect();
            if matches.len() == 1 {
                return matches[0].clone();
            }
        }
    }

    if let Some(path) = path_env {
        if let Some(found) = find_executable_in_path("corantod", path) {
            return found;
        }
    }

    PathBuf::from(bin_name)
}

/// Validates desktop launch options and builds the exact CLI argument list for `corantod`.
pub fn build_daemon_args(config: &DaemonLaunchConfig) -> Result<Vec<OsString>, ShellError> {
    if !config.bind_addr.ip().is_loopback() {
        return Err(ShellError::NonLoopbackBind(config.bind_addr));
    }
    if config.bootstrap_secret_file.as_os_str().is_empty() {
        return Err(ShellError::InvalidConfig(
            "bootstrap_secret_file must not be empty".to_owned(),
        ));
    }
    if config.static_dir.as_os_str().is_empty() {
        return Err(ShellError::InvalidConfig(
            "static_dir must not be empty".to_owned(),
        ));
    }

    let mut args = vec![
        OsString::from("--bind"),
        OsString::from(config.bind_addr.to_string()),
        OsString::from("--bootstrap-secret-file"),
        config.bootstrap_secret_file.as_os_str().to_owned(),
        OsString::from("--static-dir"),
        config.static_dir.as_os_str().to_owned(),
    ];

    if let Some(ready_file) = &config.ready_file {
        args.push(OsString::from("--ready-file"));
        args.push(ready_file.as_os_str().to_owned());
    }

    if let Some(db_path) = &config.db_path {
        args.push(OsString::from("--db-path"));
        args.push(db_path.as_os_str().to_owned());
    }

    let mut seen_origins = std::collections::HashSet::new();
    for raw in &config.trusted_origins {
        let trimmed = raw.trim();
        if !is_valid_trusted_origin(trimmed) {
            return Err(ShellError::InvalidConfig(format!(
                "invalid trusted origin `{raw}`"
            )));
        }
        if seen_origins.insert(trimmed.to_owned()) {
            args.push(OsString::from("--trusted-origin"));
            args.push(OsString::from(trimmed));
        }
    }

    Ok(args)
}

/// Validates that a trusted origin matches `corantod`'s accepted schemes
/// (`http`, `https`, `tauri`), carries no comma delimiter (since `corantod`
/// accepts comma-delimited `--trusted-origin`), and has a strictly valid authority.
pub fn is_valid_trusted_origin(raw: &str) -> bool {
    if raw.is_empty() || raw.eq_ignore_ascii_case("null") {
        return false;
    }
    let Some((scheme, authority)) = raw.split_once("://") else {
        return false;
    };
    if !matches!(
        scheme.to_ascii_lowercase().as_str(),
        "http" | "https" | "tauri"
    ) {
        return false;
    }
    validate_origin_authority(authority)
}

fn validate_origin_authority(authority: &str) -> bool {
    if authority.is_empty()
        || authority.bytes().any(|b| {
            b.is_ascii_control()
                || b.is_ascii_whitespace()
                || matches!(b, b'/' | b'?' | b'#' | b'@' | b',')
        })
    {
        return false;
    }
    if let Some(rest) = authority.strip_prefix('[') {
        let Some((addr, after_bracket)) = rest.split_once(']') else {
            return false;
        };
        if addr.is_empty() || addr.parse::<std::net::Ipv6Addr>().is_err() {
            return false;
        }
        if after_bracket.is_empty() {
            return true;
        }
        let Some(port_str) = after_bracket.strip_prefix(':') else {
            return false;
        };
        return is_valid_port_str(port_str);
    }

    if let Some((host, port_str)) = authority.rsplit_once(':') {
        if host.is_empty() || host.contains(':') {
            return false;
        }
        return is_valid_port_str(port_str);
    }
    true
}

fn is_valid_port_str(port: &str) -> bool {
    if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    matches!(port.parse::<u16>(), Ok(p) if p > 0)
}

/// Ensures `RUST_LOG` allows `corantod` `info!` startup logs so the shell can
/// reliably discover an ephemeral loopback port from `listen_addr=<addr>`.
/// Raises any restrictive `corantod=<level>` directive (`warn`, `error`, `off`,
/// or empty/unrecognized) to `corantod=info`, while preserving `info`, `debug`,
/// and `trace` as well as unrelated crate filters.
pub fn ensure_rust_log_for_discovery(current: Option<&str>) -> String {
    let Some(existing) = current.map(str::trim).filter(|s| !s.is_empty()) else {
        return "info".to_owned();
    };

    let mut saw_corantod = false;
    let mut parts: Vec<String> = Vec::new();
    for raw_part in existing.split(',') {
        let part = raw_part.trim();
        if part.is_empty() {
            continue;
        }
        if let Some((target, level)) = part.split_once('=') {
            if target.trim() == "corantod" {
                saw_corantod = true;
                let normalized_level = level.trim().to_ascii_lowercase();
                if matches!(normalized_level.as_str(), "info" | "debug" | "trace") {
                    parts.push(part.to_owned());
                } else {
                    parts.push("corantod=info".to_owned());
                }
                continue;
            }
        }
        parts.push(part.to_owned());
    }

    if !saw_corantod {
        parts.push("corantod=info".to_owned());
    }

    if parts.is_empty() {
        "info".to_owned()
    } else {
        parts.join(",")
    }
}

#[derive(Debug, Deserialize)]
struct ReadyFilePayload {
    listen_addr: String,
    #[allow(dead_code)]
    #[serde(default)]
    pid: Option<u32>,
}

/// Parses structured JSON written by `corantod --ready-file`.
pub fn parse_ready_file_contents(raw: &str) -> Option<SocketAddr> {
    let payload: ReadyFilePayload = serde_json::from_str(raw.trim()).ok()?;
    payload.listen_addr.trim().parse::<SocketAddr>().ok()
}

/// Parses `listen_addr=<ip>:<port>` from a `corantod` tracing stdout line,
/// tolerating optional ANSI escape sequences.
pub fn parse_listen_addr_from_line(line: &str) -> Option<SocketAddr> {
    let cleaned = strip_ansi_escapes(line);
    let idx = cleaned.find("listen_addr=")?;
    let rest = &cleaned[idx + "listen_addr=".len()..];
    let token = rest
        .trim_start()
        .trim_start_matches('"')
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | '"' | ';' | ')'))
        .next()?;
    token.parse::<SocketAddr>().ok()
}

fn strip_ansi_escapes(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' && chars.peek() == Some(&'[') {
            let _ = chars.next();
            for code in chars.by_ref() {
                if code.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(ch);
        }
    }
    out
}

#[derive(Debug, Deserialize)]
struct HealthResponse {
    status: String,
}

/// Performs a single loopback HTTP/1.1 `GET /api/v1/health` probe.
pub fn probe_health(addr: SocketAddr, io_timeout: Duration) -> Result<bool, ShellError> {
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, io_timeout) else {
        return Ok(false);
    };
    let _ = stream.set_read_timeout(Some(io_timeout));
    let _ = stream.set_write_timeout(Some(io_timeout));

    let req = format!(
        "GET /api/v1/health HTTP/1.1\r\nHost: {addr}\r\nAccept: application/json\r\nConnection: close\r\n\r\n"
    );
    if stream.write_all(req.as_bytes()).is_err() {
        return Ok(false);
    }

    let mut raw = Vec::new();
    let _ = stream.take(MAX_HEALTH_RESPONSE_BYTES).read_to_end(&mut raw);
    parse_health_http_response(&raw)
}

/// Parses a raw HTTP/1.1 response for `/api/v1/health`.
pub fn parse_health_http_response(raw: &[u8]) -> Result<bool, ShellError> {
    let Ok(text) = std::str::from_utf8(raw) else {
        return Ok(false);
    };
    let Some((head, body)) = text
        .split_once("\r\n\r\n")
        .or_else(|| text.split_once("\n\n"))
    else {
        return Ok(false);
    };
    let Some(status_line) = head.lines().next() else {
        return Ok(false);
    };
    let mut parts = status_line.split_whitespace();
    let _proto = parts.next();
    let Some(code) = parts.next() else {
        return Ok(false);
    };
    if code != "200" {
        return Ok(false);
    }
    let Ok(parsed) = serde_json::from_str::<HealthResponse>(body.trim()) else {
        return Ok(false);
    };
    Ok(parsed.status == "ok")
}

/// Generic readiness polling loop with injectable probes and wait step so
/// unit tests execute deterministically with zero wall-clock sleeps.
pub fn poll_until_ready<C, E, W, K>(
    addr: SocketAddr,
    timeout: Duration,
    mut check_exited: E,
    mut check_health: C,
    mut wait_step: W,
    mut timed_out: K,
) -> Result<(), ShellError>
where
    E: FnMut() -> Option<i32>,
    C: FnMut(SocketAddr) -> bool,
    W: FnMut(),
    K: FnMut() -> bool,
{
    loop {
        if let Some(code) = check_exited() {
            return Err(ShellError::DaemonExitedEarly { status: Some(code) });
        }
        if check_health(addr) {
            return Ok(());
        }
        if timed_out() {
            return Err(ShellError::ReadinessTimeout { addr, timeout });
        }
        wait_step();
    }
}

/// Owns a spawned `corantod` child process and guarantees process-group teardown
/// (`SIGTERM` -> grace -> `SIGKILL`) on explicit [`stop`](Self::stop) or [`Drop`].
pub struct DaemonProcess {
    child: Option<Child>,
    #[cfg(unix)]
    pgid: Option<i32>,
    addr: SocketAddr,
    ready_file: Option<PathBuf>,
    shutdown_grace: Duration,
    _stdout_reader: Option<JoinHandle<()>>,
    _stderr_reader: Option<JoinHandle<()>>,
    stopped: bool,
}

impl DaemonProcess {
    /// Ensures the private secret directory, spawns `corantod` in its own
    /// process group, discovers its bound loopback port if `:0` was configured,
    /// and waits for `/api/v1/health` readiness.
    pub fn spawn(config: &DaemonLaunchConfig) -> Result<Self, ShellError> {
        let mut args = build_daemon_args(config)?;

        let parent = config
            .bootstrap_secret_file
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .ok_or_else(|| {
                ShellError::InvalidConfig(format!(
                    "bootstrap secret file `{}` must have a parent directory",
                    config.bootstrap_secret_file.display()
                ))
            })?;
        ensure_private_dir(parent)?;

        let ready_file = config
            .ready_file
            .clone()
            .unwrap_or_else(|| parent.join("ready.json"));
        if let Some(ready_parent) = ready_file.parent().filter(|p| !p.as_os_str().is_empty()) {
            ensure_private_dir(ready_parent)?;
        }
        // Remove any stale ready file before spawning so we never read a previous run.
        let _ = fs::remove_file(&ready_file);
        if config.ready_file.is_none() {
            args.push(OsString::from("--ready-file"));
            args.push(ready_file.as_os_str().to_owned());
        }

        let mut cmd = Command::new(&config.corantod_bin);
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        if let Some(path) = &config.merged_path {
            cmd.env("PATH", path);
        }

        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }

        let mut child = cmd.spawn().map_err(|source| ShellError::Spawn {
            program: config.corantod_bin.display().to_string(),
            source,
        })?;

        #[cfg(unix)]
        let pgid = i32::try_from(child.id()).ok();

        let (addr_tx, addr_rx) = mpsc::sync_channel::<SocketAddr>(1);
        let stdout_reader = child.stdout.take().map(|stdout| {
            std::thread::spawn(move || {
                use std::io::{BufRead, BufReader};
                let mut sent = false;
                let mut reader = BufReader::new(stdout);
                let mut buf = Vec::new();
                loop {
                    buf.clear();
                    match reader.read_until(b'\n', &mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            if !sent {
                                let line = String::from_utf8_lossy(&buf);
                                if let Some(addr) = parse_listen_addr_from_line(&line) {
                                    let _ = addr_tx.try_send(addr);
                                    sent = true;
                                }
                            }
                            // Continue draining stdout so the daemon pipe never fills.
                        }
                    }
                }
            })
        });

        let stderr_reader = child.stderr.take().map(|mut stderr| {
            std::thread::spawn(move || {
                // Continuously drain stderr so the daemon never blocks on a full pipe.
                let mut sink = std::io::sink();
                let _ = std::io::copy(&mut stderr, &mut sink);
            })
        });

        let mut proc = Self {
            child: Some(child),
            #[cfg(unix)]
            pgid,
            addr: config.bind_addr,
            ready_file: Some(ready_file.clone()),
            shutdown_grace: config.shutdown_grace,
            _stdout_reader: stdout_reader,
            _stderr_reader: stderr_reader,
            stopped: false,
        };

        let deadline = Instant::now() + config.readiness_timeout;
        let resolved_addr = if config.bind_addr.port() == 0 {
            match wait_for_listen_addr(
                &mut proc,
                &ready_file,
                &addr_rx,
                deadline,
                config.readiness_timeout,
                config.poll_interval,
            ) {
                Ok(addr) => addr,
                Err(err) => {
                    proc.stop();
                    return Err(err);
                }
            }
        } else {
            config.bind_addr
        };
        if !resolved_addr.ip().is_loopback() {
            proc.stop();
            return Err(ShellError::NonLoopbackBind(resolved_addr));
        }
        proc.addr = resolved_addr;

        let poll_res = poll_until_ready(
            resolved_addr,
            config.readiness_timeout,
            || proc.check_exited_code(),
            |addr| probe_health(addr, HEALTH_IO_TIMEOUT).unwrap_or(false),
            || std::thread::sleep(config.poll_interval),
            || Instant::now() >= deadline,
        );
        if let Err(err) = poll_res {
            proc.stop();
            return Err(err);
        }

        Ok(proc)
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn url(&self) -> String {
        format!("http://{}/", self.addr)
    }

    /// Returns the child's OS PID if still tracked.
    pub fn pid(&self) -> Option<u32> {
        self.child.as_ref().map(Child::id)
    }

    fn check_exited_code(&mut self) -> Option<i32> {
        let child = self.child.as_mut()?;
        match child.try_wait() {
            Ok(Some(status)) => {
                self.child = None;
                #[cfg(unix)]
                if let Some(pgid) = self.pgid.take() {
                    if process_group_alive(pgid) {
                        cleanup_remaining_group(pgid, self.shutdown_grace);
                    }
                }
                self.stopped = true;
                Some(status.code().unwrap_or(-1))
            }
            _ => None,
        }
    }

    /// Gracefully terminates the daemon process group (`SIGTERM` -> grace -> `SIGKILL`)
    /// and reaps the leader process. Idempotent.
    pub fn stop(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        let ready_file = self.ready_file.take();

        #[cfg(unix)]
        {
            if let Some(pgid) = self.pgid.take() {
                send_signal_to_group(pgid, libc::SIGTERM);
                let deadline = Instant::now() + self.shutdown_grace;
                let mut leader_reaped = false;

                while Instant::now() < deadline {
                    if !leader_reaped {
                        if let Some(child) = self.child.as_mut() {
                            if matches!(child.try_wait(), Ok(Some(_))) {
                                leader_reaped = true;
                                self.child = None;
                            }
                        } else {
                            leader_reaped = true;
                        }
                    }
                    if leader_reaped && !process_group_alive(pgid) {
                        if let Some(ready_path) = ready_file {
                            let _ = fs::remove_file(ready_path);
                        }
                        return;
                    }
                    std::thread::sleep(SHUTDOWN_POLL_INTERVAL);
                }

                // Escalate to SIGKILL if the leader or any descendant survived grace.
                if !leader_reaped || process_group_alive(pgid) {
                    send_signal_to_group(pgid, libc::SIGKILL);
                }
                if !leader_reaped {
                    if let Some(mut child) = self.child.take() {
                        let _ = child.wait();
                    }
                }
                let kill_deadline = Instant::now() + POST_SIGKILL_POLL_LIMIT;
                while process_group_alive(pgid) && Instant::now() < kill_deadline {
                    std::thread::sleep(SHUTDOWN_POLL_INTERVAL);
                }
                if let Some(ready_path) = ready_file {
                    let _ = fs::remove_file(ready_path);
                }
                return;
            }
        }

        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(ready_path) = ready_file {
            let _ = fs::remove_file(ready_path);
        }
    }
}

impl Drop for DaemonProcess {
    fn drop(&mut self) {
        self.stop();
    }
}

fn read_ready_file_addr(path: &Path) -> Option<SocketAddr> {
    let raw = fs::read_to_string(path).ok()?;
    parse_ready_file_contents(&raw)
}

fn wait_for_listen_addr(
    proc: &mut DaemonProcess,
    ready_file: &Path,
    addr_rx: &mpsc::Receiver<SocketAddr>,
    deadline: Instant,
    timeout: Duration,
    poll_interval: Duration,
) -> Result<SocketAddr, ShellError> {
    loop {
        if let Some(addr) = read_ready_file_addr(ready_file) {
            return Ok(addr);
        }
        if let Ok(addr) = addr_rx.try_recv() {
            return Ok(addr);
        }
        if let Some(code) = proc.check_exited_code() {
            return Err(ShellError::DaemonExitedEarly { status: Some(code) });
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(ShellError::ListenAddrTimeout(timeout));
        }
        let wait = (deadline - now).min(poll_interval);
        match addr_rx.recv_timeout(wait) {
            Ok(addr) => return Ok(addr),
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                // Stdout closed before reporting listen_addr; keep polling
                // ready_file and leader exit until deadline.
                loop {
                    if let Some(addr) = read_ready_file_addr(ready_file) {
                        return Ok(addr);
                    }
                    if let Some(code) = proc.check_exited_code() {
                        return Err(ShellError::DaemonExitedEarly { status: Some(code) });
                    }
                    let now = Instant::now();
                    if now >= deadline {
                        return Err(ShellError::ListenAddrTimeout(timeout));
                    }
                    let wait = (deadline - now).min(poll_interval);
                    std::thread::sleep(wait);
                }
            }
        }
    }
}

#[cfg(unix)]
fn cleanup_remaining_group(pgid: i32, grace: Duration) {
    send_signal_to_group(pgid, libc::SIGTERM);
    let deadline = Instant::now() + grace;
    while process_group_alive(pgid) && Instant::now() < deadline {
        std::thread::sleep(SHUTDOWN_POLL_INTERVAL);
    }
    if process_group_alive(pgid) {
        send_signal_to_group(pgid, libc::SIGKILL);
        let kill_deadline = Instant::now() + POST_SIGKILL_POLL_LIMIT;
        while process_group_alive(pgid) && Instant::now() < kill_deadline {
            std::thread::sleep(SHUTDOWN_POLL_INTERVAL);
        }
    }
}

#[cfg(unix)]
fn send_signal_to_group(pgid: i32, signal: i32) {
    if pgid <= 0 {
        return;
    }
    // SAFETY: `pgid > 0` targets only the isolated child daemon process group.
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
