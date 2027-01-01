CREATE TABLE IF NOT EXISTS item_read_state (
  item_id TEXT PRIMARY KEY NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  last_viewed_at INTEGER NOT NULL,
  last_seen_updated_at INTEGER NOT NULL,
  last_seen_comment_count INTEGER NOT NULL,
  last_seen_revision TEXT NOT NULL DEFAULT '',
  force_unread INTEGER NOT NULL DEFAULT 0 CHECK (force_unread IN (0, 1))
);
