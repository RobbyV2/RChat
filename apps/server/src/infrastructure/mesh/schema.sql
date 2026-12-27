CREATE TABLE IF NOT EXISTS server_mesh(
  server TEXT PRIMARY KEY REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE,
  enabled {INT} NOT NULL DEFAULT 1 CHECK(enabled IN (0,1)));
CREATE TABLE IF NOT EXISTS mesh_instance_key(
  id {INT} PRIMARY KEY CHECK(id=1), seed_wrapped {BYTES} NOT NULL);
CREATE TABLE IF NOT EXISTS mesh_devices(
  id {ID}, username TEXT NOT NULL REFERENCES users(username) ON DELETE CASCADE ON UPDATE CASCADE,
  session_key TEXT NOT NULL UNIQUE REFERENCES tokens(token) ON DELETE CASCADE,
  device_id TEXT NOT NULL, node_num {INT} NOT NULL, key_wrapped {BYTES} NOT NULL,
  created_at {INT} NOT NULL, refreshed_at {INT} NOT NULL, UNIQUE(username,device_id));
CREATE INDEX IF NOT EXISTS idx_mesh_devices_refresh ON mesh_devices(refreshed_at);
CREATE TABLE IF NOT EXISTS mesh_scopes(
  id {ID}, device {INT} NOT NULL REFERENCES mesh_devices(id) ON DELETE CASCADE,
  scope TEXT NOT NULL, server TEXT, username TEXT NOT NULL, pairing {BYTES} NOT NULL,
  send {INT} NOT NULL CHECK(send IN (0,1)), UNIQUE(device,scope), UNIQUE(scope,pairing),
  FOREIGN KEY(server,username) REFERENCES members(server,username) ON DELETE CASCADE ON UPDATE CASCADE);
CREATE INDEX IF NOT EXISTS idx_mesh_scopes_member ON mesh_scopes(server,username);
CREATE INDEX IF NOT EXISTS idx_mesh_scopes_page ON mesh_scopes(scope,id);
CREATE TABLE IF NOT EXISTS mesh_day_roots(
  id {ID}, scope TEXT NOT NULL, server TEXT REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE,
  day {INT} NOT NULL, root_wrapped {BYTES} NOT NULL, replaced_at {INT});
CREATE UNIQUE INDEX IF NOT EXISTS idx_mesh_root_live ON mesh_day_roots(scope,day) WHERE replaced_at IS NULL;
CREATE INDEX IF NOT EXISTS idx_mesh_root_server ON mesh_day_roots(server,day);
CREATE INDEX IF NOT EXISTS idx_mesh_root_expiry ON mesh_day_roots(day);
CREATE TABLE IF NOT EXISTS mesh_roots_held(
  scope TEXT NOT NULL, device {INT} NOT NULL, account TEXT NOT NULL, until_day {INT} NOT NULL,
  session_key TEXT REFERENCES tokens(token) ON DELETE SET NULL,
  member_server TEXT, member_account TEXT, PRIMARY KEY(scope,device),
  FOREIGN KEY(member_server,member_account) REFERENCES members(server,username) ON DELETE SET NULL ON UPDATE CASCADE);
CREATE INDEX IF NOT EXISTS idx_mesh_held_member ON mesh_roots_held(member_server,member_account);
CREATE INDEX IF NOT EXISTS idx_mesh_held_session ON mesh_roots_held(session_key);
CREATE INDEX IF NOT EXISTS idx_mesh_held_expiry ON mesh_roots_held(until_day);
CREATE TABLE IF NOT EXISTS mesh_id_index(
  pairing_id {INT} NOT NULL REFERENCES mesh_scopes(id) ON DELETE CASCADE,
  generation {INT} NOT NULL REFERENCES mesh_day_roots(id) ON DELETE CASCADE,
  space_id {BYTES} NOT NULL, sender_id {BYTES} NOT NULL, PRIMARY KEY(pairing_id,generation));
CREATE INDEX IF NOT EXISTS idx_mesh_address ON mesh_id_index(space_id,sender_id);
CREATE INDEX IF NOT EXISTS idx_mesh_generation ON mesh_id_index(generation);
CREATE TABLE IF NOT EXISTS mesh_frames(
  device {INT} NOT NULL, pairing_id {INT} NOT NULL, generation {INT} NOT NULL, counter {INT} NOT NULL,
  scope TEXT NOT NULL, uid {INT} NOT NULL, sender_id {BYTES} NOT NULL, space_id {BYTES} NOT NULL,
  minute {INT} NOT NULL, hash {BYTES} NOT NULL, received_at {INT} NOT NULL, held {INT} NOT NULL,
  message_id {INT} NOT NULL UNIQUE, PRIMARY KEY(pairing_id,generation,counter));
CREATE INDEX IF NOT EXISTS idx_mesh_frame_burst ON mesh_frames(device,minute);
CREATE INDEX IF NOT EXISTS idx_mesh_frame_slow ON mesh_frames(scope,uid,minute);
CREATE INDEX IF NOT EXISTS idx_mesh_frame_held ON mesh_frames(scope,uid,received_at) WHERE held=1;
CREATE INDEX IF NOT EXISTS idx_mesh_frame_reply ON mesh_frames(scope,sender_id,counter);
CREATE INDEX IF NOT EXISTS idx_mesh_frame_expiry ON mesh_frames(minute);
CREATE TABLE IF NOT EXISTS mesh_uploads(
  uid {INT} PRIMARY KEY, minute {INT} NOT NULL, amount {INT} NOT NULL);
CREATE INDEX IF NOT EXISTS idx_mesh_uploads_expiry ON mesh_uploads(minute);
