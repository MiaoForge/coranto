-- Older comments stay readable until the next GitHub sync supplies their context.
ALTER TABLE pr_comments ADD COLUMN review_id TEXT;
ALTER TABLE pr_comments ADD COLUMN diff_hunk TEXT;
