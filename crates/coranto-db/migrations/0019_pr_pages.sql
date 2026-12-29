-- Only cursor metadata. Item data and local edits outlive page eviction.
CREATE TABLE pr_pages (
    repo_id TEXT NOT NULL REFERENCES repositories(id) ON DELETE CASCADE,
    scope TEXT NOT NULL,
    result TEXT NOT NULL,
    fetched_at INTEGER NOT NULL,
    PRIMARY KEY (repo_id, scope)
);

-- A PR may belong to more than one personal queue. Refresh membership atomically.
CREATE TABLE pr_personal (
    repo_id TEXT NOT NULL REFERENCES repositories(id) ON DELETE CASCADE,
    pr_number INTEGER NOT NULL,
    scope TEXT NOT NULL,
    PRIMARY KEY (repo_id,pr_number,scope)
);
