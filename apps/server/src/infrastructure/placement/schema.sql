CREATE TABLE IF NOT EXISTS placement_groups(key TEXT PRIMARY KEY CHECK(key <> 'default'), name TEXT NOT NULL, realtime TEXT NOT NULL CHECK(realtime IN ('shared','own')), required_tags TEXT NOT NULL, preferred_tags TEXT NOT NULL, store TEXT, apps_db TEXT, note TEXT NOT NULL, stream_start TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS placement_servers(server TEXT PRIMARY KEY REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, group_key TEXT NOT NULL REFERENCES placement_groups(key) ON DELETE CASCADE);
CREATE INDEX IF NOT EXISTS placement_servers_group ON placement_servers(group_key, server);
CREATE TABLE IF NOT EXISTS placement_revision(singleton {INT} PRIMARY KEY CHECK(singleton=1), revision {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS placement_bulk_reasons(job_id {INT} PRIMARY KEY REFERENCES bulk_delete_jobs(id) ON DELETE CASCADE, reason TEXT NOT NULL);
