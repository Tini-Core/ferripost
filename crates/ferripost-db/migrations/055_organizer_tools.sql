-- Organizer tools.
-- When the guest was last sent the invitation again as a reminder; cleared by
-- any later scheduling mail to that guest.
ALTER TABLE cal_itip_delivery ADD COLUMN reminded_at INTEGER;
-- The time the user proposed to the organizer for this invitation (COUNTER),
-- JSON: { allDay, startUtc, endUtc, startDay, endDay, at }.
ALTER TABLE cal_invite_state ADD COLUMN proposal TEXT;
