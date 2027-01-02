use std::collections::HashSet;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Extension, Request, State};
use axum::http::header::{ACCEPT, SET_COOKIE};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware;
use axum::response::{IntoResponse, Response};
use axum::routing::{any, delete, get, patch, post, put};
use axum::{Json, Router};
use coranto_approval::ApprovalTokenStore;
use coranto_build::ActiveBuildRegistry;
use coranto_cli::{CliRunner, CliSpec};
use coranto_core::{
    ConfirmCheckResponse, CreateSessionRequest, DaemonHealth, DaemonInfo, SessionInfo, API_VERSION,
};
use coranto_db::{default_db_path, Database};
use coranto_mcp::{AgentSessionCoordinator, McpServer};
use coranto_outbound_github::{GithubReviewSubmitConfig, GithubReviewSubmitter};
use coranto_outbound_mail::{OutboundMailConfig, OutboundMailSender};
use coranto_pty::{PtyConfig, PtyManager};
use coranto_worktree::{
    default_worktree_root, ActiveWorktreeLeases, WorktreeConfig, WorktreeManager,
};
use hyper_util::rt::TokioIo;
use hyper_util::service::TowerToHyperService;
use tokio::net::TcpListener;
use tokio::task::{JoinHandle, JoinSet};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use tower_http::services::{ServeDir, ServeFile};

use crate::broadcast::EventBus;
use crate::build_orchestrator::{build_registry, BuildOrchestrator, BuildTaskTracker};
use crate::config::{DaemonConfig, EnsembleProviderRegistry};
use crate::error::{DaemonError, HttpError};
use crate::handlers::{
    create_repo_handler, create_subscription_handler, delete_repo_handler,
    delete_subscription_handler, export_state_handler, get_item_checklist_handler,
    get_item_detail_handler, get_repo_handler, get_subscription_handler, list_inbox_handler,
    list_pinned_repos_handler, list_repos_handler, list_subscriptions_handler,
    mutate_read_state_handler, mutate_triage_handler, sync_repo_handler, sync_subscription_handler,
    update_item_role_handler, update_repo_handler, update_subscription_handler,
};
use crate::handlers_agent::{
    build_mcp_components, list_agent_providers_handler, list_agent_suggestions_handler,
    mcp_rpc_handler, start_agent_run_handler, stop_agent_run_handler, translate_draft_handler,
    update_agent_suggestion_decision_handler,
};
use crate::handlers_author::{
    author_iterate_handler, b4_trailers_update_handler, AuthorAgentFactory,
};
use crate::handlers_build::{
    cancel_build_handler, create_recipe_handler, delete_recipe_handler, get_build_run_handler,
    list_item_builds_handler, list_recipes_handler, start_build_handler, update_recipe_handler,
};
use crate::handlers_diff::{
    get_diff_context_handler, get_item_diff_handler, get_range_diff_handler,
    set_file_viewed_handler,
};
use crate::handlers_discussion::get_item_discussion_handler;
use crate::handlers_ensemble::{
    cancel_ensemble_run_handler, list_ensemble_runs_handler,
    record_ensemble_cluster_decision_handler, start_ensemble_run_handler, ActiveEnsembleRuns,
    EnsembleTaskTracker,
};
use crate::handlers_logs::{export_logs_handler, ingest_frontend_log_handler, list_logs_handler};
use crate::handlers_onboarding::{
    discover_onboarding_mailing_lists_handler, get_github_auth_status_handler,
    inspect_local_repo_handler, list_repo_mailing_lists_handler, search_github_repos_handler,
    switch_github_account_handler,
};
use crate::handlers_outbound::{outbound_approve_handler, outbound_dry_run_handler};
use crate::handlers_outbound_github::{
    list_github_review_submissions_handler, submit_github_pr_review_handler,
};
use crate::handlers_outbound_mail::{
    list_item_outbound_mail_deliveries_handler, resume_outbound_mail_handler,
    resume_outbound_mail_preflight_handler, send_outbound_mail_handler,
};
use crate::handlers_reply::{
    delete_reply_draft_handler, dry_run_reply_draft_handler, get_reply_draft_handler,
    put_reply_draft_handler,
};
use crate::handlers_series::{
    get_series_prep_handler, reorder_series_handler, run_series_checkpatch_handler,
    run_series_maintainers_handler, run_series_preflight_handler, save_cover_letter_handler,
};
use crate::handlers_worktree::{
    delete_worktree_handler, list_worktrees_handler, prepare_worktree_handler,
};
use crate::logging::{resolve_log_dir, LogHub, LogHubConfig};
use crate::pty_ws::pty_ws_handler;
use crate::security::{
    host_origin_guard, parse_trusted_origin, session_or_mutation_auth_middleware,
    validate_required_origin, ws_auth_middleware, AuthenticatedSession,
};
use crate::session::{
    constant_time_eq, format_session_cookie, generate_random_hex_token, unix_secs_now, SessionStore,
};
use crate::sync::{SyncCliPaths, SyncManager};
use crate::ws::ws_handler;

/// Derives the canonical Coranto state directory from a resolved SQLite `db_path`.
///
/// Ignores in-memory databases and bare system roots (`/`, `/tmp`, `/var/tmp`)
/// so setting `--db-path /tmp/coranto.db` never causes sandbox temp validation
/// to reject every subdirectory under `/tmp`.
pub fn derive_state_dir(db_path: &std::path::Path) -> Option<PathBuf> {
    if db_path.as_os_str().is_empty() || db_path.to_str() == Some(":memory:") {
        return None;
    }
    let parent = db_path.parent()?;
    let resolved = if parent.as_os_str().is_empty() {
        std::env::current_dir().ok()?
    } else {
        std::fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf())
    };
    if resolved == std::path::Path::new("/")
        || ["/tmp", "/var/tmp"].iter().any(|p| {
            resolved == std::path::Path::new(p)
                || std::fs::canonicalize(p).is_ok_and(|dir| dir == resolved)
        })
    {
        return None;
    }
    Some(resolved)
}

