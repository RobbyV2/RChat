-- Bind to the signed entry, which survives temporary removal of the hosted
-- projection. Keep the media id after expiry so a sweep cannot queue a pull.
CREATE TABLE IF NOT EXISTS fed_room_files(
  room TEXT NOT NULL, event TEXT NOT NULL,
  message {INT} NOT NULL,
  sha256 TEXT NOT NULL, media TEXT, attempts {INT} NOT NULL DEFAULT 0,
  next_at {INT} NOT NULL DEFAULT 0,
  PRIMARY KEY(room,event), UNIQUE(room,message),
  FOREIGN KEY(room,event) REFERENCES fed_room_log(room,event) ON DELETE CASCADE);
CREATE INDEX IF NOT EXISTS idx_fed_room_files_hash ON fed_room_files(room,sha256) WHERE media IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_fed_room_files_due ON fed_room_files(next_at,message) WHERE media IS NULL;
CREATE INDEX IF NOT EXISTS idx_fed_room_files_media ON fed_room_files(media,message);
CREATE INDEX IF NOT EXISTS idx_fed_room_files_message ON fed_room_files(message);

-- Locally computed hashes of the 1 MiB blocks. They authorize no reads.
-- The signed root must match them and each requested block must match its hash.
CREATE TABLE IF NOT EXISTS fed_room_file_blocks(
  media TEXT PRIMARY KEY REFERENCES media(id) ON DELETE CASCADE,
  sha256 TEXT NOT NULL, hashes {BYTES} NOT NULL);
