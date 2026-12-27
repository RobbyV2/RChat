CREATE TABLE IF NOT EXISTS app_remote_relays (
    session TEXT PRIMARY KEY,
    session_key TEXT NOT NULL REFERENCES tokens(token) ON DELETE CASCADE,
    uid {INT} NOT NULL CHECK (uid > 0),
    born {INT} NOT NULL,
    origin TEXT NOT NULL,
    instance TEXT NOT NULL,
    member TEXT NOT NULL,
    app {INT} NOT NULL CHECK (app > 0),
    sealed_lease TEXT NOT NULL,
    expires_at {INT} NOT NULL,
    seq {INT} NOT NULL DEFAULT 0 CHECK (seq >= 0),
    reload {INT} NOT NULL DEFAULT 0 CHECK (reload IN (0, 1)),
    UNIQUE (session_key, origin, app)
);
CREATE INDEX IF NOT EXISTS app_remote_relays_expiry ON app_remote_relays(expires_at);
