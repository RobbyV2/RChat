CREATE TABLE IF NOT EXISTS profile_post_mutes(
  viewer TEXT NOT NULL REFERENCES users(username) ON DELETE CASCADE ON UPDATE CASCADE,
  viewer_uid {INT} NOT NULL,
  author TEXT NOT NULL REFERENCES users(username) ON DELETE CASCADE ON UPDATE CASCADE,
  author_uid {INT} NOT NULL,
  PRIMARY KEY(viewer_uid,author_uid),
  CHECK(viewer_uid<>author_uid)
);
CREATE INDEX IF NOT EXISTS idx_profile_post_mutes_viewer ON profile_post_mutes(viewer);
CREATE INDEX IF NOT EXISTS idx_profile_post_mutes_author ON profile_post_mutes(author);
