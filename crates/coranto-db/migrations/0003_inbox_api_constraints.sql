-- Coranto M1.4b forward migration:
-- 1. Normalize legacy subscription kinds, merge duplicates without disabling active
--    subscriptions or losing sync history, and enforce UNIQUE (repo_id, kind, query).
-- 2. Enforce case-insensitive uniqueness for GitHub PR repository slugs.
-- 3. Store stable author_login on pr_records for accurate self-comment filtering.

UPDATE subscriptions SET kind = 'lei_query' WHERE kind = 'lei';
UPDATE subscriptions SET kind = 'github_pr_query' WHERE kind = 'github_pr';

-- Prefer enabled=1, then latest updated_at, then latest last_synced_at, then id.
-- Merge group-level enabled, last_synced_at, and updated_at onto the survivor
-- before removing duplicate rows.
WITH ranked AS (
  SELECT
    id,
    MAX(enabled) OVER (PARTITION BY repo_id, kind, query) AS merged_enabled,
    MAX(last_synced_at) OVER (PARTITION BY repo_id, kind, query) AS merged_last_synced_at,
    MAX(updated_at) OVER (PARTITION BY repo_id, kind, query) AS merged_updated_at,
    ROW_NUMBER() OVER (
      PARTITION BY repo_id, kind, query
      ORDER BY enabled DESC, updated_at DESC, COALESCE(last_synced_at, 0) DESC, id ASC
    ) AS rn
  FROM subscriptions
)
UPDATE subscriptions
SET
  enabled = (SELECT r.merged_enabled FROM ranked r WHERE r.id = subscriptions.id),
  last_synced_at = (SELECT r.merged_last_synced_at FROM ranked r WHERE r.id = subscriptions.id),
  updated_at = (SELECT r.merged_updated_at FROM ranked r WHERE r.id = subscriptions.id)
WHERE id IN (SELECT id FROM ranked WHERE rn = 1);

DELETE FROM subscriptions
WHERE id NOT IN (
  SELECT id FROM (
    SELECT id,
           ROW_NUMBER() OVER (
             PARTITION BY repo_id, kind, query
             ORDER BY enabled DESC, updated_at DESC, COALESCE(last_synced_at, 0) DESC, id ASC
           ) AS rn
    FROM subscriptions
  )
  WHERE rn = 1
);

CREATE UNIQUE INDEX idx_subscriptions_repo_kind_query
  ON subscriptions (repo_id, kind, query);

CREATE INDEX IF NOT EXISTS idx_repositories_github_slug_nocase
  ON repositories (lower(slug))
  WHERE protocol = 'github_pr';

-- Enforce case-insensitive uniqueness for NEW/UPDATED GitHub PR repository slugs
-- without failing migrations on legacy databases that already contain both
-- `Org/Repo` and `org/repo`.
CREATE TRIGGER trg_repositories_github_slug_nocase_insert
BEFORE INSERT ON repositories
WHEN NEW.protocol = 'github_pr'
  AND EXISTS (
    SELECT 1 FROM repositories
    WHERE protocol = 'github_pr'
      AND id != NEW.id
      AND lower(slug) = lower(NEW.slug)
  )
BEGIN
  SELECT RAISE(ABORT, 'UNIQUE constraint failed: repositories.github_slug_nocase');
END;

CREATE TRIGGER trg_repositories_github_slug_nocase_update
BEFORE UPDATE OF slug, protocol ON repositories
WHEN NEW.protocol = 'github_pr'
  AND EXISTS (
    SELECT 1 FROM repositories
    WHERE protocol = 'github_pr'
      AND id != NEW.id
      AND lower(slug) = lower(NEW.slug)
  )
BEGIN
  SELECT RAISE(ABORT, 'UNIQUE constraint failed: repositories.github_slug_nocase');
END;

ALTER TABLE pr_records ADD COLUMN author_login TEXT NOT NULL DEFAULT '';
