-- Restore from the Declined list is held for the undo window like an answer:
-- what was chosen (JSON: partstat, calendarId), until when, and the reason
-- if carrying it out failed.
ALTER TABLE cal_declined ADD COLUMN pending_restore TEXT;
ALTER TABLE cal_declined ADD COLUMN pending_until INTEGER;
ALTER TABLE cal_declined ADD COLUMN restore_error TEXT;
