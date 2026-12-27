CREATE TABLE IF NOT EXISTS fed_holder_tags(
  server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE,
  name TEXT NOT NULL REFERENCES fed_people(name) ON DELETE CASCADE ON UPDATE CASCADE,
  tag TEXT NOT NULL, since_message {INT} NOT NULL DEFAULT 0, PRIMARY KEY(server,name));
CREATE INDEX IF NOT EXISTS idx_fed_holder_tags_name ON fed_holder_tags(name);
CREATE TABLE IF NOT EXISTS fed_joined_tags(
  username TEXT NOT NULL, host TEXT NOT NULL, server TEXT NOT NULL,
  generation {INT} NOT NULL, tag TEXT, PRIMARY KEY(username,host,server),
  FOREIGN KEY(username,host,server) REFERENCES fed_joined(username,host,server) ON DELETE CASCADE ON UPDATE CASCADE);
