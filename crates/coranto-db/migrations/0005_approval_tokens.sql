-- Coranto M2.5b forward migration: single-use SHA-256 outbound approval tokens.
-- Forward migrations only: never drop user state or history tables.
-- Note: version 0004 is reserved for M2.1a worktrees.

CREATE TABLE approval_tokens (
  id TEXT PRIMARY KEY NOT NULL,
  token_hash TEXT NOT NULL UNIQUE,
  item_id TEXT REFERENCES items(id) ON DELETE SET NULL,
  protocol TEXT NOT NULL CHECK (protocol IN ('mailing_list', 'github_pr')),
  action_kind TEXT NOT NULL
    CHECK (action_kind IN ('mailing_list_reply', 'mailing_list_series', 'github_pr_review')),
  payload_sha256 TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  expires_at INTEGER NOT NULL,
  consumed_at INTEGER,
  created_by_session_id TEXT NOT NULL,
  dry_run_audit_id INTEGER REFERENCES audit_log(id),
  CHECK (expires_at > created_at),
  CHECK (
    (protocol = 'mailing_list' AND action_kind IN ('mailing_list_reply', 'mailing_list_series'))
    OR (protocol = 'github_pr' AND action_kind = 'github_pr_review')
  )
);

CREATE INDEX idx_approval_tokens_payload_sha256
  ON approval_tokens (payload_sha256);

CREATE INDEX idx_approval_tokens_item_id
  ON approval_tokens (item_id);

CREATE INDEX idx_approval_tokens_active_expires
  ON approval_tokens (expires_at)
  WHERE consumed_at IS NULL;
