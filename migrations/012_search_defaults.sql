BEGIN IMMEDIATE;

ALTER TABLE projects ADD COLUMN search_current_only INTEGER NOT NULL DEFAULT 0
    CHECK (search_current_only IN (0, 1));

PRAGMA user_version = 12;
COMMIT;
