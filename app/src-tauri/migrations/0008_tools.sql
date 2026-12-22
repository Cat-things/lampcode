-- Custom tools (Milestone 7.5). The files are in the project or the user's folder; approvals are
-- kept here so that nothing in those folders can approve itself.
CREATE TABLE custom_tools (
    root       TEXT NOT NULL,            -- project folder, '' for the user's own tools
    name       TEXT NOT NULL,
    hash       TEXT NOT NULL,            -- the approved version
    version    INTEGER NOT NULL,
    enabled    INTEGER NOT NULL DEFAULT 1,
    calls      INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    env        TEXT NOT NULL DEFAULT '{}', -- variable name to vault entry
    PRIMARY KEY (root, name)
);
CREATE TABLE custom_tool_versions (
    root        TEXT NOT NULL,
    name        TEXT NOT NULL,
    version     INTEGER NOT NULL,
    hash        TEXT NOT NULL,
    approved_at INTEGER NOT NULL,
    PRIMARY KEY (root, name, version)
);
