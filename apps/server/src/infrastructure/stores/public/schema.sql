
CREATE TABLE IF NOT EXISTS media_ipfs_blocks(
  cid TEXT PRIMARY KEY, target TEXT NOT NULL, node TEXT NOT NULL, retry_at {INT} NOT NULL);
CREATE INDEX IF NOT EXISTS idx_media_ipfs_cleanup ON media_ipfs_blocks(target, retry_at);
CREATE TABLE IF NOT EXISTS media_ipfs_pins(
  pin TEXT PRIMARY KEY, cid TEXT UNIQUE NOT NULL REFERENCES media_ipfs_blocks(cid) ON DELETE CASCADE,
  media_id TEXT NOT NULL REFERENCES media(id) ON DELETE CASCADE,
  message_id {INT} NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
  session_key TEXT NOT NULL REFERENCES tokens(token) ON DELETE CASCADE,
  server TEXT NOT NULL, username TEXT NOT NULL, uid {INT} NOT NULL,
  receipt_hash {BYTES} NOT NULL, padded_size {INT} NOT NULL, expires_at {INT} NOT NULL,
  active {INT} NOT NULL DEFAULT 0 CHECK(active IN (0,1)),
  FOREIGN KEY (server,username) REFERENCES members(server,username) ON DELETE CASCADE ON UPDATE CASCADE,
  UNIQUE(session_key, media_id));
CREATE INDEX IF NOT EXISTS idx_media_ipfs_media ON media_ipfs_pins(media_id);
CREATE INDEX IF NOT EXISTS idx_media_ipfs_message ON media_ipfs_pins(message_id);
CREATE INDEX IF NOT EXISTS idx_media_ipfs_user ON media_ipfs_pins(uid);
CREATE INDEX IF NOT EXISTS idx_media_ipfs_member ON media_ipfs_pins(server, username);
