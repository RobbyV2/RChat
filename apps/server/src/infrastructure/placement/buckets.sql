CREATE TABLE IF NOT EXISTS media_store_refs(
  media_id TEXT PRIMARY KEY, store TEXT NOT NULL, recorded_at {INT} NOT NULL);
CREATE INDEX IF NOT EXISTS idx_media_store_refs_store ON media_store_refs(store);
CREATE INDEX IF NOT EXISTS idx_media_store_refs_age ON media_store_refs(recorded_at,media_id);
