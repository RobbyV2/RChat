CREATE TABLE IF NOT EXISTS fed_room_archives(
  room TEXT PRIMARY KEY REFERENCES fed_rooms(room) ON DELETE CASCADE,
  archived_until {INT} NOT NULL);
CREATE INDEX IF NOT EXISTS idx_fed_room_archives_due ON fed_room_archives(archived_until,room);
CREATE TABLE IF NOT EXISTS fed_room_lineage(
  server TEXT PRIMARY KEY REFERENCES servers(name) ON UPDATE CASCADE ON DELETE CASCADE,
  room TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS fed_room_custody(
  room TEXT NOT NULL, ik TEXT NOT NULL, binding TEXT NOT NULL,
  PRIMARY KEY(room,ik),
  FOREIGN KEY(room,ik) REFERENCES fed_room_identities(room,ik) ON DELETE CASCADE);