/// Shared runtime state injected into all Axum handlers and middleware.
#[derive(Clone)]
pub struct AppState {
    pub bind_addr: SocketAddr,
    pub allowed_bind_ip: Option<IpAddr>,
    pub trusted_origins: Arc<HashSet<crate::security::NormalizedOrigin>>,
    pub static_dir: PathBuf,
    pub static_assets_available: bool,
    pub session_ttl: Duration,
    bootstrap_secret: Arc<String>,
    require_bootstrap_secret: bool,
    pub sessions: SessionStore,
    pub shutdown: CancellationToken,
    pub cli_runner: CliRunner,
    pub(crate) clangd: crate::workbench::clangd::Service,
    pub(crate) workbench_watcher: crate::workbench::watch::WorkbenchWatcher,
    pub(crate) updates: Arc<crate::update::Updates>,
    pub(crate) icons: crate::repo_icons::Cache,
    pub(crate) quota: Arc<crate::usage::Quota>,
    pub(crate) translation_settings: crate::translation::TranslationSettingsStore,
    pub b4_bin: PathBuf,
    pub git_bin: PathBuf,
    pub gh_bin: PathBuf,
    pub generic_acp_bin: Option<PathBuf>,
    pub cli_timeout: Duration,
    pub sandbox_config: coranto_sandbox::SandboxConfig,
    pub author_verify_hook: coranto_author::VerifyHook,
    pub author_agent_factory: Arc<dyn AuthorAgentFactory>,
    pub db: Database,
    pub approval_tokens: ApprovalTokenStore,
    pub outbound_mail: OutboundMailSender,
    pub events: EventBus,
    pub sync: SyncManager,
    pub worktrees: WorktreeManager,
    pub(crate) storage: crate::storage::StorageCache,
    pub pty_manager: PtyManager,
    pub builds: ActiveBuildRegistry,
    pub build_tasks: BuildTaskTracker,
    pub github_review_submitter: GithubReviewSubmitter,
    pub mcp_server: Arc<McpServer>,
    pub(crate) provider_transport: Arc<dyn coranto_mcp::AgentTransportFactory>,
    pub agent_coordinator: Arc<AgentSessionCoordinator>,
    pub ensemble_mcp: Arc<crate::ensemble_acp::EnsembleMcpRegistry>,
    pub ensemble_providers: EnsembleProviderRegistry,
    pub active_ensemble_runs: ActiveEnsembleRuns,
    pub ensemble_tasks: EnsembleTaskTracker,
    pub log_hub: LogHub,
}

impl AppState {
    /// Returns an HTTP-independent build orchestrator bound to the daemon's
    /// shared registries, event bus, worktree manager, and SQLite pool.
    pub fn build_orchestrator(&self) -> BuildOrchestrator {
        BuildOrchestrator::new(
            self.db.clone(),
            self.worktrees.clone(),
            self.cli_runner.clone(),
            self.git_bin.clone(),
            self.cli_timeout,
            self.sandbox_config.clone(),
            self.events.clone(),
            self.builds.clone(),
            self.build_tasks.clone(),
            self.shutdown.child_token(),
        )
    }
}

/// Exclusive non-blocking advisory lock held for the lifetime of a running
/// `corantod` instance so a duplicate startup targeting the same database fails
/// before reconciling or mutating active runs.
struct DaemonDbLock {
    _file: std::fs::File,
}

impl DaemonDbLock {
    fn acquire(db_path: &std::path::Path) -> Result<Option<Self>, DaemonError> {
        if db_path.as_os_str() == ":memory:" {
            return Ok(None);
        }
        let mut lock_os = db_path.as_os_str().to_os_string();
        lock_os.push(".lock");
        let lock_path = PathBuf::from(lock_os);

        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            use std::os::unix::io::AsRawFd;

            let file = std::fs::OpenOptions::new()
                .create(true)
                .read(true)
                .write(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&lock_path)?;

            // SAFETY: `file.as_raw_fd()` is a valid open descriptor owned by `file`.
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if rc != 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::WouldBlock {
                    return Err(DaemonError::InvalidConfig(format!(
                        "database `{}` is already owned by another running corantod instance",
                        db_path.display()
                    )));
                }
                return Err(DaemonError::Io(err));
            }
            Ok(Some(Self { _file: file }))
        }

        #[cfg(not(unix))]
        {
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                let file = std::fs::OpenOptions::new()
                    .create(true)
                    .read(true)
                    .write(true)
                    .share_mode(0)
                    .open(&lock_path)
                    .map_err(|err| {
                        if err.kind() == std::io::ErrorKind::PermissionDenied
                            || err.raw_os_error() == Some(32)
                        {
                            DaemonError::InvalidConfig(format!(
                                "database `{}` is already owned by another running corantod instance",
                                db_path.display()
                            ))
                        } else {
                            DaemonError::Io(err)
                        }
                    })?;
                Ok(Some(Self { _file: file }))
            }
            #[cfg(not(windows))]
            {
                let file = std::fs::OpenOptions::new()
                    .create(true)
                    .read(true)
                    .write(true)
                    .open(&lock_path)?;
                Ok(Some(Self { _file: file }))
            }
        }
    }
}

/// Handle to a running `corantod` HTTP/WS server instance.
pub struct DaemonHandle {
    addr: SocketAddr,
    db_path: PathBuf,
    static_assets_available: bool,
    bootstrap_secret: String,
    require_bootstrap_secret: bool,
    shutdown: CancellationToken,
    cli_runner: CliRunner,
    pty_manager: PtyManager,
    db: Database,
    worktrees: WorktreeManager,
    sandbox_config: coranto_sandbox::SandboxConfig,
    sync: SyncManager,
    build_tasks: BuildTaskTracker,
    agent_coordinator: Arc<AgentSessionCoordinator>,
    ensemble_mcp: Arc<crate::ensemble_acp::EnsembleMcpRegistry>,
    ensemble_tasks: EnsembleTaskTracker,
    server_task: JoinHandle<Result<(), std::io::Error>>,
    _db_lock: Option<DaemonDbLock>,
}

impl DaemonHandle {
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn db_path(&self) -> &std::path::Path {
        &self.db_path
    }

    pub fn db(&self) -> &Database {
        &self.db
    }

    pub fn static_assets_available(&self) -> bool {
        self.static_assets_available
    }

    /// Returns the active bootstrap secret so callers/tests can exchange it for a session.
    /// Callers must never expose this value in logs or unauthenticated HTTP responses.
    pub fn bootstrap_secret(&self) -> &str {
        &self.bootstrap_secret
    }

    /// Returns whether session creation enforces a matching bootstrap secret.
    pub fn requires_bootstrap_secret(&self) -> bool {
        self.require_bootstrap_secret
    }

    pub fn cli_runner(&self) -> &CliRunner {
        &self.cli_runner
    }

    pub fn worktrees(&self) -> &WorktreeManager {
        &self.worktrees
    }

    pub fn sandbox_config(&self) -> &coranto_sandbox::SandboxConfig {
        &self.sandbox_config
    }

    pub fn pty_manager(&self) -> &PtyManager {
        &self.pty_manager
    }

    pub fn agent_coordinator(&self) -> &Arc<AgentSessionCoordinator> {
        &self.agent_coordinator
    }

    pub fn ensemble_mcp(&self) -> &Arc<crate::ensemble_acp::EnsembleMcpRegistry> {
        &self.ensemble_mcp
    }

    pub fn shutdown_token(&self) -> CancellationToken {
        self.shutdown.child_token()
    }

    /// Initiates graceful shutdown for HTTP connections, open WebSockets, active
    /// child process groups managed by `CliRunner`, and finally closes SQLite.
    /// Stalled HTTP connections (such as incomplete request bodies) are aborted
    /// once `shutdown_grace` elapses.
    pub async fn shutdown(self) -> Result<(), DaemonError> {
        self.agent_coordinator.begin_shutdown();
        self.shutdown.cancel();
        self.pty_manager.shutdown().await;
        let server_res = match self.server_task.await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(err)) => Err(DaemonError::Io(err)),
            Err(join_err) => Err(DaemonError::ServerJoin(join_err)),
        };
        // Await active agent runs strictly after HTTP handlers have drained so no
        // new run can slip in during teardown.
        self.agent_coordinator.shutdown().await;
        self.cli_runner.shutdown().await;
        self.sync.shutdown().await;
        self.build_tasks.wait_all().await;
        // Drain background Ensemble tasks after HTTP handlers stop spawning new
        // ones so every in-flight run writes its terminal state before DB close.
        self.ensemble_tasks.shutdown().await;
        // Close database pool only after HTTP/WS handlers and background tasks have drained.
        self.db.close().await;
        drop(self._db_lock);
        server_res
    }
}

