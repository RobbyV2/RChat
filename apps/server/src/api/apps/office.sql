CREATE TABLE IF NOT EXISTS app_docs (
    app {INT} NOT NULL,
    rec TEXT NOT NULL,
    field TEXT NOT NULL,
    state {BYTES} NOT NULL,
    edited_at {INT} NOT NULL,
    PRIMARY KEY (app, rec, field),
    FOREIGN KEY (app, rec) REFERENCES app_records(app, id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS app_doc_versions (
    app {INT} NOT NULL,
    rec TEXT NOT NULL,
    field TEXT NOT NULL,
    n {INT} NOT NULL CHECK (n > 0),
    name TEXT NOT NULL,
    author TEXT NOT NULL,
    created_at {INT} NOT NULL,
    delta {BYTES} NOT NULL,
    PRIMARY KEY (app, rec, field, n),
    FOREIGN KEY (app, rec, field) REFERENCES app_docs(app, rec, field) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS app_doc_versions_author ON app_doc_versions (author);
