CREATE TABLE storage_output_limits (
    repo_id TEXT PRIMARY KEY REFERENCES repositories(id) ON DELETE CASCADE,
    limit_mb INTEGER NOT NULL CHECK(limit_mb BETWEEN 0 AND 1000000)
);
CREATE TABLE storage_output_approvals (
    worktree_id TEXT PRIMARY KEY REFERENCES worktrees(id) ON DELETE CASCADE,
    snapshot TEXT NOT NULL
);
