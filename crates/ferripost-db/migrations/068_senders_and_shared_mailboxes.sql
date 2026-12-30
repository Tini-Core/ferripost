-- Addresses that an account may write from besides its own, such as an alias.
CREATE TABLE sender_addresses (
  id INTEGER PRIMARY KEY,
  account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  email TEXT NOT NULL,
  -- The name beside the address. Without one the name of the account is used.
  name TEXT,
  UNIQUE (account_id, email)
);

-- A shared mailbox is an account of its own that signs in with another one.
-- The app removes it together with that account, see `delete_account_tx`.
ALTER TABLE accounts ADD COLUMN login_account_id INTEGER REFERENCES accounts(id) ON DELETE CASCADE;
-- Its folder on the server, and what separates the folders below it.
ALTER TABLE accounts ADD COLUMN shared_root TEXT;
ALTER TABLE accounts ADD COLUMN shared_delimiter TEXT;

-- Every address the user writes from, in lower case.
CREATE VIEW own_addresses (account_id, email) AS
  SELECT id, lower(email) FROM accounts
  UNION
  SELECT account_id, lower(email) FROM sender_addresses;
