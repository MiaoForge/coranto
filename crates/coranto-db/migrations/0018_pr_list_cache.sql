-- A missing row denotes a legacy, fully ingested snapshot.
CREATE TABLE pr_list_cache (
  item_id TEXT PRIMARY KEY REFERENCES items(id) ON DELETE CASCADE,
  fingerprint TEXT NOT NULL,
  paths_json TEXT NOT NULL,
  checks_state TEXT NOT NULL,
  comment_count INTEGER NOT NULL,
  detail_pending INTEGER NOT NULL CHECK (detail_pending IN (0, 1))
);
