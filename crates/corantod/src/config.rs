use std::collections::HashMap;
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use coranto_author::VerifyHook;
use coranto_core::{LogFormat, LogLevel};
use coranto_ensemble::EnsembleProvider;
use coranto_mcp::AgentTransportFactory;

use crate::error::DaemonError;
use crate::handlers_author::AuthorAgentFactory;
use crate::logging::{LogHub, DEFAULT_LOG_RETENTION_SECS};
use crate::security::parse_trusted_origin;

/// Thread-safe registry of configured Ensemble review providers keyed by
/// canonical lowercase provider name (`"codex"`, `"omp"`, `"agy"`, `"generic_acp"`).
#[derive(Clone, Default)]
pub struct EnsembleProviderRegistry {
    providers: Arc<HashMap<String, Arc<dyn EnsembleProvider>>>,
}

impl EnsembleProviderRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_providers(providers: Vec<Arc<dyn EnsembleProvider>>) -> Self {
        let mut map = HashMap::with_capacity(providers.len());
        for provider in providers {
            let key = provider.name().trim().to_ascii_lowercase();
            map.insert(key, provider);
        }
        Self {
            providers: Arc::new(map),
        }
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn EnsembleProvider>> {
        self.providers
            .get(&name.trim().to_ascii_lowercase())
            .cloned()
    }

    pub fn names(&self) -> Vec<String> {
        let mut keys: Vec<String> = self.providers.keys().cloned().collect();
        keys.sort();
        keys
    }

    pub fn is_empty(&self) -> bool {
        self.providers.is_empty()
    }

    /// Populates all four canonical production ACP adapters (`codex`, `omp`,
    /// `agy`, `generic_acp`) confined to the daemon's isolated worktree root.
    pub fn with_default_acp_providers(
        db: coranto_db::Database,
        worktree_root: PathBuf,
        worktree_leases: coranto_worktree::ActiveWorktreeLeases,
        sandbox_config: coranto_sandbox::SandboxConfig,
        generic_acp_bin: Option<PathBuf>,
        mcp_bridge: Option<coranto_mcp::McpBridgeConfig>,
        ensemble_mcp: Arc<crate::ensemble_acp::EnsembleMcpRegistry>,
    ) -> Self {
        Self::from_providers(crate::ensemble_acp::default_acp_ensemble_providers(
            db,
            worktree_root,
            worktree_leases,
            sandbox_config,
            generic_acp_bin,
            mcp_bridge,
            ensemble_mcp,
        ))
    }
}

impl fmt::Debug for EnsembleProviderRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EnsembleProviderRegistry")
            .field("providers", &self.names())
            .finish()
    }
}

/// Default loopback bind address for `corantod`.
pub const DEFAULT_BIND_ADDR: &str = "127.0.0.1:3737";

/// Default runtime path checked for built frontend assets.
pub const DEFAULT_STATIC_DIR: &str = "frontend/dist";

/// Default lifetime of an authenticated local browser session.
pub const DEFAULT_SESSION_TTL: Duration = Duration::from_secs(12 * 60 * 60);

/// Default maximum wait for in-flight HTTP connections to drain on shutdown.
pub const DEFAULT_SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

/// Default timeout for read-only external CLI sync commands (`lei`, `b4`, `gh`).
pub const DEFAULT_CLI_TIMEOUT: Duration = Duration::from_secs(60);

