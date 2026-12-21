-- Receiving invitations, part 2.
-- The calendar an answer last put an event into, per receiving mail account:
-- the next invitation to that account suggests it again.
CREATE TABLE IF NOT EXISTS cal_invite_calendar (
  mail_account_id INTEGER PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,
  calendar_id     INTEGER NOT NULL REFERENCES calendars(id) ON DELETE CASCADE,
  updated_at      INTEGER NOT NULL
);

-- What Ferripost did with an invitation beyond its answer state.
CREATE TABLE IF NOT EXISTS cal_invite_state (
  invitation_id    INTEGER PRIMARY KEY REFERENCES invitations(id) ON DELETE CASCADE,
  -- An answer the user gave that is held back until pending_until (undo window):
  -- neither the calendar nor the organizer has it yet.
  pending_partstat TEXT CHECK (pending_partstat IN ('ACCEPTED', 'TENTATIVE', 'DECLINED')),
  pending_until    INTEGER,
  -- JSON: { comment?, calendarId?, silent? }
  pending_opts     TEXT,
  -- The held answer could not be carried out (shown on the card)
  error            TEXT,
  -- The last answer was given without telling the organizer
  silent           INTEGER NOT NULL DEFAULT 0,
  -- This update from the verified organizer was applied to the stored event
  auto_applied     INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_cal_invite_state_pending
  ON cal_invite_state(pending_until) WHERE pending_until IS NOT NULL;
