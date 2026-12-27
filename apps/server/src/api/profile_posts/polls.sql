CREATE TABLE IF NOT EXISTS profile_post_polls(
  post_id {INT} PRIMARY KEY REFERENCES profile_posts(id) ON DELETE CASCADE,
  expires_at {INT} NOT NULL,
  closed_at {INT},
  CHECK(closed_at IS NULL OR closed_at <= expires_at)
);
CREATE INDEX IF NOT EXISTS idx_profile_post_polls_end
  ON profile_post_polls((COALESCE(closed_at,expires_at)),post_id);
CREATE TABLE IF NOT EXISTS profile_post_votes(
  post_id {INT} NOT NULL REFERENCES profile_post_polls(post_id) ON DELETE CASCADE,
  voter TEXT NOT NULL REFERENCES users(username) ON DELETE CASCADE ON UPDATE CASCADE,
  voter_uid {INT} NOT NULL,
  choice {INT} NOT NULL CHECK(choice >= 0 AND choice < 20),
  first_choice {INT} NOT NULL CHECK(first_choice IN (0,1)),
  PRIMARY KEY(post_id,voter_uid,choice)
);
CREATE INDEX IF NOT EXISTS idx_profile_post_votes_account ON profile_post_votes(voter);
CREATE INDEX IF NOT EXISTS idx_profile_post_votes_voter ON profile_post_votes(voter_uid,post_id);