/// Runtime configuration for starting `corantod`.
pub struct DaemonConfig {
    pub bind_addr: SocketAddr,
    pub allow_non_loopback: bool,
    pub static_dir: PathBuf,
    pub bootstrap_secret: Option<String>,
    /// Explicitly require a matching bootstrap secret when creating a session,
    /// even on loopback binds.
    pub require_bootstrap_secret: bool,
    pub session_ttl: Duration,
    pub shutdown_grace: Duration,
    /// Optional SQLite database path. When `None`, defaults to `~/.coranto/coranto.db`.
    pub db_path: Option<PathBuf>,
    /// Optional root directory for isolated review worktrees. When `None`,
    /// defaults to `~/.coranto/wt`.
    pub worktree_root: Option<PathBuf>,
    /// Additional explicitly trusted origins (e.g., Vite dev proxy rewriting
    /// `Host`, or Tauri shell origins such as `tauri://localhost`).
    /// By default empty: requests with an `Origin` header must match the
    /// request `Host` and effective port exactly.
    pub trusted_origins: Vec<String>,
    /// Injectable `lei` binary path for read-only Mailing List sync.
    pub lei_bin: PathBuf,
    /// Injectable `b4` binary path for read-only Mailing List sync.
    pub b4_bin: PathBuf,
    /// Injectable `gh` binary path for read-only GitHub PR sync.
    pub gh_bin: PathBuf,
    /// Injectable `git` binary path for read-only context expansion and range-diff.
    pub git_bin: PathBuf,
    /// Optional executable path or binary name for the `generic_acp` provider adapter.
    pub generic_acp_bin: Option<PathBuf>,
    /// Per-command timeout for read-only sync CLI invocations.
    pub cli_timeout: Duration,
    /// Optional GitHub logins treated as the local user so synced PRs default to `Authored`.
    pub github_logins: Vec<String>,
    /// Optional email addresses treated as the local user so synced mail series default to `Authored`.
    pub mail_addresses: Vec<String>,
    /// Optional root directory confining interactive human PTY sessions.
    /// Defaults to the resolved `worktree_root` (`~/.coranto/wt` by default) when `None`.
    pub pty_root: Option<PathBuf>,
    /// Optional shell executable override for interactive human PTY sessions.
    pub pty_shell: Option<PathBuf>,
    /// Maximum concurrent interactive human PTY sessions.
    pub pty_max_sessions: usize,
    /// Grace period between `SIGTERM` and `SIGKILL` when shutting down a PTY session.
    pub pty_kill_grace: Duration,
    /// Optional injectable Coding Agent ACP transport factory (used by offline tests).
    pub agent_transport_factory: Option<Arc<dyn AgentTransportFactory>>,
    /// Injectable Multi-Agent Ensemble provider registry (allows deterministic
    /// mock/fixture providers in offline tests without contacting live networks).
    pub ensemble_providers: EnsembleProviderRegistry,
    /// Rust-only local verification command hook executed inside isolated worktrees during author iteration.
    pub author_verify_hook: VerifyHook,
    /// Optional injectable ACP agent factory for author iteration (fail-closed by default).
    pub author_agent_factory: Option<Arc<dyn AuthorAgentFactory>>,
    /// Minimum structured log level reported and configured for `corantod`.
    pub log_level: LogLevel,
    /// Output format (`text` or `json`) for stderr logs.
    pub log_format: LogFormat,
    /// Optional rolling log directory. Defaults to `<state_dir>/logs` (`~/.coranto/logs`).
    pub log_dir: Option<PathBuf>,
    /// Optional time-based retention window in seconds (`None` or `Some(0)` disables expiry).
    pub log_retention_secs: Option<u64>,
    /// Optional pre-initialized [`LogHub`] shared with the global tracing subscriber.
    pub log_hub: Option<LogHub>,
}

/// Resolves the default worktree root (`~/.coranto/wt`) used to confine human PTY sessions.
pub fn default_pty_root() -> PathBuf {
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        if !home.is_empty() {
            return PathBuf::from(home).join(".coranto").join("wt");
        }
    }
    PathBuf::from(".coranto").join("wt")
}

impl std::fmt::Debug for DaemonConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DaemonConfig")
            .field("bind_addr", &self.bind_addr)
            .field("allow_non_loopback", &self.allow_non_loopback)
            .field("static_dir", &self.static_dir)
            .field(
                "bootstrap_secret",
                &self.bootstrap_secret.as_ref().map(|_| "<redacted>"),
            )
            .field("require_bootstrap_secret", &self.require_bootstrap_secret)
            .field("session_ttl", &self.session_ttl)
            .field("shutdown_grace", &self.shutdown_grace)
            .field("db_path", &self.db_path)
            .field("worktree_root", &self.worktree_root)
            .field("trusted_origins", &self.trusted_origins)
            .field("lei_bin", &self.lei_bin)
            .field("b4_bin", &self.b4_bin)
            .field("gh_bin", &self.gh_bin)
            .field("git_bin", &self.git_bin)
            .field("generic_acp_bin", &self.generic_acp_bin)
            .field("cli_timeout", &self.cli_timeout)
            .field("github_logins", &self.github_logins)
            .field("mail_addresses", &self.mail_addresses)
            .field("pty_root", &self.pty_root)
            .field("pty_shell", &self.pty_shell)
            .field("pty_max_sessions", &self.pty_max_sessions)
            .field("pty_kill_grace", &self.pty_kill_grace)
            .field(
                "has_agent_transport_factory",
                &self.agent_transport_factory.is_some(),
            )
            .field("ensemble_providers", &self.ensemble_providers)
            .field("author_verify_hook", &self.author_verify_hook)
            .field(
                "has_author_agent_factory",
                &self.author_agent_factory.is_some(),
            )
            .field("log_level", &self.log_level)
            .field("log_format", &self.log_format)
            .field("log_dir", &self.log_dir)
            .field("log_retention_secs", &self.log_retention_secs)
            .field("has_log_hub", &self.log_hub.is_some())
            .finish()
    }
}

