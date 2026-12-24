-- The speech model on this device writes down dictations. 'apple' was the
-- default before, chosen by migration 057 and the first-time setup; a provider
-- that the user chose stays.
UPDATE settings SET value = 'local' WHERE key = 'ai.sttProfile' AND value = 'apple';
INSERT OR IGNORE INTO settings (key, value) VALUES ('ai.sttProfile', 'local');
