-- Expiry of own OpenPGP keys (ms epoch, NULL = never expires). Separate from
-- 042 because test builds already ran it. Values are filled in by
-- the OpenPGP keystore.
ALTER TABLE pgp_own_keys ADD COLUMN expires_at INTEGER;
