-- Coranto M3.4 forward migration: persisted GitHub PR batched review submissions.
-- Forward migrations only: never drop user state or history tables.
-- Note: versions 0006 and 0007 are reserved for M2.1b and M3.3b respectively.

CREATE TABLE github_review_submissions (
  id TEXT PRIMARY KEY NOT NULL,
  item_id TEXT NOT NULL REFERENCES items(id) ON DELETE RESTRICT,
  repo_slug TEXT NOT NULL,
  pr_number INTEGER NOT NULL CHECK (pr_number >= 1),
  head_sha TEXT NOT NULL,
  decision TEXT NOT NULL CHECK (decision IN ('comment', 'approve', 'request_changes')),
  payload_sha256 TEXT NOT NULL,
  approval_token_id TEXT NOT NULL,
  status TEXT NOT NULL CHECK (status IN ('in_progress', 'submitted', 'indeterminate', 'failed')),
  github_review_id TEXT,
  github_html_url TEXT,
  inline_comment_count INTEGER NOT NULL DEFAULT 0 CHECK (inline_comment_count >= 0),
  error_message TEXT,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE INDEX idx_github_review_submissions_item_created
  ON github_review_submissions (item_id, created_at DESC);

CREATE INDEX idx_github_review_submissions_payload_status
  ON github_review_submissions (payload_sha256, status);

-- Defense-in-depth non-duplication invariant: at most one in_progress,
-- indeterminate, or submitted review row may exist for the exact same
-- canonical payload digest.
CREATE UNIQUE INDEX idx_github_review_submissions_active_payload
  ON github_review_submissions (payload_sha256)
  WHERE status IN ('in_progress', 'indeterminate', 'submitted');
