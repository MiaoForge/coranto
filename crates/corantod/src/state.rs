//! Shared daemon runtime state grouped into cohesive subsystem sub-contexts.

use std::collections::HashSet;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use coranto_approval::ApprovalTokenStore;
use coranto_build::ActiveBuildRegistry;
use coranto_cli::CliRunner;
use coranto_db::Database;
use coranto_mcp::{AgentSessionCoordinator, McpServer};
use coranto_outbound_github::GithubReviewSubmitter;
use coranto_outbound_mail::OutboundMailSender;
use coranto_pty::PtyManager;
use coranto_worktree::WorktreeManager;
use tokio_util::sync::CancellationToken;

use crate::broadcast::EventBus;
use crate::build_orchestrator::{BuildOrchestrator, BuildTaskTracker};
use crate::config::EnsembleProviderRegistry;
use crate::handlers_author::AuthorAgentFactory;
use crate::handlers_ensemble::{ActiveEnsembleRuns, EnsembleTaskTracker};
use crate::logging::LogHub;
use crate::security::NormalizedOrigin;
use crate::session::SessionStore;

/// HTTP listener, static asset serving, origin allowlist, and session auth state.
#[derive(Clone)]
pub struct HttpState {
    pub bind_addr: SocketAddr,
    pub allowed_bind_ip: Option<IpAddr>,
    pub trusted_origins: Arc<HashSet<NormalizedOrigin>>,
    pub static_dir: PathBuf,
    pub static_assets_available: bool,
    pub session_ttl: Duration,
    pub(crate) bootstrap_secret: Arc<String>,
    pub(crate) require_bootstrap_secret: bool,
    pub sessions: SessionStore,
}

/// CLI execution, system binary paths, sandbox configuration, updates, and logging.
#[derive(Clone)]
pub struct RuntimeState {
    pub cli_runner: CliRunner,
    pub b4_bin: PathBuf,
    pub git_bin: PathBuf,
    pub gh_bin: PathBuf,
    pub generic_acp_bin: Option<PathBuf>,
    pub cli_timeout: Duration,
    pub sandbox_config: coranto_sandbox::SandboxConfig,
    pub(crate) updates: Arc<crate::update::Updates>,
    pub log_hub: LogHub,
}

/// Review execution state: worktrees, PTY, builds, author hooks, and outbound gates.
#[derive(Clone)]
pub struct ReviewState {
    pub worktrees: WorktreeManager,
    pub pty_manager: PtyManager,
    pub builds: ActiveBuildRegistry,
    pub build_tasks: BuildTaskTracker,
    pub author_verify_hook: coranto_author::VerifyHook,
    pub author_agent_factory: Arc<dyn AuthorAgentFactory>,
    pub approval_tokens: ApprovalTokenStore,
    pub outbound_mail: OutboundMailSender,
    pub github_review_submitter: GithubReviewSubmitter,
}

/// Agent, MCP, ensemble review orchestration, and quota tracking state.
#[derive(Clone)]
pub struct AgentState {
    pub mcp_server: Arc<McpServer>,
    pub(crate) provider_transport: Arc<dyn coranto_mcp::AgentTransportFactory>,
    pub agent_coordinator: Arc<AgentSessionCoordinator>,
    pub ensemble_mcp: Arc<crate::ensemble_acp::EnsembleMcpRegistry>,
    pub ensemble_providers: EnsembleProviderRegistry,
    pub active_ensemble_runs: ActiveEnsembleRuns,
    pub ensemble_tasks: EnsembleTaskTracker,
    pub(crate) quota: Arc<crate::usage::Quota>,
}

/// Local source workbench, `clangd` analysis service, and filesystem watcher state.
#[derive(Clone)]
pub struct WorkbenchState {
    pub(crate) clangd: crate::workbench::clangd::Service,
    pub(crate) watcher: crate::workbench::watch::WorkbenchWatcher,
}

/// Background synchronization, storage cache, repository icons, and translation settings.
#[derive(Clone)]
pub struct ServiceState {
    pub sync: crate::sync::SyncManager,
    pub(crate) storage: crate::storage::StorageCache,
    pub(crate) icons: crate::repo_icons::Cache,
    pub(crate) translation_settings: crate::translation::TranslationSettingsStore,
}

/// Shared runtime state injected into all Axum handlers and middleware.
#[derive(Clone)]
pub struct AppState {
    pub db: Database,
    pub events: EventBus,
    pub shutdown: CancellationToken,
    pub http: HttpState,
    pub runtime: RuntimeState,
    pub review: ReviewState,
    pub agent: AgentState,
    pub workbench: WorkbenchState,
    pub services: ServiceState,
}

impl AppState {
    /// Returns an HTTP-independent build orchestrator bound to the daemon's
    /// shared registries, event bus, worktree manager, and SQLite pool.
    pub fn build_orchestrator(&self) -> BuildOrchestrator {
        BuildOrchestrator::new(
            self.db.clone(),
            self.review.worktrees.clone(),
            self.runtime.cli_runner.clone(),
            self.runtime.git_bin.clone(),
            self.runtime.cli_timeout,
            self.runtime.sandbox_config.clone(),
            self.events.clone(),
            self.review.builds.clone(),
            self.review.build_tasks.clone(),
            self.shutdown.child_token(),
        )
    }
}
