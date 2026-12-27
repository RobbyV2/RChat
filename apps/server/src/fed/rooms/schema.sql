
CREATE TABLE IF NOT EXISTS fed_rooms(
  room TEXT PRIMARY KEY, server TEXT NOT NULL REFERENCES servers(name) ON UPDATE CASCADE ON DELETE CASCADE,
  home TEXT NOT NULL, original TEXT NOT NULL, host TEXT NOT NULL, owner_ik TEXT NOT NULL,
  state TEXT NOT NULL CHECK(state IN ('offered','joining','live','leaving','stopped','refused')),
  checkpoint {BYTES} NOT NULL, checkpoint_end {INT} NOT NULL DEFAULT 0, sent {INT} NOT NULL DEFAULT 0, last_ok {INT}, reason TEXT,
  created_at {INT} NOT NULL, next_at {INT} NOT NULL DEFAULT 0, attempts {INT} NOT NULL DEFAULT 0);
CREATE UNIQUE INDEX IF NOT EXISTS idx_fed_rooms_server ON fed_rooms(server) WHERE state IN ('offered','joining','live');
CREATE INDEX IF NOT EXISTS idx_fed_rooms_due ON fed_rooms(next_at,room);
CREATE INDEX IF NOT EXISTS idx_fed_rooms_by_server ON fed_rooms(server,home);
CREATE TABLE IF NOT EXISTS fed_room_peers(
  room TEXT NOT NULL REFERENCES fed_rooms(room) ON DELETE CASCADE, host TEXT NOT NULL,
  state TEXT NOT NULL CHECK(state IN ('offered','joining','live','leaving','stopped','refused')),
  invitation {BYTES} NOT NULL, sent {INT} NOT NULL, last_ok {INT}, reason TEXT,
  created_at {INT} NOT NULL, next_at {INT} NOT NULL DEFAULT 0, attempts {INT} NOT NULL DEFAULT 0,
  PRIMARY KEY(room,host));
CREATE INDEX IF NOT EXISTS idx_fed_room_peers_due ON fed_room_peers(next_at,room,host);
CREATE TABLE IF NOT EXISTS fed_room_sources(
  room TEXT NOT NULL REFERENCES fed_rooms(room) ON DELETE CASCADE,
  host TEXT NOT NULL, active {INT} NOT NULL CHECK(active IN (0,1)), PRIMARY KEY(room,host));
CREATE TABLE IF NOT EXISTS fed_room_channels(
  room TEXT NOT NULL REFERENCES fed_rooms(room) ON DELETE CASCADE,
  ch TEXT NOT NULL, channel {INT} NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
  PRIMARY KEY(room,ch), UNIQUE(room,channel));
CREATE INDEX IF NOT EXISTS idx_fed_room_channels_channel ON fed_room_channels(channel);
CREATE TABLE IF NOT EXISTS fed_room_identities(
  room TEXT NOT NULL REFERENCES fed_rooms(room) ON DELETE CASCADE, ik TEXT NOT NULL, dk TEXT NOT NULL,
  member TEXT NOT NULL, door TEXT NOT NULL, uid {INT}, secrets {BYTES}, joined {INT} NOT NULL DEFAULT 0,
  PRIMARY KEY(room,ik), UNIQUE(room,member), UNIQUE(room,dk));
CREATE TABLE IF NOT EXISTS fed_room_log(
  position {ID}, room TEXT NOT NULL REFERENCES fed_rooms(room) ON DELETE CASCADE, event TEXT NOT NULL,
  layer TEXT NOT NULL CHECK(layer IN ('a','c')), record {BYTES}, wire {BYTES} NOT NULL, author TEXT NOT NULL,
  dev TEXT NOT NULL, seq {INT} NOT NULL, ch TEXT, message {INT}, local_event {INT} NOT NULL,
  UNIQUE(room,event), UNIQUE(room,dev,seq));
CREATE INDEX IF NOT EXISTS idx_fed_room_log_out ON fed_room_log(room,local_event,position);
CREATE INDEX IF NOT EXISTS idx_fed_room_log_acl ON fed_room_log(room,layer,position);
CREATE INDEX IF NOT EXISTS idx_fed_room_log_channel ON fed_room_log(room,ch,position);
CREATE UNIQUE INDEX IF NOT EXISTS idx_fed_room_log_message ON fed_room_log(room,message) WHERE message IS NOT NULL;
