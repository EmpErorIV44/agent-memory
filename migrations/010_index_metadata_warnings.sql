BEGIN IMMEDIATE;
CREATE TABLE index_metadata_warnings (
    document_id INTEGER PRIMARY KEY REFERENCES documents(id) ON DELETE CASCADE,
    warnings_json TEXT NOT NULL,
    baseline_incomplete INTEGER NOT NULL,
    declared_project TEXT,
    prior_baseline_projects_json TEXT NOT NULL
);
PRAGMA user_version = 10;
COMMIT;
