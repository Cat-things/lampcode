-- Workspace panel (milestone 4): checkpoints of the files the agent changed, and the todo list.

-- One checkpoint per agent turn that changed files, created before the first change.
CREATE TABLE checkpoints (
    id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    -- The user message that started the turn.
    turn_id TEXT NOT NULL,
    label TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    -- Set once the checkpoint's changes were reverted (undo or restore).
    undone INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX checkpoints_session ON checkpoints (session_id, created_at);

-- Each file a checkpoint covers. Blobs are SHA-256 hashes of contents kept in the app's
-- checkpoint store; NULL `before` means the file did not exist before the turn.
CREATE TABLE checkpoint_files (
    checkpoint_id TEXT NOT NULL REFERENCES checkpoints(id) ON DELETE CASCADE,
    path TEXT NOT NULL,
    before_blob TEXT,
    after_blob TEXT,
    PRIMARY KEY (checkpoint_id, path)
);

ALTER TABLE sessions ADD COLUMN todos TEXT NOT NULL DEFAULT '[]';
