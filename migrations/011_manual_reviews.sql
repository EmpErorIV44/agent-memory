BEGIN IMMEDIATE;

CREATE TABLE manual_reviews (
    review_id INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    source_id INTEGER NOT NULL REFERENCES sources(id) ON DELETE CASCADE,
    path TEXT NOT NULL,
    reason TEXT NOT NULL,
    marked_hash TEXT NOT NULL,
    marked_at INTEGER NOT NULL DEFAULT (unixepoch()),
    outcome TEXT CHECK (outcome IN ('updated', 'confirmed', 'replaced')),
    result TEXT,
    resolved_at INTEGER,
    resolved_hash TEXT,
    replacement_source_id INTEGER,
    replacement_path TEXT
) STRICT;

CREATE UNIQUE INDEX manual_reviews_open
    ON manual_reviews(project_id, source_id, path) WHERE outcome IS NULL;
CREATE INDEX manual_reviews_by_project ON manual_reviews(project_id, review_id);

PRAGMA user_version = 11;
COMMIT;
