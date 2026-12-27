-- The old static-image table remains valid for existing clients. This
-- companion holds a stream and optional poster, or descriptions for a still.
-- Only the post gate may turn these private upload ids into readable bytes.
CREATE TABLE IF NOT EXISTS profile_post_av(
  id {INT} PRIMARY KEY REFERENCES profile_posts(id) ON DELETE CASCADE,
  media_id TEXT NOT NULL UNIQUE REFERENCES media(id) ON DELETE CASCADE,
  revision TEXT NOT NULL UNIQUE,
  kind TEXT NOT NULL CHECK(kind IN ('image','video','audio')),
  mime TEXT NOT NULL,
  frame_width {INT} NOT NULL CHECK(frame_width >= 0),
  frame_height {INT} NOT NULL CHECK(frame_height >= 0),
  duration_ms {INT} NOT NULL CHECK(duration_ms >= 0),
  poster_id TEXT UNIQUE REFERENCES media(id) ON DELETE SET NULL,
  poster_revision TEXT,
  body TEXT,
  body_sealed {BYTES},
  CHECK(poster_id IS NULL OR (kind = 'video' AND poster_id <> media_id AND poster_revision IS NOT NULL)),
  CHECK((body IS NULL) <> (body_sealed IS NULL))
);
