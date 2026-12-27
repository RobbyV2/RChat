CREATE TABLE IF NOT EXISTS post_revision_seals(
  revision_id {INT} PRIMARY KEY REFERENCES post_revisions(id) ON DELETE CASCADE,
  sealed {BYTES} NOT NULL);
CREATE TABLE IF NOT EXISTS post_wiki_heads(
  message_id {INT} PRIMARY KEY REFERENCES forum_posts(message_id) ON DELETE CASCADE,
  editor TEXT, created_at {INT} NOT NULL);
