-- Queued update mail: the event as its recipients last knew it, which
-- occurrence the update is about, and whether it asks for a new answer.
-- A further edit before sending renews the mail from these, so it always
-- carries the event as it is on the server and names every change since the
-- guests last heard. Rows queued before this migration are sent as they are.
ALTER TABLE cal_itip_queue ADD COLUMN base_ics TEXT;
ALTER TABLE cal_itip_queue ADD COLUMN scope_rid TEXT;
ALTER TABLE cal_itip_queue ADD COLUMN needs_answer INTEGER NOT NULL DEFAULT 0;
