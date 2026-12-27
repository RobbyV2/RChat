CREATE TABLE IF NOT EXISTS app_marks (
    position_id {ID},
    app {INT} NOT NULL,
    rec TEXT NOT NULL,
    uid {INT} NOT NULL CHECK (uid > 0),
    username TEXT NOT NULL REFERENCES users(username) ON UPDATE CASCADE ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('star', 'read')),
    UNIQUE (app, uid, kind, rec),
    FOREIGN KEY (app, rec) REFERENCES app_records(app, id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS app_marks_record ON app_marks (app, rec);
CREATE INDEX IF NOT EXISTS app_marks_user ON app_marks (username);
CREATE INDEX IF NOT EXISTS app_marks_mine ON app_marks (app, uid, kind, position_id DESC);

CREATE TABLE IF NOT EXISTS app_replies (
    position_id {ID},
    app {INT} NOT NULL,
    rec TEXT NOT NULL,
    id {INT} NOT NULL CHECK (id BETWEEN 1 AND 9007199254740991),
    author_uid {INT} NOT NULL CHECK (author_uid > 0),
    body TEXT NOT NULL,
    created_at {INT} NOT NULL,
    version {INT} NOT NULL DEFAULT 1 CHECK (version > 0),
    UNIQUE (app, rec, id),
    FOREIGN KEY (app, rec) REFERENCES app_records(app, id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS app_replies_record ON app_replies (app, rec, position_id DESC);
CREATE INDEX IF NOT EXISTS app_replies_author ON app_replies (author_uid);
