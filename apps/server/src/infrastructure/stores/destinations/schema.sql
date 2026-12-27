
CREATE TABLE IF NOT EXISTS media_device_pins(
  pin TEXT PRIMARY KEY,
  media_id TEXT NOT NULL REFERENCES media(id) ON DELETE CASCADE,
  message_id {INT} NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
  session_key TEXT NOT NULL REFERENCES tokens(token) ON DELETE CASCADE,
  uid {INT} NOT NULL, cid TEXT NOT NULL, expires_at {INT} NOT NULL,
  UNIQUE(session_key, media_id));
CREATE INDEX IF NOT EXISTS idx_device_pins_media ON media_device_pins(media_id);
CREATE INDEX IF NOT EXISTS idx_device_pins_message ON media_device_pins(message_id);
CREATE INDEX IF NOT EXISTS idx_device_pins_expiry ON media_device_pins(expires_at);
