-- Coranto M2.1b forward migration: build recipes and daemon verification runs.
-- Reserves version 0005 for 0005_approval_tokens.sql (PR #45).
-- References only tables defined in migrations 0001..0004.

CREATE TABLE build_recipes (
  id TEXT PRIMARY KEY NOT NULL,
  repo_id TEXT NOT NULL REFERENCES repositories(id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  kind TEXT NOT NULL DEFAULT 'build'
    CHECK (kind IN ('build', 'test', 'qemu', 'lit', 'twister', 'custom')),
  steps_json TEXT NOT NULL,
  enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  UNIQUE (repo_id, name)
);

CREATE INDEX idx_build_recipes_repo_id ON build_recipes (repo_id);

CREATE TABLE verification_runs (
  id TEXT PRIMARY KEY NOT NULL,
  item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  repo_id TEXT NOT NULL REFERENCES repositories(id) ON DELETE CASCADE,
  recipe_id TEXT REFERENCES build_recipes(id) ON DELETE SET NULL,
  recipe_name TEXT NOT NULL,
  worktree_id TEXT REFERENCES worktrees(id) ON DELETE SET NULL,
  worktree_path TEXT NOT NULL,
  revision TEXT NOT NULL,
  git_head_sha TEXT NOT NULL,
  worktree_tree_digest TEXT NOT NULL,
  post_tree_digest TEXT,
  worktree_mutated_during_run INTEGER NOT NULL DEFAULT 0
    CHECK (worktree_mutated_during_run IN (0, 1)),
  status TEXT NOT NULL
    CHECK (status IN ('running', 'passed', 'failed', 'cancelled', 'error')),
  source TEXT NOT NULL
    CHECK (source IN ('daemon_recipe_runner', 'agent_mcp_note')),
  started_at INTEGER NOT NULL,
  completed_at INTEGER,
  summary_text TEXT NOT NULL DEFAULT '',
  failure_attribution TEXT
);

CREATE INDEX idx_verification_runs_item_started
  ON verification_runs (item_id, started_at DESC, id DESC);
CREATE INDEX idx_verification_runs_worktree_id
  ON verification_runs (worktree_id)
  WHERE worktree_id IS NOT NULL;

CREATE TABLE verification_run_steps (
  id TEXT PRIMARY KEY NOT NULL,
  run_id TEXT NOT NULL REFERENCES verification_runs(id) ON DELETE CASCADE,
  step_index INTEGER NOT NULL CHECK (step_index >= 0),
  step_id TEXT NOT NULL,
  name TEXT NOT NULL,
  program TEXT NOT NULL,
  args_json TEXT NOT NULL DEFAULT '[]',
  status TEXT NOT NULL
    CHECK (status IN ('pending', 'running', 'passed', 'failed', 'cancelled', 'skipped', 'error')),
  exit_code INTEGER,
  duration_ms INTEGER NOT NULL DEFAULT 0 CHECK (duration_ms >= 0),
  stdout_log TEXT NOT NULL DEFAULT '',
  stderr_log TEXT NOT NULL DEFAULT '',
  started_at INTEGER,
  completed_at INTEGER,
  UNIQUE (run_id, step_index)
);

CREATE INDEX idx_verification_run_steps_run_idx
  ON verification_run_steps (run_id, step_index ASC);
