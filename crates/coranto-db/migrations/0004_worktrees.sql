-- Coranto M2.1a forward migration: isolated detached git worktree lifecycle.
-- Forward migrations only: never drop user state or history tables.

CREATE TABLE worktrees (
  id TEXT PRIMARY KEY NOT NULL,
  item_id TEXT NOT NULL UNIQUE REFERENCES items(id) ON DELETE CASCADE,
  repo_id TEXT NOT NULL REFERENCES repositories(id) ON DELETE CASCADE,
  path TEXT NOT NULL UNIQUE,
  base_commit TEXT NOT NULL DEFAULT '',
  applied_revision TEXT NOT NULL DEFAULT '',
  status TEXT NOT NULL DEFAULT 'preparing'
    CHECK (status IN ('preparing', 'ready', 'error', 'removing')),
  disk_bytes INTEGER NOT NULL DEFAULT 0 CHECK (disk_bytes >= 0),
  last_used_at INTEGER NOT NULL,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE INDEX idx_worktrees_repo_id ON worktrees (repo_id);
CREATE INDEX idx_worktrees_last_used_at ON worktrees (last_used_at ASC);
