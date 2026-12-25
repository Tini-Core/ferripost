-- What stands in attached files, so that the search finds an invoice by its
-- text. Files are read on this computer and are not kept.
CREATE TABLE attachment_texts (
  attachment_id INTEGER PRIMARY KEY REFERENCES attachments(id) ON DELETE CASCADE,
  text TEXT NOT NULL
);

-- Mails with files that nobody has read yet.
CREATE TABLE attachment_queue (
  message_id INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
  -- How often the mail could not be fetched.
  attempts INTEGER NOT NULL DEFAULT 0
);
INSERT INTO attachment_queue (message_id)
  SELECT DISTINCT a.message_id FROM attachments a
  JOIN messages m ON m.id = a.message_id
  WHERE m.body_state = 'full' AND coalesce(a.mime_type, '') NOT LIKE 'image/%';

-- Whole words of a mail together with those of its files, so that a search can
-- name the sender and a word from the invoice. Only mails with a text in
-- attachment_texts are in here.
CREATE VIRTUAL TABLE attachment_words USING fts5(
  subject, sender, recipients, body, files,
  content = '', contentless_delete = 1,
  tokenize = "unicode61 remove_diacritics 2",
  prefix = '2 3'
);
