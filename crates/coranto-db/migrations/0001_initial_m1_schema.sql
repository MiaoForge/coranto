-- Coranto M1 initial SQLite schema (WAL + FTS5 + append-only audit_log).
-- Forward migrations only: never drop user state or history tables.

CREATE TABLE repositories (
  id TEXT PRIMARY KEY NOT NULL,
  slug TEXT NOT NULL UNIQUE,
  display_name TEXT NOT NULL,
  protocol TEXT NOT NULL CHECK (protocol IN ('mailing_list', 'github_pr')),
  local_git_path TEXT,
  pinned_slot INTEGER CHECK (pinned_slot IS NULL OR (pinned_slot >= 0 AND pinned_slot <= 3)),
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE UNIQUE INDEX idx_repositories_pinned_slot
  ON repositories (pinned_slot)
  WHERE pinned_slot IS NOT NULL;

CREATE TABLE subscriptions (
  id TEXT PRIMARY KEY NOT NULL,
  repo_id TEXT NOT NULL REFERENCES repositories(id) ON DELETE CASCADE,
  kind TEXT NOT NULL,
  query TEXT NOT NULL,
  enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
  last_synced_at INTEGER,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE INDEX idx_subscriptions_repo_id ON subscriptions (repo_id);

CREATE TABLE items (
  id TEXT PRIMARY KEY NOT NULL,
  repo_id TEXT NOT NULL REFERENCES repositories(id) ON DELETE CASCADE,
  protocol TEXT NOT NULL CHECK (protocol IN ('mailing_list', 'github_pr')),
  external_id TEXT NOT NULL,
  role TEXT NOT NULL CHECK (role IN ('to_review', 'authored', 'watching')),
  title TEXT NOT NULL,
  author_name TEXT NOT NULL,
  author_email TEXT,
  latest_revision TEXT NOT NULL,
  status TEXT NOT NULL,
  triage_state TEXT NOT NULL DEFAULT 'inbox'
    CHECK (triage_state IN ('inbox', 'snoozed', 'muted', 'archived')),
  snooze_until INTEGER,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  UNIQUE (repo_id, external_id)
);

CREATE INDEX idx_items_repo_triage ON items (repo_id, triage_state, updated_at DESC);
CREATE INDEX idx_items_role_triage ON items (role, triage_state, updated_at DESC);

CREATE TABLE mail_messages (
  id TEXT PRIMARY KEY NOT NULL,
  item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  message_id TEXT NOT NULL,
  in_reply_to TEXT,
  references_json TEXT NOT NULL DEFAULT '[]',
  series_version INTEGER,
  patch_index INTEGER,
  patch_total INTEGER,
  from_name TEXT NOT NULL,
  from_addr TEXT NOT NULL,
  to_json TEXT NOT NULL DEFAULT '[]',
  cc_json TEXT NOT NULL DEFAULT '[]',
  subject TEXT NOT NULL,
  body_text TEXT NOT NULL,
  raw_headers_json TEXT NOT NULL DEFAULT '{}',
  sent_at INTEGER NOT NULL,
  created_at INTEGER NOT NULL,
  UNIQUE (item_id, message_id)
);

CREATE INDEX idx_mail_messages_item_sent ON mail_messages (item_id, sent_at ASC);

CREATE TABLE pr_records (
  item_id TEXT PRIMARY KEY NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  pr_number INTEGER NOT NULL,
  base_ref TEXT NOT NULL,
  head_ref TEXT NOT NULL,
  head_sha TEXT NOT NULL,
  mergeable_state TEXT,
  ci_summary TEXT,
  body_markdown TEXT NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE TABLE pr_comments (
  id TEXT PRIMARY KEY NOT NULL,
  item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  external_comment_id TEXT NOT NULL,
  thread_id TEXT,
  in_reply_to_id TEXT,
  author_login TEXT NOT NULL,
  file_path TEXT,
  diff_side TEXT,
  start_line INTEGER,
  end_line INTEGER,
  body_markdown TEXT NOT NULL,
  is_resolved INTEGER NOT NULL DEFAULT 0 CHECK (is_resolved IN (0, 1)),
  is_outdated INTEGER NOT NULL DEFAULT 0 CHECK (is_outdated IN (0, 1)),
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  UNIQUE (item_id, external_comment_id)
);

CREATE INDEX idx_pr_comments_item_created ON pr_comments (item_id, created_at ASC);
CREATE INDEX idx_pr_comments_thread ON pr_comments (thread_id) WHERE thread_id IS NOT NULL;

CREATE TABLE pr_checks (
  id TEXT PRIMARY KEY NOT NULL,
  item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  external_check_id TEXT NOT NULL,
  name TEXT NOT NULL,
  status TEXT NOT NULL,
  conclusion TEXT,
  details_url TEXT,
  updated_at INTEGER NOT NULL,
  UNIQUE (item_id, external_check_id)
);

CREATE INDEX idx_pr_checks_item ON pr_checks (item_id);

CREATE TABLE drafts (
  id TEXT PRIMARY KEY NOT NULL,
  item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  protocol TEXT NOT NULL CHECK (protocol IN ('mailing_list', 'github_pr')),
  target_revision TEXT,
  target_message_id TEXT,
  reply_to_addr TEXT,
  subject TEXT,
  to_json TEXT NOT NULL DEFAULT '[]',
  cc_json TEXT NOT NULL DEFAULT '[]',
  review_decision TEXT,
  body_text TEXT NOT NULL DEFAULT '',
  inline_comments_json TEXT NOT NULL DEFAULT '[]',
  trim_context INTEGER NOT NULL DEFAULT 0 CHECK (trim_context IN (0, 1)),
  trailers_json TEXT NOT NULL DEFAULT '[]',
  updated_at INTEGER NOT NULL
);

CREATE INDEX idx_drafts_item_id ON drafts (item_id, updated_at DESC);

CREATE TABLE file_viewed_states (
  item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  revision TEXT NOT NULL,
  file_path TEXT NOT NULL,
  viewed INTEGER NOT NULL DEFAULT 0 CHECK (viewed IN (0, 1)),
  updated_at INTEGER NOT NULL,
  PRIMARY KEY (item_id, revision, file_path)
);

-- Append-only immutable audit log.
-- The ON DELETE SET NULL foreign key on `item_id` fires BEFORE UPDATE when an item is
-- deleted; the trigger permits ONLY that exact FK nullification (while keeping all
-- immutable columns unchanged and rejecting manual UPDATEs when the item still exists).
CREATE TABLE audit_log (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  created_at INTEGER NOT NULL,
  actor TEXT NOT NULL,
  event_type TEXT NOT NULL,
  item_id TEXT REFERENCES items(id) ON DELETE SET NULL,
  payload_sha256 TEXT NOT NULL,
  payload_json TEXT NOT NULL
);

CREATE INDEX idx_audit_log_item_created ON audit_log (item_id, created_at DESC);

CREATE TRIGGER audit_log_no_update
BEFORE UPDATE ON audit_log
WHEN NOT (
  NEW.id = OLD.id
  AND NEW.created_at = OLD.created_at
  AND NEW.actor = OLD.actor
  AND NEW.event_type = OLD.event_type
  AND NEW.payload_sha256 = OLD.payload_sha256
  AND NEW.payload_json = OLD.payload_json
  AND OLD.item_id IS NOT NULL
  AND NEW.item_id IS NULL
  AND NOT EXISTS (SELECT 1 FROM items WHERE id = OLD.item_id)
)
BEGIN
  SELECT RAISE(ABORT, 'audit_log is append-only and cannot be modified');
END;

CREATE TRIGGER audit_log_no_replace_insert
BEFORE INSERT ON audit_log
WHEN NEW.id IS NOT NULL AND EXISTS (SELECT 1 FROM audit_log WHERE id = NEW.id)
BEGIN
  SELECT RAISE(ABORT, 'audit_log is append-only and cannot overwrite existing rows');
END;

CREATE TRIGGER audit_log_no_delete
BEFORE DELETE ON audit_log
BEGIN
  SELECT RAISE(ABORT, 'audit_log is append-only and cannot be deleted');
END;

-- Cross-protocol FTS5 search index kept synchronized via triggers.
-- NOTE: Because SQLite `recursive_triggers` defaults to OFF, deleting an item
-- removes all FTS rows matching `item_id` directly in `items_fts_delete`.
CREATE VIRTUAL TABLE search_index_fts USING fts5(
  source_kind UNINDEXED,
  source_id UNINDEXED,
  item_id UNINDEXED,
  protocol UNINDEXED,
  title,
  author,
  body,
  tokenize = 'unicode61 remove_diacritics 2'
);

-- items triggers
CREATE TRIGGER items_fts_insert
AFTER INSERT ON items
BEGIN
  INSERT INTO search_index_fts (source_kind, source_id, item_id, protocol, title, author, body)
  VALUES (
    'item',
    NEW.id,
    NEW.id,
    NEW.protocol,
    NEW.title,
    TRIM(NEW.author_name || ' ' || COALESCE(NEW.author_email, '')),
    ''
  );
END;

CREATE TRIGGER items_fts_update
AFTER UPDATE OF title, author_name, author_email, protocol ON items
BEGIN
  DELETE FROM search_index_fts WHERE source_kind = 'item' AND source_id = OLD.id;
  INSERT INTO search_index_fts (source_kind, source_id, item_id, protocol, title, author, body)
  VALUES (
    'item',
    NEW.id,
    NEW.id,
    NEW.protocol,
    NEW.title,
    TRIM(NEW.author_name || ' ' || COALESCE(NEW.author_email, '')),
    ''
  );
END;

CREATE TRIGGER items_fts_delete
AFTER DELETE ON items
BEGIN
  DELETE FROM search_index_fts WHERE item_id = OLD.id;
END;

-- mail_messages triggers
CREATE TRIGGER mail_messages_fts_insert
AFTER INSERT ON mail_messages
BEGIN
  INSERT INTO search_index_fts (source_kind, source_id, item_id, protocol, title, author, body)
  VALUES (
    'mail_message',
    NEW.id,
    NEW.item_id,
    'mailing_list',
    NEW.subject,
    TRIM(NEW.from_name || ' ' || NEW.from_addr),
    NEW.body_text
  );
END;

CREATE TRIGGER mail_messages_fts_update
AFTER UPDATE OF item_id, subject, from_name, from_addr, body_text ON mail_messages
BEGIN
  DELETE FROM search_index_fts WHERE source_kind = 'mail_message' AND source_id = OLD.id;
  INSERT INTO search_index_fts (source_kind, source_id, item_id, protocol, title, author, body)
  VALUES (
    'mail_message',
    NEW.id,
    NEW.item_id,
    'mailing_list',
    NEW.subject,
    TRIM(NEW.from_name || ' ' || NEW.from_addr),
    NEW.body_text
  );
END;

CREATE TRIGGER mail_messages_fts_delete
AFTER DELETE ON mail_messages
BEGIN
  DELETE FROM search_index_fts WHERE source_kind = 'mail_message' AND source_id = OLD.id;
END;

-- pr_records triggers
-- `title` is intentionally empty here because `items` already indexes the item
-- title at higher bm25 weight (avoiding stale duplicated titles on item rename).
CREATE TRIGGER pr_records_fts_insert
AFTER INSERT ON pr_records
BEGIN
  INSERT INTO search_index_fts (source_kind, source_id, item_id, protocol, title, author, body)
  VALUES (
    'pr_record',
    NEW.item_id,
    NEW.item_id,
    'github_pr',
    '',
    '',
    NEW.body_markdown
  );
END;

CREATE TRIGGER pr_records_fts_update
AFTER UPDATE OF body_markdown ON pr_records
BEGIN
  DELETE FROM search_index_fts WHERE source_kind = 'pr_record' AND source_id = OLD.item_id;
  INSERT INTO search_index_fts (source_kind, source_id, item_id, protocol, title, author, body)
  VALUES (
    'pr_record',
    NEW.item_id,
    NEW.item_id,
    'github_pr',
    '',
    '',
    NEW.body_markdown
  );
END;

CREATE TRIGGER pr_records_fts_delete
AFTER DELETE ON pr_records
BEGIN
  DELETE FROM search_index_fts WHERE source_kind = 'pr_record' AND source_id = OLD.item_id;
END;

-- pr_comments triggers
CREATE TRIGGER pr_comments_fts_insert
AFTER INSERT ON pr_comments
BEGIN
  INSERT INTO search_index_fts (source_kind, source_id, item_id, protocol, title, author, body)
  VALUES (
    'pr_comment',
    NEW.id,
    NEW.item_id,
    'github_pr',
    COALESCE(NEW.file_path, ''),
    NEW.author_login,
    NEW.body_markdown
  );
END;

CREATE TRIGGER pr_comments_fts_update
AFTER UPDATE OF item_id, file_path, author_login, body_markdown ON pr_comments
BEGIN
  DELETE FROM search_index_fts WHERE source_kind = 'pr_comment' AND source_id = OLD.id;
  INSERT INTO search_index_fts (source_kind, source_id, item_id, protocol, title, author, body)
  VALUES (
    'pr_comment',
    NEW.id,
    NEW.item_id,
    'github_pr',
    COALESCE(NEW.file_path, ''),
    NEW.author_login,
    NEW.body_markdown
  );
END;

CREATE TRIGGER pr_comments_fts_delete
AFTER DELETE ON pr_comments
BEGIN
  DELETE FROM search_index_fts WHERE source_kind = 'pr_comment' AND source_id = OLD.id;
END;
