-- Tables that the code created on first use until now. A database that already
-- has them keeps them with their rows. The safety copy is built from the
-- migrations, so before this one it left them out, private keys included.

-- Which mails name which other mail, to join threads when a parent arrives late.
CREATE TABLE IF NOT EXISTS message_references (
  account_id INTEGER NOT NULL,
  ref_id     TEXT NOT NULL,
  message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
  PRIMARY KEY (account_id, ref_id, message_id)
);
CREATE INDEX IF NOT EXISTS idx_message_references_lookup
  ON message_references(account_id, ref_id);
CREATE INDEX IF NOT EXISTS idx_message_references_msg
  ON message_references(message_id);
-- Accounts whose older mails are in message_references.
CREATE TABLE IF NOT EXISTS message_references_state (
  account_id    INTEGER PRIMARY KEY,
  backfilled_at INTEGER NOT NULL
);

-- What the user and the AI added to mails of a folder that the server
-- numbered anew, until the mails are back.
CREATE TABLE IF NOT EXISTS uidvalidity_relink_staging (
  id                INTEGER PRIMARY KEY,
  account_id        INTEGER NOT NULL,
  folder_id         INTEGER NOT NULL,
  message_id_header TEXT,
  gm_msgid          TEXT,
  content_hash      TEXT,
  kind TEXT NOT NULL CHECK (kind IN ('ai_annotation', 'followup', 'message_security', 'task')),
  task_id           INTEGER,
  row_json          TEXT NOT NULL,
  created_at        INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_uidvalidity_staging_account
  ON uidvalidity_relink_staging(account_id, kind);

-- Certificates of mail servers that the user trusts (trust on first use).
CREATE TABLE IF NOT EXISTS tofu_pins (
  account_id  INTEGER NOT NULL,
  host        TEXT NOT NULL,
  port        INTEGER NOT NULL,
  fingerprint BLOB NOT NULL,
  created_at  INTEGER NOT NULL,
  PRIMARY KEY (account_id, host, port)
);

-- OpenPGP keys. Own private keys are sealed with a key in the vault, whose
-- label ends in seal_version.
CREATE TABLE IF NOT EXISTS pgp_keys_store_own (
  fingerprint     TEXT PRIMARY KEY,
  account_id      INTEGER,
  user_ids_json   TEXT NOT NULL,
  created_at_ms   INTEGER NOT NULL,
  backed_up_at_ms INTEGER,
  expires_at_ms   INTEGER,
  armored_public  TEXT NOT NULL,
  origin          TEXT NOT NULL,
  sealed_private  BLOB NOT NULL,
  seal_version    INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS pgp_keys_store_peers (
  address               TEXT NOT NULL,
  fingerprint           TEXT NOT NULL,
  armored_public        TEXT NOT NULL,
  source                TEXT NOT NULL,
  prefer_encrypt_mutual INTEGER NOT NULL,
  first_seen_ms         INTEGER NOT NULL,
  last_seen_ms          INTEGER NOT NULL,
  verified              INTEGER NOT NULL,
  PRIMARY KEY (address, fingerprint)
);

-- S/MIME certificates, own ones with their sealed private key.
CREATE TABLE IF NOT EXISTS smime_certs_store_own (
  fingerprint    TEXT PRIMARY KEY,
  account_id     INTEGER,
  addresses_json TEXT NOT NULL,
  subject        TEXT NOT NULL,
  issuer         TEXT NOT NULL,
  not_after_ms   INTEGER NOT NULL,
  cert_der       BLOB NOT NULL,
  chain_der_json TEXT NOT NULL,
  sealed_key     BLOB NOT NULL,
  seal_version   INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS smime_certs_store_peers (
  address       TEXT NOT NULL,
  fingerprint   TEXT NOT NULL,
  cert_der      BLOB NOT NULL,
  not_after_ms  INTEGER NOT NULL,
  first_seen_ms INTEGER NOT NULL,
  last_seen_ms  INTEGER NOT NULL,
  PRIMARY KEY (address, fingerprint)
);

-- The last seal_version given out for each own key. It outlives the key.
CREATE TABLE IF NOT EXISTS vault_seal_generations (
  namespace   TEXT NOT NULL,
  fingerprint TEXT NOT NULL,
  generation  INTEGER NOT NULL,
  PRIMARY KEY (namespace, fingerprint)
);
-- Labels whose secret the vault did not delete yet.
CREATE TABLE IF NOT EXISTS vault_pending_deletes (
  label      TEXT PRIMARY KEY,
  created_at INTEGER NOT NULL
);

-- New events that the calendar server refused. They stay on this device.
CREATE TABLE IF NOT EXISTS cal_failed_creates (
  object_id INTEGER PRIMARY KEY REFERENCES cal_objects(id) ON DELETE CASCADE,
  reason    TEXT NOT NULL,
  failed_at INTEGER NOT NULL
);
