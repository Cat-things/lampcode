-- Image and video generation (milestone 3.5): spend rows for generations.
-- `kind` is text (a chat turn), image or video; `units` counts images or seconds of video;
-- `cost_known` is 0 when the provider published no price and reported no charge.
ALTER TABLE spend ADD COLUMN kind TEXT NOT NULL DEFAULT 'text';
ALTER TABLE spend ADD COLUMN units REAL;
ALTER TABLE spend ADD COLUMN cost_known INTEGER NOT NULL DEFAULT 1;
