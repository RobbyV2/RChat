CREATE TABLE IF NOT EXISTS fed_channel_posts(
  message {INT} PRIMARY KEY, channel {INT} NOT NULL, server TEXT NOT NULL,
  last_name TEXT NOT NULL DEFAULT '', lease_until {INT} NOT NULL DEFAULT 0, expires_at {INT} NOT NULL);
CREATE INDEX IF NOT EXISTS idx_fed_channel_posts_due ON fed_channel_posts(lease_until,message);

CREATE TABLE IF NOT EXISTS fed_channel_activity(
  username TEXT NOT NULL, host TEXT NOT NULL, channel {INT} NOT NULL, generation {INT} NOT NULL,
  message {INT} NOT NULL, mention {INT} NOT NULL, received_at {INT} NOT NULL, thread_root_id {INT},
  PRIMARY KEY(username,host,channel,generation,message),
  FOREIGN KEY(username,host,channel) REFERENCES fed_joined_channels(username,host,channel) ON DELETE CASCADE ON UPDATE CASCADE);
CREATE INDEX IF NOT EXISTS idx_fed_channel_activity_expiry ON fed_channel_activity(received_at);

CREATE TABLE IF NOT EXISTS fed_channel_reads(
  username TEXT NOT NULL, host TEXT NOT NULL, channel {INT} NOT NULL, generation {INT} NOT NULL,
  through {INT} NOT NULL, PRIMARY KEY(username,host,channel,generation),
  FOREIGN KEY(username,host,channel) REFERENCES fed_joined_channels(username,host,channel) ON DELETE CASCADE ON UPDATE CASCADE);

CREATE TABLE IF NOT EXISTS fed_thread_reads(
  username TEXT NOT NULL, host TEXT NOT NULL, channel {INT} NOT NULL, generation {INT} NOT NULL,
  root {INT} NOT NULL, through {INT} NOT NULL, touched_at {INT} NOT NULL,
  PRIMARY KEY(username,host,channel,generation,root),
  FOREIGN KEY(username,host,channel) REFERENCES fed_joined_channels(username,host,channel) ON DELETE CASCADE ON UPDATE CASCADE);
CREATE INDEX IF NOT EXISTS idx_fed_thread_reads_touched ON fed_thread_reads(touched_at);
