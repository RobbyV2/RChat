-- A local publication references the current version and the specific Follow
-- that authorized this recipient. No copy of the post or its media is queued.
CREATE TABLE IF NOT EXISTS ap_deliveries(
  id {ID},
  local_uid {INT} NOT NULL,
  username TEXT NOT NULL REFERENCES users(username) ON DELETE CASCADE ON UPDATE CASCADE,
  remote TEXT NOT NULL REFERENCES ap_actors(id) ON DELETE CASCADE,
  host TEXT NOT NULL,
  activity TEXT NOT NULL,
  kind TEXT NOT NULL CHECK(kind IN ('Create','Update','Delete','Accept','Follow','Like','Announce','Undo')),
  post {INT},
  follow_id TEXT,
  target TEXT REFERENCES ap_posts(id) ON DELETE CASCADE,
  reply TEXT,
  payload {BYTES},
  attempts {INT} NOT NULL DEFAULT 0,
  next_at {INT} NOT NULL,
  lease_until {INT} NOT NULL DEFAULT 0,
  leased_by TEXT,
  expires_at {INT} NOT NULL,
  CHECK((post IS NOT NULL AND follow_id IS NOT NULL AND payload IS NULL
          AND kind IN ('Create','Update','Delete'))
     OR (post IS NULL AND follow_id IS NULL AND payload IS NOT NULL
          AND kind <> 'Update')),
  UNIQUE(local_uid,remote,activity)
);
CREATE INDEX IF NOT EXISTS idx_ap_deliveries_due ON ap_deliveries(next_at,id);
CREATE INDEX IF NOT EXISTS idx_ap_deliveries_host ON ap_deliveries(host,lease_until);
CREATE INDEX IF NOT EXISTS idx_ap_deliveries_expiry ON ap_deliveries(expires_at);
CREATE INDEX IF NOT EXISTS idx_ap_deliveries_post ON ap_deliveries(post);
CREATE INDEX IF NOT EXISTS idx_ap_deliveries_user ON ap_deliveries(username);
CREATE INDEX IF NOT EXISTS idx_ap_deliveries_remote ON ap_deliveries(remote);
CREATE INDEX IF NOT EXISTS idx_ap_deliveries_target ON ap_deliveries(target);
CREATE INDEX IF NOT EXISTS idx_ap_deliveries_reply ON ap_deliveries(reply);
