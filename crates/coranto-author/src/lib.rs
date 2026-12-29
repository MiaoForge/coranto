pub mod error;
pub mod guard;
pub mod orchestrator;
pub mod trailers;
pub mod version;

pub use error::AuthorError;
pub use guard::{
    evaluate_command_policy, is_path_within_worktree, scan_diff_for_forbidden_trailers,
    scan_text_for_forbidden_trailers, split_unicode_lines, AuthorPermissionGuard,
};
pub use orchestrator::{
    build_author_prompt, prepare_author_worktree, run_author_iteration,
    run_author_iteration_with_prepared, AuthorIterationInput, AuthorIterationOutput,
    PreparedAuthorWorktree, VerifyHook,
};
pub use trailers::{
    build_sanitized_cli_spec, collect_b4_trailers, merge_trailers_preserving_provenance,
    parse_trailers_with_provenance, B4TrailersCollection, B4TrailersConfig,
};
pub use version::{compute_version_bump, generate_changelog};
