-- User-requested reads only. No prompts, file paths or provider credentials.
CREATE TABLE provider_usage (
    source TEXT NOT NULL,
    scope TEXT NOT NULL,
    checked_at INTEGER NOT NULL,
    report TEXT NOT NULL,
    PRIMARY KEY (source, scope)
);