/// Validates configuration, opens and migrates SQLite, binds the TCP listener,
/// and starts serving `corantod`.
pub async fn start_server(config: DaemonConfig) -> Result<DaemonHandle, DaemonError> {
    start_server_inner(config).await.map(|(handle, _)| handle)
}

async fn start_server_inner(config: DaemonConfig) -> Result<(DaemonHandle, AppState), DaemonError> {
    config.validate()?;

    let mut trusted_origins = HashSet::new();
    for raw in &config.trusted_origins {
        let Some(parsed) = parse_trusted_origin(raw) else {
            return Err(DaemonError::InvalidConfig(format!(
                "invalid trusted origin `{raw}`"
            )));
        };
        trusted_origins.insert(parsed);
    }

    let static_assets_available = config.static_assets_available();
    let allowed_bind_ip = config.allowed_bind_ip();
    let require_bootstrap_secret = config.requires_bootstrap_secret();
    let (db_path, is_default_db) = match config.db_path {
        Some(path) => (path, false),
        None => (default_db_path()?, true),
    };
    let bootstrap_secret = match config.bootstrap_secret {
        Some(secret) => secret,
        None => generate_random_hex_token()?,
    };

    // Bind the TCP listener before opening or mutating SQLite so a duplicate
    // daemon targeting an occupied address fails immediately without touching
    // the running daemon's database state.
    let listener = TcpListener::bind(config.bind_addr)
        .await
        .map_err(|source| DaemonError::Bind {
            addr: config.bind_addr,
            source,
        })?;
    let local_addr = listener.local_addr().map_err(DaemonError::LocalAddr)?;

    let db = if is_default_db {
        Database::open_private(&db_path).await?
    } else {
        Database::open(&db_path).await?
    };

    // Acquire exclusive daemon ownership of this database before reconciling
    // interrupted runs so a second instance bound to another port can never
    // mark an active daemon's live builds or Ensemble reviews as interrupted.
    let db_lock = match DaemonDbLock::acquire(&db_path) {
        Ok(lock) => lock,
        Err(err) => {
            db.close().await;
            return Err(err);
        }
    };

    let startup_now = i64::try_from(unix_secs_now()).unwrap_or(i64::MAX);
    match BuildOrchestrator::reconcile_interrupted_on_startup(&db, startup_now).await {
        Ok(n) if n > 0 => {
            tracing::warn!(
                reconciled = n,
                "reconciled interrupted build runs on startup"
            );
        }
        Ok(_) => {}
        Err(err) => {
            db.close().await;
            return Err(err.into());
        }
    }
    match coranto_db::ensemble::reconcile_interrupted_ensemble_runs(db.pool(), startup_now).await {
        Ok(n) if n > 0 => {
            tracing::warn!(
                reconciled = n,
                "reconciled interrupted ensemble runs on startup"
            );
        }
        Ok(_) => {}
        Err(err) => {
            db.close().await;
            return Err(err.into());
        }
    }

    let shutdown = CancellationToken::new();
    let cli_runner = CliRunner::with_shutdown_token(shutdown.child_token());
    let worktree_root = match config.worktree_root {
        Some(path) => path,
        None => default_worktree_root()?,
    };
    let worktrees = WorktreeManager::new(
        WorktreeConfig::new(worktree_root, config.git_bin.clone(), config.cli_timeout),
        cli_runner.clone(),
        ActiveWorktreeLeases::new(),
    );
    let pty_root = config
        .pty_root
        .unwrap_or_else(|| worktrees.root().to_path_buf());
    let mut pty_config = PtyConfig::new(pty_root);
    pty_config.shell = config.pty_shell;
    pty_config.max_sessions = config.pty_max_sessions;
    pty_config.kill_grace = config.pty_kill_grace;
    let pty_manager = PtyManager::with_shutdown_token(pty_config, shutdown.child_token());
    let events = EventBus::new();
    let sync = SyncManager::new(SyncCliPaths {
        lei_bin: config.lei_bin,
        b4_bin: config.b4_bin.clone(),
        gh_bin: config.gh_bin.clone(),
        timeout: config.cli_timeout,
        github_logins: config.github_logins,
        mail_addresses: config.mail_addresses,
    })
    .with_git_bin(config.git_bin.clone());
    let github_review_submitter = GithubReviewSubmitter::new(
        GithubReviewSubmitConfig {
            gh_bin: config.gh_bin.clone(),
            timeout: config.cli_timeout,
            check_live_head_sha: true,
        },
        cli_runner.clone(),
    );
    let outbound_mail = OutboundMailSender::new(
        db.clone(),
        cli_runner.clone(),
        OutboundMailConfig {
            git_bin: config.git_bin.clone(),
            b4_bin: config.b4_bin.clone(),
            timeout: config.cli_timeout,
        },
    );

    let builds = build_registry();
    let build_tasks = BuildTaskTracker::new();
    let state_dir = derive_state_dir(&db_path);
    let sandbox_config = coranto_sandbox::SandboxConfig {
        coranto_home: state_dir,
        ..coranto_sandbox::SandboxConfig::default()
    };
    let generic_acp_bin = config.generic_acp_bin;
    let agent_transport_factory = config.agent_transport_factory.unwrap_or_else(|| {
        Arc::new(crate::agent_acp::SandboxedAcpTransportFactory::new(
            db.clone(),
            worktrees.root().to_path_buf(),
            sandbox_config.clone(),
            generic_acp_bin.clone(),
            cli_runner.clone(),
        ))
    });
    let ensemble_mcp = Arc::new(crate::ensemble_acp::EnsembleMcpRegistry::new());
    if let Some(home) = sandbox_config.coranto_home.as_deref() {
        if let Err(error) = crate::usage::migrate_sessions(db.pool(), home).await {
            tracing::warn!(%error,"Could not migrate native sessions");
        }
    }
    let (mcp_server, agent_coordinator) = build_mcp_components(
        sandbox_config.coranto_home.clone(),
        db.clone(),
        events.clone(),
        Some(agent_transport_factory.clone()),
        Arc::clone(&ensemble_mcp),
    );
    agent_coordinator.set_mcp_url(format!("http://{local_addr}/api/v1/mcp/rpc"));

    let ensemble_providers = if config.ensemble_providers.is_empty() {
        EnsembleProviderRegistry::with_default_acp_providers(
            db.clone(),
            worktrees.root().to_path_buf(),
            worktrees.leases().clone(),
            sandbox_config.clone(),
            generic_acp_bin.clone(),
            agent_coordinator.mcp_bridge(),
            Arc::clone(&ensemble_mcp),
        )
    } else {
        config.ensemble_providers
    };
    let ensemble_tasks = EnsembleTaskTracker::new();
    let author_agent_factory = config.author_agent_factory.unwrap_or_else(|| {
        Arc::new(crate::agent_acp::SandboxedAuthorAgentFactory::new(
            worktrees.root().to_path_buf(),
            sandbox_config.clone(),
            generic_acp_bin.clone(),
            cli_runner.clone(),
        ))
    });
    let log_hub = match config.log_hub {
        Some(hub) => hub,
        None => {
            let log_dir = resolve_log_dir(config.log_dir.as_deref(), Some(&db_path));
            LogHub::open(LogHubConfig {
                log_dir,
                log_level: config.log_level,
                log_format: config.log_format,
                max_retention_secs: config.log_retention_secs,
                ..LogHubConfig::default()
            })?
        }
    };
    let translation_settings = crate::translation::TranslationSettingsStore::new()
        .map_err(|err| DaemonError::HttpClient(err.to_string()))?;
    let state = AppState {
        clangd: Default::default(),
        workbench_watcher: Default::default(),
        updates: Arc::new(crate::update::Updates::new(db_path.clone())),
        bind_addr: local_addr,
        allowed_bind_ip,
        trusted_origins: Arc::new(trusted_origins),
        static_dir: config.static_dir,
        static_assets_available,
        session_ttl: config.session_ttl,
        bootstrap_secret: Arc::new(bootstrap_secret.clone()),
        require_bootstrap_secret,
        sessions: SessionStore::new(),
        shutdown: shutdown.clone(),
        cli_runner: cli_runner.clone(),
        icons: Default::default(),
        quota: Arc::default(),
        translation_settings,
        b4_bin: config.b4_bin,
        git_bin: config.git_bin,
        gh_bin: config.gh_bin,
        generic_acp_bin,
        cli_timeout: config.cli_timeout,
        sandbox_config: sandbox_config.clone(),
        author_verify_hook: config.author_verify_hook,
        author_agent_factory,
        db: db.clone(),
        approval_tokens: ApprovalTokenStore::new(db.clone()),
        outbound_mail,
        events,
        sync: sync.clone(),
        worktrees: worktrees.clone(),
        storage: Default::default(),
        pty_manager: pty_manager.clone(),
        builds,
        build_tasks: build_tasks.clone(),
        github_review_submitter,
        mcp_server,
        provider_transport: agent_transport_factory,
        agent_coordinator: Arc::clone(&agent_coordinator),
        ensemble_mcp: Arc::clone(&ensemble_mcp),
        ensemble_providers,
        active_ensemble_runs: ActiveEnsembleRuns::new(),
        ensemble_tasks: ensemble_tasks.clone(),
        log_hub,
    };

    let maintenance = tokio::spawn(crate::storage::manage::worker(state.clone()));
    let indexer = tokio::spawn(crate::workbench::clangd::index::worker(state.clone()));
    let prewarm = tokio::spawn(crate::handlers_agent::review::cmake::warm::worker(
        state.clone(),
    ));
    let router = build_router(state.clone());
    let server_shutdown = shutdown.clone();
    let shutdown_grace = config.shutdown_grace;
    let server_task = tokio::spawn(async move {
        let result = serve_with_tracked_connections(
            listener,
            router,
            server_shutdown.clone(),
            shutdown_grace,
        )
        .await;
        server_shutdown.cancel();
        let _ = maintenance.await;
        let _ = prewarm.await;
        let _ = indexer.await;
        result
    });

    Ok((
        DaemonHandle {
            addr: local_addr,
            db_path,
            static_assets_available,
            bootstrap_secret,
            require_bootstrap_secret,
            shutdown,
            cli_runner,
            pty_manager,
            db,
            worktrees,
            sandbox_config,
            sync,
            build_tasks,
            agent_coordinator,
            ensemble_mcp,
            ensemble_tasks,
            server_task,
            _db_lock: db_lock,
        },
        state,
    ))
}

