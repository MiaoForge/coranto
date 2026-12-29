use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use coranto_cli::{CliError, CliRunner, CliSpec};
use coranto_core::{ProviderAuthState, ProviderKind, ProviderStatusDto};
use tokio::task::JoinSet;

use crate::driver::{sanitize_diagnostic_text, AgyDriver, CodexDriver, OmpDriver, ProviderDriver};
use crate::process::scrub_cli_spec_env;

/// Default per-command timeout for local provider discovery probes.
pub const DEFAULT_DISCOVERY_TIMEOUT: Duration = Duration::from_secs(2);

/// TTL for caching the resolved login-shell `PATH` lookup.
const LOGIN_PATH_CACHE_TTL: Duration = Duration::from_secs(60);

const PATH_SENTINEL: &str = "__CORANTO_LOGIN_PATH__=";

#[derive(Debug, Clone)]
struct CachedLoginPath {
    shell: OsString,
    inherited_path: Option<OsString>,
    resolved: Option<OsString>,
    fetched_at: Instant,
}

fn login_path_cache() -> &'static Mutex<Option<CachedLoginPath>> {
    static CACHE: OnceLock<Mutex<Option<CachedLoginPath>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

/// Configuration controlling safe local provider discovery.
#[derive(Clone)]
pub struct DiscoveryConfig {
    pub probe_timeout: Duration,
    pub use_login_shell_path: bool,
    pub override_path: Option<OsString>,
    pub drivers: Vec<Arc<dyn ProviderDriver>>,
    pub runner: CliRunner,
}

impl Default for DiscoveryConfig {
    fn default() -> Self {
        Self {
            probe_timeout: DEFAULT_DISCOVERY_TIMEOUT,
            use_login_shell_path: true,
            override_path: None,
            drivers: default_drivers(),
            runner: CliRunner::new(),
        }
    }
}

/// Default built-in provider drivers checked during discovery.
pub fn default_drivers() -> Vec<Arc<dyn ProviderDriver>> {
    vec![
        Arc::new(CodexDriver::new()),
        Arc::new(OmpDriver::new()),
        Arc::new(AgyDriver::new()),
    ]
}

/// Resolves the user's login-shell `PATH` with bounded timeout and strict secret
/// scrubbing. Never returns or logs shell startup output beyond the sentinel line.
///
/// Uses `string join : $PATH` when the login shell basename is `fish`.
pub async fn resolve_login_shell_path(runner: &CliRunner, timeout: Duration) -> Option<OsString> {
    let shell = select_login_shell();
    let is_fish = Path::new(&shell)
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| name == "fish");
    let script = login_shell_path_script(is_fish);
    let spec = scrub_cli_spec_env(CliSpec::new(shell).arg("-lc").arg(script).timeout(timeout));
    let output = runner.run(&spec).await.ok()?;
    if !output.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix(PATH_SENTINEL))
        .filter(|value| !value.is_empty())
        .map(OsString::from)
}

/// Resolves the user's login-shell `PATH` with bounded timeout and caches the
/// result briefly per `(shell, inherited_PATH)` so repeated discovery and live
/// provider launches never stall while still honoring environment changes.
pub async fn resolve_login_shell_path_cached(
    runner: &CliRunner,
    timeout: Duration,
) -> Option<OsString> {
    let shell = select_login_shell();
    let inherited_path = std::env::var_os("PATH");
    {
        let guard = login_path_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = guard.as_ref() {
            if entry.shell == shell
                && entry.inherited_path == inherited_path
                && entry.fetched_at.elapsed() < LOGIN_PATH_CACHE_TTL
            {
                return entry.resolved.clone();
            }
        }
    }

    let resolved = resolve_login_shell_path(runner, timeout).await;
    let mut guard = login_path_cache()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *guard = Some(CachedLoginPath {
        shell,
        inherited_path,
        resolved: resolved.clone(),
        fetched_at: Instant::now(),
    });
    resolved
}

/// Merges two `PATH` values while preserving order and removing duplicates so
/// login-shell paths come first without losing entries inherited by the daemon.
pub fn merge_path_envs(primary: &OsStr, fallback: &OsStr) -> OsString {
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut merged: Vec<PathBuf> = Vec::new();
    for dir in std::env::split_paths(primary).chain(std::env::split_paths(fallback)) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        if seen.insert(dir.clone()) {
            merged.push(dir);
        }
    }
    std::env::join_paths(merged).unwrap_or_else(|_| primary.to_os_string())
}

