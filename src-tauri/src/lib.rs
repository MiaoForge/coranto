pub mod daemon;
pub mod shell_path;

use std::path::PathBuf;
use std::sync::Mutex;

use tauri::{Manager, RunEvent, WebviewUrl, WindowEvent};

use crate::daemon::{
    default_bootstrap_secret_file, resolve_corantod_bin, DaemonLaunchConfig, DaemonProcess,
    ShellError,
};
use crate::shell_path::{
    discover_cli_tools, discover_login_shell_path, merge_paths, DEFAULT_SHELL_PROBE_TIMEOUT,
};

struct ManagedDaemon(Mutex<Option<DaemonProcess>>);

impl ManagedDaemon {
    fn stop(&self) {
        let mut guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(mut proc) = guard.take() {
            proc.stop();
        }
    }
}

/// Resolves the static frontend directory passed to `corantod --static-dir`.
/// Checks an explicit override first, then bundled Tauri resources
/// (`<resource_dir>/dist`), then repository checkout layouts
/// (`<cwd>/frontend/dist` and `<cwd>/../frontend/dist`).
pub fn resolve_static_dir_from(
    resource_dir: Option<&std::path::Path>,
    cwd: &std::path::Path,
    explicit_override: Option<&std::ffi::OsStr>,
) -> PathBuf {
    if let Some(explicit) = explicit_override {
        if !explicit.is_empty() {
            return PathBuf::from(explicit);
        }
    }
    if let Some(res_dir) = resource_dir {
        let bundled = res_dir.join("dist");
        if bundled.join("index.html").is_file() {
            return bundled;
        }
    }
    let cwd_dist = cwd.join("frontend").join("dist");
    if cwd_dist.join("index.html").is_file() {
        return cwd_dist;
    }
    let parent_dist = cwd.join("..").join("frontend").join("dist");
    if parent_dist.join("index.html").is_file() {
        return parent_dist;
    }
    cwd_dist
}

/// Resolves the static frontend directory using the current process environment.
pub fn resolve_static_dir(resource_dir: Option<&std::path::Path>) -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let explicit = std::env::var_os("CORANTO_STATIC_DIR");
    resolve_static_dir_from(resource_dir, &cwd, explicit.as_deref())
}

/// Parses optional `CORANTO_BIND`, treating empty strings as unset.
pub fn parse_bind_env(
    raw: Option<&std::ffi::OsStr>,
) -> Result<Option<std::net::SocketAddr>, ShellError> {
    let Some(val) = raw else {
        return Ok(None);
    };
    if val.is_empty() {
        return Ok(None);
    }
    let text = val.to_string_lossy();
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let addr = trimmed.parse().map_err(|err| {
        ShellError::InvalidConfig(format!("invalid CORANTO_BIND `{trimmed}`: {err}"))
    })?;
    Ok(Some(addr))
}

fn prepare_daemon_config(
    resource_dir: Option<&std::path::Path>,
) -> Result<DaemonLaunchConfig, ShellError> {
    let inherited_path = std::env::var("PATH").ok();
    let login_path = discover_login_shell_path(None, DEFAULT_SHELL_PROBE_TIMEOUT);
    let merged_path = merge_paths(login_path.as_deref(), inherited_path.as_deref());

    let tools = discover_cli_tools(&merged_path);
    for tool in &tools {
        if tool.found {
            if let Some(path) = &tool.path {
                eprintln!(
                    "[coranto-desktop] cli ok: {} ({})",
                    tool.name,
                    path.display()
                );
            }
        } else {
            eprintln!("[coranto-desktop] cli missing: {}", tool.name);
        }
    }

    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(std::path::Path::to_path_buf));
    let corantod_bin = resolve_corantod_bin(exe_dir.as_deref(), Some(&merged_path));
    let static_dir = resolve_static_dir(resource_dir);
    let bootstrap_secret_file = default_bootstrap_secret_file()?;

    let mut config = DaemonLaunchConfig::new(corantod_bin, static_dir, bootstrap_secret_file);
    config.merged_path = Some(merged_path);

    if let Some(addr) = parse_bind_env(std::env::var_os("CORANTO_BIND").as_deref())? {
        config.bind_addr = addr;
    }
    if let Some(db_path) = std::env::var_os("CORANTO_DB_PATH") {
        if !db_path.is_empty() {
            config.db_path = Some(PathBuf::from(db_path));
        }
    }

    Ok(config)
}

/// Launches the thin Tauri v2 desktop window backed by a local `corantod` child.
///
/// Zero business logic, CLI orchestration, SQLite state, or protocol handling
/// lives in this crate: the shell only resolves login-shell `PATH`, launches
/// `corantod` on loopback, navigates the webview to it, and tears down the
/// daemon process group cleanly on exit.
pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let app = tauri::Builder::default()
        .setup(|app| {
            let resource_dir = app.path().resource_dir().ok();
            let config = prepare_daemon_config(resource_dir.as_deref())?;
            let daemon = DaemonProcess::spawn(&config)?;
            let target_url = daemon
                .url()
                .parse()
                .map_err(|err| ShellError::InvalidConfig(format!("invalid daemon URL: {err}")))?;

            eprintln!(
                "[coranto-desktop] corantod ready at {} (bootstrap secret written to private 0600 file; value never logged)",
                daemon.addr()
            );

            if let Some(window) = app.get_webview_window("main") {
                window.navigate(target_url)?;
            } else {
                tauri::WebviewWindowBuilder::new(app, "main", WebviewUrl::External(target_url))
                    .title("Coranto")
                    .inner_size(1440.0, 900.0)
                    .min_inner_size(1024.0, 640.0)
                    .build()?;
            }

            app.manage(ManagedDaemon(Mutex::new(Some(daemon))));
            Ok(())
        })
        .on_window_event(|window, event| {
            if matches!(event, WindowEvent::Destroyed) && window.label() == "main" {
                if let Some(state) = window.app_handle().try_state::<ManagedDaemon>() {
                    state.stop();
                }
            }
        })
        .build(tauri::generate_context!())?;

    app.run(|app_handle, event| {
        if matches!(event, RunEvent::ExitRequested { .. } | RunEvent::Exit) {
            if let Some(state) = app_handle.try_state::<ManagedDaemon>() {
                state.stop();
            }
        }
    });

    Ok(())
}
