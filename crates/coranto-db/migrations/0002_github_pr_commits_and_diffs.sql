-- Coranto M1.4a forward migration: GitHub PR base SHA, commit list, and raw unified diffs.
-- Forward migrations only: never drop user state or history tables.

ALTER TABLE pr_records ADD COLUMN base_sha TEXT NOT NULL DEFAULT '';

CREATE TABLE pr_commits (
  item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  commit_sha TEXT NOT NULL,
  position INTEGER NOT NULL,
  author_name TEXT NOT NULL,
  author_email TEXT,
  message_headline TEXT NOT NULL,
  message_body TEXT NOT NULL DEFAULT '',
  committed_at INTEGER NOT NULL,
  PRIMARY KEY (item_id, commit_sha)
);

CREATE INDEX idx_pr_commits_item_pos ON pr_commits (item_id, position ASC);

CREATE TABLE pr_diffs (
  item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  head_sha TEXT NOT NULL,
  base_sha TEXT NOT NULL DEFAULT '',
  base_ref TEXT NOT NULL,
  raw_diff TEXT NOT NULL,
  updated_at INTEGER NOT NULL,
  PRIMARY KEY (item_id, head_sha)
);
