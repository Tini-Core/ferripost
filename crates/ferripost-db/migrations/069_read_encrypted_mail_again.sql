-- Mail in the newer format of GnuPG 2.4 could not be decrypted. It counts as
-- read, so it would stay closed although it can be opened now.
UPDATE messages SET body_state = 'none', body_attempts = 0
  WHERE id IN (SELECT message_id FROM message_security
               WHERE decryption = 'failed' AND format IN ('pgp-mime', 'inline'));
