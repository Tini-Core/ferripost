-- Covering date-ordered index per folder for bounded top-K thread-list queries.
-- Deliberately omits hot flag (seen/flagged/answered) and body (body_state/snippet/has_attachments)
-- columns so sync flag passes and storeBody incur zero writes to this index.
CREATE INDEX IF NOT EXISTS idx_msg_folder_effdate_thread
  ON messages(folder_id, coalesce(date, internal_date, 0) DESC, thread_key DESC);
