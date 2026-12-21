-- Ferris conversations: Q&A histories of Ferris view survive restarts.
-- messages_json holds the complete history as a JSON array
-- [{role, content, at?, sources?}] — Ferris remembers instead of forgetting.
CREATE TABLE ferris_conversations (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  title TEXT NOT NULL,
  messages_json TEXT NOT NULL DEFAULT '[]',
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE INDEX idx_ferris_conversations_updated ON ferris_conversations (updated_at DESC);
