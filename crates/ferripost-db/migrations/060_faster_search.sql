-- Whole words with their beginnings. Most searches need nothing else, and a
-- word is one entry here instead of many three-letter pieces.
CREATE VIRTUAL TABLE message_words USING fts5(
  subject, sender, recipients, body,
  content = '', contentless_delete = 1,
  tokenize = "unicode61 remove_diacritics 2",
  prefix = '2 3'
);
INSERT INTO message_words (rowid, subject, sender, recipients, body)
  SELECT rowid, subject, sender, recipients, body FROM messages_fts;

-- The index for parts of words no longer keeps a second copy of every mail.
CREATE VIRTUAL TABLE message_parts USING fts5(
  subject, sender, recipients, body,
  content = '', contentless_delete = 1,
  tokenize = "trigram case_sensitive 0 remove_diacritics 1"
);
INSERT INTO message_parts (rowid, subject, sender, recipients, body)
  SELECT rowid, subject, sender, recipients, body FROM messages_fts;
DROP TABLE messages_fts;
ALTER TABLE message_parts RENAME TO messages_fts;

-- One byte instead of four for each number of a vector, in a plain table: the
-- search reads only the few that it needs. `seq` grows with every change, so a
-- search learns what is new without reading the rest. The vectors come from the
-- mail, so the indexer makes them again.
CREATE TABLE message_vectors (
  seq INTEGER PRIMARY KEY AUTOINCREMENT,
  message_id INTEGER NOT NULL UNIQUE REFERENCES messages(id) ON DELETE CASCADE,
  vector BLOB NOT NULL
);
DROP TABLE message_vecs;
UPDATE message_embedding_state SET embedded_hash = NULL, embedding_model = NULL, indexed_at = NULL;

-- Jobs that the user asked for ("Scan for tasks").
ALTER TABLE ai_jobs ADD COLUMN requested INTEGER NOT NULL DEFAULT 0;
CREATE INDEX idx_ai_jobs_requested ON ai_jobs(status) WHERE requested = 1;