impl Clone for DaemonConfig {
    fn clone(&self) -> Self {
        Self {
            bind_addr: self.bind_addr,
            allow_non_loopback: self.allow_non_loopback,
            static_dir: self.static_dir.clone(),
            bootstrap_secret: self.bootstrap_secret.clone(),
            require_bootstrap_secret: self.require_bootstrap_secret,
            session_ttl: self.session_ttl,
            shutdown_grace: self.shutdown_grace,
            db_path: self.db_path.clone(),
            worktree_root: self.worktree_root.clone(),
            trusted_origins: self.trusted_origins.clone(),
            lei_bin: self.lei_bin.clone(),
            b4_bin: self.b4_bin.clone(),
            gh_bin: self.gh_bin.clone(),
            git_bin: self.git_bin.clone(),
            generic_acp_bin: self.generic_acp_bin.clone(),
            cli_timeout: self.cli_timeout,
            github_logins: self.github_logins.clone(),
            mail_addresses: self.mail_addresses.clone(),
            pty_root: self.pty_root.clone(),
            pty_shell: self.pty_shell.clone(),
            pty_max_sessions: self.pty_max_sessions,
            pty_kill_grace: self.pty_kill_grace,
            agent_transport_factory: self.agent_transport_factory.clone(),
            ensemble_providers: self.ensemble_providers.clone(),
            author_verify_hook: self.author_verify_hook.clone(),
            author_agent_factory: self.author_agent_factory.clone(),
            log_level: self.log_level,
            log_format: self.log_format,
            log_dir: self.log_dir.clone(),
            log_retention_secs: self.log_retention_secs,
            log_hub: self.log_hub.clone(),
        }
    }
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 3737)),
            allow_non_loopback: false,
            static_dir: PathBuf::from(DEFAULT_STATIC_DIR),
            bootstrap_secret: None,
            require_bootstrap_secret: false,
            session_ttl: DEFAULT_SESSION_TTL,
            shutdown_grace: DEFAULT_SHUTDOWN_GRACE,
            db_path: None,
            worktree_root: None,
            trusted_origins: Vec::new(),
            lei_bin: PathBuf::from("lei"),
            b4_bin: PathBuf::from("b4"),
            gh_bin: PathBuf::from("gh"),
            git_bin: PathBuf::from("git"),
            generic_acp_bin: None,
            cli_timeout: DEFAULT_CLI_TIMEOUT,
            github_logins: Vec::new(),
            mail_addresses: Vec::new(),
            pty_root: None,
            pty_shell: None,
            pty_max_sessions: coranto_pty::DEFAULT_MAX_SESSIONS,
            pty_kill_grace: coranto_pty::DEFAULT_KILL_GRACE,
            agent_transport_factory: None,
            ensemble_providers: EnsembleProviderRegistry::default(),
            author_verify_hook: VerifyHook::None,
            author_agent_factory: None,
            log_level: LogLevel::Info,
            log_format: LogFormat::Text,
            log_dir: None,
            log_retention_secs: Some(DEFAULT_LOG_RETENTION_SECS),
            log_hub: None,
        }
    }
}

impl DaemonConfig {
    /// Validates bind address policy, bootstrap secret, and trusted origins.
    pub fn validate(&self) -> Result<(), DaemonError> {
        if !self.bind_addr.ip().is_loopback() && !self.allow_non_loopback {
            return Err(DaemonError::NonLoopbackBindRefused(self.bind_addr));
        }
        if self.bind_addr.ip().is_unspecified() {
            return Err(DaemonError::InvalidConfig(format!(
                "wildcard bind address `{}` is not supported; specify a concrete loopback or interface IP",
                self.bind_addr
            )));
        }
        if let Some(secret) = &self.bootstrap_secret {
            if secret.trim().is_empty() {
                return Err(DaemonError::InvalidConfig(
                    "bootstrap secret must not be empty".to_owned(),
                ));
            }
        }
        for origin in &self.trusted_origins {
            if parse_trusted_origin(origin).is_none() {
                return Err(DaemonError::InvalidConfig(format!(
                    "invalid trusted origin `{origin}`"
                )));
            }
        }
        if self.pty_max_sessions == 0 {
            return Err(DaemonError::InvalidConfig(
                "pty_max_sessions must be at least 1".to_owned(),
            ));
        }
        Ok(())
    }

    /// Concrete bind IP allowed in the HTTP `Host` header in addition to
    /// `localhost`, `127.0.0.1`, and `[::1]`. Covers alternate loopback
    /// addresses (e.g. `127.0.0.2`) as well as an explicitly opted-in
    /// concrete non-loopback bind IP.
    pub fn allowed_bind_ip(&self) -> Option<IpAddr> {
        let ip = self.bind_addr.ip();
        if ip.is_unspecified() {
            return None;
        }
        if ip.is_loopback() || self.allow_non_loopback {
            Some(ip)
        } else {
            None
        }
    }

    /// Returns whether `POST /api/v1/auth/session` must enforce a matching
    /// bootstrap secret.
    ///
    /// Default loopback-only launches (`!allow_non_loopback`, no explicit
    /// `bootstrap_secret`, and `!require_bootstrap_secret`) allow same-origin
    /// browsers and the Tauri webview to establish a session automatically
    /// while preserving strict `Host`/`Origin` validation, `HttpOnly; SameSite=Strict`
    /// cookies, and `X-Coranto-Csrf` checks.
    pub fn requires_bootstrap_secret(&self) -> bool {
        self.allow_non_loopback || self.bootstrap_secret.is_some() || self.require_bootstrap_secret
    }

    /// Runtime check for whether static frontend assets exist on disk.
    pub fn static_assets_available(&self) -> bool {
        self.static_dir.join("index.html").is_file()
    }
}
