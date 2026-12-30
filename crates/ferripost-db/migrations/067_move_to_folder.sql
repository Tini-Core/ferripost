-- SQLite gave the id of a deleted mail to the next new one, as long as it was
-- the highest. Whoever still held the old id, such as an archived mail that can
-- be taken back for some seconds, then meant a mail nobody chose. AUTOINCREMENT
-- never gives an id out twice, and only a new table can get it.
DROP TRIGGER folders_remove_messages_first;

CREATE TABLE messages_new (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  folder_id INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
  uid INTEGER NOT NULL,
  gm_msgid TEXT,                        -- Gmail X-GM-MSGID (dedupe)
  gm_thrid TEXT,                        -- Gmail X-GM-THRID (authoritative threading)
  message_id TEXT,
  in_reply_to TEXT,
  refs TEXT,                            -- References header, whitespace-separated
  thread_key TEXT NOT NULL,
  subject TEXT,
  from_addr TEXT,
  from_name TEXT,
  to_json TEXT,
  cc_json TEXT,
  reply_to TEXT,
  date INTEGER,
  internal_date INTEGER,
  size INTEGER,
  seen INTEGER NOT NULL DEFAULT 0,
  flagged INTEGER NOT NULL DEFAULT 0,
  answered INTEGER NOT NULL DEFAULT 0,
  draft INTEGER NOT NULL DEFAULT 0,
  has_attachments INTEGER NOT NULL DEFAULT 0,
  snippet TEXT,
  body_state TEXT NOT NULL DEFAULT 'none' CHECK (body_state IN ('none', 'full')),
  list_unsubscribe INTEGER NOT NULL DEFAULT 0,
  list_unsubscribe_url TEXT,
  list_unsubscribe_post INTEGER NOT NULL DEFAULT 0,
  body_attempts INTEGER NOT NULL DEFAULT 0,
  UNIQUE (folder_id, uid)
);
INSERT INTO messages_new (
    id, account_id, folder_id, uid, gm_msgid, gm_thrid, message_id, in_reply_to, refs, thread_key,
    subject, from_addr, from_name, to_json, cc_json, reply_to, date, internal_date, size, seen,
    flagged, answered, draft, has_attachments, snippet, body_state, list_unsubscribe,
    list_unsubscribe_url, list_unsubscribe_post, body_attempts)
  SELECT
    id, account_id, folder_id, uid, gm_msgid, gm_thrid, message_id, in_reply_to, refs, thread_key,
    subject, from_addr, from_name, to_json, cc_json, reply_to, date, internal_date, size, seen,
    flagged, answered, draft, has_attachments, snippet, body_state, list_unsubscribe,
    list_unsubscribe_url, list_unsubscribe_post, body_attempts
  FROM messages;
DROP TABLE messages;
ALTER TABLE messages_new RENAME TO messages;
-- A task can still name a mail that is gone. Its id stays taken as well.
INSERT INTO sqlite_sequence (name, seq)
  SELECT 'messages', 0 WHERE NOT EXISTS (SELECT 1 FROM sqlite_sequence WHERE name = 'messages');
UPDATE sqlite_sequence
  SET seq = max(seq, coalesce((SELECT max(source_id) FROM tasks WHERE source_kind = 'mail'), 0))
  WHERE name = 'messages';

-- The indexes and triggers went with the old table. They are as they were.
CREATE INDEX idx_msg_thread ON messages(thread_key, date);
CREATE INDEX idx_msg_inbox ON messages(account_id, folder_id, date DESC);
CREATE INDEX idx_msg_msgid ON messages(message_id);
CREATE INDEX idx_msg_gm_msgid ON messages(gm_msgid);
CREATE INDEX idx_msg_from_addr_lower ON messages(lower(from_addr), from_name);
CREATE INDEX idx_msg_account_msgid ON messages(account_id, message_id);
CREATE INDEX idx_msg_folder_date ON messages(folder_id, coalesce(date, internal_date));
CREATE INDEX idx_msg_folder_thread ON messages(folder_id, thread_key, seen);
CREATE INDEX idx_msg_folder_effdate_thread
  ON messages(folder_id, coalesce(date, internal_date, 0) DESC, thread_key DESC);
