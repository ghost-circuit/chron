CREATE TABLE workspaces (
    id INTEGER PRIMARY KEY,
    source TEXT NOT NULL,
    organization_id INTEGER NOT NULL,
    source_id INTEGER NOT NULL,
    name TEXT NOT NULL,
    source_data TEXT NOT NULL DEFAULT '{}',
    UNIQUE(source, organization_id, source_id)
);

CREATE TABLE projects (
    id INTEGER PRIMARY KEY,
    workspace_id INTEGER REFERENCES workspaces(id),
    source_id INTEGER,
    name TEXT NOT NULL,
    archived INTEGER NOT NULL DEFAULT 0,
    source_data TEXT NOT NULL DEFAULT '{}',
    UNIQUE(workspace_id, source_id)
);

CREATE TABLE tasks (
    id INTEGER PRIMARY KEY,
    workspace_id INTEGER REFERENCES workspaces(id),
    source_id INTEGER,
    source_parent_task_id INTEGER,
    project_id INTEGER REFERENCES projects(id),
    name TEXT NOT NULL,
    archived INTEGER NOT NULL DEFAULT 0,
    source_data TEXT NOT NULL DEFAULT '{}',
    UNIQUE(workspace_id, source_id)
);

CREATE TABLE entries (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    workspace_id INTEGER REFERENCES workspaces(id),
    source_id INTEGER,
    project_id INTEGER REFERENCES projects(id),
    task_id INTEGER REFERENCES tasks(id),
    description TEXT NOT NULL DEFAULT '',
    started_at INTEGER,
    ended_at INTEGER,
    planned_start INTEGER,
    planned_end INTEGER,
    billable INTEGER NOT NULL DEFAULT 0,
    archived INTEGER NOT NULL DEFAULT 0,
    source_data TEXT NOT NULL DEFAULT '{}',
    UNIQUE(workspace_id, source_id)
);

CREATE TABLE import_tombstones (
    source TEXT NOT NULL,
    organization_id INTEGER NOT NULL,
    workspace_source_id INTEGER NOT NULL,
    entry_source_id INTEGER NOT NULL,
    deleted_at INTEGER NOT NULL,
    UNIQUE(source, organization_id, workspace_source_id, entry_source_id)
);

CREATE UNIQUE INDEX one_active_native_timer ON entries((1))
    WHERE workspace_id IS NULL AND source_id IS NULL
      AND started_at IS NOT NULL AND ended_at IS NULL;

CREATE INDEX entries_started_at ON entries(started_at);

CREATE INDEX entries_planned_start ON entries(planned_start);

CREATE INDEX entries_workspace_source ON entries(workspace_id, source_id);
