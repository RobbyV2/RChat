-- Parked posts retain their original per-holder id and reference an
-- admitted message. Their content remains in the authenticated log.
CREATE TABLE IF NOT EXISTS fed_room_parked(
    room TEXT NOT NULL,
    event TEXT NOT NULL,
    message {INT} NOT NULL,
    channel {INT} NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    entry {BYTES} NOT NULL,
    PRIMARY KEY(room,event),
    UNIQUE(room,message),
    FOREIGN KEY(room,event) REFERENCES fed_room_log(room,event) ON DELETE CASCADE);
CREATE INDEX IF NOT EXISTS idx_fed_room_parked_channel ON fed_room_parked(channel);
