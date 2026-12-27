CREATE TABLE IF NOT EXISTS room_mutes(
  id {ID}, channel_id {INT} NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
  server TEXT NOT NULL, username TEXT NOT NULL, created_at {INT} NOT NULL,
  until {INT}, empty_since {INT},
  FOREIGN KEY(server, username) REFERENCES members(server, username) ON UPDATE CASCADE ON DELETE CASCADE,
  UNIQUE(channel_id, username));
CREATE INDEX IF NOT EXISTS idx_room_mutes_until ON room_mutes(until);
CREATE INDEX IF NOT EXISTS idx_room_mutes_member ON room_mutes(server, username);
CREATE TABLE IF NOT EXISTS room_blocks(
  channel_id {INT} NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
  server TEXT NOT NULL, username TEXT NOT NULL,
  what TEXT NOT NULL CHECK(what IN ('join','hand')), until {INT} NOT NULL,
  FOREIGN KEY(server, username) REFERENCES members(server, username) ON UPDATE CASCADE ON DELETE CASCADE,
  PRIMARY KEY(channel_id, username, what));
CREATE INDEX IF NOT EXISTS idx_room_blocks_until ON room_blocks(until);
CREATE INDEX IF NOT EXISTS idx_room_blocks_member ON room_blocks(server, username);
