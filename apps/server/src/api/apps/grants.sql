CREATE TABLE IF NOT EXISTS app_grants (
    id {ID},
    app {INT} NOT NULL,
    scope TEXT NOT NULL,
    uid {INT} NOT NULL CHECK (uid > 0),
    privilege TEXT NOT NULL,
    granted_by {INT} NOT NULL CHECK (granted_by > 0),
    created_at {INT} NOT NULL,
    expires_at {INT},
    CHECK (expires_at IS NULL OR expires_at > created_at),
    UNIQUE (app, scope, uid, privilege),
    FOREIGN KEY (app, scope) REFERENCES app_records(app, id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS app_grants_member ON app_grants (app, uid, scope);
CREATE INDEX IF NOT EXISTS app_grants_scope ON app_grants (app, scope, id);
CREATE INDEX IF NOT EXISTS app_grants_expiry ON app_grants (app, expires_at);

CREATE TABLE IF NOT EXISTS app_grant_authority (
    grant_id {INT} PRIMARY KEY REFERENCES app_grants(id) ON DELETE CASCADE,
    parent_id {INT},
    depth {INT} NOT NULL CHECK (depth BETWEEN 1 AND 64),
    can_regrant {INT} NOT NULL CHECK (can_regrant IN (0,1)),
    CHECK (depth < 64 OR can_regrant = 0),
    CHECK ((parent_id IS NULL AND depth = 1) OR
           (parent_id IS NOT NULL AND parent_id < grant_id AND depth > 1))
);
CREATE INDEX IF NOT EXISTS app_grant_parent ON app_grant_authority(parent_id);

CREATE TABLE IF NOT EXISTS app_share_links (
    id {ID},
    app {INT} NOT NULL,
    scope TEXT NOT NULL,
    privilege TEXT NOT NULL,
    server TEXT NOT NULL,
    maker_uid {INT} NOT NULL CHECK (maker_uid > 0),
    maker_name TEXT NOT NULL,
    source_id {INT} REFERENCES app_grants(id) ON DELETE CASCADE,
    digest TEXT NOT NULL UNIQUE,
    created_at {INT} NOT NULL,
    expires_at {INT},
    max_uses {INT},
    uses {INT} NOT NULL DEFAULT 0,
    CHECK (expires_at IS NULL OR expires_at > created_at),
    CHECK (max_uses IS NULL OR max_uses BETWEEN 1 AND 4096),
    CHECK (uses >= 0 AND (max_uses IS NULL OR uses <= max_uses)),
    FOREIGN KEY (app, scope) REFERENCES app_records(app, id) ON DELETE CASCADE,
    FOREIGN KEY (server, maker_name) REFERENCES members(server, username) ON DELETE CASCADE ON UPDATE CASCADE
);
CREATE INDEX IF NOT EXISTS app_link_record ON app_share_links(app, scope, id);
CREATE INDEX IF NOT EXISTS app_link_source ON app_share_links(source_id);
CREATE INDEX IF NOT EXISTS app_link_member ON app_share_links(server, maker_name);
CREATE INDEX IF NOT EXISTS app_link_maker ON app_share_links(maker_uid, app, scope);

CREATE TABLE IF NOT EXISTS app_grant_bars (
    app {INT} NOT NULL,
    scope TEXT NOT NULL,
    uid {INT} NOT NULL,
    depth {INT} NOT NULL CHECK (depth BETWEEN 0 AND 64),
    PRIMARY KEY (app, scope, uid),
    FOREIGN KEY (app, scope) REFERENCES app_records(app, id) ON DELETE CASCADE
);
