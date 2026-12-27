CREATE TABLE IF NOT EXISTS mesh_radio_choices(
  id {ID}, pairing_id {INT} NOT NULL UNIQUE REFERENCES mesh_scopes(id) ON DELETE CASCADE,
  channel_id {INT} REFERENCES channels(id) ON DELETE CASCADE,
  dm_id {INT} REFERENCES dms(id) ON DELETE CASCADE,
  after_message {INT} NOT NULL, heard_until {INT} NOT NULL DEFAULT 0, receiver {BYTES},
  CHECK((channel_id IS NULL) <> (dm_id IS NULL)));
CREATE INDEX IF NOT EXISTS idx_mesh_radio_choices_channel ON mesh_radio_choices(channel_id);
CREATE INDEX IF NOT EXISTS idx_mesh_radio_choices_dm ON mesh_radio_choices(dm_id);
CREATE INDEX IF NOT EXISTS idx_mesh_radio_choices_expiry ON mesh_radio_choices(heard_until);
CREATE TABLE IF NOT EXISTS mesh_radio_counters(
  device {INT} PRIMARY KEY REFERENCES mesh_devices(id) ON DELETE CASCADE,
  next_counter {INT} NOT NULL, last_sent {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS mesh_radio_budget(
  kind TEXT PRIMARY KEY CHECK(kind IN ('receive','airtime')), period {INT} NOT NULL, used {INT} NOT NULL);
