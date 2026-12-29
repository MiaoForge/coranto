-- Coranto forward migration: enrich `pr_records` with inbox metadata
-- (draft status, mergeability, review decision, diff stats, labels,
-- distinct latest approval count, and review-requested-for-me flag).
-- Forward migrations only: never drop user state or history tables.

ALTER TABLE pr_records ADD COLUMN is_draft INTEGER NOT NULL DEFAULT 0
  CHECK (is_draft IN (0, 1));
ALTER TABLE pr_records ADD COLUMN mergeable TEXT;
ALTER TABLE pr_records ADD COLUMN review_decision TEXT;
ALTER TABLE pr_records ADD COLUMN additions INTEGER NOT NULL DEFAULT 0;
ALTER TABLE pr_records ADD COLUMN deletions INTEGER NOT NULL DEFAULT 0;
ALTER TABLE pr_records ADD COLUMN labels_json TEXT NOT NULL DEFAULT '[]';
ALTER TABLE pr_records ADD COLUMN approval_count INTEGER NOT NULL DEFAULT 0;
ALTER TABLE pr_records ADD COLUMN review_requested_for_me INTEGER NOT NULL DEFAULT 0
  CHECK (review_requested_for_me IN (0, 1));

-- Backfill `mergeable` from existing `mergeable_state` and `is_draft` from
-- existing `items.status = 'draft'` rows so pre-0013 PRs stay consistent.
UPDATE pr_records
SET mergeable = mergeable_state
WHERE mergeable IS NULL AND mergeable_state IS NOT NULL;

UPDATE pr_records
SET is_draft = 1
WHERE item_id IN (
  SELECT id FROM items WHERE protocol = 'github_pr' AND LOWER(status) = 'draft'
);
