-- Google and Microsoft accounts sign in through the browser. Microsoft has no
-- CalDAV and is asked in its own way.
ALTER TABLE cal_accounts ADD COLUMN provider TEXT NOT NULL DEFAULT 'caldav'
  CHECK (provider IN ('caldav', 'google', 'microsoft'));
