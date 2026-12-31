pub mod daemon;
mod fonts;
pub mod logging;
pub mod shell_path;
#[cfg(target_os = "linux")]
mod update;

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

/// Default Vite dev server URL configured in `tauri.conf.json`.
pub const DEFAULT_DEV_SERVER_URL: &str = "http://127.0.0.1:5173";

/// Default loopback daemon address matching `frontend/vite.config.ts`'s default
/// `/api` proxy target (`CORANTO_API_TARGET ?? "http://127.0.0.1:3737"`).
pub const DEFAULT_DEV_DAEMON_BIND_ADDR: std::net::SocketAddr =
    std::net::SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 3737);

/// Resolves the daemon bind address for desktop launches:
/// 1. Explicit `CORANTO_BIND` override (always wins).
/// 2. When Vite dev HMR is active (`dev_mode_active == true`), aligns with a
///    loopback `CORANTO_API_TARGET` (supporting `127.0.0.1`, `[::1]`, and
///    `localhost`) or defaults to [`DEFAULT_DEV_DAEMON_BIND_ADDR`] so Vite's
///    `/api` proxy reaches the spawned daemon without extra env vars.
/// 3. Otherwise keeps [`daemon::DEFAULT_DESKTOP_BIND_ADDR`] (`127.0.0.1:0`).
pub fn resolve_desktop_bind_addr(
    bind_env: Option<&std::ffi::OsStr>,
    api_target_env: Option<&std::ffi::OsStr>,
    dev_mode_active: bool,
) -> Result<std::net::SocketAddr, ShellError> {
    if let Some(addr) = parse_bind_env(bind_env)? {
        return Ok(addr);
    }
    if dev_mode_active {
        if let Some(raw_target) = api_target_env.filter(|s| !s.is_empty()) {
            let text = raw_target.to_string_lossy();
            let authority = text
                .trim()
                .split_once("://")
                .map(|(_, rest)| rest.split('/').next().unwrap_or(rest))
                .unwrap_or(text.trim());
            if let Ok(addr) = authority.parse::<std::net::SocketAddr>() {
                if addr.ip().is_loopback() {
                    return Ok(addr);
                }
            } else if let Some((host, port_str)) = authority.rsplit_once(':') {
                if host.eq_ignore_ascii_case("localhost") {
                    if let Ok(port) = port_str.parse::<u16>() {
                        if port > 0 {
                            return Ok(std::net::SocketAddr::new(
                                std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
                                port,
                            ));
                        }
                    }
                }
            }
        }
        return Ok(DEFAULT_DEV_DAEMON_BIND_ADDR);
    }
    Ok(daemon::DEFAULT_DESKTOP_BIND_ADDR)
}

/// Selects the initial WebView navigation target:
/// - In release builds (`is_debug == false`), always navigates to `daemon_url`.
/// - In debug builds (`is_debug == true`), preserves Vite HMR when either an
///   explicit `CORANTO_DEV_URL` override is set (valid loopback HTTP origin) or
///   `dev_server_reachable` is true.
pub fn select_webview_target_url(
    daemon_url: &str,
    is_debug: bool,
    dev_url_override: Option<&str>,
    default_dev_url: &str,
    dev_server_reachable: bool,
) -> String {
    if !is_debug {
        return daemon_url.to_owned();
    }
    if let Some(raw) = dev_url_override.map(str::trim).filter(|s| !s.is_empty()) {
        if daemon::is_valid_trusted_origin(raw.trim_end_matches('/')) {
            return raw.to_owned();
        }
    }
    if dev_server_reachable {
        return default_dev_url.to_owned();
    }
    daemon_url.to_owned()
}

fn is_tcp_reachable(url: &str) -> bool {
    let authority = url
        .split_once("://")
        .map(|(_, rest)| rest.split('/').next().unwrap_or(rest))
        .unwrap_or(url);
    let Ok(addr) = authority.parse::<std::net::SocketAddr>() else {
        return false;
    };
    std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(120)).is_ok()
}

