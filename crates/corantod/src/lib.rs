pub mod broadcast;
pub mod config;
pub mod error;
pub mod handlers;
pub mod secret_file;
pub mod security;
pub mod server;
pub mod session;
pub mod sync;
pub mod ws;

pub use broadcast::EventBus;
pub use config::{
    DaemonConfig, DEFAULT_BIND_ADDR, DEFAULT_CLI_TIMEOUT, DEFAULT_SESSION_TTL, DEFAULT_STATIC_DIR,
};
pub use error::{DaemonError, HttpError};
pub use secret_file::{default_bootstrap_secret_path, ensure_private_dir, write_secret_file};
pub use server::{build_router, start_server, AppState, DaemonHandle};
pub use sync::{SyncCliPaths, SyncManager};
