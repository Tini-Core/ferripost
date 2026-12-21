-- S/MIME (RFC 8551): other people's certificates, learned from signed email
-- whose signature checked out (trusted chain, address matches From). Used to
-- encrypt to them. One row per (address, certificate).
CREATE TABLE IF NOT EXISTS smime_peer_certs (
  address      TEXT NOT NULL,
  fingerprint  TEXT NOT NULL,
  cert_der     BLOB NOT NULL,
  not_after    INTEGER NOT NULL,
  first_seen   INTEGER NOT NULL,
  last_seen    INTEGER NOT NULL,
  PRIMARY KEY (address, fingerprint)
);
