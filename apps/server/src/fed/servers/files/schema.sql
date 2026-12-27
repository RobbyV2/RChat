CREATE TABLE IF NOT EXISTS fed_server_uploads(
  id {ID}, token {BYTES} NOT NULL UNIQUE, actor TEXT NOT NULL, server TEXT NOT NULL, channel {INT} NOT NULL,
  digest {BYTES} NOT NULL, expected {INT} NOT NULL, received {INT} NOT NULL, seal_key {INT},
  media TEXT UNIQUE REFERENCES media(id) ON DELETE CASCADE, expires_at {INT} NOT NULL);
CREATE INDEX IF NOT EXISTS idx_fed_upload_actor ON fed_server_uploads(actor,expires_at);
CREATE INDEX IF NOT EXISTS idx_fed_upload_expiry ON fed_server_uploads(expires_at);
CREATE TABLE IF NOT EXISTS fed_server_parts(
  upload_id {INT} NOT NULL REFERENCES fed_server_uploads(id) ON DELETE CASCADE,
  start_at {INT} NOT NULL, data {BYTES} NOT NULL, PRIMARY KEY(upload_id,start_at));
CREATE TABLE IF NOT EXISTS fed_files(
  sha256 {BYTES} PRIMARY KEY, size {INT} NOT NULL, data {BYTES} NOT NULL, seal_key {INT}, used_at {INT} NOT NULL);
CREATE INDEX IF NOT EXISTS idx_fed_files_used ON fed_files(used_at);
CREATE TABLE IF NOT EXISTS fed_file_access(
  username TEXT NOT NULL, host TEXT NOT NULL, message {INT} NOT NULL,
  sha256 {BYTES} NOT NULL REFERENCES fed_files(sha256) ON DELETE CASCADE,
  checked_at {INT} NOT NULL, PRIMARY KEY(username,host,message),
  FOREIGN KEY(username,host,message) REFERENCES fed_seen_messages(username,host,message) ON DELETE CASCADE ON UPDATE CASCADE);
CREATE INDEX IF NOT EXISTS idx_fed_file_access_digest ON fed_file_access(sha256);
CREATE INDEX IF NOT EXISTS idx_fed_file_access_checked ON fed_file_access(checked_at);
