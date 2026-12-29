pub mod digest;
pub mod error;
pub mod runner;

pub use coranto_sandbox::{
    probe_sandbox, probe_sandbox_cached, BackendPreference, SandboxConfig, SandboxError,
};
pub use digest::{
    compute_worktree_fingerprint, compute_worktree_fingerprint_sandboxed, parse_porcelain_z_paths,
    parse_porcelain_z_raw_paths, strip_credentials, WorktreeFingerprint,
};
pub use error::BuildError;
pub use runner::{
    build_step_spec, execute_recipe_steps, execute_recipe_steps_with_exclusive_guard,
    validate_recipe_name, validate_recipe_steps, ActiveBuildRegistry, BuildExecutionEvent,
    BuildExecutionOutcome, RunRecipeParams, StreamingUtf8Decoder, MAX_CAPTURED_LOG_BYTES,
    MAX_RECIPE_STEPS, MAX_STEP_TIMEOUT_SECS,
};
