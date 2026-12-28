use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use coranto_cli::{CliError, CliRunner, CliSpec};
use coranto_core::{ProviderAuthState, ProviderStatusDto};

use crate::driver::{sanitize_diagnostic_text, AgyDriver, CodexDriver, OmpDriver, ProviderDriver};
use crate::process::scrub_cli_spec_env;

/// Default per-command timeout for local provider discovery probes.
pub const DEFAULT_DISCOVERY_TIMEOUT: Duration = Duration::from_secs(2);

const PATH_SENTINEL: &str = "__CORANTO_LOGIN_PATH__=";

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
/// Uses bounded timeouts and process-group cleanup via [`coranto_cli::CliRunner`],
/// strips credential env vars from every probe, and NEVER reads, returns, or logs
/// API keys, OAuth tokens, or session cookies.
pub async fn discover_providers(config: &DiscoveryConfig) -> Vec<ProviderStatusDto> {
    let effective_path = if let Some(override_path) = &config.override_path {
        override_path.clone()
    } else if config.use_login_shell_path {
        resolve_login_shell_path(&config.runner, config.probe_timeout)
            .await
            .or_else(|| std::env::var_os("PATH"))
            .unwrap_or_default()
    } else {
        std::env::var_os("PATH").unwrap_or_default()
    };

    let mut results = Vec::with_capacity(config.drivers.len());
    for driver in &config.drivers {
        let status = probe_single_provider(driver.as_ref(), &effective_path, config).await;
        results.push(status);
    }
    results
}

async fn probe_single_provider(
    driver: &dyn ProviderDriver,
    path_env: &OsStr,
    config: &DiscoveryConfig,
) -> ProviderStatusDto {
    let Some(resolved) = find_executable_in_path(driver.executable(), path_env) else {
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
            detail: Some("not found on PATH".to_owned()),
        };
    };

    let mut detail_notes = Vec::new();
    let version = match run_probe(
        &config.runner,
        &resolved,
        driver.version_args(),
        path_env,
        config.probe_timeout,
    )
    .await
    {
        Ok(out) => {
            let candidate = if !out.stdout.is_empty() {
                out.stdout_lossy().into_owned()
            } else {
                out.stderr_lossy().into_owned()
            };
            let cleaned = sanitize_diagnostic_text(&candidate);
            if cleaned.is_empty() {
                None
            } else {
                Some(cleaned)
            }
        }
        Err(CliError::Timeout { .. }) => {
            detail_notes.push("version probe timed out".to_owned());
            None
        }
        Err(_) => {
            detail_notes.push("version probe failed".to_owned());
            None
        }
    };

    let (auth_state, auth_hint) = match driver.auth_probe_args() {
        Some(args) => {
            match run_probe(
                &config.runner,
                &resolved,
                args,
                path_env,
                config.probe_timeout,
            )
            .await
            {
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
            }
        }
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
        acp_capable: true,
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
