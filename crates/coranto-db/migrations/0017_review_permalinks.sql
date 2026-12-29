-- GraphQL node IDs are opaque. Keep GitHub's original permalinks for matching
-- REST review receipts and opening the exact inline comment after a sync.
ALTER TABLE pr_comments ADD COLUMN review_url TEXT;
ALTER TABLE pr_comments ADD COLUMN comment_url TEXT;
