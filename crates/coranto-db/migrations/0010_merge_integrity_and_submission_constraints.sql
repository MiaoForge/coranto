-- Coranto forward migration: preserve merge-reparented worktrees and enforce
-- github_review_submissions approval_token_id uniqueness and foreign key.
-- Forward migrations only: never drop user state or history tables.
--
-- Note: `Database::run_migrations` disables `PRAGMA foreign_keys` outside the
-- SQLx transaction on a dedicated connection because SQLite ignores
-- `PRAGMA foreign_keys = OFF` inside a transaction and `sqlx-sqlite` wraps
-- every migration in a transaction.

-- 1. Rebuild `worktrees` to drop UNIQUE(item_id) so merged items can retain
-- multiple worktrees (different ids/paths), while keeping UNIQUE(path) and
-- tracking `origin_item_id` so delete path checks still bind each row to its
-- original leaf directory after merge reparenting.
CREATE TABLE worktrees_new (
  id TEXT PRIMARY KEY NOT NULL,
  item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  origin_item_id TEXT NOT NULL DEFAULT '',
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

INSERT INTO worktrees_new (
  id, item_id, origin_item_id, repo_id, path, base_commit, applied_revision,
  status, disk_bytes, last_used_at, created_at, updated_at
)
SELECT
  id, item_id, item_id, repo_id, path, base_commit, applied_revision,
  status, disk_bytes, last_used_at, created_at, updated_at
FROM worktrees;

DROP TABLE worktrees;
ALTER TABLE worktrees_new RENAME TO worktrees;

CREATE INDEX idx_worktrees_item_id ON worktrees (item_id);
CREATE INDEX idx_worktrees_repo_id ON worktrees (repo_id);
CREATE INDEX idx_worktrees_last_used_at ON worktrees (last_used_at ASC);

-- 2. Rebuild `github_review_submissions` to enforce UNIQUE and
-- REFERENCES approval_tokens(id) ON DELETE RESTRICT on `approval_token_id`,
-- matching `outbound_mail_deliveries` in migration 0007.
CREATE TABLE github_review_submissions_new (
  id TEXT PRIMARY KEY NOT NULL,
  item_id TEXT NOT NULL REFERENCES items(id) ON DELETE RESTRICT,
  repo_slug TEXT NOT NULL,
  pr_number INTEGER NOT NULL CHECK (pr_number >= 1),
  head_sha TEXT NOT NULL,
  decision TEXT NOT NULL CHECK (decision IN ('comment', 'approve', 'request_changes')),
  payload_sha256 TEXT NOT NULL,
  approval_token_id TEXT NOT NULL UNIQUE REFERENCES approval_tokens(id) ON DELETE RESTRICT,
  status TEXT NOT NULL CHECK (status IN ('in_progress', 'submitted', 'indeterminate', 'failed')),
  github_review_id TEXT,
  github_html_url TEXT,
  inline_comment_count INTEGER NOT NULL DEFAULT 0 CHECK (inline_comment_count >= 0),
  error_message TEXT,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

INSERT INTO github_review_submissions_new (
  id, item_id, repo_slug, pr_number, head_sha, decision, payload_sha256,
  approval_token_id, status, github_review_id, github_html_url,
  inline_comment_count, error_message, created_at, updated_at
)
SELECT
  id, item_id, repo_slug, pr_number, head_sha, decision, payload_sha256,
  approval_token_id, status, github_review_id, github_html_url,
  inline_comment_count, error_message, created_at, updated_at
FROM github_review_submissions;

DROP TABLE github_review_submissions;
ALTER TABLE github_review_submissions_new RENAME TO github_review_submissions;

CREATE INDEX idx_github_review_submissions_item_created
  ON github_review_submissions (item_id, created_at DESC);

CREATE INDEX idx_github_review_submissions_payload_status
  ON github_review_submissions (payload_sha256, status);

CREATE UNIQUE INDEX idx_github_review_submissions_active_payload
  ON github_review_submissions (payload_sha256)
  WHERE status IN ('in_progress', 'indeterminate', 'submitted');
