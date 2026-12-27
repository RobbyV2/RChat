CREATE TABLE IF NOT EXISTS placement_file_groups(group_key TEXT PRIMARY KEY REFERENCES placement_groups(key) ON DELETE CASCADE, servers_locked {INT} NOT NULL CHECK(servers_locked IN (0,1)));
