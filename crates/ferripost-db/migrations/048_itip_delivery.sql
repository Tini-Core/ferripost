-- Invitation delivery per recipient (iTIP): what happened to the last
-- scheduling message for an event, for each guest (or the organizer, for a
-- reply). 'mail' rows follow the SMTP result of Ferripost's own iMIP mail;
-- 'server' rows mirror SCHEDULE-STATUS from a CalDAV server that delivers
-- itself (RFC 6638).
CREATE TABLE IF NOT EXISTS cal_itip_delivery (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  uid        TEXT NOT NULL,
  -- Lowercase address the message went to
  recipient  TEXT NOT NULL,
  method     TEXT NOT NULL CHECK (method IN ('REQUEST', 'CANCEL', 'REPLY')),
  channel    TEXT NOT NULL CHECK (channel IN ('mail', 'server')),
  -- queued:    waiting to be sent (outbox, or server status 1.0)
  -- sent:      accepted by the mail server / sent by the calendar server; not proof of arrival
  -- delivered: the calendar server reports delivery (1.2, 2.x); never set for mail
  -- rejected:  refused for this recipient
  -- failed:    the mail as a whole could not be sent
  -- unknown:   the connection broke during sending, the outcome is uncertain
  state      TEXT NOT NULL CHECK (state IN ('queued', 'sent', 'delivered', 'rejected', 'failed', 'unknown')),
  -- SMTP reply code or SCHEDULE-STATUS code
  code       TEXT,
  detail     TEXT,
  -- Outbox row of the mail (channel 'mail'), to match its result
  outbox_id  INTEGER,
  updated_at INTEGER NOT NULL,
  UNIQUE (uid, recipient)
);
CREATE INDEX IF NOT EXISTS idx_cal_itip_delivery_outbox
  ON cal_itip_delivery(outbox_id) WHERE outbox_id IS NOT NULL;
