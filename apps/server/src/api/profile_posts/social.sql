CREATE TABLE IF NOT EXISTS profile_post_publications(
  post_id {INT} PRIMARY KEY REFERENCES profile_posts(id) ON DELETE CASCADE,
  recommend {INT} NOT NULL DEFAULT 0,
  activitypub {INT} NOT NULL DEFAULT 0,
  native_export {INT} NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_profile_post_recommend
  ON profile_post_publications(recommend, post_id DESC);
CREATE INDEX IF NOT EXISTS idx_profile_post_public ON profile_posts(audience, id DESC);
