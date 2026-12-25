-- Inbox mails that stay out of the inbox until wake_at. The mail itself is
-- never moved: without its row here it is simply in the inbox again.
CREATE TABLE snoozed_messages (
  message_id INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
  wake_at    INTEGER NOT NULL,
  -- 1 once the user was told that the mail is back.
  announced  INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX idx_snoozed_wake ON snoozed_messages(wake_at);

-- The staging table for renumbered folders also takes snoozed mails.
CREATE TABLE uidvalidity_relink_staging_new (
  id                INTEGER PRIMARY KEY,
  account_id        INTEGER NOT NULL,
  folder_id         INTEGER NOT NULL,
  message_id_header TEXT,
  gm_msgid          TEXT,
  content_hash      TEXT,
  kind TEXT NOT NULL CHECK (kind IN
    ('ai_annotation', 'followup', 'message_security', 'task', 'snooze')),
  task_id           INTEGER,
  row_json          TEXT NOT NULL,
  created_at        INTEGER NOT NULL
);
INSERT INTO uidvalidity_relink_staging_new
  SELECT id, account_id, folder_id, message_id_header, gm_msgid, content_hash,
         kind, task_id, row_json, created_at
  FROM uidvalidity_relink_staging;
DROP TABLE uidvalidity_relink_staging;
ALTER TABLE uidvalidity_relink_staging_new RENAME TO uidvalidity_relink_staging;
CREATE INDEX idx_uidvalidity_staging_account
  ON uidvalidity_relink_staging(account_id, kind);
