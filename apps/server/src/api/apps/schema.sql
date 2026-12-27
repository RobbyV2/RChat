CREATE TABLE IF NOT EXISTS installed_apps (
    id {ID},
    server TEXT REFERENCES servers(name) ON UPDATE CASCADE ON DELETE CASCADE,
    dm {INT} REFERENCES dms(id) ON DELETE CASCADE,
    app_key TEXT NOT NULL,
    engine TEXT NOT NULL DEFAULT 'sql',
    store TEXT,
    definition TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT 'on' CHECK (state IN ('on', 'paused', 'removed')),
    revision {INT} NOT NULL DEFAULT 1,
    created_at {INT} NOT NULL,
    removed_until {INT},
    previous TEXT,
    previous_until {INT},
    CHECK ((server IS NOT NULL AND dm IS NULL) OR (server IS NULL AND dm IS NOT NULL)),
    UNIQUE(server, app_key),
    UNIQUE(dm, app_key)
);
CREATE INDEX IF NOT EXISTS installed_apps_expiry ON installed_apps(removed_until);
CREATE INDEX IF NOT EXISTS installed_apps_previous ON installed_apps(previous_until);

CREATE TABLE IF NOT EXISTS app_opened (
    app {INT} NOT NULL REFERENCES installed_apps(id) ON DELETE CASCADE,
    uid {INT} NOT NULL,
    opened_at {INT} NOT NULL,
    PRIMARY KEY (app, uid)
);
