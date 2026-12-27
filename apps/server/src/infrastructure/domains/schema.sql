CREATE TABLE IF NOT EXISTS site_domains(
  id {ID}, host TEXT NOT NULL, port {INT} NOT NULL DEFAULT 443 CHECK(port BETWEEN 1 AND 65535),
  is_primary {INT} NOT NULL DEFAULT 0,
  state TEXT NOT NULL DEFAULT 'pending' CHECK(state IN ('active','pending','disabled')),
  listed {INT} NOT NULL DEFAULT 1, label TEXT,
  verified_at {INT}, checked_at {INT}, check_error TEXT, forced {INT} NOT NULL DEFAULT 0,
  addresses_at {INT}, address_answers TEXT NOT NULL DEFAULT '[]', address_error TEXT,
  signup_profile_id {INT} REFERENCES profiles(id),
  signin_rule TEXT NOT NULL DEFAULT 'any' CHECK(signin_rule IN ('any','profiles','made_here')),
  signin_profiles TEXT NOT NULL DEFAULT '[]',
  cap_profile_id {INT} REFERENCES profiles(id),
  source TEXT NOT NULL DEFAULT 'site' CHECK(source IN ('primary','env','site','file')), config_key TEXT,
  created_at {INT} NOT NULL, UNIQUE(host,port));
CREATE UNIQUE INDEX IF NOT EXISTS idx_site_domains_primary ON site_domains(is_primary) WHERE is_primary=1;
CREATE INDEX IF NOT EXISTS idx_site_domains_signup_profile ON site_domains(signup_profile_id) WHERE signup_profile_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_site_domains_cap_profile ON site_domains(cap_profile_id) WHERE cap_profile_id IS NOT NULL;
CREATE TABLE IF NOT EXISTS domain_settings(
  domain_id {INT} NOT NULL REFERENCES site_domains(id), key TEXT NOT NULL, value TEXT NOT NULL,
  source TEXT NOT NULL DEFAULT 'site' CHECK(source IN ('site','file')), updated_at {INT} NOT NULL,
  PRIMARY KEY(domain_id,key));
CREATE TABLE IF NOT EXISTS domain_brand_assets(
  domain_id {INT} NOT NULL REFERENCES site_domains(id), kind TEXT NOT NULL,
  bytes {BYTES} NOT NULL, etag TEXT NOT NULL, updated_at {INT} NOT NULL,
  PRIMARY KEY(domain_id,kind));
CREATE TABLE IF NOT EXISTS domain_accounts(
  username TEXT PRIMARY KEY REFERENCES users(username) ON DELETE CASCADE ON UPDATE CASCADE,
  domain_id {INT} NOT NULL REFERENCES site_domains(id));
CREATE INDEX IF NOT EXISTS idx_domain_accounts_domain ON domain_accounts(domain_id);
CREATE TABLE IF NOT EXISTS domain_sessions(
  token TEXT PRIMARY KEY REFERENCES tokens(token) ON DELETE CASCADE ON UPDATE CASCADE,
  domain_id {INT} NOT NULL REFERENCES site_domains(id));
CREATE INDEX IF NOT EXISTS idx_domain_sessions_domain ON domain_sessions(domain_id);