async fn serve_with_tracked_connections(
    listener: TcpListener,
    router: Router,
    shutdown: CancellationToken,
    shutdown_grace: Duration,
) -> Result<(), std::io::Error> {
    let mut connections = JoinSet::new();

    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => break,
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
            accepted = listener.accept() => {
                let (stream, _remote) = match accepted {
                    Ok(pair) => pair,
                    Err(err) if is_transient_accept_error(&err) => continue,
                    Err(err) => return Err(err),
                };
                let service = TowerToHyperService::new(router.clone());
                let conn_shutdown = shutdown.clone();
                connections.spawn(async move {
                    let io = TokioIo::new(stream);
                    let mut conn = hyper::server::conn::http1::Builder::new()
                        .serve_connection(io, service)
                        .with_upgrades();
                    tokio::select! {
                        _ = &mut conn => {}
                        _ = conn_shutdown.cancelled() => {
                            Pin::new(&mut conn).graceful_shutdown();
                            let _ = conn.await;
                        }
                    }
                });
            }
        }
    }

    drop(listener);

    let _ = tokio::time::timeout(shutdown_grace, async {
        while connections.join_next().await.is_some() {}
    })
    .await;
    connections.abort_all();
    while connections.join_next().await.is_some() {}

    Ok(())
}

fn is_transient_accept_error(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::ConnectionRefused
            | std::io::ErrorKind::ConnectionAborted
            | std::io::ErrorKind::ConnectionReset
    )
}

