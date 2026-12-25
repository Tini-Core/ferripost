-- Whether the user chose send_at. Only then does a waiting mail keep its time
-- when the app starts again; any other gets a new countdown.
ALTER TABLE outbox ADD COLUMN planned INTEGER NOT NULL DEFAULT 0;
