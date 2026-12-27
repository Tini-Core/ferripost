-- Scanned pages can be read now. Mails with a PDF file that had no text get
-- another look.
INSERT OR IGNORE INTO attachment_queue (message_id)
  SELECT DISTINCT a.message_id FROM attachments a
  JOIN messages m ON m.id = a.message_id
  WHERE m.body_state = 'full'
    AND (lower(a.mime_type) IN ('application/pdf', 'application/x-pdf')
         OR lower(a.filename) LIKE '%.pdf')
    AND a.id NOT IN (SELECT attachment_id FROM attachment_texts);
