CREATE INDEX IF NOT EXISTS installed_apps_engine ON installed_apps(engine);

CREATE TABLE IF NOT EXISTS app_sql_databases (
    engine TEXT PRIMARY KEY,
    database_id TEXT NOT NULL UNIQUE,
    UNIQUE(engine,database_id)
);

CREATE TABLE IF NOT EXISTS app_sql_bindings (
    app {INT} PRIMARY KEY,
    engine TEXT NOT NULL,
    database_id TEXT NOT NULL,
    token TEXT NOT NULL UNIQUE,
    FOREIGN KEY (engine,database_id) REFERENCES app_sql_databases(engine,database_id)
);
CREATE INDEX IF NOT EXISTS app_sql_binding_engine ON app_sql_bindings(engine,database_id);

CREATE TABLE IF NOT EXISTS app_sql_erasures (
    engine TEXT NOT NULL,
    database_id TEXT NOT NULL,
    username TEXT NOT NULL,
    PRIMARY KEY (engine,database_id,username),
    FOREIGN KEY (engine,database_id) REFERENCES app_sql_databases(engine,database_id)
);
