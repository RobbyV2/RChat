CREATE TABLE IF NOT EXISTS profile_remote_authors(
  author TEXT PRIMARY KEY REFERENCES users(username) ON DELETE CASCADE ON UPDATE CASCADE,
  author_uid {INT} NOT NULL UNIQUE,
  account TEXT NOT NULL UNIQUE
);
CREATE TABLE IF NOT EXISTS profile_remote_follows(
  follower TEXT NOT NULL REFERENCES users(username) ON DELETE CASCADE ON UPDATE CASCADE,
  follower_uid {INT} NOT NULL,
  host TEXT NOT NULL,
  username TEXT NOT NULL,
  instance_id TEXT NOT NULL,
  account TEXT NOT NULL,
  PRIMARY KEY(follower_uid,host,username)
);
CREATE INDEX IF NOT EXISTS idx_profile_remote_follows_follower ON profile_remote_follows(follower);