CREATE INDEX idx_msg_body_pending
  ON messages(folder_id, coalesce(date, internal_date))
  WHERE body_state = 'none';

CREATE TRIGGER contact_stats_received AFTER INSERT ON messages
WHEN NEW.from_addr IS NOT NULL
  AND (SELECT special_use FROM folders WHERE id = NEW.folder_id) = '\Inbox'
BEGIN
  INSERT INTO contact_stats (account_id, addr, sent_count, received_count, last_interaction, display_name)
  VALUES (NEW.account_id, lower(NEW.from_addr), 0, 1, coalesce(NEW.date, 0), NEW.from_name)
  ON CONFLICT(account_id, addr) DO UPDATE SET
    received_count = received_count + 1,
    display_name = CASE
      WHEN excluded.display_name IS NOT NULL
       AND (display_name IS NULL OR excluded.last_interaction >= coalesce(last_interaction, 0))
      THEN excluded.display_name ELSE display_name END,
    last_interaction = max(coalesce(last_interaction, 0), excluded.last_interaction);
END;

CREATE TRIGGER contact_stats_sent AFTER INSERT ON messages
WHEN json_valid(NEW.to_json)
  AND (SELECT special_use FROM folders WHERE id = NEW.folder_id) = '\Sent'
BEGIN
  INSERT INTO contact_stats (account_id, addr, sent_count, received_count, last_interaction, display_name)
  SELECT NEW.account_id, lower(json_extract(value, '$.address')), 1, 0, coalesce(NEW.date, 0),
         json_extract(value, '$.name')
  FROM json_each(NEW.to_json)
  WHERE json_extract(value, '$.address') IS NOT NULL
  ON CONFLICT(account_id, addr) DO UPDATE SET
    sent_count = sent_count + 1,
    display_name = coalesce(display_name, excluded.display_name),
    last_interaction = max(coalesce(last_interaction, 0), excluded.last_interaction);
END;

CREATE TRIGGER contact_stats_received_removed AFTER DELETE ON messages
WHEN OLD.from_addr IS NOT NULL
  AND (SELECT special_use FROM folders WHERE id = OLD.folder_id) = '\Inbox'
BEGIN
  UPDATE contact_stats SET received_count = max(received_count - 1, 0)
  WHERE account_id = OLD.account_id AND addr = lower(OLD.from_addr);
  DELETE FROM contact_stats
  WHERE account_id = OLD.account_id AND addr = lower(OLD.from_addr)
    AND received_count = 0 AND sent_count = 0;
END;

CREATE TRIGGER contact_stats_sent_removed AFTER DELETE ON messages
WHEN json_valid(OLD.to_json)
  AND (SELECT special_use FROM folders WHERE id = OLD.folder_id) = '\Sent'
BEGIN
  UPDATE contact_stats SET sent_count = max(sent_count - 1, 0)
  WHERE account_id = OLD.account_id
    AND addr IN (SELECT lower(json_extract(value, '$.address')) FROM json_each(OLD.to_json));
  DELETE FROM contact_stats
  WHERE account_id = OLD.account_id AND received_count = 0 AND sent_count = 0
    AND addr IN (SELECT lower(json_extract(value, '$.address')) FROM json_each(OLD.to_json));
END;

-- A cascade would delete the messages after their folder row is gone, when
-- the triggers above can no longer tell which mailbox they were in.
CREATE TRIGGER folders_remove_messages_first BEFORE DELETE ON folders
BEGIN
  DELETE FROM messages WHERE folder_id = OLD.id;
END;

-- When the user last moved mail there: such a folder is read like the archive,
-- and the picker offers it first.
ALTER TABLE folders ADD COLUMN filed_at INTEGER;
-- The server no longer lists the folder.
ALTER TABLE folders ADD COLUMN gone INTEGER NOT NULL DEFAULT 0;
