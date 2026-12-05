-- Make projects.cwd nullable so lightweight projects can group tabs and missions
-- without binding to a directory on disk. NULL means no default directory.
-- Applied with foreign keys off before the transaction; checked before commit.

CREATE TABLE projects_new (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    cwd TEXT,
    position INTEGER NOT NULL,
    created_at TEXT NOT NULL
);
INSERT INTO projects_new (id, name, cwd, position, created_at)
SELECT id, name, cwd, position, created_at FROM projects;
DROP TABLE projects;
ALTER TABLE projects_new RENAME TO projects;

CREATE INDEX idx_projects_position ON projects(position, created_at);