/// Constructs the complete Axum router with Host/Origin guards, router-layer
/// session/CSRF middleware sub-trees, WebSocket upgrades, and runtime-checked
/// static frontend serving.
pub fn build_router(state: AppState) -> Router {
    let auth_layer =
        middleware::from_fn_with_state(state.clone(), session_or_mutation_auth_middleware);
    let update_admit_layer = middleware::from_fn_with_state(state.clone(), crate::update::admit);

    // Standard authenticated API routes:
    // - `GET`/`HEAD` require a valid `coranto_session` cookie (401).
    // - Mutating methods require same-origin `Origin` (403), valid session (401),
    //   and matching `X-Coranto-Csrf` header (403).
    // - Auth runs before `update::admit` so unauthenticated callers always get 401/403.
    let protected_api_router = Router::new()
        .route("/auth/github", get(get_github_auth_status_handler))
        .route("/auth/github/switch", post(switch_github_account_handler))
        .route("/info", get(info_handler))
        .route("/updates/check", post(crate::update::check))
        .route("/confirm/check", post(confirm_check_handler))
        .route("/inbox", get(list_inbox_handler))
        .route("/repos/pinned", get(list_pinned_repos_handler))
        .route("/onboarding/github-repos", get(search_github_repos_handler))
        .route(
            "/onboarding/inspect-local-repo",
            post(inspect_local_repo_handler),
        )
        .route(
            "/onboarding/mailing-lists",
            get(discover_onboarding_mailing_lists_handler),
        )
        .route("/storage", get(crate::storage::get_storage))
        .route(
            "/storage/:repo_id",
            get(crate::storage::manage::details).post(crate::storage::manage::change),
        )
        .route("/repos", get(list_repos_handler).post(create_repo_handler))
        .route(
            "/repos/:repo_id/icon",
            get(crate::repo_icons::get)
                .post(crate::repo_icons::upload)
                .delete(crate::repo_icons::reset),
        )
        .route(
            "/repos/:repo_id",
            get(get_repo_handler)
                .patch(update_repo_handler)
                .delete(delete_repo_handler),
        )
        .route(
            "/repos/:repo_id/mailing-lists",
            get(list_repo_mailing_lists_handler),
        )
        .route(
            "/repos/:repo_id/pr-page",
            post(crate::handlers::pr_page_handler),
        )
        .route(
            "/repos/:repo_id/labels",
            get(crate::handlers::labels_handler),
        )
        .route(
            "/repos/:repo_id/sync/stop",
            post(crate::handlers::stop_sync_handler),
        )
        .route(
            "/repos/:repo_id/pr-refresh",
            post(crate::handlers::pr_refresh_handler),
        )
        .route(
            "/repos/:repo_id/workbench/source",
            post(crate::workbench::source::handle),
        )
        .route(
            "/repos/:repo_id/workbench/index",
            post(crate::workbench::clangd::index::handle),
        )
        .route("/repos/:repo_id/workbench", post(crate::workbench::handle))
        .route(
            "/repos/:repo_id/workbench/chat",
            post(crate::workbench::chat::open),
        )
        .route(
            "/repos/:repo_id/workbench/chat/run",
            post(crate::workbench::chat::run),
        )
        .route("/repos/:repo_id/sync", post(sync_repo_handler))
        .route(
            "/repos/:repo_id/recipes",
            get(list_recipes_handler).post(create_recipe_handler),
        )
        .route(
            "/recipes/:recipe_id",
            patch(update_recipe_handler).delete(delete_recipe_handler),
        )
        .route(
            "/subscriptions",
            get(list_subscriptions_handler).post(create_subscription_handler),
        )
        .route(
            "/subscriptions/:sub_id",
            get(get_subscription_handler)
                .patch(update_subscription_handler)
                .delete(delete_subscription_handler),
        )
        .route(
            "/subscriptions/:sub_id/sync",
            post(sync_subscription_handler),
        )
        .route("/items/:item_id", get(get_item_detail_handler))
        .route(
            "/items/:item_id/open",
            post(crate::handlers::open_item_handler),
        )
        .route("/items/:item_id/checklist", get(get_item_checklist_handler))
        .route(
            "/items/:item_id/author/iterate",
            post(author_iterate_handler),
        )
        .route(
            "/items/:item_id/author/trailers/update",
            post(b4_trailers_update_handler),
        )
        .route(
            "/items/:item_id/discussion",
            get(get_item_discussion_handler),
        )
        .route(
            "/items/:item_id/draft",
            get(get_reply_draft_handler)
                .put(put_reply_draft_handler)
                .delete(delete_reply_draft_handler),
        )
        .route(
            "/items/:item_id/draft/dry-run",
            post(dry_run_reply_draft_handler),
        )
        .route("/items/:item_id/read", post(mutate_read_state_handler))
        .route("/items/:item_id/triage", post(mutate_triage_handler))
        .route("/items/:item_id/role", patch(update_item_role_handler))
        .route("/items/:item_id/diff", get(get_item_diff_handler))
        .route(
            "/items/:item_id/diff/context",
            get(get_diff_context_handler),
        )
        .route("/items/:item_id/range-diff", get(get_range_diff_handler))
        .route("/items/:item_id/viewed", put(set_file_viewed_handler))
        .route("/items/:item_id/worktree", post(prepare_worktree_handler))
        .route(
            "/items/:item_id/builds",
            get(list_item_builds_handler).post(start_build_handler),
        )
        .route("/builds/:run_id", get(get_build_run_handler))
        .route("/builds/:run_id/cancel", post(cancel_build_handler))
        .route("/items/:item_id/agent/runs", post(start_agent_run_handler))
        .route(
            "/items/:item_id/agent/suggestions",
            get(list_agent_suggestions_handler),
        )
        .route(
            "/items/:item_id/agent/translate",
            post(translate_draft_handler),
        )
        .route("/agent/usage", post(crate::usage::report))
        .route("/agent/providers/preferences", post(crate::providers::save))
        .route("/agent/providers/probe", post(crate::providers::probe))
        .route("/agent/providers", get(list_agent_providers_handler))
        .route(
            "/translation/settings",
            get(crate::translation::get_settings).put(crate::translation::save_settings),
        )
        .route("/translation/models", post(crate::translation::list_models))
        .route(
            "/translation/model-info",
            post(crate::translation::model_info),
        )
        .route(
            "/translation/probe",
            post(crate::translation::probe_settings),
        )
        .route("/translate", post(crate::translation::translate_text))
        .route("/agent/runs/:run_id/stop", post(stop_agent_run_handler))
        .route(
            "/agent/suggestions/:suggestion_id/decision",
            post(update_agent_suggestion_decision_handler),
        )
        .route("/items/:item_id/series/prep", get(get_series_prep_handler))
        .route(
            "/items/:item_id/series/cover-letter",
            put(save_cover_letter_handler),
        )
        .route(
            "/items/:item_id/series/reorder",
            post(reorder_series_handler),
        )
        .route(
            "/items/:item_id/series/maintainers",
            post(run_series_maintainers_handler),
        )
        .route(
            "/items/:item_id/series/checkpatch",
            post(run_series_checkpatch_handler),
        )
        .route(
            "/items/:item_id/series/preflight",
            post(run_series_preflight_handler),
        )
        .route(
            "/items/:item_id/ensemble/run",
            post(start_ensemble_run_handler),
        )
        .route(
            "/items/:item_id/ensemble/runs",
            get(list_ensemble_runs_handler),
        )
        .route(
            "/ensemble/runs/:run_id/cancel",
            post(cancel_ensemble_run_handler),
        )
        .route(
            "/ensemble/runs/:run_id/clusters/:cluster_id/decision",
            post(record_ensemble_cluster_decision_handler),
        )
        .route("/worktrees", get(list_worktrees_handler))
        .route("/worktrees/:worktree_id", delete(delete_worktree_handler))
        .route("/outbound/dry-run", post(outbound_dry_run_handler))
        .route("/outbound/approve", post(outbound_approve_handler))
        .route(
            "/outbound/github/comment",
            post(crate::handlers_outbound_github::submit_github_comment_handler),
        )
        .route(
            "/outbound/github/thread",
            post(crate::handlers_outbound_github::submit_github_thread_handler),
        )
        .route(
            "/outbound/github/review",
            post(submit_github_pr_review_handler),
        )
        .route(
            "/items/:item_id/outbound/github/submissions",
            get(list_github_review_submissions_handler),
        )
        .route("/outbound/mail/send", post(send_outbound_mail_handler))
        .route(
            "/outbound/mail/deliveries/:delivery_id/resume/preflight",
            post(resume_outbound_mail_preflight_handler),
        )
        .route(
            "/outbound/mail/deliveries/:delivery_id/resume",
            post(resume_outbound_mail_handler),
        )
        .route(
            "/items/:item_id/outbound/mail/deliveries",
            get(list_item_outbound_mail_deliveries_handler),
        )
        .route("/export", get(export_state_handler))
        .route("/logs", get(list_logs_handler))
        .route("/logs/frontend", post(ingest_frontend_log_handler))
        .route("/logs/export", get(export_logs_handler))
        .route_layer(update_admit_layer.clone())
        .route_layer(auth_layer.clone());

    // WebSocket upgrades cannot carry custom CSRF headers, so they require
    // mandatory same-origin `Origin` (403) followed by a valid session cookie (401).
    let ws_router = Router::new()
        .route("/pty/ws", get(pty_ws_handler))
        .route("/ws", get(ws_handler))
        .route_layer(update_admit_layer.clone())
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            ws_auth_middleware,
        ));

    // Bearer-authenticated MCP RPC endpoint (no session cookie or CSRF header).
    let mcp_router = Router::new()
        .route("/mcp/rpc", post(mcp_rpc_handler))
        .route_layer(update_admit_layer);

    // Update control endpoints stay outside `update::admit` so callers can
    // prepare or cancel an installation while updates are active, while still
    // requiring full session + Origin/CSRF mutation auth.
    let update_control_router = Router::new()
        .route("/updates/prepare", post(crate::update::prepare))
        .route("/updates/cancel", post(crate::update::cancel))
        .route_layer(auth_layer.clone());

    // Public endpoints:
    // - `GET /health`: unauthenticated liveness check.
    // - `GET /auth/session`: protected by session middleware directly on the method router.
    // - `POST /auth/session`: session bootstrap (enforces Origin + bootstrap secret in handler).
    let public_api_router = Router::new().route("/health", get(health_handler)).route(
        "/auth/session",
        get(get_session_handler)
            .route_layer(auth_layer)
            .post(create_session_handler),
    );

    let api_router = Router::new()
        .merge(protected_api_router)
        .merge(ws_router)
        .merge(mcp_router)
        .merge(update_control_router)
        .merge(public_api_router)
        .fallback(api_not_found_handler);

    let router = Router::new()
        .nest("/api/v1", api_router)
        .route("/api", any(api_not_found_handler))
        .route("/api/*path", any(api_not_found_handler));

    let router = if state.static_assets_available {
        router.fallback(static_assets_handler)
    } else {
        router.fallback(missing_static_assets_handler)
    };

    router
        .layer(middleware::from_fn(http_request_log_middleware))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            host_origin_guard,
        ))
        .with_state(state)
}

