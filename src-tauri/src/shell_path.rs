use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Markers framing the login-shell `PATH` value so startup banners printed by
/// shell profiles (`.profile`, `.bash_profile`, `.zprofile`) never corrupt parsing.
pub const PATH_START_MARKER: &str = "__CORANTO_PATH_START__";
pub const PATH_END_MARKER: &str = "__CORANTO_PATH_END__";

/// Default timeout for probing the user's login shell for `PATH`.
pub const DEFAULT_SHELL_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// External system CLI tools checked by the desktop shell for readiness diagnostics.
pub const DISCOVERED_CLI_TOOLS: &[&str] = &["git", "lei", "b4", "gh"];

/// Exact environment variable names stripped from the login-shell `PATH` probe,
/// aligned with `crates/coranto-sandbox/src/env.rs` so profile hooks cannot
/// observe or print credentials, signing agents, or Git/mail overrides.
pub const SCRUBBED_PROBE_KEYS: &[&str] = &[
    "GH_TOKEN",
    "GH_ENTERPRISE_TOKEN",
    "GH_CONFIG_DIR",
    "GITHUB_TOKEN",
    "GITHUB_ENTERPRISE_TOKEN",
    "SSH_AUTH_SOCK",
    "SSH_AGENT_PID",
    "GPG_AGENT_INFO",
    "GNUPGHOME",
    "GIT_ASKPASS",
    "SSH_ASKPASS",
    "GIT_SEND_EMAIL_PASSWORD",
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_SYSTEM",
    "GIT_SSH",
    "GIT_SSH_COMMAND",
    "NETRC",
    "XDG_RUNTIME_DIR",
    "DBUS_SESSION_BUS_ADDRESS",
    "CORANTO_SESSION_SECRET",
    "CORANTO_BOOTSTRAP_SECRET",
    "CORANTO_BOOTSTRAP_SECRET_FILE",
];

/// Environment variable name prefixes stripped from the login-shell `PATH` probe,
/// aligned with `crates/coranto-sandbox/src/env.rs`.
pub const SCRUBBED_PROBE_PREFIXES: &[&str] = &[
    "SMTP_",
    "SMTPS_",
    "GIT_SMTP_",
    "GIT_SEND_EMAIL_",
    "MSMTP_",
    "SENDEMAIL_",
    "MAIL_",
    "SENDMAIL_",
    "AWS_",
    "GIT_CONFIG_KEY_",
    "GIT_CONFIG_VALUE_",
];

/// Returns `true` when `key` matches any credential, signing agent, mail
/// transport, Git config override, or Coranto secret/token variable (ASCII
/// case-insensitive), mirroring `coranto-sandbox::env::is_sensitive_env_key`.
pub fn is_sensitive_probe_env_key(key: &std::ffi::OsStr) -> bool {
    let upper = key.as_encoded_bytes().to_ascii_uppercase();
    if SCRUBBED_PROBE_KEYS
        .iter()
        .any(|blocked| upper.as_slice() == blocked.as_bytes())
    {
        return true;
    }
    if SCRUBBED_PROBE_PREFIXES
        .iter()
        .any(|prefix| upper.starts_with(prefix.as_bytes()))
    {
        return true;
    }
    if upper.ends_with(b"ASKPASS") {
        return true;
    }
    upper.starts_with(b"CORANTO_") && (upper.ends_with(b"_TOKEN") || upper.ends_with(b"_SECRET"))
}

/// Availability status of a single external CLI tool on `PATH`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolStatus {
    pub name: String,
    pub found: bool,
    pub path: Option<PathBuf>,
}

/// Extracts the `PATH` string framed by [`PATH_START_MARKER`] and
/// [`PATH_END_MARKER`]. Uses the last complete marker pair so noisy profile
/// output emitted earlier cannot interfere.
pub fn parse_login_shell_path_output(raw: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(raw).ok()?;
    let end_idx = text.rfind(PATH_END_MARKER)?;
    let before_end = &text[..end_idx];
    let start_idx = before_end.rfind(PATH_START_MARKER)?;
    let extracted = before_end[start_idx + PATH_START_MARKER.len()..].trim();
    if extracted.is_empty() || extracted.contains(['\n', '\r', '\0']) {
        return None;
    }
    Some(extracted.to_owned())
}

/// Merges a discovered login-shell `PATH` with an inherited `PATH`, preserving
/// order and deduplicating entries.
pub fn merge_paths(discovered: Option<&str>, inherited: Option<&str>) -> String {
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut ordered: Vec<PathBuf> = Vec::new();

    for source in [discovered, inherited].into_iter().flatten() {
        for entry in std::env::split_paths(source) {
            if entry.as_os_str().is_empty() {
                continue;
            }
            if seen.insert(entry.clone()) {
                ordered.push(entry);
            }
        }
    }

    std::env::join_paths(ordered)
        .map(|joined| joined.to_string_lossy().into_owned())
        .unwrap_or_else(|_| inherited.unwrap_or_default().to_owned())
}

