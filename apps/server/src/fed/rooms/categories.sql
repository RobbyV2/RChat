CREATE TABLE IF NOT EXISTS fed_room_categories(
  room TEXT NOT NULL REFERENCES fed_rooms(room) ON DELETE CASCADE,
  cat TEXT NOT NULL, category {INT} NOT NULL REFERENCES channel_categories(id) ON DELETE CASCADE,
  PRIMARY KEY(room,cat), UNIQUE(room,category));
CREATE TABLE IF NOT EXISTS fed_room_separators(
  room TEXT NOT NULL REFERENCES fed_rooms(room) ON DELETE CASCADE,
  sep TEXT NOT NULL, separator {INT} NOT NULL REFERENCES channel_separators(id) ON DELETE CASCADE,
  PRIMARY KEY(room,sep), UNIQUE(room,separator));
CREATE INDEX IF NOT EXISTS idx_fed_room_categories_category ON fed_room_categories(category);
CREATE INDEX IF NOT EXISTS idx_fed_room_separators_separator ON fed_room_separators(separator);
