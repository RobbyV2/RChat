CREATE TABLE IF NOT EXISTS profile_post_reactions(
  id {ID},
  post_id {INT} NOT NULL REFERENCES profile_posts(id) ON DELETE CASCADE,
  actor TEXT NOT NULL REFERENCES users(username) ON DELETE CASCADE ON UPDATE CASCADE,
  actor_uid {INT} NOT NULL,
  kind TEXT NOT NULL CHECK(kind IN ('favourite','boost','bookmark')),
  created_at {INT} NOT NULL,
  UNIQUE(post_id,kind,actor_uid)
);
CREATE INDEX IF NOT EXISTS idx_profile_reactions_actor ON profile_post_reactions(actor);
CREATE INDEX IF NOT EXISTS idx_profile_reactions_saved ON profile_post_reactions(actor_uid,kind,id DESC);