fn prepare_daemon_config(
    resource_dir: Option<&std::path::Path>,
    dev_origin: Option<&str>,
) -> Result<DaemonLaunchConfig, ShellError> {
    let inherited_path = std::env::var("PATH").ok();
    let login_path = discover_login_shell_path(None, DEFAULT_SHELL_PROBE_TIMEOUT);
    let merged_path = merge_paths(login_path.as_deref(), inherited_path.as_deref());

    let tools = discover_cli_tools(&merged_path);
    for tool in &tools {
        if tool.found {
            if let Some(path) = &tool.path {
                tracing::info!(
                    component = "cli_discovery",
                    tool = %tool.name,
                    path = %path.display(),
                    "cli tool found"
                );
            }
        } else {
            tracing::warn!(
                component = "cli_discovery",
                tool = %tool.name,
                "cli tool missing"
            );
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

    if let Some(origin) = dev_origin {
        let trimmed = origin.trim_end_matches('/');
        if daemon::is_valid_trusted_origin(trimmed) {
            config.trusted_origins.push(trimmed.to_owned());
        }
    }

    config.bind_addr = resolve_desktop_bind_addr(
        std::env::var_os("CORANTO_BIND").as_deref(),
        std::env::var_os("CORANTO_API_TARGET").as_deref(),
        dev_origin.is_some(),
    )?;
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
/// `corantod` on loopback, navigates the webview to it (or preserves Vite HMR in
/// debug builds), and tears down the daemon process group cleanly on exit.
pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(target_os = "linux")]
    let builder = tauri::Builder::default()
        .manage(update::Updater::default())
        .invoke_handler(tauri::generate_handler![
            fonts::device_fonts,
            fonts::font_preferences,
            update::update_supported,
            update::update_preferences,
            update::download_update,
            update::install_update,
            update::cancel_update
        ]);
    #[cfg(not(target_os = "linux"))]
    let builder = tauri::Builder::default().invoke_handler(tauri::generate_handler![
        fonts::device_fonts,
        fonts::font_preferences
    ]);
    let app = builder
        .setup(|app| {
            let resource_dir = app.path().resource_dir().ok();
            let is_debug = cfg!(debug_assertions);
            let dev_override = std::env::var("CORANTO_DEV_URL").ok();
            let dev_reachable = is_debug && is_tcp_reachable(DEFAULT_DEV_SERVER_URL);
            let dev_origin = if is_debug {
                if let Some(raw) = dev_override
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    Some(raw.to_owned())
                } else if dev_reachable {
                    Some(DEFAULT_DEV_SERVER_URL.to_owned())
                } else {
                    None
                }
            } else {
                None
            };

            let config = prepare_daemon_config(resource_dir.as_deref(), dev_origin.as_deref())?;
            let daemon = DaemonProcess::spawn(&config)?;
            let daemon_url = daemon.url();
            let selected = select_webview_target_url(
                &daemon_url,
                is_debug,
                dev_override.as_deref(),
                DEFAULT_DEV_SERVER_URL,
                dev_reachable,
            );
            let target_url = selected
                .parse()
                .map_err(|err| ShellError::InvalidConfig(format!("invalid target URL: {err}")))?;
            #[cfg(target_os = "linux")]
            if selected == daemon_url && !is_debug {
                app.add_capability(
                    tauri::ipc::CapabilityBuilder::new("desktop-updates")
                        .local(false)
                        .remote(
                            tauri::Url::parse(&daemon_url)?
                                .origin()
                                .ascii_serialization(),
                        )
                        .window("main")
                        .permission("allow-desktop-updates"),
                )?;
            }
            if let Some(capability) = fonts::capability(&target_url) {
                app.add_capability(capability)?;
            }

            tracing::info!(
                component = "daemon",
                listen_addr = %daemon.addr(),
                "corantod ready (bootstrap secret written to private 0600 file; value never logged)"
            );

            if let Some(window) = app.get_webview_window("main") {
                if is_debug && selected.trim_end_matches('/') == DEFAULT_DEV_SERVER_URL {
                    tracing::info!(
                        component = "webview",
                        target_url = %selected,
                        "dev mode active; preserving Vite HMR"
                    );
                } else {
                    window.navigate(target_url)?;
                }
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
