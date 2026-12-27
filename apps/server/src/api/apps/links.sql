CREATE TABLE IF NOT EXISTS app_link_offers (
    id {ID},
    app {INT} NOT NULL REFERENCES installed_apps(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    peer {INT} NOT NULL CHECK (peer > 0 AND peer <> app),
    owner_uid {INT} NOT NULL,
    paused {INT} NOT NULL DEFAULT 0,
    revision {INT} NOT NULL DEFAULT 0,
    peer_revision {INT} NOT NULL DEFAULT 0,
    peer_offer {INT} NOT NULL DEFAULT 0,
    UNIQUE (app, name)
);

CREATE TABLE IF NOT EXISTS app_link_receipts (
    app {INT} NOT NULL,
    rec TEXT NOT NULL,
    peer {INT} NOT NULL,
    label TEXT NOT NULL,
    PRIMARY KEY (app, rec, peer),
    FOREIGN KEY (app, rec) REFERENCES app_records(app, id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS app_remote_offers (
    id {ID},
    app {INT} NOT NULL REFERENCES installed_apps(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    origin TEXT NOT NULL,
    instance TEXT NOT NULL,
    peer {INT} NOT NULL CHECK (peer > 0),
    owner_uid {INT} NOT NULL,
    revision {INT} NOT NULL,
    closed {INT} NOT NULL DEFAULT 0,
    agreement TEXT NOT NULL,
    UNIQUE (app, name)
);

CREATE TABLE IF NOT EXISTS app_remote_tombstones (
    app {INT} NOT NULL REFERENCES installed_apps(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    origin TEXT NOT NULL,
    instance TEXT NOT NULL,
    peer {INT} NOT NULL,
    generation {INT} NOT NULL,
    PRIMARY KEY (app, name, origin, instance, peer)
);

CREATE TABLE IF NOT EXISTS app_link_outbox (
    ticket TEXT PRIMARY KEY,
    offer {INT} NOT NULL REFERENCES app_remote_offers(id) ON DELETE CASCADE,
    app {INT} NOT NULL,
    rec TEXT NOT NULL,
    version {INT} NOT NULL,
    uid {INT} NOT NULL,
    collection TEXT NOT NULL,
    field_mask {INT} NOT NULL,
    revision {INT} NOT NULL,
    peer_offer {INT} NOT NULL,
    peer_revision {INT} NOT NULL,
    permit_until {INT} NOT NULL DEFAULT 0,
    next_at {INT} NOT NULL,
    expires_at {INT} NOT NULL,
    UNIQUE (offer, rec, version),
    FOREIGN KEY (app, rec) REFERENCES app_records(app, id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS app_link_outbox_due ON app_link_outbox(next_at);
CREATE INDEX IF NOT EXISTS app_link_outbox_expiry ON app_link_outbox(expires_at);
CREATE INDEX IF NOT EXISTS app_link_outbox_rec ON app_link_outbox(app, rec);

CREATE TABLE IF NOT EXISTS app_link_inbox (
    offer {INT} NOT NULL REFERENCES app_remote_offers(id) ON DELETE CASCADE,
    ticket TEXT NOT NULL,
    collection TEXT NOT NULL,
    permit_until {INT} NOT NULL DEFAULT 0,
    delivered {INT} NOT NULL DEFAULT 0,
    next_at {INT} NOT NULL,
    PRIMARY KEY (offer, ticket)
);
CREATE INDEX IF NOT EXISTS app_link_inbox_due ON app_link_inbox(next_at);
CREATE INDEX IF NOT EXISTS app_link_inbox_pending ON app_link_inbox(offer, delivered);
CREATE INDEX IF NOT EXISTS app_link_inbox_expiry ON app_link_inbox(delivered, permit_until);

CREATE TABLE IF NOT EXISTS app_remote_receipts (
    app {INT} NOT NULL,
    rec TEXT NOT NULL,
    origin TEXT NOT NULL,
    peer {INT} NOT NULL,
    label TEXT NOT NULL,
    PRIMARY KEY (app, rec, origin, peer),
    FOREIGN KEY (app, rec) REFERENCES app_records(app, id) ON DELETE CASCADE
);
