-- Coranto M3.1 forward migration: persisted Multi-Agent Ensemble runs.
-- Forward migrations only: never drop user state or history tables.
-- Note: versions 0006–0008 are reserved for M2.1b/M3.3b/M3.4.

CREATE TABLE ensemble_runs (
  id TEXT PRIMARY KEY NOT NULL,
  item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  revision TEXT NOT NULL,
  status TEXT NOT NULL
    CHECK (status IN ('running', 'completed', 'partial', 'failed', 'cancelled')),
  providers_json TEXT NOT NULL,
  result_json TEXT,
  error_message TEXT,
  created_at INTEGER NOT NULL,
  completed_at INTEGER
);

CREATE INDEX idx_ensemble_runs_item_rev_created
  ON ensemble_runs (item_id, revision, created_at DESC);
