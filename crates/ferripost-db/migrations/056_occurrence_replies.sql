-- The last answer the user gave for one meeting of a series ("Only this one"),
-- and whether it went to the organizer. The same answer again is skipped only
-- when the organizer already has it; a silent or failed one can be sent again.
CREATE TABLE IF NOT EXISTS cal_occurrence_reply (
  uid           TEXT NOT NULL,
  recurrence_id TEXT NOT NULL,
  partstat      TEXT NOT NULL,
  silent        INTEGER NOT NULL DEFAULT 0,
  answered_at   INTEGER NOT NULL,
  PRIMARY KEY (uid, recurrence_id)
);
