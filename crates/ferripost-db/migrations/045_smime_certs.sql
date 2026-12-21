-- S/MIME (RFC 8551): own certificates imported from a .p12/.pfx file. The
-- private key (PKCS#8) is additionally sealed with AES-256-GCM under a random
-- key in the keychain vault, like the PGP keys: a copied database alone does
-- not open it.
CREATE TABLE IF NOT EXISTS smime_own_certs (
  fingerprint     TEXT PRIMARY KEY,
  account_id      INTEGER REFERENCES accounts(id) ON DELETE SET NULL,
  cert_der        BLOB NOT NULL,
  chain_der_json  TEXT NOT NULL DEFAULT '[]',
  addresses_json  TEXT NOT NULL,
  subject         TEXT NOT NULL,
  issuer          TEXT NOT NULL,
  not_after       INTEGER NOT NULL,
  sealed_key      BLOB NOT NULL,
  created_at      INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_smime_own_certs_account ON smime_own_certs(account_id);
