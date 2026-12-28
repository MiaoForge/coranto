pub mod checkpatch;
pub mod cover;
pub mod error;
pub mod git_ops;
pub mod maintainers;
pub mod path;
pub mod preflight;

use std::path::PathBuf;
use std::time::Duration;

pub use checkpatch::{parse_checkpatch_output, run_checkpatch, CHECKPATCH_REL_PATH};
pub use coranto_sandbox::{BackendPreference, SandboxConfig, SandboxError};
pub use cover::{
    format_cover_letter_body, validate_cover_letter_draft, validate_recipient_line,
    validate_single_line_header, COVER_LETTER_WRAP_COLS,
};
pub use error::SeriesError;
pub use git_ops::{
    format_patches_to_dir, list_series_commits, parse_commit_trailers, probe_tools,
    reorder_series_commits, resolve_commit_oid, validate_strict_permutation, ReorderOutcome,
};
pub use maintainers::{parse_get_maintainer_output, run_get_maintainer, GET_MAINTAINER_REL_PATH};
pub use path::{
    base_cli_spec, build_hardened_git_spec, resolve_confined_script, validate_commit_oid,
    validate_git_ref_strict, verify_worktree_dir, verify_worktree_git_metadata,
    wrap_perl_helper_in_sandbox,
};
pub use preflight::{
    build_series_payload, read_trusted_patches, run_series_preflight, SeriesPreflightInput,
    TrustedPatch,
};

/// Configuration for Mailing List series preparation commands.
///
/// Script overrides are Rust-only (for offline unit/integration tests) and MUST
/// NEVER be populated from HTTP request bodies or user input.
#[derive(Debug, Clone)]
pub struct SeriesConfig {
    pub git_bin: PathBuf,
    pub b4_bin: PathBuf,
    pub perl_bin: PathBuf,
    pub timeout: Duration,
    /// Optional worktree root used to enforce strict worktree containment.
    pub wt_root: Option<PathBuf>,
    /// OS sandbox configuration used to confine worktree-provided Perl helpers.
    pub sandbox: SandboxConfig,
    /// Rust-only test override for `scripts/get_maintainer.pl`.
    pub get_maintainer_override: Option<PathBuf>,
    /// Rust-only test override for `scripts/checkpatch.pl`.
    pub checkpatch_override: Option<PathBuf>,
}

impl Default for SeriesConfig {
    fn default() -> Self {
        Self {
            git_bin: PathBuf::from("git"),
            b4_bin: PathBuf::from("b4"),
            perl_bin: PathBuf::from("perl"),
            timeout: Duration::from_secs(60),
            wt_root: None,
            sandbox: SandboxConfig::default(),
            get_maintainer_override: None,
            checkpatch_override: None,
        }
    }
}

impl SeriesConfig {
    pub fn new(git_bin: PathBuf, b4_bin: PathBuf, timeout: Duration) -> Self {
        Self {
            git_bin,
            b4_bin,
            timeout,
            ..Self::default()
        }
    }
}
