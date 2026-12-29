use std::net::SocketAddr;
use std::path::PathBuf;

use clap::Parser;
use coranto_core::{LogFormat, LogLevel};
use corantod::{
    default_bootstrap_secret_path, ensure_private_dir, init_daemon_tracing,
    init_fallback_stderr_tracing, remove_private_file, resolve_log_dir, start_server,
    write_secret_file, DaemonConfig, DaemonError, LogHub, LogHubConfig, DEFAULT_BIND_ADDR,
    DEFAULT_STATIC_DIR,
};
use tracing::{error, info, warn};

#[derive(Debug, Parser)]
#[command(name = "corantod", version, about = "Coranto local daemon")]
struct CliArgs {
    /// Socket address to listen on (must be loopback unless --allow-non-loopback is set).
    #[arg(long, env = "CORANTO_BIND", default_value = DEFAULT_BIND_ADDR)]
    bind: SocketAddr,

    /// Explicitly opt into binding a non-loopback address.
    #[arg(long, env = "CORANTO_ALLOW_NON_LOOPBACK", default_value_t = false)]
    allow_non_loopback: bool,

    /// Directory containing built frontend static assets (checked at runtime).
    #[arg(long, env = "CORANTO_STATIC_DIR", default_value = DEFAULT_STATIC_DIR)]
    static_dir: PathBuf,

    /// Optional bootstrap secret used to exchange for a local session cookie.
    /// When set, session creation requires this token even on loopback binds.
    #[arg(long, env = "CORANTO_BOOTSTRAP_SECRET", hide_env_values = true)]
    bootstrap_secret: Option<String>,

    /// Explicitly require a bootstrap secret when creating a session, even on
    /// loopback binds. Enabled automatically when --allow-non-loopback or
    /// --bootstrap-secret is set.
    #[arg(
        long,
        env = "CORANTO_REQUIRE_BOOTSTRAP_SECRET",
        default_value_t = false
    )]
    require_bootstrap_secret: bool,

    /// Optional file path where the active bootstrap secret is written (mode 0600 on Unix).
    /// When omitted, a private runtime file is written only when secret auth is required
    /// without an explicit --bootstrap-secret.
    #[arg(long, env = "CORANTO_BOOTSTRAP_SECRET_FILE")]
    bootstrap_secret_file: Option<PathBuf>,

    /// Optional file path where structured readiness JSON (`{"listen_addr":...,"pid":...}`)
    /// is written atomically once the server is bound and ready (mode 0600 on Unix).
    /// Independent of `RUST_LOG` filtering and removed on graceful shutdown.
    #[arg(long, env = "CORANTO_READY_FILE")]
    ready_file: Option<PathBuf>,

    /// SQLite database path (defaults to `~/.coranto/coranto.db`).
    #[arg(long, env = "CORANTO_DB_PATH")]
    db_path: Option<PathBuf>,

    /// Isolated detached worktree root directory (defaults to `~/.coranto/wt`).
    #[arg(long, env = "CORANTO_WORKTREE_ROOT")]
    worktree_root: Option<PathBuf>,

    /// Additional trusted origins allowed to access the daemon across ports/schemes
    /// (e.g., `http://localhost:5173` for a Host-rewriting Vite proxy or `tauri://localhost`).
    #[arg(
        long = "trusted-origin",
        env = "CORANTO_TRUSTED_ORIGINS",
        value_delimiter = ','
    )]
    trusted_origins: Vec<String>,

    /// Path to system `lei` executable for read-only Mailing List sync.
    #[arg(long, env = "CORANTO_LEI_BIN", default_value = "lei")]
    lei_bin: PathBuf,

    /// Path to system `b4` executable for read-only Mailing List sync.
    #[arg(long, env = "CORANTO_B4_BIN", default_value = "b4")]
    b4_bin: PathBuf,

    /// Path to system `gh` executable for read-only GitHub PR sync.
    #[arg(long, env = "CORANTO_GH_BIN", default_value = "gh")]
    gh_bin: PathBuf,

    /// Path to system `git` executable for read-only context expansion and range-diff.
    #[arg(long, env = "CORANTO_GIT_BIN", default_value = "git")]
    git_bin: PathBuf,

    /// Optional executable path or binary name for the `generic_acp` provider adapter.
    #[arg(long, env = "CORANTO_GENERIC_ACP_BIN")]
    generic_acp_bin: Option<PathBuf>,

    /// GitHub login(s) belonging to the local user for automatic `Authored` role detection.
    #[arg(
        long = "github-login",
        env = "CORANTO_GITHUB_LOGINS",
        value_delimiter = ','
    )]
    github_logins: Vec<String>,

    /// Email address(es) belonging to the local user for automatic `Authored` role detection.
    #[arg(
        long = "mail-address",
        env = "CORANTO_MAIL_ADDRESSES",
        value_delimiter = ','
    )]
    mail_addresses: Vec<String>,

    /// Root directory confining interactive human PTY sessions (defaults to `--worktree-root` / `~/.coranto/wt`).
    #[arg(long, env = "CORANTO_WT_ROOT")]
    wt_root: Option<PathBuf>,

    /// Optional shell executable override for interactive human PTY sessions.
    #[arg(long, env = "CORANTO_PTY_SHELL")]
    pty_shell: Option<PathBuf>,

    /// Baseline structured log level (trace, debug, info, warn, error).
    /// When omitted, `RUST_LOG` is honored and defaults to `info`.
    #[arg(long, env = "CORANTO_LOG_LEVEL")]
    log_level: Option<LogLevel>,

    /// Output format for daemon stderr logs (`text` or `json`).
    #[arg(long, env = "CORANTO_LOG_FORMAT", default_value = "text")]
    log_format: LogFormat,

    /// Directory for private rolling redacted JSONL log files (defaults to `<state_dir>/logs`).
    #[arg(long, env = "CORANTO_LOG_DIR")]
    log_dir: Option<PathBuf>,

    /// Time-based retention window in days for stored logs (`0` disables time-based expiry).
    #[arg(
        long,
        env = "CORANTO_LOG_RETENTION_DAYS",
        default_value_t = corantod::DEFAULT_LOG_RETENTION_DAYS
    )]
    log_retention_days: u64,
}

