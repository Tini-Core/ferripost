-- Where an own key came from: 'generated' (by Ferripost) | 'imported' | 'unknown'
-- (stored before this column). Only keys Ferripost generated get the post-quantum
-- subkey automatically — an imported key may also live in GnuPG elsewhere,
-- which cannot use that subkey, so there the user decides.
ALTER TABLE pgp_own_keys ADD COLUMN origin TEXT NOT NULL DEFAULT 'unknown';
