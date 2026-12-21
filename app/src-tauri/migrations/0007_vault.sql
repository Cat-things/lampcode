-- The vault (milestone 7.6). Values are never stored here: they are in the OS keychain or the
-- encrypted key file. `commands` and `hosts` are JSON lists.
CREATE TABLE vault_entries (
    name     TEXT PRIMARY KEY,
    commands TEXT NOT NULL,
    hosts    TEXT NOT NULL,
    hint     TEXT NOT NULL
);
-- Every use and every reveal. Kept when a chat is deleted, without its title.
CREATE TABLE vault_log (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    entry      TEXT NOT NULL,
    action     TEXT NOT NULL,
    detail     TEXT NOT NULL,
    session_id TEXT,
    allowed    INTEGER NOT NULL,
    at         INTEGER NOT NULL
);
