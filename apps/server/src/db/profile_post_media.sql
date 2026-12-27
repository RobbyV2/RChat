CREATE TABLE IF NOT EXISTS profile_post_media(
  post_id {INT} PRIMARY KEY REFERENCES profile_posts(id) ON DELETE CASCADE,
  media_id TEXT NOT NULL UNIQUE REFERENCES media(id) ON DELETE CASCADE,
  revision TEXT NOT NULL,
  preview_width {INT} NOT NULL CHECK(preview_width BETWEEN 1 AND 1024),
  preview_height {INT} NOT NULL CHECK(preview_height BETWEEN 1 AND 1024),
  mime TEXT NOT NULL CHECK(mime IN ('image/jpeg','image/png'))
);