#[tokio::main]
async fn main() {
    let args = CliArgs::parse();
    let effective_level = args.log_level.unwrap_or(LogLevel::Info);
    let resolved_log_dir = resolve_log_dir(args.log_dir.as_deref(), args.db_path.as_deref());
    let log_retention_secs = if args.log_retention_days == 0 {
        None
    } else {
        Some(args.log_retention_days.saturating_mul(24 * 60 * 60))
    };
    let log_hub = match init_daemon_tracing(
        LogHubConfig {
            log_dir: resolved_log_dir,
            log_level: effective_level,
            log_format: args.log_format,
            max_retention_secs: log_retention_secs,
            ..LogHubConfig::default()
        },
        args.log_level,
    ) {
        Ok(hub) => hub,
        Err(err) => {
            init_fallback_stderr_tracing(effective_level, args.log_format);
            error!(component = "corantod", error = %err, "failed to initialize logging");
            std::process::exit(1);
        }
    };

    if let Err(err) = run(args, log_hub).await {
        error!(component = "corantod", error = %err, "fatal startup error");
        std::process::exit(1);
    }
}

async fn run(args: CliArgs, log_hub: LogHub) -> Result<(), DaemonError> {
    let secret_was_explicit = args.bootstrap_secret.is_some();
    let config = DaemonConfig {
        bind_addr: args.bind,
        allow_non_loopback: args.allow_non_loopback,
        static_dir: args.static_dir,
        bootstrap_secret: args.bootstrap_secret,
        require_bootstrap_secret: args.require_bootstrap_secret,
        db_path: args.db_path,
        worktree_root: args.worktree_root,
        trusted_origins: args.trusted_origins,
        lei_bin: args.lei_bin,
        b4_bin: args.b4_bin,
        gh_bin: args.gh_bin,
        git_bin: args.git_bin,
        generic_acp_bin: args.generic_acp_bin,
        github_logins: args.github_logins,
        mail_addresses: args.mail_addresses,
        pty_root: args.wt_root,
        pty_shell: args.pty_shell,
        log_level: args.log_level.unwrap_or(LogLevel::Info),
        log_format: args.log_format,
        log_dir: args.log_dir,
        log_retention_secs: if args.log_retention_days == 0 {
            None
        } else {
            Some(args.log_retention_days.saturating_mul(24 * 60 * 60))
        },
        log_hub: Some(log_hub),
        ..DaemonConfig::default()
    };

    let handle = start_server(config).await?;
    let secret_file_path = match args.bootstrap_secret_file {
        Some(path) => Some(path),
        None if handle.requires_bootstrap_secret() && !secret_was_explicit => {
            let path = default_bootstrap_secret_path()?;
            if let Some(parent) = path.parent() {
                ensure_private_dir(parent)?;
            }
            Some(path)
        }
        None => None,
    };

    let mut wrote_auto_secret_file = false;
    if let Some(path) = secret_file_path.as_deref() {
        if let Err(err) = write_secret_file(path, handle.bootstrap_secret()) {
            let _ = handle.shutdown().await;
            return Err(err);
        }
        wrote_auto_secret_file = !secret_was_explicit;
        info!(
            bootstrap_secret_file = %path.display(),
            "wrote bootstrap secret file (mode 0600); secret value is never logged"
        );
    }

    let mut wrote_ready_file = false;
    if let Some(path) = args.ready_file.as_deref() {
        let ready_payload = serde_json::json!({
            "listen_addr": handle.addr().to_string(),
            "pid": std::process::id(),
        })
        .to_string();
        if let Err(err) = write_secret_file(path, &ready_payload) {
            if wrote_auto_secret_file {
                if let Some(secret_path) = secret_file_path.as_deref() {
                    let _ = remove_private_file(secret_path);
                }
            }
            let _ = handle.shutdown().await;
            return Err(err);
        }
        wrote_ready_file = true;
    }

    info!(
        listen_addr = %handle.addr(),
        db_path = %handle.db_path().display(),
        static_assets_available = handle.static_assets_available(),
        require_bootstrap_secret = handle.requires_bootstrap_secret(),
        "corantod listening"
    );
    if !handle.static_assets_available() {
        warn!("frontend static directory not found; serving API/WS only until frontend is built");
    }

    wait_for_shutdown_signal().await;
    info!("shutdown signal received, stopping corantod");
    let shutdown_res = handle.shutdown().await;
    if wrote_ready_file {
        if let Some(path) = args.ready_file.as_deref() {
            if let Err(err) = remove_private_file(path) {
                warn!(ready_file = %path.display(), error = %err, "failed to remove ready file on shutdown");
            }
        }
    }
    if wrote_auto_secret_file {
        if let Some(path) = secret_file_path.as_deref() {
            if let Err(err) = remove_private_file(path) {
                warn!(bootstrap_secret_file = %path.display(), error = %err, "failed to remove auto-generated bootstrap secret file on shutdown");
            }
        }
    }
    shutdown_res?;
    Ok(())
}

async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        let mut sigterm =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = async {
                if let Some(stream) = &mut sigterm {
                    let _ = stream.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
