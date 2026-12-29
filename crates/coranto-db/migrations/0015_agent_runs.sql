CREATE TABLE agent_runs (
  run_id TEXT PRIMARY KEY NOT NULL,
  item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  revision TEXT NOT NULL,
  started_at INTEGER NOT NULL,
  snapshot_json TEXT NOT NULL
);
CREATE INDEX agent_runs_history ON agent_runs(item_id, revision, started_at);
