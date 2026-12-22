-- A draft keeps everything the user entered: recipients and options in
-- mail_json, files in draft_files. Several new mails can wait side by side as
-- 'new:<id>'. A discarded draft stays as 'discarded:<id>' until it expires.
ALTER TABLE drafts ADD COLUMN mail_json TEXT;
ALTER TABLE drafts ADD COLUMN discarded_at INTEGER;
ALTER TABLE drafts ADD COLUMN discarded_from TEXT;

CREATE TABLE draft_files (
  draft_key TEXT NOT NULL REFERENCES drafts(thread_key) ON DELETE CASCADE ON UPDATE CASCADE,
  file_key TEXT NOT NULL,
  position INTEGER NOT NULL,
  filename TEXT NOT NULL,
  mime_type TEXT NOT NULL,
  content BLOB NOT NULL,
  PRIMARY KEY (draft_key, file_key)
);

-- The new mail was a setting, whose text ended after 40,000 characters. The
-- row in drafts has the whole text and wins.
INSERT INTO drafts (thread_key, subject, text, html, updated_at, mail_json)
  SELECT 'new', json_extract(value, '$.subject'), coalesce(json_extract(value, '$.body'), ''),
         coalesce(json_extract(value, '$.html'), ''), unixepoch() * 1000, value
  FROM settings WHERE key = 'compose.draft' AND json_valid(value)
  ON CONFLICT (thread_key) DO UPDATE SET
    mail_json = excluded.mail_json, subject = excluded.subject;
UPDATE drafts SET mail_json = json_remove(mail_json, '$.body', '$.html') WHERE mail_json IS NOT NULL;
DELETE FROM settings WHERE key = 'compose.draft' AND json_valid(value);

-- Drafts that lost their place when two threads were joined were kept here,
-- where nobody could see them.
CREATE TABLE IF NOT EXISTS draft_conflicts (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  thread_key TEXT NOT NULL,
  original_thread_key TEXT NOT NULL,
  display_name TEXT,
  subject TEXT,
  text TEXT NOT NULL,
  html TEXT NOT NULL,
  updated_at INTEGER NOT NULL,
  merged_at INTEGER NOT NULL
);
INSERT INTO drafts (thread_key, display_name, subject, text, html, updated_at)
  SELECT 'new:' || lower(hex(randomblob(8))), display_name, subject, text, html, updated_at
  FROM draft_conflicts;
DROP TABLE draft_conflicts;
