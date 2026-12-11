-- Agent core (milestone 3): permission mode and "Always allow" choices per session.
ALTER TABLE sessions ADD COLUMN mode TEXT NOT NULL DEFAULT 'ask';
ALTER TABLE sessions ADD COLUMN allow_rules TEXT NOT NULL DEFAULT '[]';
