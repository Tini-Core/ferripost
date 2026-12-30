-- Deleting mail used to rewrite large pieces of the search index as soon as a
-- tenth of a piece was gone. That took most of the time of a large delete, and
-- nothing else could be stored meanwhile. The search skips deleted entries, and
-- new mail still merges the pieces and drops them.
INSERT INTO message_words (message_words, rank) VALUES ('deletemerge', 0);
INSERT INTO messages_fts (messages_fts, rank) VALUES ('deletemerge', 0);
INSERT INTO attachment_words (attachment_words, rank) VALUES ('deletemerge', 0);
