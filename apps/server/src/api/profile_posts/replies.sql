CREATE TABLE IF NOT EXISTS profile_post_replies(
  post_id {INT} PRIMARY KEY REFERENCES profile_posts(id) ON DELETE CASCADE,
  parent_id {INT} REFERENCES profile_posts(id) ON DELETE SET NULL,
  CHECK(parent_id < post_id)
);
CREATE INDEX IF NOT EXISTS idx_profile_post_replies_parent
  ON profile_post_replies(parent_id,post_id DESC);