/// Returns the effective `PATH` for discovering and launching local ACP CLIs,
/// combining the cached login-shell `PATH` (when available) with the daemon's
/// inherited `PATH`.
pub async fn resolve_effective_path(runner: &CliRunner, timeout: Duration) -> OsString {
    let inherited = std::env::var_os("PATH").unwrap_or_default();
    match resolve_login_shell_path_cached(runner, timeout).await {
        Some(login_path) => merge_path_envs(&login_path, &inherited),
        None => inherited,
    }
}

/// Builds the shell snippet that prints `PATH` colon-separated after a sentinel.
pub fn login_shell_path_script(is_fish: bool) -> String {
    if is_fish {
        format!("printf '\\n{PATH_SENTINEL}%s\\n' (string join : $PATH)")
    } else {
        format!("printf '\\n{PATH_SENTINEL}%s\\n' \"$PATH\"")
    }
}

fn select_login_shell() -> OsString {
    if let Some(shell) = std::env::var_os("SHELL") {
        let p = Path::new(&shell);
        if p.is_absolute() && is_executable_file(p) {
            return shell;
        }
    }
    OsString::from("/bin/sh")
}

/// Searches `path_env` strictly for an executable regular file matching `executable`.
///
/// Rejects relative `PATH` directories and executable names containing path separators
/// or `..` components.
pub fn find_executable_in_path(executable: &str, path_env: &OsStr) -> Option<PathBuf> {
    if executable.is_empty() {
        return None;
    }
    let exe_path = Path::new(executable);
    let mut components = exe_path.components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(_)), None) => {}
        _ => return None,
    }

    for dir in std::env::split_paths(path_env) {
        if !dir.is_absolute() {
            continue;
        }
        let candidate = dir.join(executable);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// Resolves a provider executable specified either as a clean absolute path
/// (without `..` traversal) or as a bare binary name searched on `path_env`.
pub fn resolve_provider_executable(executable: &str, path_env: &OsStr) -> Option<PathBuf> {
    let trimmed = executable.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = Path::new(trimmed);
    if path.is_absolute() {
        if path.components().any(|c| matches!(c, Component::ParentDir)) {
            return None;
        }
        if is_executable_file(path) {
            return Some(path.to_path_buf());
        }
        return None;
    }
    find_executable_in_path(trimmed, path_env)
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

/// Discovers installed local coding-agent CLIs and their non-secret auth status.
///
/// Probes run concurrently across configured drivers, use bounded timeouts and
/// process-group cleanup via [`coranto_cli::CliRunner`], strip credential env
/// vars from every probe, and NEVER read, return, or logs API keys, OAuth
/// tokens, or session cookies.
pub async fn discover_providers(config: &DiscoveryConfig) -> Vec<ProviderStatusDto> {
    let effective_path = if let Some(override_path) = &config.override_path {
        override_path.clone()
    } else if config.use_login_shell_path {
        resolve_effective_path(&config.runner, config.probe_timeout).await
    } else {
        std::env::var_os("PATH").unwrap_or_default()
    };

    let mut join_set = JoinSet::new();
    for (idx, driver) in config.drivers.iter().cloned().enumerate() {
        let path_env = effective_path.clone();
        let runner = config.runner.clone();
        let probe_timeout = config.probe_timeout;
        join_set.spawn(async move {
            let status =
                probe_single_provider(driver.as_ref(), &path_env, &runner, probe_timeout).await;
            (idx, status)
        });
    }

    let mut ordered: Vec<Option<ProviderStatusDto>> = vec![None; config.drivers.len()];
    while let Some(res) = join_set.join_next().await {
        if let Ok((idx, status)) = res {
            if let Some(slot) = ordered.get_mut(idx) {
                *slot = Some(status);
            }
        }
    }
    ordered.into_iter().flatten().collect()
}

async fn probe_single_provider(
    driver: &dyn ProviderDriver,
    path_env: &OsStr,
    runner: &CliRunner,
    probe_timeout: Duration,
) -> ProviderStatusDto {
    if driver.executable().trim().is_empty() {
        let detail = if driver.kind() == ProviderKind::GenericAcp {
            "generic_acp executable is not configured; set --generic-acp-bin <path> or CORANTO_GENERIC_ACP_BIN"
                .to_owned()
        } else {
            "executable is not configured".to_owned()
        };
        return ProviderStatusDto {
            kind: driver.kind(),
            display_name: driver.display_name().to_owned(),
            executable: String::new(),
            installed: false,
            resolved_path: None,
            version: None,
            auth_state: ProviderAuthState::Unknown,
            auth_hint: None,
            acp_capable: false,
            detail: Some(detail),
        };
    }

    let Some(resolved) = resolve_provider_executable(driver.executable(), path_env) else {
        let detail = if driver.kind() == ProviderKind::GenericAcp {
            format!(
                "configured generic_acp executable `{}` was not found or is not executable; check --generic-acp-bin or CORANTO_GENERIC_ACP_BIN",
                driver.executable()
            )
        } else {
            "not found on PATH".to_owned()
        };
        return ProviderStatusDto {
            kind: driver.kind(),
            display_name: driver.display_name().to_owned(),
            executable: driver.executable().to_owned(),
            installed: false,
            resolved_path: None,
            version: None,
            auth_state: ProviderAuthState::Unknown,
            auth_hint: None,
            acp_capable: false,
            detail: Some(detail),
        };
    };

    let mut detail_notes = Vec::new();
    let (version, acp_capable) = match run_probe(
        runner,
        &resolved,
        driver.version_args(),
        path_env,
        probe_timeout,
    )
    .await
    {
        Ok(out) if out.success() => {
            let candidate = if !out.stdout.is_empty() {
                out.stdout_lossy().into_owned()
            } else {
                out.stderr_lossy().into_owned()
            };
            let cleaned = sanitize_diagnostic_text(&candidate);
            let version = if cleaned.is_empty() {
                None
            } else {
                Some(cleaned)
            };
            (version, true)
        }
        Ok(out) => {
            let detail = match out.exit_code {
                Some(code) => format!("version probe failed (exit {code})"),
                None => "version probe failed".to_owned(),
            };
            detail_notes.push(detail);
            (None, false)
        }
        Err(CliError::Timeout { .. }) => {
            detail_notes.push("version probe timed out".to_owned());
            (None, false)
        }
        Err(_) => {
            detail_notes.push("version probe failed".to_owned());
            (None, false)
        }
    };

    let acp_capable = if acp_capable && driver.acp_executable() != driver.executable() {
        let adapter = driver.acp_executable();
        let ready = match resolve_provider_executable(adapter, path_env) {
            Some(bin) => run_probe(runner, &bin, &["--version"], path_env, probe_timeout)
                .await
                .is_ok_and(|out| out.success()),
            None => false,
        };
        if !ready {
            detail_notes.push(format!(
                "ACP adapter `{adapter}` missing or version probe failed"
            ));
        }
        ready
    } else {
        acp_capable
    };

    let (auth_state, auth_hint) = match driver.auth_probe_args() {
        Some(args) => match run_probe(runner, &resolved, args, path_env, probe_timeout).await {
            Ok(out) => {
                let stdout = out.stdout_lossy();
                let stderr = out.stderr_lossy();
                let (state, hint) = driver.parse_auth_status(out.exit_code, &stdout, &stderr);
                let safe_hint = hint
                    .map(|h| sanitize_diagnostic_text(&h))
                    .filter(|h| !h.is_empty());
                (state, safe_hint)
            }
            Err(CliError::Timeout { .. }) => {
                detail_notes.push("auth probe timed out".to_owned());
                (
                    ProviderAuthState::Unknown,
                    Some("auth status probe timed out".to_owned()),
                )
            }
            Err(_) => {
                detail_notes.push("auth probe failed".to_owned());
                (
                    ProviderAuthState::Unknown,
                    Some("auth status probe failed".to_owned()),
                )
            }
        },
        None => (ProviderAuthState::Unknown, None),
    };

    let detail = if detail_notes.is_empty() {
        None
    } else {
        Some(detail_notes.join("; "))
    };

    ProviderStatusDto {
        kind: driver.kind(),
        display_name: driver.display_name().to_owned(),
        executable: driver.executable().to_owned(),
        installed: true,
        resolved_path: Some(resolved.to_string_lossy().into_owned()),
        version,
        auth_state,
        auth_hint,
        acp_capable,
        detail,
    }
}

async fn run_probe(
    runner: &CliRunner,
    program: &Path,
    args: &[&str],
    path_env: &OsStr,
    timeout: Duration,
) -> Result<coranto_cli::CliOutput, CliError> {
    let spec = scrub_cli_spec_env(
        CliSpec::new(program.as_os_str())
            .args(args.iter().copied())
            .env("PATH", path_env)
            .timeout(timeout),
    );
    runner.run(&spec).await
}
