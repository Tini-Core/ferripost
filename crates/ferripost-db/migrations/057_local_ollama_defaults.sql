-- Local-first AI defaults: seed a local Ollama profile ahead of OpenRouter
-- and default sorting/writing to Ollama and dictation to on-device Apple
-- speech when no model has been explicitly configured yet.
INSERT OR IGNORE INTO ai_profiles (id, name, base_url, api_style, is_local, preset, sort_order, created_at)
VALUES ('ollama', 'Ollama', 'http://127.0.0.1:11434/v1', 'chat', 1, 'custom', -1,
        CAST(strftime('%s', 'now') AS INTEGER) * 1000);

UPDATE settings
SET value = 'ollama'
WHERE key = 'ai.triageProfile'
  AND value = 'openrouter'
  AND COALESCE((SELECT value FROM settings WHERE key = 'ai.triageModel'), '') = '';

UPDATE settings
SET value = 'ollama'
WHERE key = 'ai.draftProfile'
  AND value = 'openrouter'
  AND COALESCE((SELECT value FROM settings WHERE key = 'ai.draftModel'), '') = '';

UPDATE settings
SET value = 'apple'
WHERE key = 'ai.sttProfile'
  AND value = 'openrouter'
  AND COALESCE((SELECT value FROM settings WHERE key = 'ai.sttModel'), '') = '';

INSERT OR IGNORE INTO settings (key, value) VALUES
  ('ai.triageProfile', 'ollama'),
  ('ai.draftProfile', 'ollama'),
  ('ai.sttProfile', 'apple');