static NEXT_REQUEST_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

async fn http_request_log_middleware(req: Request, next: middleware::Next) -> Response {
    let request_id = format!(
        "req-{:08x}",
        NEXT_REQUEST_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    let method = req.method().clone();
    // Log strictly the URI path (never query parameters, headers, cookies, or bodies).
    let path = req.uri().path().to_owned();
    let started = std::time::Instant::now();

    let response = next.run(req).await;
    let status = response.status().as_u16();
    let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

    if status >= 500 {
        tracing::error!(
            component = "http",
            request_id = %request_id,
            method = %method,
            path = %path,
            status,
            latency_ms,
            "http request failed"
        );
    } else if status >= 400 {
        tracing::warn!(
            component = "http",
            request_id = %request_id,
            method = %method,
            path = %path,
            status,
            latency_ms,
            "http request rejected"
        );
    } else {
        tracing::debug!(
            component = "http",
            request_id = %request_id,
            method = %method,
            path = %path,
            status,
            latency_ms,
            "http request completed"
        );
    }

    response
}

async fn health_handler() -> Json<DaemonHealth> {
    Json(DaemonHealth {
        status: "ok".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
    })
}

async fn get_session_handler(
    State(state): State<AppState>,
    Extension(AuthenticatedSession(session_id)): Extension<AuthenticatedSession>,
) -> Result<Json<SessionInfo>, HttpError> {
    let record = state
        .sessions
        .get(&session_id)
        .ok_or_else(|| HttpError::unauthorized("unauthorized", "session is invalid or expired"))?;
    Ok(Json(SessionInfo {
        csrf_token: record.csrf_token,
        expires_at_unix_secs: record.expires_at_unix_secs,
    }))
}

async fn create_session_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<CreateSessionRequest>,
) -> Result<Response, HttpError> {
    validate_required_origin(&headers, &state.trusted_origins)?;

    let provided_secret = payload
        .bootstrap_secret
        .as_deref()
        .filter(|secret| !secret.is_empty());

    // Always enforce constant-time verification when secret mode is enabled or
    // when a caller explicitly supplies a non-empty secret. Default loopback
    // launches allow same-origin callers to omit the secret.
    if state.require_bootstrap_secret || provided_secret.is_some() {
        let candidate = provided_secret.unwrap_or("");
        if !constant_time_eq(candidate.as_bytes(), state.bootstrap_secret.as_bytes()) {
            return Err(HttpError::unauthorized(
                "invalid_bootstrap_secret",
                "invalid bootstrap secret",
            ));
        }
    }

    let (session_id, info): (String, SessionInfo) = state
        .sessions
        .create(state.session_ttl)
        .map_err(|err| HttpError::internal("session_error", err.to_string()))?;

    let cookie_value = HeaderValue::from_str(&format_session_cookie(&session_id))
        .map_err(|_| HttpError::internal("cookie_error", "failed to encode session cookie"))?;

    let mut response = (StatusCode::OK, Json(info)).into_response();
    response.headers_mut().append(SET_COOKIE, cookie_value);
    Ok(response)
}

async fn read_git_config_value(state: &AppState, key: &str) -> Option<String> {
    let spec = CliSpec::new(&state.git_bin)
        .args(["config", "--get", key])
        .timeout(state.cli_timeout.min(Duration::from_secs(3)))
        .max_output_bytes(1024);
    let output = state.cli_runner.run(&spec).await.ok()?;
    if !output.success() {
        return None;
    }
    let text = output.stdout_lossy().trim().to_owned();
    if text.is_empty() || text.chars().any(|c| c.is_control()) {
        return None;
    }
    Some(text)
}

async fn resolve_local_git_identity(state: &AppState) -> Option<String> {
    let (name, email) = tokio::join!(
        read_git_config_value(state, "user.name"),
        read_git_config_value(state, "user.email"),
    );
    match (name, email) {
        (Some(name), Some(email)) => Some(format!("{name} <{email}>")),
        _ => None,
    }
}

async fn info_handler(State(state): State<AppState>) -> Result<Json<DaemonInfo>, HttpError> {
    let git_identity = resolve_local_git_identity(&state).await;

    Ok(Json(DaemonInfo {
        name: "corantod".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        api_version: API_VERSION.to_owned(),
        bind_addr: state.bind_addr.to_string(),
        static_assets_available: state.static_assets_available,
        git_identity,
    }))
}

