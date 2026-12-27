CREATE TABLE IF NOT EXISTS net_cards(
  anchor {INT} NOT NULL CHECK (anchor IN (0, 1)),
  seq {INT} NOT NULL CHECK (seq > 0),
  bytes {BYTES} NOT NULL, cid TEXT NOT NULL,
  issued {INT} NOT NULL, expires {INT} NOT NULL CHECK (expires > issued),
  PRIMARY KEY(anchor, seq));
