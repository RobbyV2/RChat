CREATE TABLE IF NOT EXISTS fed_outbox(
  id {ID}, host TEXT NOT NULL, service TEXT NOT NULL, method TEXT NOT NULL, body {BYTES} NOT NULL,
  state TEXT NOT NULL DEFAULT 'pending' CHECK(state IN ('pending','leased','done','failed','held')),
  attempts {INT} NOT NULL DEFAULT 0, next_at {INT} NOT NULL, lease_until {INT} NOT NULL DEFAULT 0,
  leased_by TEXT, last_error TEXT, created_at {INT} NOT NULL, finished_at {INT}, expires_at {INT} NOT NULL);
CREATE INDEX IF NOT EXISTS idx_fed_outbox_due ON fed_outbox(service,state,next_at,lease_until);
CREATE INDEX IF NOT EXISTS idx_fed_outbox_finished ON fed_outbox(finished_at);
CREATE TABLE IF NOT EXISTS fed_report_forwards(
  report_id {INT} NOT NULL REFERENCES reports(id) ON DELETE CASCADE, host TEXT NOT NULL,
  outbox_id {INT} UNIQUE REFERENCES fed_outbox(id) ON DELETE SET NULL, ref {BYTES} NOT NULL,
  state TEXT NOT NULL DEFAULT 'queued' CHECK(state IN ('queued','received','failed')), finished_at {INT},
  PRIMARY KEY(report_id,host));
CREATE TABLE IF NOT EXISTS fed_report_hold(
  id TEXT PRIMARY KEY, author TEXT NOT NULL, core {BYTES} NOT NULL, seal {BYTES} NOT NULL,
  signer TEXT, until {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS fed_report_hold_hosts(
  id TEXT NOT NULL REFERENCES fed_report_hold(id) ON DELETE CASCADE, host TEXT NOT NULL, delivered_at {INT} NOT NULL,
  PRIMARY KEY(id,host));
CREATE INDEX IF NOT EXISTS idx_fed_report_hold_until ON fed_report_hold(until);
CREATE TABLE IF NOT EXISTS fed_reports_in(
  id {ID}, host TEXT NOT NULL, domain TEXT NOT NULL, ref {BYTES} NOT NULL,
  kind TEXT NOT NULL CHECK(kind IN ('letter','profile','p2p_badge')), subject TEXT NOT NULL, username TEXT NOT NULL,
  reason TEXT NOT NULL, note TEXT, request {BYTES} NOT NULL, checked TEXT NOT NULL, checked_ids TEXT,
  status TEXT NOT NULL DEFAULT 'open' CHECK(status IN ('open','resolved','dismissed')), action TEXT, assignee TEXT,
  created_at {INT} NOT NULL, updated_at {INT} NOT NULL, resolved_at {INT}, UNIQUE(host,ref));
CREATE INDEX IF NOT EXISTS idx_fed_reports_in_open ON fed_reports_in(status,id);
CREATE INDEX IF NOT EXISTS idx_fed_reports_in_subject ON fed_reports_in(subject,created_at);
CREATE INDEX IF NOT EXISTS idx_fed_reports_in_domain ON fed_reports_in(domain,created_at);
CREATE INDEX IF NOT EXISTS idx_fed_reports_in_host ON fed_reports_in(host,created_at);
CREATE TABLE IF NOT EXISTS fed_report_stats(
  day {INT} PRIMARY KEY, dropped {INT} NOT NULL DEFAULT 0, duplicates {INT} NOT NULL DEFAULT 0);
