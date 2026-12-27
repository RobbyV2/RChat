CREATE TABLE IF NOT EXISTS profile_posts(
  id {ID},
  author TEXT NOT NULL REFERENCES users(username) ON DELETE CASCADE ON UPDATE CASCADE,
  author_uid {INT} NOT NULL,
  body TEXT,
  body_sealed {BYTES},
  audience TEXT NOT NULL CHECK(audience IN ('profile','private','public')),
  created_at {INT} NOT NULL,
  edited_at {INT}
);
CREATE INDEX IF NOT EXISTS idx_profile_posts_author ON profile_posts(author_uid,id DESC);
CREATE INDEX IF NOT EXISTS idx_profile_posts_account ON profile_posts(author);
CREATE TABLE IF NOT EXISTS profile_follows(
  follower TEXT NOT NULL REFERENCES users(username) ON DELETE CASCADE ON UPDATE CASCADE,
  follower_uid {INT} NOT NULL,
  author TEXT NOT NULL REFERENCES users(username) ON DELETE CASCADE ON UPDATE CASCADE,
  author_uid {INT} NOT NULL,
  PRIMARY KEY(follower_uid,author_uid),
  CHECK(follower_uid <> author_uid)
);
CREATE INDEX IF NOT EXISTS idx_profile_follows_follower ON profile_follows(follower);
CREATE INDEX IF NOT EXISTS idx_profile_follows_author ON profile_follows(author);
