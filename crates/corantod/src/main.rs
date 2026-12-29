use std::net::SocketAddr;
use std::path::PathBuf;

use clap::Parser;
use corantod::{
    default_bootstrap_secret_path, ensure_private_dir, start_server, write_secret_file,
    DaemonConfig, DaemonError, DEFAULT_BIND_ADDR, DEFAULT_STATIC_DIR,
};
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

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

    /// Root directory confining interactive human PTY sessions (defaults to `~/.coranto/wt`).
    #[arg(long, env = "CORANTO_WT_ROOT")]
    wt_root: Option<PathBuf>,

    /// Optional shell executable override for interactive human PTY sessions.
    #[arg(long, env = "CORANTO_PTY_SHELL")]
    pty_shell: Option<PathBuf>,
}

#[tokio::main]
async fn main() {
    init_tracing();
    if let Err(err) = run().await {
        eprintln!("corantod: {err}");
        std::process::exit(1);
    }
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();
}

async fn run() -> Result<(), DaemonError> {
    let args = CliArgs::parse();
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
        github_logins: args.github_logins,
        mail_addresses: args.mail_addresses,
        pty_root: args.wt_root,
        pty_shell: args.pty_shell,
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

    if let Some(path) = secret_file_path.as_deref() {
        write_secret_file(path, handle.bootstrap_secret())?;
        info!(
            bootstrap_secret_file = %path.display(),
            "wrote bootstrap secret file (mode 0600); secret value is never logged"
        );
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
    handle.shutdown().await?;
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
