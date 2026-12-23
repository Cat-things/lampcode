-- Pinned, temporary and branched chats.
ALTER TABLE sessions ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;
-- Temporary chats are left out of search and exports, and deleted when the user leaves them.
ALTER TABLE sessions ADD COLUMN temporary INTEGER NOT NULL DEFAULT 0;
-- Messages a branch took over from its original, so the recap counts them once.
ALTER TABLE messages ADD COLUMN copied INTEGER NOT NULL DEFAULT 0;
