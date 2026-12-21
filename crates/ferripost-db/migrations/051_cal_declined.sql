-- Declined events. Declining removes the event from the calendar (and the
-- server); this local copy feeds the Declined list and Restore. Rows are
-- removed 30 days after the event ended.
CREATE TABLE IF NOT EXISTS cal_declined (
  id              INTEGER PRIMARY KEY AUTOINCREMENT,
  uid             TEXT NOT NULL,
  -- '' = the whole event or series, otherwise the declined occurrence
  recurrence_id   TEXT NOT NULL DEFAULT '',
  -- The invitation (iTIP REQUEST) the event can be restored from
  ics             TEXT NOT NULL,
  summary         TEXT,
  organizer       TEXT,
  organizer_name  TEXT,
  start_utc       INTEGER,
  end_utc         INTEGER,
  all_day         INTEGER NOT NULL DEFAULT 0,
  start_day       TEXT,
  end_day         TEXT,
  repeats         INTEGER NOT NULL DEFAULT 0,
  -- Address the user was invited under, and the mail account that received it
  my_address      TEXT,
  mail_account_id INTEGER REFERENCES accounts(id) ON DELETE CASCADE,
  -- Calendar the event was in, if it was in one
  calendar_id     INTEGER REFERENCES calendars(id) ON DELETE SET NULL,
  -- End of the event (UTC ms); NULL for a series, which is kept until deleted
  ends_utc        INTEGER,
  declined_at     INTEGER NOT NULL,
  UNIQUE (uid, recurrence_id)
);
