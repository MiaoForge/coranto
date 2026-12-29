pub mod error;
pub mod leases;
pub mod manager;
pub mod mbox;
pub mod path;

pub use error::WorktreeError;
pub use leases::{
    normalize_lease_path, ActiveWorktreeLeases, ExclusiveWorktreeGuard, RemovalGuard, WorktreeLease,
};
pub use manager::{
    PrepareMailWorktreeRequest, PreparePrWorktreeRequest, PreparedWorktree, RemovalOutcome,
    RemoveWorktreeRequest, WorktreeConfig, WorktreeManager,
};
pub use mbox::{format_messages_as_mboxrd, format_rfc2822_utc, MailPatchSource, PatchEmail};
pub use path::{
    build_worktree_path, compute_dir_disk_bytes, default_worktree_root, sanitize_segment,
    validate_git_ref, verify_leaf_worktree_path, verify_path_within_root,
};
