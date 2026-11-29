-- Ephemeral coordination state, not authored knowledge. Rebuilding into a new
-- database intentionally starts with no work registrations.
BEGIN IMMEDIATE;
CREATE TABLE work_items (
    work_id TEXT PRIMARY KEY,
    project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    owner_token_hash TEXT NOT NULL,
    session TEXT NOT NULL,
    task TEXT NOT NULL,
    scopes_json TEXT NOT NULL,
    started_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    finished_at INTEGER,
    result TEXT
) STRICT;
CREATE INDEX work_items_project ON work_items(project_id, started_at, work_id);
PRAGMA user_version=9;
COMMIT;
