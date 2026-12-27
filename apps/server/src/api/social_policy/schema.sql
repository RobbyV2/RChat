CREATE TABLE IF NOT EXISTS social_preferences (
    username TEXT PRIMARY KEY REFERENCES users(username) ON UPDATE CASCADE ON DELETE CASCADE,
    uid {INT} NOT NULL UNIQUE,
    preferences TEXT NOT NULL,
    updated_at {INT} NOT NULL
);
