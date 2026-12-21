-- Designed invitation mail: the queue keeps the HTML part next to the text.
ALTER TABLE cal_itip_queue ADD COLUMN html TEXT;
-- Who sends invitations for this calendar account: 'server' or 'ferripost'.
-- NULL = not chosen: the server, where it offers scheduling (auto_schedule).
ALTER TABLE cal_accounts ADD COLUMN itip_sender TEXT;
