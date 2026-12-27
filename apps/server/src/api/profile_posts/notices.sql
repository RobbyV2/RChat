CREATE TABLE IF NOT EXISTS profile_post_notices(
  id {ID},
  recipient TEXT NOT NULL REFERENCES users(username) ON DELETE CASCADE ON UPDATE CASCADE,
  recipient_uid {INT} NOT NULL,
  actor TEXT NOT NULL REFERENCES users(username) ON DELETE CASCADE ON UPDATE CASCADE,
  actor_uid {INT} NOT NULL,
  kind TEXT NOT NULL CHECK(kind IN ('reply','favourite','boost','mention','follow','poll_closed')),
  post_id {INT} REFERENCES profile_posts(id) ON DELETE CASCADE,
  created_at {INT} NOT NULL,
  read_at {INT},
  CHECK((kind = 'follow') = (post_id IS NULL)),
  CHECK(kind = 'poll_closed' OR recipient_uid <> actor_uid),
  UNIQUE(recipient_uid, actor_uid, kind, post_id)
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_profile_post_notices_follow
  ON profile_post_notices(recipient_uid, actor_uid) WHERE kind = 'follow';
CREATE INDEX IF NOT EXISTS idx_profile_post_notices_page ON profile_post_notices(recipient_uid, id DESC);
CREATE INDEX IF NOT EXISTS idx_profile_post_notices_recipient ON profile_post_notices(recipient);
CREATE INDEX IF NOT EXISTS idx_profile_post_notices_actor ON profile_post_notices(actor);
CREATE INDEX IF NOT EXISTS idx_profile_post_notices_post ON profile_post_notices(post_id);
