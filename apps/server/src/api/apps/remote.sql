CREATE TABLE IF NOT EXISTS app_remote_policy (
    server TEXT PRIMARY KEY REFERENCES servers(name) ON UPDATE CASCADE ON DELETE CASCADE,
    owner_uid {INT} NOT NULL CHECK(owner_uid > 0),
    enabled {INT} NOT NULL DEFAULT 0 CHECK(enabled IN (0,1)),
    revision {INT} NOT NULL CHECK(revision > 0)
);

CREATE TABLE IF NOT EXISTS app_remote_members (
    app {INT} NOT NULL REFERENCES installed_apps(id) ON DELETE CASCADE,
    member TEXT NOT NULL,
    origin TEXT NOT NULL,
    instance TEXT NOT NULL,
    roles TEXT NOT NULL,
    PRIMARY KEY (app, member)
);

CREATE TABLE IF NOT EXISTS app_remote_sessions (
    session TEXT PRIMARY KEY,
    app {INT} NOT NULL,
    revision {INT} NOT NULL,
    member TEXT NOT NULL,
    origin TEXT NOT NULL,
    instance TEXT NOT NULL,
    lease_key TEXT,
    sealed_lease TEXT,
    expires_at {INT} NOT NULL,
    seq {INT} NOT NULL DEFAULT 0 CHECK(seq >= 0),
    status TEXT NOT NULL CHECK(status IN ('live','pending','ended')),
    next_at {INT} NOT NULL DEFAULT 0,
    attempts {INT} NOT NULL DEFAULT 0,
    claim TEXT,
    CHECK ((status='live' AND lease_key IS NOT NULL AND sealed_lease IS NOT NULL)
        OR (status<>'live' AND lease_key IS NULL AND sealed_lease IS NULL))
);
CREATE INDEX IF NOT EXISTS app_remote_session_member ON app_remote_sessions(app,member,status);
CREATE INDEX IF NOT EXISTS app_remote_session_live ON app_remote_sessions(app,status,expires_at);
CREATE INDEX IF NOT EXISTS app_remote_session_jobs ON app_remote_sessions(status,next_at,session);
CREATE INDEX IF NOT EXISTS app_remote_session_expiry ON app_remote_sessions(status,expires_at);
