CREATE TABLE IF NOT EXISTS domain_handoff(
  from_key TEXT NOT NULL, to_key TEXT NOT NULL,
  from_host TEXT NOT NULL, from_port {INT} NOT NULL,
  to_host TEXT NOT NULL, to_port {INT} NOT NULL,
  mode TEXT NOT NULL CHECK(mode='ask'), generation TEXT NOT NULL,
  created_at {INT} NOT NULL, PRIMARY KEY(from_key,to_key),
  UNIQUE(to_host,to_port,from_host,from_port),
  CHECK(from_key<>to_key), CHECK(from_host<>to_host OR from_port<>to_port));
CREATE TABLE IF NOT EXISTS handoff_sessions(
  token TEXT PRIMARY KEY REFERENCES tokens(token) ON DELETE CASCADE ON UPDATE CASCADE,
  family TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS idx_handoff_family ON handoff_sessions(family);
CREATE TABLE IF NOT EXISTS handoff_codes(
  hash TEXT PRIMARY KEY, uid {INT} NOT NULL, source_token TEXT NOT NULL, family TEXT NOT NULL,
  from_domain {INT} NOT NULL, to_domain {INT} NOT NULL, generation TEXT NOT NULL,
  from_origin TEXT NOT NULL, to_origin TEXT NOT NULL, challenge TEXT NOT NULL,
  amr TEXT NOT NULL, auth_time {INT} NOT NULL, created_at {INT} NOT NULL,
  expires_at {INT} NOT NULL, used_at {INT}, burned_at {INT}, made_session TEXT,
  CHECK(from_domain<>to_domain), CHECK(used_at IS NULL OR burned_at IS NULL));
CREATE INDEX IF NOT EXISTS idx_handoff_codes_created ON handoff_codes(created_at);
CREATE INDEX IF NOT EXISTS idx_handoff_codes_source ON handoff_codes(source_token,created_at);
