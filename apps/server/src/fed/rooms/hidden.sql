-- Local moderation only. The target for an event is its original signed
-- event id. Files use the signed digest and hosts use the binding authority.
CREATE TABLE IF NOT EXISTS room_hidden(
  room TEXT NOT NULL REFERENCES fed_rooms(room) ON DELETE CASCADE,
  kind TEXT NOT NULL CHECK(kind IN ('event','file','host')),
  target TEXT NOT NULL, reason TEXT, at {INT} NOT NULL,
  PRIMARY KEY(room,kind,target));
CREATE INDEX IF NOT EXISTS idx_room_hidden_target ON room_hidden(kind,target,room);
CREATE INDEX IF NOT EXISTS idx_room_hidden_message ON fed_room_log(message,room) WHERE message IS NOT NULL;
