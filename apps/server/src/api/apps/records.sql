CREATE TABLE IF NOT EXISTS app_records (
    app {INT} NOT NULL REFERENCES installed_apps(id) ON DELETE CASCADE,
    id TEXT NOT NULL,
    collection TEXT NOT NULL,
    author TEXT NOT NULL,
    created_at {INT} NOT NULL,
    updated_at {INT} NOT NULL,
    version {INT} NOT NULL CHECK (version > 0),
    data TEXT NOT NULL,
    PRIMARY KEY (app, id)
);

CREATE INDEX IF NOT EXISTS app_records_collection
    ON app_records (app, collection, created_at DESC, id DESC);

CREATE TABLE IF NOT EXISTS app_record_unique (
    app {INT} NOT NULL,
    collection TEXT NOT NULL,
    index_name TEXT NOT NULL,
    key_hash TEXT NOT NULL,
    rec TEXT NOT NULL,
    PRIMARY KEY (app, collection, index_name, key_hash),
    FOREIGN KEY (app, rec) REFERENCES app_records(app, id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS app_record_unique_rec ON app_record_unique (app, rec);

CREATE TABLE IF NOT EXISTS app_record_usage (
    app {INT} NOT NULL REFERENCES installed_apps(id) ON DELETE CASCADE,
    collection TEXT NOT NULL,
    records {INT} NOT NULL,
    text_bytes {INT} NOT NULL,
    PRIMARY KEY (app, collection)
);
