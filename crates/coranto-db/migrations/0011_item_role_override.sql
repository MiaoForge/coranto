-- Coranto forward migration: track upstream-inferred default role on `items`
-- so reverting a manual role override clears the override state instead of
-- permanently blocking repository deletion via append-only `audit_log`.
-- Forward migrations only: never drop user state or history tables.

ALTER TABLE items ADD COLUMN synced_role TEXT
  CHECK (synced_role IS NULL OR synced_role IN ('to_review', 'authored', 'watching'));

-- Default `synced_role` to the initial `role` for newly inserted items when
-- the caller does not explicitly supply `synced_role` (keeps legacy migration
-- helpers working seamlessly and guarantees fresh items start un-overridden).
CREATE TRIGGER items_default_synced_role_ai
AFTER INSERT ON items
WHEN NEW.synced_role IS NULL
BEGIN
  UPDATE items SET synced_role = NEW.role WHERE id = NEW.id;
END;

-- Backfill existing items: items without a prior human `role_changed` audit
-- record inherit `synced_role = role` (not overridden). Items with a prior
-- human `role_changed` record keep `synced_role = NULL` so they remain treated
-- as overridden until re-synced.
UPDATE items
SET synced_role = role
WHERE NOT EXISTS (
  SELECT 1 FROM audit_log a
  WHERE a.item_id = items.id
    AND a.actor = 'human'
    AND a.event_type = 'role_changed'
);
