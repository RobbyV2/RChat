CREATE TABLE IF NOT EXISTS profile_tag_follows(
  follower TEXT NOT NULL REFERENCES users(username) ON DELETE CASCADE ON UPDATE CASCADE,
  follower_uid {INT} NOT NULL,
  tag TEXT NOT NULL,
  PRIMARY KEY(follower_uid,tag)
);
CREATE INDEX IF NOT EXISTS idx_profile_tag_follows_follower ON profile_tag_follows(follower);
