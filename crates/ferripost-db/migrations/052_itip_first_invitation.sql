-- Queued invitation mail: tell a guest's first invitation apart from an update,
-- and keep the personal message of that invitation. A guest whose first
-- invitation has not gone out yet gets the current invitation after a further
-- edit (not an "update"), and no cancellation when they are removed again.
-- Rows queued before this migration count as updates (first_invite = 0).
ALTER TABLE cal_itip_queue ADD COLUMN first_invite INTEGER NOT NULL DEFAULT 0;
ALTER TABLE cal_itip_queue ADD COLUMN message TEXT;
