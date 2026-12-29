-- Coranto forward migration: isolate reply, cover letter, and author iteration
-- drafts on `drafts.draft_kind`, and add a partial expression index on
-- `audit_log` for bounded `suggestion_id` lookups.
-- Forward migrations only: never drop user state or history tables.

ALTER TABLE drafts ADD COLUMN draft_kind TEXT NOT NULL DEFAULT 'reply'
  CHECK (draft_kind IN ('reply', 'cover_letter', 'author_iteration'));

-- Backfill existing drafts by their canonical ID prefix.
UPDATE drafts
SET draft_kind = CASE
  WHEN id LIKE 'cover-letter:%' THEN 'cover_letter'
  WHEN id LIKE 'draft-author-%' THEN 'author_iteration'
  ELSE 'reply'
END;

CREATE INDEX idx_drafts_item_kind_updated
  ON drafts (item_id, draft_kind, updated_at DESC, id ASC);

CREATE INDEX idx_audit_log_ai_suggestion_id
  ON audit_log (json_extract(payload_json, '$.suggestion_id'), id DESC)
  WHERE event_type = 'ai_suggestion'
    AND json_valid(payload_json) = 1
    AND json_extract(payload_json, '$.suggestion_id') IS NOT NULL;
