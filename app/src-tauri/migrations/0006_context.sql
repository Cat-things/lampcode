-- Context management (milestone 6): the summary that stands in for a chat's older messages when
-- it is sent to a model. The messages themselves stay in the transcript. JSON, NULL when unused.
ALTER TABLE sessions ADD COLUMN compaction TEXT;
