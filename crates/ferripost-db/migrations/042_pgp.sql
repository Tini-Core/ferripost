-- OpenPGP (Phase 1: reading). Own key pairs, other people's public keys and
-- the security state of each message. The DB itself is SQLCipher-encrypted;
-- private keys are additionally passphrase-protected (passphrase in the
-- keychain vault).

CREATE TABLE IF NOT EXISTS pgp_own_keys (
  fingerprint   TEXT PRIMARY KEY,
  account_id    INTEGER REFERENCES accounts(id) ON DELETE SET NULL,
  user_ids_json TEXT NOT NULL,
  armored_private TEXT NOT NULL,
  armored_public  TEXT NOT NULL,
  created_at    INTEGER NOT NULL,
  backed_up_at  INTEGER
);
CREATE INDEX IF NOT EXISTS idx_pgp_own_keys_account ON pgp_own_keys(account_id);

-- One row per (address, key). source: autocrypt | manual | wkd | keyserver | carddav
CREATE TABLE IF NOT EXISTS pgp_peer_keys (
  address        TEXT NOT NULL,
  fingerprint    TEXT NOT NULL,
  armored_public TEXT NOT NULL,
  source         TEXT NOT NULL,
  prefer_encrypt TEXT NOT NULL DEFAULT 'nopreference',
  first_seen     INTEGER NOT NULL,
  last_seen      INTEGER NOT NULL,
  verified       INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (address, fingerprint)
);
CREATE INDEX IF NOT EXISTS idx_pgp_peer_keys_fpr ON pgp_peer_keys(fingerprint);

CREATE TABLE IF NOT EXISTS message_security (
  message_id   INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
  -- none | pgp-mime | inline
  format       TEXT NOT NULL,
  encrypted    INTEGER NOT NULL DEFAULT 0,
  -- none | ok | failed
  decryption   TEXT NOT NULL DEFAULT 'none',
  -- none | valid | invalid | unknown_key | mismatch
  signature    TEXT NOT NULL DEFAULT 'none',
  signer_fingerprint TEXT,
  signer_address     TEXT,
  checked_at   INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_message_security_failed
  ON message_security(decryption) WHERE decryption = 'failed';