/// Discovers the user's login-shell `PATH` on Unix without leaking secrets.
/// Returns `None` if probing fails, times out, or produces unparseable output.
pub fn discover_login_shell_path(
    shell_override: Option<&Path>,
    timeout: Duration,
) -> Option<String> {
    #[cfg(unix)]
    {
        discover_login_shell_path_unix(shell_override, timeout)
    }
    #[cfg(not(unix))]
    {
        let _ = (shell_override, timeout);
        None
    }
}

/// Builds the shell snippet that emits the login shell's `PATH` framed by
/// [`PATH_START_MARKER`] and [`PATH_END_MARKER`]. Handles `fish`, where `$PATH`
/// is a space-delimited list rather than a colon-separated string.
pub fn build_login_shell_probe_command(shell: &Path) -> String {
    let is_fish = shell
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("fish"));
    if is_fish {
        format!("printf '%s%s%s' '{PATH_START_MARKER}' (string join : $PATH) '{PATH_END_MARKER}'")
    } else {
        format!("printf '%s%s%s' '{PATH_START_MARKER}' \"$PATH\" '{PATH_END_MARKER}'")
    }
}

#[cfg(unix)]
fn terminate_probe_group(child: &mut std::process::Child, pgid: Option<i32>) {
    if let Some(pgid) = pgid {
        if pgid > 0 {
            // SAFETY: `pgid > 0` targets only the isolated login-shell probe group.
            unsafe {
                let _ = libc::kill(-pgid, libc::SIGTERM);
            }
            let grace = Instant::now() + Duration::from_millis(100);
            while Instant::now() < grace {
                let _ = child.try_wait();
                // SAFETY: signal 0 probes group existence without delivering a signal.
                let rc = unsafe { libc::kill(-pgid, 0) };
                if rc != 0 && std::io::Error::last_os_error().raw_os_error() != Some(libc::EPERM) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            // SAFETY: signal 0 probes existence; SIGKILL targets only the isolated probe group.
            if unsafe { libc::kill(-pgid, 0) } == 0
                || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
            {
                unsafe {
                    let _ = libc::kill(-pgid, libc::SIGKILL);
                }
            }
        }
    } else {
        let _ = child.kill();
    }
    let _ = child.wait();
}

#[cfg(unix)]
fn discover_login_shell_path_unix(
    shell_override: Option<&Path>,
    timeout: Duration,
) -> Option<String> {
    use std::os::unix::process::CommandExt;

    let shell = match shell_override {
        Some(path) => path.to_path_buf(),
        None => std::env::var_os("SHELL")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/bin/sh")),
    };

    let probe_cmd = build_login_shell_probe_command(&shell);

    let mut cmd = Command::new(&shell);
    cmd.args(["-l", "-c", &probe_cmd])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0);

    for var in SCRUBBED_PROBE_KEYS {
        cmd.env_remove(var);
    }
    for (key, _) in std::env::vars_os() {
        if is_sensitive_probe_env_key(&key) {
            cmd.env_remove(&key);
        }
    }

    let mut child = cmd.spawn().ok()?;
    let pgid = i32::try_from(child.id()).ok();
    let stdout = child.stdout.take()?;

    let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(1);
    let _reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let mut limited = stdout.take(64 * 1024);
        let _ = limited.read_to_end(&mut buf);
        let _ = tx.try_send(buf);
    });

    let deadline = Instant::now() + timeout;
    let mut leader_exited = false;
    while !leader_exited {
        match child.try_wait() {
            Ok(Some(_)) => leader_exited = true,
            Ok(None) => {
                if Instant::now() >= deadline {
                    terminate_probe_group(&mut child, pgid);
                    return None;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                terminate_probe_group(&mut child, pgid);
                return None;
            }
        }
    }

    // Bound waiting for stdout EOF by the probe deadline so a lingering
    // background grandchild that inherited stdout cannot block startup forever.
    let remaining = deadline.saturating_duration_since(Instant::now());
    match rx.recv_timeout(remaining) {
        Ok(raw) => parse_login_shell_path_output(&raw),
        Err(_) => {
            terminate_probe_group(&mut child, pgid);
            None
        }
    }
}

/// Checks whether `git`, `lei`, `b4`, and `gh` exist as executable files on
/// `path_env` without spawning them or reading any secrets.
pub fn discover_cli_tools(path_env: &str) -> Vec<ToolStatus> {
    DISCOVERED_CLI_TOOLS
        .iter()
        .map(|name| {
            let found_path = find_executable_in_path(name, path_env);
            ToolStatus {
                name: (*name).to_owned(),
                found: found_path.is_some(),
                path: found_path,
            }
        })
        .collect()
}

/// Searches `path_env` for an executable named `binary`.
pub fn find_executable_in_path(binary: &str, path_env: &str) -> Option<PathBuf> {
    if binary.is_empty() {
        return None;
    }
    let candidates: Vec<String> = {
        #[cfg(windows)]
        {
            vec![format!("{binary}.exe"), binary.to_owned()]
        }
        #[cfg(not(windows))]
        {
            vec![binary.to_owned()]
        }
    };

    for dir in std::env::split_paths(path_env) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        for candidate in &candidates {
            let path = dir.join(candidate);
            if is_executable_file(&path) {
                return Some(path);
            }
        }
    }
    None
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}
