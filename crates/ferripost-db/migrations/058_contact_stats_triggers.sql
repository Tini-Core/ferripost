-- Contacts count who writes to the inbox and who sent mail goes to. Triggers
-- keep the counts right on every path: sync, moves, expunges and folder
-- resets. `special_use` never changes for a folder that already holds mail.
DELETE FROM contact_stats;

INSERT INTO contact_stats (account_id, addr, sent_count, received_count, last_interaction)
  SELECT m.account_id, lower(json_extract(je.value, '$.address')), count(*), 0, max(coalesce(m.date, 0))
  FROM folders f
  CROSS JOIN messages m ON m.folder_id = f.id, json_each(m.to_json) AS je
  WHERE f.special_use = '\Sent' AND json_valid(m.to_json)
    AND json_extract(je.value, '$.address') IS NOT NULL
  GROUP BY m.account_id, lower(json_extract(je.value, '$.address'));

INSERT INTO contact_stats (account_id, addr, sent_count, received_count, last_interaction)
  SELECT m.account_id, lower(m.from_addr), 0, count(*), max(coalesce(m.date, 0))
  FROM folders f
  CROSS JOIN messages m ON m.folder_id = f.id
  WHERE f.special_use = '\Inbox' AND m.from_addr IS NOT NULL
  GROUP BY m.account_id, lower(m.from_addr)
  ON CONFLICT(account_id, addr) DO UPDATE SET
    received_count = excluded.received_count,
    last_interaction = max(coalesce(contact_stats.last_interaction, 0), excluded.last_interaction);

UPDATE contact_stats SET display_name = (
  SELECT m.from_name FROM messages m
  WHERE lower(m.from_addr) = +contact_stats.addr AND m.from_name IS NOT NULL
  GROUP BY m.from_name
  ORDER BY count(*) DESC, max(coalesce(m.date, m.internal_date, 0)) DESC, m.from_name
  LIMIT 1
);

CREATE TRIGGER IF NOT EXISTS contact_stats_received AFTER INSERT ON messages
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

CREATE TRIGGER IF NOT EXISTS contact_stats_sent AFTER INSERT ON messages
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

CREATE TRIGGER IF NOT EXISTS contact_stats_received_removed AFTER DELETE ON messages
WHEN OLD.from_addr IS NOT NULL
  AND (SELECT special_use FROM folders WHERE id = OLD.folder_id) = '\Inbox'
BEGIN
  UPDATE contact_stats SET received_count = max(received_count - 1, 0)
  WHERE account_id = OLD.account_id AND addr = lower(OLD.from_addr);
  DELETE FROM contact_stats
  WHERE account_id = OLD.account_id AND addr = lower(OLD.from_addr)
    AND received_count = 0 AND sent_count = 0;
END;

CREATE TRIGGER IF NOT EXISTS contact_stats_sent_removed AFTER DELETE ON messages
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
CREATE TRIGGER IF NOT EXISTS folders_remove_messages_first BEFORE DELETE ON folders
BEGIN
  DELETE FROM messages WHERE folder_id = OLD.id;
END;