async fn confirm_check_handler() -> Result<Json<ConfirmCheckResponse>, HttpError> {
    Ok(Json(ConfirmCheckResponse {
        ok: true,
        checked_at_unix_secs: unix_secs_now(),
    }))
}

async fn api_not_found_handler() -> HttpError {
    HttpError::not_found("not_found", "API route not found")
}

async fn static_assets_handler(State(state): State<AppState>, req: Request) -> Response {
    let method = req.method().clone();
    let path = req.uri().path().to_owned();
    let wants_html = req
        .headers()
        .get(ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|accept| accept.contains("text/html"));

    let index_path = state.static_dir.join("index.html");
    let serve_dir = ServeDir::new(&state.static_dir);
    let is_spa_fallback = is_spa_navigation_request(&method, &path, wants_html);

    let fallback_req = if is_spa_fallback {
        Request::builder()
            .method(method)
            .uri("/index.html")
            .body(axum::body::Body::empty())
            .ok()
    } else {
        None
    };

    match serve_dir.oneshot(req).await {
        Ok(resp) if resp.status() != StatusCode::NOT_FOUND => resp.into_response(),
        Ok(_) if is_spa_fallback => {
            if let Some(index_req) = fallback_req {
                match ServeFile::new(index_path).oneshot(index_req).await {
                    Ok(resp) => resp.into_response(),
                    Err(_) => {
                        HttpError::not_found("not_found", "static asset not found").into_response()
                    }
                }
            } else {
                HttpError::not_found("not_found", "static asset not found").into_response()
            }
        }
        Ok(_) => HttpError::not_found("not_found", "static asset not found").into_response(),
        Err(_) => {
            HttpError::internal("static_error", "failed to serve static asset").into_response()
        }
    }
}

/// Only `GET`/`HEAD` requests explicitly accepting `text/html` without a
/// non-HTML asset file extension fall back to the SPA `index.html`.
/// Known SPA application route prefixes (`/items/`, `/settings`, `/workbench`)
/// always fall back even when a dynamic segment (such as an item ID) contains
/// a dot.
fn is_spa_navigation_request(method: &Method, path: &str, wants_html: bool) -> bool {
    if !wants_html || !matches!(*method, Method::GET | Method::HEAD) {
        return false;
    }
    if path.starts_with("/items/")
        || path == "/settings"
        || path.starts_with("/settings/")
        || path == "/workbench"
    {
        return true;
    }
    let last_segment = path.rsplit('/').next().unwrap_or("");
    if let Some((_stem, ext)) = last_segment.rsplit_once('.') {
        if !ext.is_empty() && !ext.eq_ignore_ascii_case("html") {
            return false;
        }
    }
    true
}

