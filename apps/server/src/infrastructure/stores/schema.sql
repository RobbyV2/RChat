
CREATE TABLE IF NOT EXISTS server_placement(
  server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE,
  class TEXT NOT NULL, allowed TEXT NOT NULL, dflt TEXT NOT NULL, forced TEXT,
  clear {INT} NOT NULL DEFAULT 0 CHECK(clear IN (0, 1)), PRIMARY KEY(server, class));
CREATE TABLE IF NOT EXISTS media_placement(
  media_id TEXT PRIMARY KEY REFERENCES media(id) ON DELETE CASCADE,
  class TEXT NOT NULL CHECK(class IN ('attachment', 'voice_message')));
