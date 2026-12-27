CREATE TABLE IF NOT EXISTS letter_forward_snapshots(
  id TEXT NOT NULL REFERENCES letter_objects(id) ON DELETE CASCADE,
  ord {INT} NOT NULL,
  snapshot {BYTES} NOT NULL,
  PRIMARY KEY(id,ord)
);
