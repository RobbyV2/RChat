-- A withdrawal needs only the caller, recipient and activity identifiers.
-- Do not retain a second copy of a public reply or its parent here.
CREATE TABLE IF NOT EXISTS ap_replies(
    id TEXT PRIMARY KEY, local_uid {INT} NOT NULL,
    username TEXT NOT NULL REFERENCES users(username) ON DELETE CASCADE ON UPDATE CASCADE,
    remote TEXT NOT NULL, object TEXT NOT NULL, activity TEXT NOT NULL UNIQUE,
    created_at {INT} NOT NULL);
CREATE INDEX IF NOT EXISTS idx_ap_replies_page ON ap_replies(local_uid,created_at DESC,id DESC);
CREATE INDEX IF NOT EXISTS idx_ap_reactions_page ON ap_reactions(local_uid,direction,created_at DESC,activity DESC);
CREATE INDEX IF NOT EXISTS idx_ap_replies_remote ON ap_replies(remote);
CREATE INDEX IF NOT EXISTS idx_ap_replies_username ON ap_replies(username);