async fn missing_static_assets_handler(req: Request) -> Response {
    let message =
        "Coranto frontend assets are not built yet. Run the frontend build or pass --static-dir.";
    let wants_json = req
        .headers()
        .get(ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|accept| accept.contains("application/json"));

    if wants_json {
        HttpError::service_unavailable("frontend_not_built", message).into_response()
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, message).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DaemonConfig;

    #[test]
    fn derive_state_dir_handles_custom_relative_memory_and_system_roots() {
        let dir = tempfile::tempdir().expect("tempdir");
        let custom_state = dir.path().join("custom-state");
        std::fs::create_dir_all(&custom_state).expect("mkdir custom state");
        let canon = std::fs::canonicalize(&custom_state).expect("canon");

        assert_eq!(
            derive_state_dir(&custom_state.join("coranto.db")),
            Some(canon)
        );
        assert_eq!(derive_state_dir(std::path::Path::new(":memory:")), None);
        assert_eq!(derive_state_dir(std::path::Path::new("/coranto.db")), None);
        assert_eq!(
            derive_state_dir(std::path::Path::new("/tmp/coranto.db")),
            None
        );
        if std::path::Path::new("/var/tmp").is_dir() {
            assert_eq!(
                derive_state_dir(std::path::Path::new("/var/tmp/coranto.db")),
                None
            );
        }
    }

    #[tokio::test]
    async fn start_server_propagates_custom_db_state_dir_to_sandbox_and_default_ensemble() {
        let dir = tempfile::tempdir().expect("tempdir");
        let custom_state = dir.path().join("custom-state");
        let independent_wt = dir.path().join("independent-wt");
        std::fs::create_dir_all(&independent_wt).expect("mkdir wt");
        let db_path = custom_state.join("coranto.db");

        let config = DaemonConfig {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            db_path: Some(db_path),
            worktree_root: Some(independent_wt),
            ..DaemonConfig::default()
        };

        let handle = start_server(config).await.expect("start server");
        assert!(
            handle.agent_coordinator().transport_factory().is_some(),
            "default daemon must wire sandboxed local ACP transport factory"
        );
        let expected_state_dir = std::fs::canonicalize(&custom_state).expect("canon state");
        assert_eq!(
            handle.sandbox_config().coranto_home.as_deref(),
            Some(expected_state_dir.as_path())
        );

        let providers = crate::ensemble_acp::build_default_acp_providers(
            handle.db().clone(),
            handle.worktrees().root().to_path_buf(),
            handle.worktrees().leases().clone(),
            handle.sandbox_config().clone(),
            None,
            handle.agent_coordinator().mcp_bridge(),
            Arc::new(crate::ensemble_acp::EnsembleMcpRegistry::new()),
        );
        assert_eq!(providers.len(), 4);
        for provider in &providers {
            assert_eq!(
                provider.sandbox_config().coranto_home.as_deref(),
                Some(expected_state_dir.as_path())
            );
        }

        handle.shutdown().await.expect("shutdown");
    }

    #[tokio::test]
    async fn duplicate_startup_cannot_reconcile_active_daemons_running_jobs() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("coranto.db");

        let handle1 = start_server(DaemonConfig {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            db_path: Some(db_path.clone()),
            ..DaemonConfig::default()
        })
        .await
        .expect("start primary daemon");

        // Seed an active running build and an active running ensemble run on the live daemon.
        let mut tx = handle1.db().begin_immediate().await.expect("begin tx");
        sqlx::query(
            "INSERT INTO repositories (id, slug, display_name, protocol, created_at, updated_at) \
             VALUES ('repo-lock', 'o/r', 'o/r', 'github_pr', 100, 100)",
        )
        .execute(&mut *tx)
        .await
        .expect("insert repo");
        sqlx::query(
            "INSERT INTO items (id, repo_id, protocol, external_id, title, author_name, status, role, triage_state, latest_revision, created_at, updated_at) \
             VALUES ('item-lock', 'repo-lock', 'github_pr', 'pr#1', 'Lock test', 'Alice', 'open', 'to_review', 'inbox', 'rev1', 100, 100)",
        )
        .execute(&mut *tx)
        .await
        .expect("insert item");
        sqlx::query(
            "INSERT INTO verification_runs \
             (id, item_id, repo_id, recipe_name, worktree_path, revision, git_head_sha, worktree_tree_digest, status, source, started_at) \
             VALUES ('run-live', 'item-lock', 'repo-lock', 'check', '/tmp/wt', 'rev1', 'abc123', 'digest1', 'running', 'daemon_recipe_runner', 100)",
        )
        .execute(&mut *tx)
        .await
        .expect("insert build run");
        sqlx::query(
            "INSERT INTO ensemble_runs (id, item_id, revision, status, providers_json, created_at) \
             VALUES ('ens-live', 'item-lock', 'rev1', 'running', '[\"codex\"]', 100)",
        )
        .execute(&mut *tx)
        .await
        .expect("insert ensemble run");
        tx.commit().await.expect("commit seed");

        // Duplicate startup on the same occupied address fails at bind before touching DB.
        let same_addr_err = start_server(DaemonConfig {
            bind_addr: handle1.addr(),
            db_path: Some(db_path.clone()),
            ..DaemonConfig::default()
        })
        .await
        .err()
        .expect("same-address duplicate startup must fail");
        assert!(matches!(same_addr_err, DaemonError::Bind { .. }));

        // Duplicate startup on a different port targeting the same DB fails on exclusive lock.
        let diff_addr_err = start_server(DaemonConfig {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            db_path: Some(db_path.clone()),
            ..DaemonConfig::default()
        })
        .await
        .err()
        .expect("same-db duplicate startup must fail");
        assert!(matches!(diff_addr_err, DaemonError::InvalidConfig(_)));

        // Both active runs remain `running` untouched.
        let build_status: String =
            sqlx::query_scalar("SELECT status FROM verification_runs WHERE id = 'run-live'")
                .fetch_one(handle1.db().pool())
                .await
                .expect("query build status");
        let ens_status: String =
            sqlx::query_scalar("SELECT status FROM ensemble_runs WHERE id = 'ens-live'")
                .fetch_one(handle1.db().pool())
                .await
                .expect("query ensemble status");
        assert_eq!(build_status, "running");
        assert_eq!(ens_status, "running");

        // After shutting down the primary daemon, a restarted daemon acquires ownership and reconciles both.
        handle1.shutdown().await.expect("shutdown primary");
        let handle2 = start_server(DaemonConfig {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            db_path: Some(db_path),
            ..DaemonConfig::default()
        })
        .await
        .expect("start restarted daemon");

        let build_after: String =
            sqlx::query_scalar("SELECT status FROM verification_runs WHERE id = 'run-live'")
                .fetch_one(handle2.db().pool())
                .await
                .expect("query build after restart");
        let ens_after: String =
            sqlx::query_scalar("SELECT status FROM ensemble_runs WHERE id = 'ens-live'")
                .fetch_one(handle2.db().pool())
                .await
                .expect("query ensemble after restart");
        assert_eq!(build_after, "error");
        assert_eq!(ens_after, "failed");

        handle2.shutdown().await.expect("shutdown restarted");
    }

    #[test]
    fn spa_navigation_allows_app_routes_with_dots_and_rejects_missing_assets() {
        assert!(is_spa_navigation_request(&Method::GET, "/", true));
        assert!(is_spa_navigation_request(
            &Method::GET,
            "/settings/translation",
            true
        ));
        assert!(is_spa_navigation_request(&Method::GET, "/workbench", true));
        assert!(is_spa_navigation_request(
            &Method::GET,
            "/items/ml%3Afoo.bar/diff",
            true
        ));
        assert!(is_spa_navigation_request(
            &Method::GET,
            "/items/gh%3Aowner%2Frepo.rs%2342",
            true
        ));
        assert!(!is_spa_navigation_request(
            &Method::GET,
            "/assets/index.js",
            true
        ));
        assert!(!is_spa_navigation_request(
            &Method::GET,
            "/items/item-1",
            false
        ));
        assert!(!is_spa_navigation_request(
            &Method::POST,
            "/items/item-1",
            true
        ));
    }

    #[tokio::test]
    async fn router_auth_middleware_protects_bare_handlers_without_handler_checks() {
        async fn bare_get() -> &'static str {
            "read-ok"
        }
        async fn bare_post() -> &'static str {
            "write-ok"
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let (handle, state) = start_server_inner(DaemonConfig {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            db_path: Some(dir.path().join("auth-mw.db")),
            ..DaemonConfig::default()
        })
        .await
        .expect("start server");

        let (session_id, info) = state
            .sessions
            .create(Duration::from_secs(300))
            .expect("create session");
        let cookie = format_session_cookie(&session_id);
        let host = handle.addr().to_string();
        let origin = format!("http://{host}");

        let router = Router::new()
            .route("/bare", get(bare_get).post(bare_post))
            .route_layer(middleware::from_fn_with_state(
                state.clone(),
                session_or_mutation_auth_middleware,
            ))
            .with_state(state);

        // GET without session -> 401.
        let req = Request::builder()
            .method(Method::GET)
            .uri("/bare")
            .header(axum::http::header::HOST, &host)
            .body(axum::body::Body::empty())
            .unwrap();
        assert_eq!(
            router.clone().oneshot(req).await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );

        // GET with valid session -> 200.
        let req = Request::builder()
            .method(Method::GET)
            .uri("/bare")
            .header(axum::http::header::HOST, &host)
            .header(axum::http::header::COOKIE, &cookie)
            .body(axum::body::Body::empty())
            .unwrap();
        assert_eq!(
            router.clone().oneshot(req).await.unwrap().status(),
            StatusCode::OK
        );

        // POST with valid session but missing Origin -> 403.
        let req = Request::builder()
            .method(Method::POST)
            .uri("/bare")
            .header(axum::http::header::HOST, &host)
            .header(axum::http::header::COOKIE, &cookie)
            .body(axum::body::Body::empty())
            .unwrap();
        assert_eq!(
            router.clone().oneshot(req).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );

        // POST with valid session + Origin but missing CSRF -> 403.
        let req = Request::builder()
            .method(Method::POST)
            .uri("/bare")
            .header(axum::http::header::HOST, &host)
            .header(axum::http::header::ORIGIN, &origin)
            .header(axum::http::header::COOKIE, &cookie)
            .body(axum::body::Body::empty())
            .unwrap();
        assert_eq!(
            router.clone().oneshot(req).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );

        // POST with valid session + Origin + wrong CSRF -> 403.
        let req = Request::builder()
            .method(Method::POST)
            .uri("/bare")
            .header(axum::http::header::HOST, &host)
            .header(axum::http::header::ORIGIN, &origin)
            .header(axum::http::header::COOKIE, &cookie)
            .header(crate::session::CSRF_HEADER_NAME, "wrong")
            .body(axum::body::Body::empty())
            .unwrap();
        assert_eq!(
            router.clone().oneshot(req).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );

        // POST with valid session + Origin + matching CSRF -> 200.
        let req = Request::builder()
            .method(Method::POST)
            .uri("/bare")
            .header(axum::http::header::HOST, &host)
            .header(axum::http::header::ORIGIN, &origin)
            .header(axum::http::header::COOKIE, &cookie)
            .header(crate::session::CSRF_HEADER_NAME, &info.csrf_token)
            .body(axum::body::Body::empty())
            .unwrap();
        assert_eq!(router.oneshot(req).await.unwrap().status(), StatusCode::OK);

        handle.shutdown().await.expect("shutdown");
    }
}
