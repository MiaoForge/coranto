pub mod agent_acp;
mod agent_models;
pub mod broadcast;
pub mod build_orchestrator;
pub mod checklist;
pub mod config;
pub mod diff_parser;
pub mod ensemble_acp;
pub mod error;
pub mod git_read;
pub mod handlers;
pub mod handlers_agent;
pub mod handlers_author;
pub mod handlers_build;
pub mod handlers_diff;
pub mod handlers_discussion;
pub mod handlers_ensemble;
pub mod handlers_logs;
pub mod handlers_onboarding;
pub mod handlers_outbound;
pub mod handlers_outbound_github;
pub mod handlers_outbound_mail;
pub mod handlers_reply;
pub mod handlers_series;
pub mod handlers_worktree;
pub mod logging;
mod managed_git;
mod providers;
pub mod pty_ws;
mod repo_icons;
pub mod revision;
pub mod secret_file;
pub mod security;
pub mod server;
pub mod session;
pub mod state;
mod storage;
pub mod sync;
mod translation;
mod usage;
mod workbench;
pub mod ws;

pub use broadcast::EventBus;
pub use build_orchestrator::{
    build_registry, BuildOrchestrator, BuildOrchestratorError, BuildTaskTracker,
};
pub use checklist::build_author_checklist;
pub use config::{
    default_pty_root, DaemonConfig, EnsembleProviderRegistry, DEFAULT_BIND_ADDR,
    DEFAULT_CLI_TIMEOUT, DEFAULT_SESSION_TTL, DEFAULT_STATIC_DIR,
};
pub use error::{DaemonError, HttpError};
pub use logging::{
    default_log_dir, ensure_private_log_dir, init_daemon_tracing, init_fallback_stderr_tracing,
    is_sensitive_log_key, redact_log_entry, redact_log_fields, redact_log_text, resolve_log_dir,
    unix_ms_now, LogHub, LogHubConfig, LogHubLayer, DEFAULT_LOG_FILE_NAME,
    DEFAULT_LOG_RETENTION_DAYS, DEFAULT_LOG_RETENTION_SECS, DEFAULT_MAX_LOG_FILE_BYTES,
    DEFAULT_MAX_MEMORY_ENTRIES, DEFAULT_MAX_ROTATED_FILES,
};
pub use secret_file::{
    default_bootstrap_secret_path, ensure_private_dir, remove_private_file,
    resolve_bootstrap_secret_path_from, write_secret_file,
};
pub use server::{build_router, start_server, DaemonHandle};
pub use state::{
    AgentState, AppState, HttpState, ReviewState, RuntimeState, ServiceState, WorkbenchState,
};
pub use sync::{SyncCliPaths, SyncManager};
mod update;
