use crate::api::apps::grants::triggers as grant_triggers;
use std::sync::LazyLock;

use super::pool::{Db, is_sqlite};

/// The tables and indexes of both databases. `{ID}` is the identity key column type, `{INT}` a
/// 64-bit integer, `{BYTES}` a byte string and `{INTS}` a list of integers.
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS fed_hosts(host TEXT PRIMARY KEY, record TEXT NOT NULL, updated_at {INT} NOT NULL);
CREATE INDEX IF NOT EXISTS idx_fed_hosts_updated ON fed_hosts(updated_at,host);
CREATE TABLE IF NOT EXISTS fed_call_proofs(
  host TEXT NOT NULL REFERENCES fed_hosts(host) ON DELETE CASCADE,
  kid TEXT NOT NULL, PRIMARY KEY(host,kid));
CREATE INDEX IF NOT EXISTS idx_fed_call_proofs_kid ON fed_call_proofs(kid,host);
CREATE TABLE IF NOT EXISTS fed_replays(origin TEXT NOT NULL, jti TEXT NOT NULL, expires_at {INT} NOT NULL, PRIMARY KEY(origin,jti));
CREATE INDEX IF NOT EXISTS idx_fed_replays_expiry ON fed_replays(expires_at);
CREATE TABLE IF NOT EXISTS fed_cache(host TEXT NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('profile','invite','directory','icon_grant')), key TEXT NOT NULL, value {BYTES} NOT NULL, fetched_at {INT} NOT NULL, expires_at {INT} NOT NULL, PRIMARY KEY(host,kind,key));
CREATE INDEX IF NOT EXISTS idx_fed_cache_expires ON fed_cache(expires_at);
CREATE TABLE IF NOT EXISTS fed_blobs(sha256 TEXT PRIMARY KEY, host TEXT NOT NULL, mime TEXT NOT NULL CHECK(mime IN ('image/png','image/jpeg','image/gif','image/webp')), size {INT} NOT NULL, data {BYTES} NOT NULL, fetched_at {INT} NOT NULL, used_at {INT} NOT NULL);
CREATE INDEX IF NOT EXISTS idx_fed_blobs_used ON fed_blobs(used_at);
CREATE TABLE IF NOT EXISTS profiles(
  id {ID}, name TEXT NOT NULL, name_key TEXT NOT NULL UNIQUE, label TEXT, message TEXT,
  is_default {INT} NOT NULL DEFAULT 0, position {INT} NOT NULL DEFAULT 0, archived_at {INT},
  source TEXT NOT NULL DEFAULT 'site' CHECK(source IN ('site','file')), config_key TEXT UNIQUE,
  rev {INT} NOT NULL DEFAULT 1, created_by TEXT, created_at {INT} NOT NULL, updated_at {INT} NOT NULL);
CREATE UNIQUE INDEX IF NOT EXISTS idx_profiles_default ON profiles(is_default) WHERE is_default = 1;
CREATE TABLE IF NOT EXISTS profile_values(
  profile_id {INT} NOT NULL REFERENCES profiles(id) ON DELETE CASCADE,
  key TEXT NOT NULL, value TEXT NOT NULL, PRIMARY KEY(profile_id, key));
CREATE TABLE IF NOT EXISTS user_policy(
  uid {INT} NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL, set_by TEXT, set_at {INT} NOT NULL,
  source TEXT NOT NULL DEFAULT 'site' CHECK(source IN ('site','file')), PRIMARY KEY(uid, key));
CREATE TABLE IF NOT EXISTS profile_jobs(
  id {ID}, profile_id {INT}, uid {INT}, kind TEXT NOT NULL CHECK(kind IN ('apply','join','leave','move')),
  server TEXT, target_profile {INT}, keep_current {INT} NOT NULL DEFAULT 0, cursor TEXT NOT NULL DEFAULT '',
  total {INT} NOT NULL DEFAULT 0, done {INT} NOT NULL DEFAULT 0, skipped {INT} NOT NULL DEFAULT 0,
  status TEXT NOT NULL DEFAULT 'running' CHECK(status IN ('running','paused','done','failed')),
  note TEXT, actor TEXT, claimed_at {INT} NOT NULL DEFAULT 0, created_at {INT} NOT NULL, finished_at {INT});
CREATE INDEX IF NOT EXISTS idx_profile_jobs_claim ON profile_jobs(status, claimed_at);
CREATE TABLE IF NOT EXISTS profile_job_targets(
  job_id {INT} NOT NULL REFERENCES profile_jobs(id) ON DELETE CASCADE,
  uid {INT} NOT NULL, policy_rev {INT} NOT NULL, PRIMARY KEY(job_id,uid));
CREATE INDEX IF NOT EXISTS idx_profile_job_targets_uid ON profile_job_targets(uid,job_id);
CREATE INDEX IF NOT EXISTS idx_profile_jobs_uid ON profile_jobs(uid,id) WHERE uid IS NOT NULL;
CREATE TABLE IF NOT EXISTS config_users(name TEXT PRIMARY KEY, uid {INT}, first_seen {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS registration_codes(
  id {ID}, label TEXT, lookup TEXT NOT NULL UNIQUE, profile_id {INT} REFERENCES profiles(id),
  max_uses {INT}, uses {INT} NOT NULL DEFAULT 0, expires_at {INT}, revoked_at {INT}, used_up_at {INT},
  grants_site_admin {INT} NOT NULL DEFAULT 0, note TEXT, created_by TEXT, created_at {INT} NOT NULL,
  source TEXT NOT NULL DEFAULT 'site' CHECK(source IN ('site','file','console')), config_key TEXT,
  CHECK(max_uses IS NULL OR max_uses > 0), CHECK(uses >= 0),
  CHECK(grants_site_admin = 0 OR (source = 'console' AND max_uses IS NOT NULL AND max_uses = 1)));
CREATE UNIQUE INDEX IF NOT EXISTS idx_registration_codes_config ON registration_codes(config_key) WHERE config_key IS NOT NULL AND revoked_at IS NULL;
CREATE INDEX IF NOT EXISTS idx_registration_codes_profile ON registration_codes(profile_id) WHERE profile_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_registration_codes_live ON registration_codes(revoked_at, created_at, id);
CREATE TABLE IF NOT EXISTS registration_uses(
  code_id {INT} NOT NULL REFERENCES registration_codes(id), uid {INT} NOT NULL, username TEXT NOT NULL,
  created_at {INT} NOT NULL, PRIMARY KEY(code_id, uid));
CREATE INDEX IF NOT EXISTS idx_registration_uses_uid ON registration_uses(uid);
CREATE TABLE IF NOT EXISTS users(
  username TEXT PRIMARY KEY, display_name TEXT NOT NULL, password_hash TEXT NOT NULL,
  password_kind TEXT NOT NULL CHECK(password_kind IN ('text','words')),
  avatar_kind TEXT NOT NULL CHECK(avatar_kind IN ('identicon','color')), avatar_color TEXT, avatar_image TEXT, banner_color TEXT, bio TEXT,
  is_site_admin {INT} NOT NULL DEFAULT 0, site_admin_at {INT}, site_admin_by TEXT, site_admin_source TEXT, site_admin_locked {INT} NOT NULL DEFAULT 0,
  appear_offline {INT} NOT NULL DEFAULT 0, created_at {INT} NOT NULL, presence_seq {INT} NOT NULL DEFAULT 0, recovery_pub TEXT, recovery_set_at {INT}, suspended_at {INT}, username_key TEXT, username_key_alt TEXT, bio_sealed {BYTES}, reply_preference TEXT, uid {INT}, totp_at {INT}, profile_updated_at {INT},
  profile_id {INT} REFERENCES profiles(id), profile_source TEXT, policy_rev {INT} NOT NULL DEFAULT 0, policy_locked {INT} NOT NULL DEFAULT 0, registered_with {INT});
CREATE TABLE IF NOT EXISTS account_uids(uid {ID}, created_at {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS account_factors(id {ID}, uid {INT} NOT NULL, kind TEXT NOT NULL, label TEXT, secret_sealed {BYTES}, data TEXT, last_step {INT} NOT NULL DEFAULT -1, created_at {INT} NOT NULL, last_used_at {INT});
CREATE INDEX IF NOT EXISTS idx_account_factors_uid ON account_factors(uid, kind);
CREATE UNIQUE INDEX IF NOT EXISTS idx_account_factors_totp ON account_factors(uid) WHERE kind = 'totp';
CREATE TABLE IF NOT EXISTS recovery_codes(uid {INT} NOT NULL, key TEXT NOT NULL, created_at {INT} NOT NULL, used_at {INT}, PRIMARY KEY(uid, key));
CREATE TABLE IF NOT EXISTS second_factor_failures(uid {INT} NOT NULL, grp TEXT NOT NULL, hour_start {INT} NOT NULL, hour {INT} NOT NULL, day {INT} NOT NULL, day_count {INT} NOT NULL, PRIMARY KEY(uid, grp));
CREATE INDEX IF NOT EXISTS idx_second_factor_failures_day ON second_factor_failures(day);
CREATE TABLE IF NOT EXISTS trusted_devices(id TEXT PRIMARY KEY, uid {INT} NOT NULL, key TEXT NOT NULL UNIQUE, label TEXT NOT NULL, created_at {INT} NOT NULL, last_used_at {INT}, expires_at {INT} NOT NULL);
CREATE INDEX IF NOT EXISTS idx_trusted_devices_uid ON trusted_devices(uid, created_at);
CREATE INDEX IF NOT EXISTS idx_trusted_devices_expires ON trusted_devices(expires_at);
CREATE TABLE IF NOT EXISTS protection_grace(uid {INT} NOT NULL, key TEXT NOT NULL, required_since {INT} NOT NULL, grace_until {INT}, notified_at {INT}, PRIMARY KEY(uid, key));
CREATE INDEX IF NOT EXISTS idx_protection_grace_key ON protection_grace(key, required_since);
CREATE TABLE IF NOT EXISTS tokens(token TEXT PRIMARY KEY, username TEXT NOT NULL, created_at {INT} NOT NULL, last_used_at {INT} NOT NULL DEFAULT 0, sso_provider TEXT, sso_sid TEXT, sso_two_factor TEXT, session_id TEXT, client_label TEXT, sign_in_method TEXT, first_address TEXT, first_network TEXT, last_address TEXT, last_network TEXT, address_at {INT}, notice_id TEXT, notice_client TEXT, notice_at {INT}, amr TEXT NOT NULL DEFAULT 'pwd', auth_time {INT});
CREATE TABLE IF NOT EXISTS oauth_keys(kid TEXT PRIMARY KEY, alg TEXT NOT NULL, private_sealed {BYTES}, public_jwk TEXT NOT NULL, created_at {INT} NOT NULL, active_from {INT}, retire_at {INT}, retired_at {INT}, from_env {INT} NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS pairwise_keys(version {INT} PRIMARY KEY, key_sealed {BYTES} NOT NULL, created_at {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS cimd_documents(url TEXT PRIMARY KEY, fetched_at {INT} NOT NULL, settings TEXT NOT NULL, keys_json TEXT, logo {BYTES}, adopted_by {INT});
CREATE INDEX IF NOT EXISTS idx_cimd_documents_fetched ON cimd_documents(fetched_at) WHERE adopted_by IS NULL;
CREATE TABLE IF NOT EXISTS client_jtis(app_id TEXT NOT NULL, jti TEXT NOT NULL, expires_at {INT} NOT NULL, PRIMARY KEY(app_id,jti));
CREATE INDEX IF NOT EXISTS idx_client_jtis_expires ON client_jtis(expires_at);
CREATE TABLE IF NOT EXISTS applications(id TEXT PRIMARY KEY, kind TEXT NOT NULL CHECK(kind IN ('oauth','proxy')), source TEXT NOT NULL DEFAULT 'site', name TEXT NOT NULL, description TEXT, icon_kind TEXT NOT NULL DEFAULT 'identicon', icon_color TEXT, homepage_url TEXT, privacy_url TEXT, terms_url TEXT, initiate_login_uri TEXT, client_type TEXT NOT NULL DEFAULT 'confidential', redirect_uris TEXT NOT NULL DEFAULT '[]', post_logout_uris TEXT NOT NULL DEFAULT '[]', backchannel_uri TEXT, backchannel_session {INT} NOT NULL DEFAULT 0, scopes TEXT NOT NULL DEFAULT '[\"openid\",\"profile\"]', optional_scopes TEXT NOT NULL DEFAULT '[]', scopes_off TEXT NOT NULL DEFAULT '[]', grant_types TEXT NOT NULL DEFAULT '[\"authorization_code\",\"refresh_token\"]', require_par {INT} NOT NULL DEFAULT 0, id_token_alg TEXT NOT NULL DEFAULT 'RS256', subject_group TEXT NOT NULL, subject_key_v {INT} NOT NULL, proxy TEXT, metadata_url TEXT UNIQUE, jwks_uri TEXT, verified_at {INT}, paused_at {INT}, paused_by TEXT, orphaned_at {INT}, owners_active_since {INT} NOT NULL DEFAULT 0, rev {INT} NOT NULL DEFAULT 1, identity_rev {INT} NOT NULL DEFAULT 1, redirects_rev {INT} NOT NULL DEFAULT 1, may_ask_admin {INT} NOT NULL DEFAULT 0, activity_rows {INT} NOT NULL DEFAULT 0, created_by {INT}, created_at {INT} NOT NULL, updated_at {INT} NOT NULL, deleted_at {INT});
CREATE INDEX IF NOT EXISTS idx_applications_orphaned ON applications(orphaned_at) WHERE orphaned_at IS NOT NULL;
CREATE TABLE IF NOT EXISTS application_admin_requests(app_id TEXT PRIMARY KEY, status TEXT NOT NULL CHECK(status IN ('pending','approved','declined','withdrawn')), requested_at {INT} NOT NULL, identity_rev {INT} NOT NULL, answered_at {INT});
CREATE INDEX IF NOT EXISTS idx_application_admin_requests_pending ON application_admin_requests(requested_at) WHERE status='pending';
CREATE TABLE IF NOT EXISTS application_name_keys(key TEXT PRIMARY KEY, app_id TEXT NOT NULL, held_until {INT});
CREATE TABLE IF NOT EXISTS application_icons(app_id TEXT PRIMARY KEY, data {BYTES} NOT NULL, updated_at {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS application_secrets(id TEXT PRIMARY KEY, app_id TEXT NOT NULL, key TEXT NOT NULL UNIQUE, created_by {INT}, created_at {INT} NOT NULL, last_used_at {INT}, revoked_at {INT});
CREATE INDEX IF NOT EXISTS idx_application_secrets_app ON application_secrets(app_id);
CREATE TABLE IF NOT EXISTS application_audit(id {ID}, app_id TEXT NOT NULL, at {INT} NOT NULL, actor {INT}, action TEXT NOT NULL, detail TEXT NOT NULL DEFAULT '{}');
CREATE INDEX IF NOT EXISTS idx_application_audit_app ON application_audit(app_id, id);
CREATE INDEX IF NOT EXISTS idx_application_audit_at ON application_audit(at);
CREATE INDEX IF NOT EXISTS idx_application_audit_actor ON application_audit(actor,at);
CREATE TABLE IF NOT EXISTS application_members(app_id TEXT NOT NULL, uid {INT} NOT NULL, seat TEXT NOT NULL DEFAULT '', role TEXT NOT NULL, state TEXT NOT NULL, added_by {INT}, added_at {INT} NOT NULL, expires_at {INT}, inactive_since {INT}, PRIMARY KEY(app_id, uid, seat));
CREATE UNIQUE INDEX IF NOT EXISTS idx_application_members_one_seat ON application_members(app_id) WHERE seat <> '';
CREATE INDEX IF NOT EXISTS idx_application_members_uid ON application_members(uid, role);
CREATE INDEX IF NOT EXISTS idx_application_members_seat ON application_members(seat) WHERE seat <> '';
CREATE TABLE IF NOT EXISTS application_proposals(id {ID}, app_id TEXT NOT NULL, change TEXT NOT NULL, field TEXT, payload TEXT NOT NULL, target {INT}, proposer {INT} NOT NULL, status TEXT NOT NULL DEFAULT 'open', base_rev {INT} NOT NULL, created_at {INT} NOT NULL, closed_at {INT});
CREATE INDEX IF NOT EXISTS idx_application_proposals_open ON application_proposals(app_id, status);
CREATE TABLE IF NOT EXISTS application_votes(proposal_id {INT} NOT NULL REFERENCES application_proposals(id) ON DELETE CASCADE, uid {INT} NOT NULL, yes {INT} NOT NULL, at {INT} NOT NULL, PRIMARY KEY(proposal_id, uid));
CREATE TABLE IF NOT EXISTS application_removals(id {ID}, app_id TEXT NOT NULL, change TEXT NOT NULL, payload TEXT NOT NULL, by_uid {INT} NOT NULL, at {INT} NOT NULL, restored_at {INT});
CREATE INDEX IF NOT EXISTS idx_application_removals_app ON application_removals(app_id, at);
CREATE INDEX IF NOT EXISTS idx_applications_creator ON applications(created_by, created_at);
CREATE INDEX IF NOT EXISTS idx_application_secrets_creator ON application_secrets(created_by, created_at);
CREATE INDEX IF NOT EXISTS idx_application_keys_held ON application_name_keys(held_until) WHERE held_until IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_application_keys_app ON application_name_keys(app_id);
CREATE TABLE IF NOT EXISTS grants(id {ID}, uid {INT} NOT NULL, app_id TEXT, kind TEXT NOT NULL, name TEXT, scopes TEXT NOT NULL, servers TEXT, joins TEXT, hosts TEXT NOT NULL DEFAULT '[]', level TEXT, register_apps {INT} NOT NULL DEFAULT 0, e2ee_device_id TEXT, app_rev {INT} NOT NULL DEFAULT 0, created_at {INT} NOT NULL, updated_at {INT} NOT NULL, last_used_at {INT}, last_address TEXT, last_network TEXT, address_at {INT}, trust_used {INT}, trust_until {INT}, expires_at {INT}, revoked_at {INT}, ended_reason TEXT);
CREATE UNIQUE INDEX IF NOT EXISTS idx_grants_app ON grants(uid, app_id) WHERE kind = 'application' AND revoked_at IS NULL;
CREATE INDEX IF NOT EXISTS idx_grants_uid ON grants(uid, kind);
CREATE INDEX IF NOT EXISTS idx_grants_app_id ON grants(app_id) WHERE app_id IS NOT NULL;
CREATE TABLE IF NOT EXISTS grant_activity(id {ID}, grant_id {INT} NOT NULL REFERENCES grants(id) ON DELETE CASCADE, at {INT} NOT NULL, action TEXT NOT NULL, place TEXT, target TEXT, detail TEXT NOT NULL DEFAULT '{}');
CREATE INDEX IF NOT EXISTS idx_grant_activity_grant ON grant_activity(grant_id,id);
CREATE INDEX IF NOT EXISTS idx_grant_activity_at ON grant_activity(at);
CREATE TABLE IF NOT EXISTS grant_reads(grant_id {INT} NOT NULL REFERENCES grants(id) ON DELETE CASCADE, day {INT} NOT NULL, scope TEXT NOT NULL, count {INT} NOT NULL, PRIMARY KEY(grant_id,day,scope));
CREATE INDEX IF NOT EXISTS idx_grant_reads_day ON grant_reads(day);
CREATE TABLE IF NOT EXISTS grant_activity_days(grant_id {INT} NOT NULL REFERENCES grants(id) ON DELETE CASCADE, day {INT} NOT NULL, action TEXT NOT NULL, place TEXT NOT NULL DEFAULT '', count {INT} NOT NULL, PRIMARY KEY(grant_id,day,action,place));
CREATE INDEX IF NOT EXISTS idx_grant_activity_days_day ON grant_activity_days(day);
CREATE TABLE IF NOT EXISTS grant_sessions(sid TEXT PRIMARY KEY, grant_id {INT} NOT NULL REFERENCES grants(id) ON DELETE CASCADE, token_id TEXT, code_key TEXT UNIQUE, avatar_key TEXT, provider_mfa {INT} NOT NULL DEFAULT 0, created_at {INT} NOT NULL, ended_at {INT});
CREATE INDEX IF NOT EXISTS idx_grant_sessions_token ON grant_sessions(token_id) WHERE token_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_grant_sessions_grant ON grant_sessions(grant_id);
CREATE INDEX IF NOT EXISTS idx_grant_sessions_avatar ON grant_sessions(avatar_key) WHERE avatar_key IS NOT NULL;
CREATE TABLE IF NOT EXISTS proxy_hosts(host TEXT PRIMARY KEY, app_id TEXT NOT NULL REFERENCES applications(id) ON DELETE CASCADE);
CREATE INDEX IF NOT EXISTS proxy_hosts_app ON proxy_hosts(app_id);
CREATE TABLE IF NOT EXISTS proxy_rule_accounts(app_id TEXT NOT NULL REFERENCES applications(id) ON DELETE CASCADE, uid {INT} NOT NULL, PRIMARY KEY(app_id,uid));
CREATE TABLE IF NOT EXISTS proxy_sessions(key TEXT PRIMARY KEY, app_id TEXT NOT NULL REFERENCES applications(id) ON DELETE CASCADE, grant_id {INT} NOT NULL REFERENCES grants(id) ON DELETE CASCADE, uid {INT} NOT NULL, host TEXT NOT NULL, sid TEXT NOT NULL REFERENCES grant_sessions(sid) ON DELETE CASCADE, provider TEXT NOT NULL REFERENCES tokens(token) ON DELETE CASCADE ON UPDATE CASCADE, two_kinds {INT} NOT NULL, created_at {INT} NOT NULL, last_seen_at {INT} NOT NULL, expires_at {INT} NOT NULL);
CREATE INDEX IF NOT EXISTS proxy_sessions_app ON proxy_sessions(app_id);
CREATE INDEX IF NOT EXISTS proxy_sessions_grant ON proxy_sessions(grant_id);
CREATE INDEX IF NOT EXISTS proxy_sessions_provider ON proxy_sessions(provider);
CREATE INDEX IF NOT EXISTS proxy_sessions_sid ON proxy_sessions(sid);
CREATE INDEX IF NOT EXISTS proxy_sessions_expiry ON proxy_sessions(expires_at);
CREATE TABLE IF NOT EXISTS logout_destinations(id {ID}, app_id TEXT UNIQUE NOT NULL REFERENCES applications(id) ON DELETE CASCADE);
CREATE TABLE IF NOT EXISTS logout_grants(grant_id {INT} PRIMARY KEY REFERENCES grants(id) ON DELETE CASCADE, hook_id {INT} NOT NULL REFERENCES logout_destinations(id) ON DELETE CASCADE, subject TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS idx_logout_grants_hook ON logout_grants(hook_id);
CREATE TABLE IF NOT EXISTS logout_watches(sid TEXT PRIMARY KEY REFERENCES grant_sessions(sid) ON DELETE CASCADE, grant_id {INT} NOT NULL REFERENCES logout_grants(grant_id) ON DELETE CASCADE, provider TEXT REFERENCES tokens(token) ON DELETE SET NULL ON UPDATE CASCADE);
CREATE INDEX IF NOT EXISTS idx_logout_watches_provider ON logout_watches(provider);
CREATE INDEX IF NOT EXISTS idx_logout_watches_grant ON logout_watches(grant_id);
CREATE TABLE IF NOT EXISTS logout_deliveries(id {ID}, hook_id {INT} NOT NULL REFERENCES logout_destinations(id) ON DELETE CASCADE, target TEXT, subject TEXT, sid TEXT, status TEXT NOT NULL DEFAULT 'pending', attempts {INT} NOT NULL DEFAULT 0, next_at {INT} NOT NULL, claimed_at {INT} NOT NULL DEFAULT 0, last_code {INT}, last_error TEXT, created_at {INT} NOT NULL, finished_at {INT});
CREATE INDEX IF NOT EXISTS idx_logout_deliveries_due ON logout_deliveries(next_at,hook_id) WHERE status='pending';
CREATE INDEX IF NOT EXISTS idx_logout_deliveries_history ON logout_deliveries(hook_id,id);
CREATE INDEX IF NOT EXISTS idx_logout_deliveries_finished ON logout_deliveries(finished_at) WHERE finished_at IS NOT NULL;
CREATE TABLE IF NOT EXISTS grant_tokens(key TEXT PRIMARY KEY, grant_id {INT} NOT NULL REFERENCES grants(id) ON DELETE CASCADE, kind TEXT NOT NULL, family TEXT, sid TEXT, scopes TEXT NOT NULL, offline {INT} NOT NULL DEFAULT 0, auth_time {INT}, amr TEXT, successor TEXT, family_started_at {INT}, created_at {INT} NOT NULL, expires_at {INT}, used_at {INT}, revoked_at {INT});
CREATE INDEX IF NOT EXISTS idx_grant_tokens_grant ON grant_tokens(grant_id, kind);
CREATE INDEX IF NOT EXISTS idx_grant_tokens_family ON grant_tokens(family) WHERE family IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_grant_tokens_sid ON grant_tokens(sid) WHERE sid IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_grant_tokens_expires ON grant_tokens(expires_at);
CREATE TABLE IF NOT EXISTS auth_pending(id TEXT PRIMARY KEY, kind TEXT NOT NULL, lookup TEXT, uid {INT}, app_id TEXT, device_group TEXT, data_sealed {BYTES} NOT NULL, tries {INT} NOT NULL DEFAULT 0, created_at {INT} NOT NULL, expires_at {INT} NOT NULL);
CREATE INDEX IF NOT EXISTS idx_auth_pending_expires ON auth_pending(expires_at);
CREATE INDEX IF NOT EXISTS idx_auth_pending_account ON auth_pending(uid, kind);
CREATE UNIQUE INDEX IF NOT EXISTS idx_auth_pending_lookup ON auth_pending(lookup) WHERE lookup IS NOT NULL;
CREATE TABLE IF NOT EXISTS device_code_misses(key TEXT PRIMARY KEY, misses {INT} NOT NULL, expires_at {INT} NOT NULL);
CREATE INDEX IF NOT EXISTS idx_device_code_misses_expires ON device_code_misses(expires_at);
CREATE TABLE IF NOT EXISTS push_subscriptions(id {ID}, username TEXT NOT NULL REFERENCES users(username) ON DELETE CASCADE, session_key TEXT NOT NULL REFERENCES tokens(token) ON DELETE CASCADE, device TEXT NOT NULL, transport TEXT NOT NULL DEFAULT 'web', endpoint_hash TEXT NOT NULL, service TEXT NOT NULL, attachment {BYTES} NOT NULL, label TEXT NOT NULL, previews {INT} NOT NULL DEFAULT 0, sound {INT} NOT NULL DEFAULT 1, created_at {INT} NOT NULL, last_ok {INT}, expires_at {INT}, UNIQUE(username, device), UNIQUE(username, endpoint_hash));
CREATE TABLE IF NOT EXISTS push_pace(username TEXT PRIMARY KEY REFERENCES users(username) ON DELETE CASCADE, minute {INT} NOT NULL, used {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS push_rules(username TEXT PRIMARY KEY REFERENCES users(username) ON DELETE CASCADE, revision {INT} NOT NULL, document TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS push_wake_routes(target TEXT NOT NULL, subscription {INT} NOT NULL REFERENCES push_subscriptions(id) ON DELETE CASCADE, changed_at {INT} NOT NULL, expires_at {INT} NOT NULL, PRIMARY KEY(target,subscription));
CREATE INDEX IF NOT EXISTS idx_push_wake_devices ON push_wake_routes(subscription);
CREATE INDEX IF NOT EXISTS idx_push_wake_expiry ON push_wake_routes(expires_at);
CREATE TABLE IF NOT EXISTS push_wake_accept(target TEXT NOT NULL,subscription {INT} NOT NULL,sender TEXT NOT NULL,PRIMARY KEY(target,subscription,sender),FOREIGN KEY(target,subscription) REFERENCES push_wake_routes(target,subscription) ON DELETE CASCADE);
CREATE INDEX IF NOT EXISTS idx_push_wake_recipient ON push_wake_accept(target,sender);
CREATE TABLE IF NOT EXISTS push_wake_nonces(nonce TEXT PRIMARY KEY,expires_at {INT} NOT NULL);
CREATE INDEX IF NOT EXISTS idx_push_wake_nonce_expiry ON push_wake_nonces(expires_at);
CREATE TABLE IF NOT EXISTS push_wake_pace(bucket TEXT PRIMARY KEY,minute {INT} NOT NULL,used {INT} NOT NULL);
CREATE INDEX IF NOT EXISTS idx_push_wake_minute ON push_wake_pace(minute);
CREATE TABLE IF NOT EXISTS push_jobs(id {ID}, subscription {INT} NOT NULL REFERENCES push_subscriptions(id) ON DELETE CASCADE, event_key TEXT NOT NULL, kind TEXT NOT NULL, reference TEXT NOT NULL, created_at {INT} NOT NULL, expires_at {INT} NOT NULL, available_at {INT} NOT NULL, attempts {INT} NOT NULL DEFAULT 0, UNIQUE(subscription, event_key));
CREATE INDEX IF NOT EXISTS idx_push_subscriptions_session ON push_subscriptions(session_key);
CREATE INDEX IF NOT EXISTS idx_push_jobs_due ON push_jobs(available_at, id);
CREATE INDEX IF NOT EXISTS idx_push_jobs_expiry ON push_jobs(expires_at);
CREATE INDEX IF NOT EXISTS idx_push_subscription_expiry ON push_subscriptions(expires_at) WHERE expires_at IS NOT NULL;
CREATE TABLE IF NOT EXISTS login_attempts(username TEXT PRIMARY KEY, day TEXT NOT NULL, count {INT} NOT NULL, last_at {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS change_attempts(session TEXT PRIMARY KEY, day TEXT NOT NULL, failures {INT} NOT NULL, last_at {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS recovery_challenges(nonce TEXT PRIMARY KEY, username TEXT NOT NULL, expires_at {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS p2p_backups(username TEXT NOT NULL, ik TEXT NOT NULL, version {INT} NOT NULL, size {INT} NOT NULL, updated_at {INT} NOT NULL, data {BYTES} NOT NULL, data_sealed {BYTES}, PRIMARY KEY(username, ik, version));
CREATE TABLE IF NOT EXISTS p2p_backup_seq(username TEXT NOT NULL, ik TEXT NOT NULL, latest {INT} NOT NULL, PRIMARY KEY(username, ik));
CREATE TABLE IF NOT EXISTS p2p_identities(username TEXT NOT NULL, ik TEXT NOT NULL, record TEXT NOT NULL, updated_at {INT} NOT NULL, PRIMARY KEY(username, ik));
CREATE TABLE IF NOT EXISTS p2p_listings(room TEXT NOT NULL, username TEXT NOT NULL REFERENCES users(username) ON DELETE CASCADE ON UPDATE CASCADE, ik TEXT NOT NULL, name TEXT NOT NULL, about TEXT NOT NULL DEFAULT '', by_name TEXT NOT NULL DEFAULT '', mode TEXT NOT NULL CHECK(mode IN ('name','password')), peers TEXT NOT NULL, sig TEXT NOT NULL, signed_at {INT} NOT NULL, refreshed_at {INT} NOT NULL, created_at {INT} NOT NULL, PRIMARY KEY(room, username));
CREATE INDEX IF NOT EXISTS idx_p2p_listings_refreshed ON p2p_listings(refreshed_at);
CREATE INDEX IF NOT EXISTS idx_p2p_listings_username ON p2p_listings(username);
CREATE TABLE IF NOT EXISTS p2p_hooks(id {ID}, username TEXT NOT NULL REFERENCES users(username) ON DELETE CASCADE ON UPDATE CASCADE, ik TEXT NOT NULL, room TEXT NOT NULL, hook TEXT NOT NULL, token_hash TEXT NOT NULL, created_at {INT} NOT NULL, last_used_at {INT}, UNIQUE(username, room, hook));
CREATE TABLE IF NOT EXISTS p2p_hook_posts(id {ID}, hook_id {INT} NOT NULL REFERENCES p2p_hooks(id) ON DELETE CASCADE, body TEXT, body_sealed {BYTES}, created_at {INT} NOT NULL, expires_at {INT} NOT NULL);
CREATE INDEX IF NOT EXISTS idx_p2p_hook_posts_hook ON p2p_hook_posts(hook_id, id);
CREATE INDEX IF NOT EXISTS idx_p2p_hook_posts_expiry ON p2p_hook_posts(expires_at);
CREATE TABLE IF NOT EXISTS room_publications(id TEXT PRIMARY KEY, room TEXT NOT NULL UNIQUE, bridge_ik TEXT NOT NULL, read {INT} NOT NULL DEFAULT 0, chat {INT} NOT NULL DEFAULT 0, voice {INT} NOT NULL DEFAULT 0, name TEXT NOT NULL DEFAULT '', created_at {INT} NOT NULL, updated_at {INT} NOT NULL);
CREATE INDEX IF NOT EXISTS idx_room_publications_created ON room_publications(created_at);
CREATE TABLE IF NOT EXISTS room_widgets(id TEXT PRIMARY KEY, publication TEXT NOT NULL REFERENCES room_publications(id) ON DELETE CASCADE, frame TEXT NOT NULL, ch TEXT NOT NULL, mode TEXT NOT NULL, enabled {INT} NOT NULL DEFAULT 0, composer {INT} NOT NULL DEFAULT 0, origins TEXT NOT NULL DEFAULT '[]', rev {INT} NOT NULL DEFAULT 0, revision TEXT NOT NULL, UNIQUE(publication, frame));
CREATE TABLE IF NOT EXISTS room_guest_sessions(secret TEXT PRIMARY KEY, publication TEXT NOT NULL REFERENCES room_publications(id) ON DELETE CASCADE, author TEXT NOT NULL, address TEXT NOT NULL, last_used {INT} NOT NULL, blocked_until {INT} NOT NULL DEFAULT 0, UNIQUE(publication, author));
CREATE INDEX IF NOT EXISTS room_guest_address ON room_guest_sessions(publication, address, blocked_until);
CREATE INDEX IF NOT EXISTS room_guest_expiry ON room_guest_sessions(last_used);
CREATE TABLE IF NOT EXISTS p2p_out_hooks(id {ID}, username TEXT NOT NULL REFERENCES users(username) ON DELETE CASCADE ON UPDATE CASCADE, ik TEXT NOT NULL, room TEXT NOT NULL, hook TEXT NOT NULL, url TEXT NOT NULL, events TEXT NOT NULL, secret TEXT NOT NULL DEFAULT '', secret_sealed {BYTES}, enabled {INT} NOT NULL DEFAULT 1, disabled_at {INT}, disabled_reason TEXT, failures {INT} NOT NULL DEFAULT 0, created_at {INT} NOT NULL, UNIQUE(username, room, hook));
CREATE TABLE IF NOT EXISTS p2p_out_deliveries(id {ID}, hook_id {INT} NOT NULL REFERENCES p2p_out_hooks(id) ON DELETE CASCADE, event TEXT NOT NULL, event_key TEXT NOT NULL, payload TEXT, payload_sealed {BYTES}, status TEXT NOT NULL DEFAULT 'pending', attempts {INT} NOT NULL DEFAULT 0, last_code {INT}, last_ms {INT}, last_error TEXT, next_at {INT} NOT NULL, claimed_at {INT} NOT NULL DEFAULT 0, created_at {INT} NOT NULL, finished_at {INT}, UNIQUE(hook_id, event_key));
CREATE INDEX IF NOT EXISTS idx_p2p_out_deliveries_due ON p2p_out_deliveries(status, next_at);
CREATE INDEX IF NOT EXISTS idx_p2p_out_deliveries_created ON p2p_out_deliveries(created_at);
CREATE TABLE IF NOT EXISTS instance_audit(id {ID}, at {INT} NOT NULL, actor TEXT, action TEXT NOT NULL, target TEXT, detail TEXT NOT NULL DEFAULT '{}');
CREATE TABLE IF NOT EXISTS temp_passwords(username TEXT PRIMARY KEY, issued_at {INT} NOT NULL, expires_at {INT}, issued_by TEXT);
CREATE TABLE IF NOT EXISTS brand_assets(kind TEXT PRIMARY KEY, bytes {BYTES} NOT NULL, etag TEXT NOT NULL, updated_at {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS announcements(id TEXT PRIMARY KEY, message TEXT NOT NULL, starts_at {INT} NOT NULL, ends_at {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS announcement_dismissals(username TEXT NOT NULL REFERENCES users(username) ON DELETE CASCADE, announcement_id TEXT NOT NULL REFERENCES announcements(id) ON DELETE CASCADE, PRIMARY KEY(username, announcement_id));
CREATE INDEX IF NOT EXISTS idx_announcement_dismissals_announcement ON announcement_dismissals(announcement_id);
CREATE TABLE IF NOT EXISTS banned_usernames(username TEXT PRIMARY KEY, username_key TEXT, username_key_alt TEXT);
CREATE TABLE IF NOT EXISTS pending_purges(kind TEXT NOT NULL, key TEXT NOT NULL, created_at {INT} NOT NULL, claimed_at {INT} NOT NULL DEFAULT 0, self_requested {INT} NOT NULL DEFAULT 0, PRIMARY KEY(kind, key));
CREATE TABLE IF NOT EXISTS servers(name TEXT PRIMARY KEY, display_name TEXT NOT NULL, creator TEXT, password_hash TEXT, password_scope TEXT, member_count {INT} NOT NULL DEFAULT 0, banner_color TEXT, name_color TEXT, system_channel_id {INT}, join_messages {INT} NOT NULL DEFAULT 1, leave_messages {INT} NOT NULL DEFAULT 1, layout_version {INT} NOT NULL DEFAULT 0, created_at {INT} NOT NULL, upload_expiry {INT}, upload_expiry_by TEXT, public_read {INT}, guest_voice {INT} NOT NULL DEFAULT 1, guest_voice_opt_in {INT} NOT NULL DEFAULT 0, guest_chat_opt_in {INT} NOT NULL DEFAULT 0, members_visible {INT} NOT NULL DEFAULT 1, join_mode TEXT, listed {INT} NOT NULL DEFAULT 1, profiles_mode TEXT NOT NULL DEFAULT 'all' CHECK(profiles_mode IN ('all','no_names','off')), description TEXT, icon_kind TEXT, everyone_perms {INT}, roles_version {INT} NOT NULL DEFAULT 0, roles_order_confirmed {INT} NOT NULL DEFAULT 0, seal {INT} NOT NULL DEFAULT 0, seal_since {INT}, seal_forced {INT} NOT NULL DEFAULT 0, hide_members {INT} NOT NULL DEFAULT 0, icon_image TEXT, joins_paused_at {INT}, joins_paused_until {INT}, raid_until {INT}, automations_paused {INT} NOT NULL DEFAULT 0, automations_version {INT} NOT NULL DEFAULT 0, guards_timed_with TEXT, role_memory_by TEXT, mod_totp {INT} NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS registration_code_servers(
  code_id {INT} NOT NULL REFERENCES registration_codes(id) ON DELETE CASCADE,
  server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, PRIMARY KEY(code_id, server));
CREATE INDEX IF NOT EXISTS idx_registration_code_servers_server ON registration_code_servers(server);
CREATE TABLE IF NOT EXISTS profile_servers(
  profile_id {INT} NOT NULL REFERENCES profiles(id) ON DELETE CASCADE,
  server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE,
  listed {INT} NOT NULL DEFAULT 0, auto_join {INT} NOT NULL DEFAULT 0, PRIMARY KEY(profile_id, server));
CREATE INDEX IF NOT EXISTS idx_profile_servers_server ON profile_servers(server);
CREATE TABLE IF NOT EXISTS fed_people(
  name TEXT PRIMARY KEY, host TEXT NOT NULL, username TEXT NOT NULL, display_name TEXT NOT NULL,
  avatar_sha256 TEXT, identicon_bg {INT}, profile_at {INT} NOT NULL, first_seen {INT} NOT NULL,
  last_seen {INT} NOT NULL, gone_at {INT}, UNIQUE(host, username));
CREATE TABLE IF NOT EXISTS server_fed(
  server TEXT PRIMARY KEY REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE,
  members_in TEXT NOT NULL DEFAULT 'none' CHECK(members_in IN ('none','listed','any')),
  remote_cap {INT} CHECK(remote_cap >= 0), updated_at {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS server_fed_hosts(
  server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE,
  list TEXT NOT NULL CHECK(list IN ('allow','ban')), host TEXT NOT NULL, set_by TEXT, reason TEXT,
  created_at {INT} NOT NULL, PRIMARY KEY(server, list, host));
CREATE INDEX IF NOT EXISTS idx_server_fed_hosts_host ON server_fed_hosts(host, list);
CREATE TABLE IF NOT EXISTS fed_server_policies(
  service TEXT NOT NULL CHECK(service IN ('servers.in','servers.out','servers.hold')),
  kind TEXT NOT NULL CHECK(kind IN ('host','domain')), pattern TEXT NOT NULL,
  policy TEXT NOT NULL CHECK(policy IN ('allow','block')), PRIMARY KEY(service, kind, pattern));
CREATE TABLE IF NOT EXISTS fed_relay_once(
  host TEXT NOT NULL, once {BYTES} NOT NULL, digest {BYTES} NOT NULL, response {BYTES},
  sealed {INT} NOT NULL DEFAULT 0, expires_at {INT} NOT NULL, PRIMARY KEY(host, once));
CREATE INDEX IF NOT EXISTS idx_fed_relay_once_expires ON fed_relay_once(expires_at);
CREATE TABLE IF NOT EXISTS fed_joined(
  username TEXT NOT NULL REFERENCES users(username) ON DELETE CASCADE ON UPDATE CASCADE,
  host TEXT NOT NULL, server TEXT NOT NULL, state TEXT NOT NULL CHECK(state IN ('joining','active','left','removed','banned','refused')),
  reason TEXT, joined_at {INT} NOT NULL, updated_at {INT} NOT NULL,
  generation {INT} NOT NULL DEFAULT 0, PRIMARY KEY(username,host,server));
CREATE INDEX IF NOT EXISTS idx_fed_joined_server ON fed_joined(host, server, state);
CREATE INDEX IF NOT EXISTS idx_fed_joined_user ON fed_joined(username, state, joined_at);
CREATE TABLE IF NOT EXISTS fed_joined_channels(
  username TEXT NOT NULL, host TEXT NOT NULL, server TEXT NOT NULL, channel {INT} NOT NULL,
  PRIMARY KEY(username,host,channel), FOREIGN KEY(username,host,server) REFERENCES fed_joined(username,host,server) ON DELETE CASCADE ON UPDATE CASCADE);
CREATE INDEX IF NOT EXISTS idx_fed_joined_channels_server ON fed_joined_channels(username, host, server);
CREATE TABLE IF NOT EXISTS fed_seen_messages(
  username TEXT NOT NULL, host TEXT NOT NULL, channel {INT} NOT NULL, message {INT} NOT NULL, seen_at {INT} NOT NULL,
  thread_root_id {INT},
  PRIMARY KEY(username,host,message), FOREIGN KEY(username,host,channel) REFERENCES fed_joined_channels(username,host,channel) ON DELETE CASCADE ON UPDATE CASCADE);
CREATE INDEX IF NOT EXISTS idx_fed_seen_messages_channel ON fed_seen_messages(username,host,channel);
CREATE INDEX IF NOT EXISTS idx_fed_seen_messages_seen ON fed_seen_messages(seen_at);
CREATE TABLE IF NOT EXISTS fed_server_outbox(
  id {ID}, host TEXT NOT NULL, username TEXT NOT NULL, server TEXT NOT NULL, method TEXT NOT NULL,
  body {BYTES} NOT NULL, next_at {INT} NOT NULL, expires_at {INT} NOT NULL, attempts {INT} NOT NULL DEFAULT 0,
  UNIQUE(host,username,server,method));
CREATE INDEX IF NOT EXISTS idx_fed_server_outbox_due ON fed_server_outbox(next_at, id);
CREATE TABLE IF NOT EXISTS sso_links(issuer TEXT NOT NULL, subject TEXT NOT NULL, provider TEXT NOT NULL, username TEXT NOT NULL, linked_at {INT} NOT NULL, last_login_at {INT} NOT NULL, PRIMARY KEY(issuer,subject), UNIQUE(username,issuer));
CREATE TABLE IF NOT EXISTS sso_pending(id TEXT NOT NULL PRIMARY KEY, kind TEXT NOT NULL, provider TEXT NOT NULL, data TEXT NOT NULL, expires_at {INT} NOT NULL, data_sealed {BYTES});
CREATE TABLE IF NOT EXISTS scim_users(id TEXT NOT NULL PRIMARY KEY, username TEXT NOT NULL UNIQUE, user_name_key TEXT NOT NULL UNIQUE, external_id TEXT, created_at {INT} NOT NULL, updated_at {INT} NOT NULL, deleted_at {INT}, external_key TEXT, profile_id {INT} REFERENCES profiles(id));
CREATE TABLE IF NOT EXISTS scim_groups(id TEXT NOT NULL PRIMARY KEY, alias_source TEXT, display_name TEXT NOT NULL UNIQUE, external_id TEXT, created_at {INT} NOT NULL, updated_at {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS scim_group_members(group_id TEXT NOT NULL REFERENCES scim_groups(id) ON DELETE CASCADE, username TEXT NOT NULL, PRIMARY KEY(group_id, username));
CREATE TABLE IF NOT EXISTS scim_owned_aliases(source TEXT NOT NULL, alias_key TEXT NOT NULL, grp TEXT NOT NULL, PRIMARY KEY(alias_key,source));
CREATE TABLE IF NOT EXISTS sso_user_groups(username TEXT NOT NULL, source TEXT NOT NULL, grp TEXT NOT NULL, alias_key TEXT, PRIMARY KEY(username,source,grp));
CREATE TABLE IF NOT EXISTS sso_grants(username TEXT NOT NULL, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, role_id {INT} NOT NULL DEFAULT 0, created_at {INT} NOT NULL, grp TEXT, PRIMARY KEY(username,server,role_id));
CREATE INDEX IF NOT EXISTS idx_sso_pending_expires ON sso_pending(expires_at);
CREATE TABLE IF NOT EXISTS data_keys(id {ID}, purpose TEXT NOT NULL CHECK(purpose IN ('content','media','secrets','search','bus')), gen {INT} NOT NULL, kek TEXT NOT NULL, wrapped TEXT NOT NULL, state TEXT NOT NULL DEFAULT 'active' CHECK(state IN ('active','retiring','retired','destroyed')), created_at {INT} NOT NULL, retired_at {INT}, destroyed_at {INT}, UNIQUE(purpose, gen));
CREATE TABLE IF NOT EXISTS seal_jobs(id {ID}, place TEXT NOT NULL, direction TEXT NOT NULL CHECK(direction IN ('seal','unseal')), upto_id {INT} NOT NULL, done_id {INT} NOT NULL DEFAULT 0, state TEXT NOT NULL DEFAULT 'running' CHECK(state IN ('running','done','failed')), started_by TEXT, created_at {INT} NOT NULL, finished_at {INT}, runner TEXT, lease_until {INT});
CREATE INDEX IF NOT EXISTS idx_scim_group_members_username ON scim_group_members(username);
CREATE INDEX IF NOT EXISTS idx_sso_user_groups_key ON sso_user_groups(source,alias_key);
CREATE INDEX IF NOT EXISTS idx_sso_grants_server ON sso_grants(server);
CREATE TABLE IF NOT EXISTS channels(id {ID}, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, name TEXT NOT NULL, kind TEXT NOT NULL DEFAULT 'text' CHECK(kind IN ('text','voice')), subkind TEXT NOT NULL DEFAULT '', slowmode_seconds {INT} NOT NULL DEFAULT 0, disappear_seconds {INT} NOT NULL DEFAULT 0, user_limit {INT} NOT NULL DEFAULT 0, member_posts {INT} NOT NULL DEFAULT 1, announce {INT} NOT NULL DEFAULT 0, auto_publish {INT} NOT NULL DEFAULT 0, follows_max {INT}, created_at {INT} NOT NULL, restrict_view {INT} NOT NULL DEFAULT 0, restrict_send {INT} NOT NULL DEFAULT 0, topic TEXT, category_id {INT}, position {INT} NOT NULL DEFAULT 0, sensitive {INT} NOT NULL DEFAULT 0, text_only {INT} NOT NULL DEFAULT 0, perm_sync {INT} NOT NULL DEFAULT 0, UNIQUE(server, name));
CREATE TABLE IF NOT EXISTS widgets(id TEXT PRIMARY KEY, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, channel_id {INT} NOT NULL REFERENCES channels(id) ON DELETE CASCADE, mode TEXT NOT NULL, enabled {INT} NOT NULL, composer {INT} NOT NULL, origins TEXT NOT NULL, revision TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS widgets_server_id ON widgets(server, id);
CREATE INDEX IF NOT EXISTS widgets_channel ON widgets(channel_id);
CREATE TABLE IF NOT EXISTS channel_categories(id {ID}, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, name TEXT NOT NULL, position {INT} NOT NULL DEFAULT 0, created_at {INT} NOT NULL, style TEXT NOT NULL DEFAULT 'default' CHECK(style IN ('default','dots','line')));
CREATE TABLE IF NOT EXISTS channel_separators(id {ID}, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, category_id {INT} REFERENCES channel_categories(id) ON DELETE SET NULL, label TEXT NOT NULL DEFAULT '', style TEXT NOT NULL DEFAULT 'dots' CHECK(style IN ('dots','line','plain')), position {INT} NOT NULL DEFAULT 0, created_at {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS category_perms(category_id {INT} NOT NULL REFERENCES channel_categories(id) ON DELETE CASCADE, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, subject TEXT NOT NULL, allow {INT} NOT NULL DEFAULT 0, deny {INT} NOT NULL DEFAULT 0, mode TEXT NOT NULL DEFAULT 'override' CHECK(mode IN ('override','merge')), PRIMARY KEY(category_id, subject));
CREATE TABLE IF NOT EXISTS application_seat_votes(proposal_id {INT} PRIMARY KEY REFERENCES application_proposals(id) ON DELETE CASCADE, by_uid {INT} NOT NULL, yes {INT} NOT NULL, at {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS application_seats(app_id TEXT PRIMARY KEY REFERENCES applications(id) ON DELETE CASCADE, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, requested_by {INT} NOT NULL, requested_at {INT} NOT NULL, accepted_at {INT});
CREATE INDEX IF NOT EXISTS idx_application_seats_server ON application_seats(server);
CREATE TABLE IF NOT EXISTS application_endorsements(app_id TEXT NOT NULL REFERENCES applications(id) ON DELETE CASCADE, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, requested_by {INT} NOT NULL, requested_at {INT} NOT NULL, by_uid {INT}, seen_identity {INT}, seen_redirects {INT}, accepted_at {INT}, PRIMARY KEY(app_id,server));
CREATE INDEX IF NOT EXISTS idx_application_endorsements_server ON application_endorsements(server);
CREATE TABLE IF NOT EXISTS members(server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, username TEXT NOT NULL, is_admin {INT} NOT NULL DEFAULT 0, perms {INT} NOT NULL DEFAULT 0, joined_at {INT} NOT NULL, joined_via {INT}, joined_kind TEXT, invited_by TEXT, gate {INT} NOT NULL DEFAULT 0, leaderboard_hidden {INT} NOT NULL DEFAULT 0, PRIMARY KEY(server, username));
CREATE TABLE IF NOT EXISTS roles(id {ID}, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, name TEXT NOT NULL, color TEXT NOT NULL, perms {INT} NOT NULL DEFAULT 0, mentionable {INT} NOT NULL DEFAULT 0, position {INT} NOT NULL DEFAULT 0, display_position {INT}, hoist {INT} NOT NULL DEFAULT 0, icon TEXT, color_names {INT} NOT NULL DEFAULT 1, disappear_seconds {INT} NOT NULL DEFAULT 0, requires_totp {INT} NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS user_roles(server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, username TEXT NOT NULL, role_id {INT} NOT NULL REFERENCES roles(id) ON DELETE CASCADE, PRIMARY KEY(server, username, role_id));
CREATE TABLE IF NOT EXISTS channel_perms(channel_id {INT} NOT NULL REFERENCES channels(id) ON DELETE CASCADE, subject TEXT NOT NULL, can_view {INT} NOT NULL DEFAULT 1, can_send {INT} NOT NULL DEFAULT 1, can_read_history {INT} NOT NULL DEFAULT 1, restrict_set {INT} NOT NULL DEFAULT 0, allow {INT} NOT NULL DEFAULT 0, deny {INT} NOT NULL DEFAULT 0, mode TEXT NOT NULL DEFAULT 'override' CHECK(mode IN ('override','merge')), PRIMARY KEY(channel_id, subject));
CREATE TABLE IF NOT EXISTS dms(id {ID}, user_a TEXT NOT NULL, user_b TEXT NOT NULL, last_message_id {INT} NOT NULL DEFAULT 0, closed_a {INT} NOT NULL DEFAULT 0, closed_b {INT} NOT NULL DEFAULT 0, seal {INT} NOT NULL DEFAULT 0, seal_since {INT}, UNIQUE(user_a, user_b));
CREATE TABLE IF NOT EXISTS messages(id {ID}, channel_id {INT} REFERENCES channels(id) ON DELETE CASCADE, dm_id {INT} REFERENCES dms(id) ON DELETE CASCADE, thread_root_id {INT} REFERENCES messages(id) ON DELETE CASCADE, search_root_at {INT}, no_previews {INT} NOT NULL DEFAULT 0, embeds_hidden {INT} NOT NULL DEFAULT 0, author TEXT NOT NULL, content TEXT NOT NULL, media_id TEXT, media_filename TEXT, media_removed {INT} NOT NULL DEFAULT 0, media_spoiler {INT} NOT NULL DEFAULT 0, media_kind TEXT NOT NULL DEFAULT 'server' CHECK(media_kind IN ('server','p2p')), media_hoster TEXT, media_expires_at {INT}, media_size {INT}, media_mime TEXT, media_sha256 TEXT, media_alt TEXT, kind TEXT NOT NULL DEFAULT 'user', call_answered_at {INT}, call_ended_at {INT}, call_outcome TEXT, call_kind TEXT, call_video {INT}, reply_to {INT}, reply_mention {INT} NOT NULL DEFAULT 0, edited_at {INT}, fwd_author TEXT, fwd_created_at {INT}, fwd_source_id {INT}, fwd_origin TEXT, fwd_dropped TEXT, fwd_post_title TEXT, pinned_at {INT}, pinned_by TEXT, pin_message_id {INT}, group_mentions TEXT, webhook_id {INT}, webhook_name TEXT, webhook_avatar TEXT, webhook_embeds TEXT, created_at {INT} NOT NULL, body {BYTES}, grams {INTS}, e2ee {INT} NOT NULL DEFAULT 0, expires_at {INT});
CREATE TABLE IF NOT EXISTS channel_moderators(channel_id {INT} NOT NULL REFERENCES channels(id) ON DELETE CASCADE, subject TEXT NOT NULL, account_since {INT}, added_by TEXT, created_at {INT} NOT NULL, PRIMARY KEY(channel_id, subject));
CREATE TABLE IF NOT EXISTS room_events(
  id {ID}, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE,
  channel_id {INT} NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
  title TEXT NOT NULL, description TEXT NOT NULL DEFAULT '', starts_at {INT} NOT NULL, ends_at {INT},
  status TEXT NOT NULL DEFAULT 'scheduled' CHECK(status IN ('scheduled','live','ended','cancelled')),
  interested {INT} NOT NULL DEFAULT 0, created_by TEXT, created_at {INT} NOT NULL, started_at {INT},
  reminded {INT} NOT NULL DEFAULT 0, notice TEXT, notice_at {INT}, notice_after TEXT NOT NULL DEFAULT '',
  revision {INT} NOT NULL DEFAULT 0,
  kind TEXT NOT NULL DEFAULT 'stage' CHECK(kind IN ('stage','voice','channel','external')), location TEXT);
CREATE INDEX IF NOT EXISTS idx_room_events_server ON room_events(server, status, starts_at, id);
CREATE INDEX IF NOT EXISTS idx_room_events_channel ON room_events(channel_id, starts_at);
CREATE INDEX IF NOT EXISTS idx_room_events_due ON room_events(status, reminded, starts_at);
CREATE INDEX IF NOT EXISTS idx_room_events_notice ON room_events(notice_at, id) WHERE notice IS NOT NULL;
CREATE TABLE IF NOT EXISTS room_event_interest(
  event_id {INT} NOT NULL REFERENCES room_events(id) ON DELETE CASCADE,
  username TEXT NOT NULL, created_at {INT} NOT NULL, PRIMARY KEY(event_id, username));
CREATE INDEX IF NOT EXISTS idx_room_event_interest_user ON room_event_interest(username, event_id);
CREATE TABLE IF NOT EXISTS room_event_pings(
  id {ID}, username TEXT NOT NULL, event_id {INT} NOT NULL REFERENCES room_events(id) ON DELETE CASCADE,
  what TEXT NOT NULL, created_at {INT} NOT NULL, seen {INT} NOT NULL DEFAULT 0, stamp {INT}, UNIQUE(username, event_id));
CREATE INDEX IF NOT EXISTS idx_room_event_pings_user ON room_event_pings(username, seen, created_at, COALESCE(stamp, id));
CREATE INDEX IF NOT EXISTS idx_room_event_pings_time ON room_event_pings(username, created_at, COALESCE(stamp, id));
CREATE INDEX IF NOT EXISTS idx_room_event_pings_event ON room_event_pings(event_id);
CREATE TABLE IF NOT EXISTS forum_settings(channel_id {INT} PRIMARY KEY REFERENCES channels(id) ON DELETE CASCADE, config TEXT NOT NULL, updated_at {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS forum_tags(id {ID}, channel_id {INT} NOT NULL REFERENCES channels(id) ON DELETE CASCADE, name TEXT NOT NULL, emoji TEXT, color TEXT, moderated {INT} NOT NULL DEFAULT 0, position {INT} NOT NULL DEFAULT 0, created_at {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS forum_posts(message_id {INT} PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE, channel_id {INT} NOT NULL REFERENCES channels(id) ON DELETE CASCADE, author TEXT NOT NULL, title TEXT NOT NULL, post_type TEXT NOT NULL DEFAULT 'discussion', created_at {INT} NOT NULL, last_activity_at {INT} NOT NULL, last_reply_id {INT} NOT NULL DEFAULT 0, reply_count {INT} NOT NULL DEFAULT 0, ups {INT} NOT NULL DEFAULT 0, downs {INT} NOT NULL DEFAULT 0, score {INT} NOT NULL DEFAULT 0, hot {INT} NOT NULL DEFAULT 0, closed_at {INT}, closed_by TEXT, locked_at {INT}, locked_by TEXT, archived_at {INT}, archived_by TEXT, pin_position {INT}, faq_position {INT}, faq_question TEXT, answer_id {INT}, answered_by TEXT, wiki {INT} NOT NULL DEFAULT 0, slowmode_seconds {INT} NOT NULL DEFAULT 0, title_edited_at {INT}, op_deleted_at {INT}, moved_from {INT});
CREATE TABLE IF NOT EXISTS forum_post_tags(message_id {INT} NOT NULL REFERENCES forum_posts(message_id) ON DELETE CASCADE, tag_id {INT} NOT NULL REFERENCES forum_tags(id) ON DELETE CASCADE, PRIMARY KEY(message_id, tag_id));
CREATE TABLE IF NOT EXISTS votes(message_id {INT} NOT NULL REFERENCES messages(id) ON DELETE CASCADE, voter TEXT NOT NULL, server TEXT NOT NULL, value {INT} NOT NULL, created_at {INT} NOT NULL, PRIMARY KEY(message_id, voter));
CREATE TABLE IF NOT EXISTS vote_totals(message_id {INT} PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE, ups {INT} NOT NULL DEFAULT 0, downs {INT} NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS thread_follows(username TEXT NOT NULL, root_id {INT} NOT NULL REFERENCES messages(id) ON DELETE CASCADE, level TEXT NOT NULL DEFAULT 'all', created_at {INT} NOT NULL, PRIMARY KEY(username, root_id));
CREATE TABLE IF NOT EXISTS post_revisions(id {ID}, message_id {INT} NOT NULL REFERENCES messages(id) ON DELETE CASCADE, editor TEXT, title TEXT, content TEXT NOT NULL, created_at {INT} NOT NULL, hidden_by TEXT, hidden_at {INT});
CREATE INDEX IF NOT EXISTS idx_forum_tags_channel ON forum_tags(channel_id, position);
CREATE INDEX IF NOT EXISTS idx_forum_posts_activity ON forum_posts(channel_id, last_activity_at, message_id);
CREATE INDEX IF NOT EXISTS idx_forum_posts_new ON forum_posts(channel_id, message_id);
CREATE INDEX IF NOT EXISTS idx_forum_posts_hot ON forum_posts(channel_id, hot, message_id);
CREATE INDEX IF NOT EXISTS idx_forum_posts_score ON forum_posts(channel_id, score, message_id);
CREATE INDEX IF NOT EXISTS idx_forum_posts_created ON forum_posts(channel_id, created_at);
CREATE INDEX IF NOT EXISTS idx_forum_posts_replies ON forum_posts(channel_id, reply_count, message_id);
CREATE INDEX IF NOT EXISTS idx_forum_posts_author ON forum_posts(author, message_id);
CREATE INDEX IF NOT EXISTS idx_forum_posts_pinned ON forum_posts(channel_id, pin_position) WHERE pin_position IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_forum_posts_faq ON forum_posts(channel_id, faq_position) WHERE faq_position IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_forum_post_tags_tag ON forum_post_tags(tag_id, message_id);
CREATE INDEX IF NOT EXISTS idx_votes_voter ON votes(voter, server);
CREATE INDEX IF NOT EXISTS idx_thread_follows_root ON thread_follows(root_id);
CREATE INDEX IF NOT EXISTS idx_thread_follows_user ON thread_follows(username, created_at, root_id);
CREATE INDEX IF NOT EXISTS idx_post_revisions_message ON post_revisions(message_id, id);
CREATE INDEX IF NOT EXISTS idx_channel_moderators_account ON channel_moderators(subject, account_since);
CREATE TABLE IF NOT EXISTS media(id TEXT PRIMARY KEY, filename TEXT NOT NULL, mime TEXT NOT NULL, size {INT} NOT NULL, data {BYTES}, uploader TEXT, uploaded_at {INT} NOT NULL, charged_to TEXT, charged_server TEXT, ttl {INT}, disappear_at {INT}, kept_by TEXT, seal_key {INT}, name_sealed {BYTES}, plain_object {INT}, thumbhash TEXT, width {INT}, height {INT}, e2ee {INT} NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS media_chunks(media_id TEXT NOT NULL REFERENCES media(id) ON DELETE CASCADE, seq {INT} NOT NULL, data {BYTES} NOT NULL, PRIMARY KEY(media_id, seq));
CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY, value TEXT NOT NULL, source TEXT);
CREATE TABLE IF NOT EXISTS embeds(url TEXT PRIMARY KEY, site_name TEXT, title TEXT, description TEXT, image_url TEXT, fetched_at {INT} NOT NULL, color TEXT, media_kind TEXT);
CREATE TABLE IF NOT EXISTS preview_images(key TEXT PRIMARY KEY, mime TEXT NOT NULL, data {BYTES} NOT NULL, size {INT} NOT NULL, fetched_at {INT} NOT NULL, placeholder TEXT);
CREATE TABLE IF NOT EXISTS message_embeds(message_id {INT} NOT NULL REFERENCES messages(id) ON DELETE CASCADE, ord {INT} NOT NULL, url TEXT NOT NULL, banner_removed {INT} NOT NULL DEFAULT 0, removed {INT} NOT NULL DEFAULT 0, PRIMARY KEY(message_id, ord));
CREATE TABLE IF NOT EXISTS interactions(server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, username TEXT NOT NULL, last_at {INT} NOT NULL, PRIMARY KEY(server, username));
CREATE TABLE IF NOT EXISTS guest_chat_sessions(secret TEXT PRIMARY KEY, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, author TEXT NOT NULL, address TEXT NOT NULL, last_used {INT} NOT NULL, blocked_until {INT} NOT NULL DEFAULT 0, UNIQUE(server, author));
CREATE INDEX IF NOT EXISTS guest_chat_address ON guest_chat_sessions(server, address, blocked_until);
CREATE INDEX IF NOT EXISTS guest_chat_expiry ON guest_chat_sessions(last_used);
CREATE TABLE IF NOT EXISTS guest_grants(\"grant\" TEXT PRIMARY KEY, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, created_at {INT} NOT NULL, last_used_at {INT} NOT NULL DEFAULT 0, password_id {INT}, network TEXT);
CREATE TABLE IF NOT EXISTS server_passwords(id {ID}, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, label TEXT, hash TEXT NOT NULL, lookup TEXT NOT NULL, created_by TEXT, created_at {INT} NOT NULL, expires_at {INT}, max_uses {INT}, uses {INT} NOT NULL DEFAULT 0, revoked_at {INT}, used_up_at {INT}, code TEXT, code_lookup TEXT, link_code TEXT NOT NULL DEFAULT '', link_code_sealed {BYTES}, channel_id {INT}, guests_only {INT} NOT NULL DEFAULT 0, kind TEXT NOT NULL DEFAULT 'extra' CHECK(kind IN ('extra','permanent')), identity_lookup TEXT, standing {INT} NOT NULL DEFAULT 0, UNIQUE(server, lookup));
CREATE TABLE IF NOT EXISTS read_state(username TEXT NOT NULL, scope TEXT NOT NULL, last_read {INT} NOT NULL, PRIMARY KEY(username, scope));
CREATE TABLE IF NOT EXISTS server_bans(server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, username TEXT NOT NULL, banned_by TEXT, created_at {INT} NOT NULL, expires_at {INT}, reason TEXT, PRIMARY KEY(server, username));
CREATE TABLE IF NOT EXISTS server_fed_bans(
  server TEXT NOT NULL, username TEXT NOT NULL, host TEXT NOT NULL,
  PRIMARY KEY(server, username), FOREIGN KEY(server, username) REFERENCES server_bans(server, username) ON DELETE CASCADE ON UPDATE CASCADE);
CREATE INDEX IF NOT EXISTS idx_server_fed_bans_host ON server_fed_bans(server, host);
CREATE TABLE IF NOT EXISTS server_previews(server TEXT PRIMARY KEY REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, revision {INT} NOT NULL, layout TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS server_features(server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, feature TEXT NOT NULL, enabled {INT} NOT NULL, PRIMARY KEY(server, feature));
CREATE TABLE IF NOT EXISTS channel_features(channel_id {INT} NOT NULL REFERENCES channels(id) ON DELETE CASCADE, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, feature TEXT NOT NULL, enabled {INT} NOT NULL, PRIMARY KEY(channel_id, feature));
CREATE INDEX IF NOT EXISTS channel_features_server ON channel_features(server, channel_id);
CREATE TABLE IF NOT EXISTS reports(id {ID}, kind TEXT NOT NULL CHECK(kind IN ('server','instance')), server TEXT REFERENCES servers(name) ON DELETE SET NULL ON UPDATE CASCADE, server_name TEXT, target_kind TEXT NOT NULL CHECK(target_kind IN ('message','user','server','none')), target_key TEXT NOT NULL, application_id TEXT, target_user TEXT, message_id {INT}, channel_id {INT}, channel_private {INT} NOT NULL DEFAULT 0, dm_id {INT}, role_id {INT}, role_name TEXT, reporter TEXT, form TEXT NOT NULL, form_label TEXT NOT NULL, form_rev {INT}, reason TEXT NOT NULL, reason_label TEXT, note TEXT, answers TEXT NOT NULL DEFAULT '[]', snapshot TEXT NOT NULL, franking TEXT, status TEXT NOT NULL DEFAULT 'open', action TEXT, assignee TEXT, escalated_from {INT} REFERENCES reports(id) ON DELETE SET NULL, escalated_to {INT}, created_at {INT} NOT NULL, updated_at {INT} NOT NULL, resolved_at {INT}, sealed {BYTES});
CREATE TABLE IF NOT EXISTS report_events(id {ID}, report_id {INT} NOT NULL REFERENCES reports(id) ON DELETE CASCADE, actor TEXT, kind TEXT NOT NULL, detail TEXT NOT NULL DEFAULT '{}', created_at {INT} NOT NULL, detail_sealed {BYTES});
CREATE TABLE IF NOT EXISTS report_mutes(server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, username TEXT NOT NULL, muted_by TEXT, created_at {INT} NOT NULL, PRIMARY KEY(server, username));
CREATE TABLE IF NOT EXISTS instance_report_mutes(username TEXT PRIMARY KEY, created_at {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS report_pace(reporter TEXT NOT NULL, kind TEXT NOT NULL, last_at {INT} NOT NULL, PRIMARY KEY(reporter, kind));
CREATE TABLE IF NOT EXISTS pings(id {ID}, username TEXT NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('mention','reply','reaction')), scope TEXT NOT NULL, server TEXT REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, message_id {INT} NOT NULL REFERENCES messages(id) ON DELETE CASCADE, thread_root_id {INT}, actor TEXT NOT NULL, emoji TEXT, created_at {INT} NOT NULL, seen {INT} NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS published_messages(message_id {INT} PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, channel_id {INT} NOT NULL REFERENCES channels(id) ON DELETE CASCADE, published_at {INT} NOT NULL);
CREATE INDEX IF NOT EXISTS idx_published_channel ON published_messages(channel_id, message_id);
CREATE INDEX IF NOT EXISTS idx_published_server ON published_messages(server);
CREATE TABLE IF NOT EXISTS reactions(message_id {INT} NOT NULL REFERENCES messages(id) ON DELETE CASCADE, username TEXT NOT NULL, emoji TEXT NOT NULL, created_at {INT} NOT NULL, PRIMARY KEY(message_id, username, emoji));
CREATE TABLE IF NOT EXISTS config_shares(id TEXT PRIMARY KEY, owner TEXT NOT NULL, blob TEXT NOT NULL, created_at {INT} NOT NULL, expires_at {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS group_pings(id {ID}, message_id {INT} NOT NULL REFERENCES messages(id) ON DELETE CASCADE, channel_id {INT} NOT NULL REFERENCES channels(id) ON DELETE CASCADE, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, kind TEXT NOT NULL CHECK(kind IN ('everyone','here','role')), role_id {INT} REFERENCES roles(id) ON DELETE CASCADE, actor TEXT NOT NULL, created_at {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS here_pings(ping_id {INT} NOT NULL REFERENCES group_pings(id) ON DELETE CASCADE, username TEXT NOT NULL, PRIMARY KEY(username, ping_id));
CREATE TABLE IF NOT EXISTS group_pings_read(username TEXT NOT NULL, message_id {INT} NOT NULL REFERENCES messages(id) ON DELETE CASCADE, created_at {INT} NOT NULL, PRIMARY KEY(username, message_id));
CREATE TABLE IF NOT EXISTS audit_log(id {ID}, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, actor TEXT, staff {INT} NOT NULL DEFAULT 0, action TEXT NOT NULL, target_kind TEXT, target_id {INT}, target_name TEXT, target_staff {INT} NOT NULL DEFAULT 0, details TEXT NOT NULL DEFAULT '{}', created_at {INT} NOT NULL, automation_id {INT}, staff_action {INT} NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS audit_channels(entry_id {INT} NOT NULL REFERENCES audit_log(id) ON DELETE CASCADE, channel_id {INT} NOT NULL, private {INT} NOT NULL DEFAULT 0, PRIMARY KEY(entry_id, channel_id));
CREATE TABLE IF NOT EXISTS member_timeouts(server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, username TEXT NOT NULL, until {INT} NOT NULL, reason TEXT, set_by TEXT, created_at {INT} NOT NULL, PRIMARY KEY(server, username));
CREATE TABLE IF NOT EXISTS member_profiles(server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, username TEXT NOT NULL, name TEXT, bio TEXT, avatar_kind TEXT CHECK(avatar_kind IN ('identicon','color')), avatar_color TEXT, banner_color TEXT, locked_until {INT}, updated_at {INT} NOT NULL, avatar_image TEXT, bio_sealed {BYTES}, PRIMARY KEY(server, username));
CREATE TABLE IF NOT EXISTS server_onboarding(server TEXT PRIMARY KEY REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, enabled {INT} NOT NULL DEFAULT 0, pending_view TEXT NOT NULL DEFAULT 'read_only', config TEXT NOT NULL DEFAULT '{}', rules_version {INT} NOT NULL DEFAULT 0, owner TEXT, status TEXT NOT NULL DEFAULT 'ok', status_detail TEXT, version {INT} NOT NULL DEFAULT 0, updated_by TEXT, updated_at {INT} NOT NULL);
CREATE INDEX IF NOT EXISTS idx_server_onboarding_owner ON server_onboarding(owner) WHERE owner IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_server_onboarding_updated_by ON server_onboarding(updated_by) WHERE updated_by IS NOT NULL;
CREATE TABLE IF NOT EXISTS automations(id {ID}, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, name TEXT NOT NULL, enabled {INT} NOT NULL DEFAULT 1, kit TEXT, body TEXT NOT NULL, events {INT} NOT NULL DEFAULT 0, guard {INT} NOT NULL DEFAULT 0, owner TEXT, status TEXT NOT NULL DEFAULT 'ok', status_detail TEXT, runs {INT} NOT NULL DEFAULT 0, last_run_at {INT}, created_by TEXT, created_at {INT} NOT NULL, updated_by TEXT, updated_at {INT} NOT NULL);
CREATE INDEX IF NOT EXISTS idx_automations_server ON automations(server, id);
CREATE INDEX IF NOT EXISTS idx_automations_owner ON automations(owner);
CREATE INDEX IF NOT EXISTS idx_automations_created_by ON automations(created_by) WHERE created_by IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_automations_updated_by ON automations(updated_by) WHERE updated_by IS NOT NULL;
CREATE TABLE IF NOT EXISTS automation_jobs(id {ID}, server TEXT REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, username TEXT, automation_id {INT} REFERENCES automations(id) ON DELETE SET NULL, kind TEXT NOT NULL, payload TEXT NOT NULL DEFAULT '{}', cause TEXT NOT NULL DEFAULT '[]', due_at {INT} NOT NULL, claimed_by TEXT, claimed_until {INT} NOT NULL DEFAULT 0, attempts {INT} NOT NULL DEFAULT 0, dedupe TEXT, created_at {INT} NOT NULL);
CREATE INDEX IF NOT EXISTS idx_automation_jobs_due ON automation_jobs(due_at, claimed_until);
CREATE UNIQUE INDEX IF NOT EXISTS idx_automation_jobs_dedupe ON automation_jobs(dedupe) WHERE dedupe IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_automation_jobs_server ON automation_jobs(server, id);
CREATE INDEX IF NOT EXISTS idx_automation_jobs_automation ON automation_jobs(automation_id, id) WHERE automation_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_automation_jobs_username ON automation_jobs(username) WHERE username IS NOT NULL;
CREATE TABLE IF NOT EXISTS automation_dedupe(key TEXT PRIMARY KEY, until {INT} NOT NULL);
CREATE INDEX IF NOT EXISTS idx_automation_dedupe_until ON automation_dedupe(until);
CREATE TABLE IF NOT EXISTS automation_effects(key TEXT PRIMARY KEY, at {INT} NOT NULL);
CREATE INDEX IF NOT EXISTS idx_automation_effects_at ON automation_effects(at);
CREATE TABLE IF NOT EXISTS automation_runs(id {ID}, automation_id {INT} NOT NULL REFERENCES automations(id) ON DELETE CASCADE, at {INT} NOT NULL, outcome TEXT NOT NULL, detail TEXT NOT NULL DEFAULT '{}');
CREATE INDEX IF NOT EXISTS idx_automation_runs_automation ON automation_runs(automation_id, id);
CREATE INDEX IF NOT EXISTS idx_automation_runs_at ON automation_runs(at);
CREATE TABLE IF NOT EXISTS automation_posts(message_id {INT} PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, cause TEXT NOT NULL DEFAULT '[]', answers TEXT, components TEXT);
CREATE TABLE IF NOT EXISTS giveaways(message_id {INT} PRIMARY KEY REFERENCES automation_posts(message_id) ON DELETE CASCADE, kit TEXT NOT NULL, ends_at {INT} NOT NULL, round_no {INT} NOT NULL DEFAULT 0, requested {INT} NOT NULL DEFAULT 0, seed TEXT);
CREATE TABLE IF NOT EXISTS component_entries(message_id {INT} NOT NULL REFERENCES giveaways(message_id) ON DELETE CASCADE, username TEXT NOT NULL REFERENCES users(username) ON DELETE CASCADE ON UPDATE CASCADE, entered_at {INT} NOT NULL, won_in {INT}, PRIMARY KEY(message_id, username));
CREATE INDEX IF NOT EXISTS idx_component_entries_username ON component_entries(username);
CREATE TABLE IF NOT EXISTS automation_cards(id {ID}, automation_id {INT} NOT NULL REFERENCES automations(id) ON DELETE CASCADE, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, minute {INT} NOT NULL, audience TEXT NOT NULL, target TEXT NOT NULL, message_id {INT} REFERENCES messages(id) ON DELETE CASCADE, report_id {INT} REFERENCES reports(id) ON DELETE CASCADE, count {INT} NOT NULL DEFAULT 0, ids TEXT NOT NULL DEFAULT '[]', updated_at {INT} NOT NULL, UNIQUE(automation_id, minute, audience, target));
CREATE INDEX IF NOT EXISTS idx_automation_cards_server ON automation_cards(server);
CREATE INDEX IF NOT EXISTS idx_automation_cards_updated ON automation_cards(updated_at);
CREATE INDEX IF NOT EXISTS idx_automation_cards_message ON automation_cards(message_id);
CREATE INDEX IF NOT EXISTS idx_automation_cards_report ON automation_cards(report_id);
CREATE INDEX IF NOT EXISTS idx_automation_posts_server ON automation_posts(server);
CREATE INDEX IF NOT EXISTS idx_automation_posts_answers ON automation_posts(answers) WHERE answers IS NOT NULL;
CREATE TABLE IF NOT EXISTS automation_counters(server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, name TEXT NOT NULL, target TEXT NOT NULL, value {INT} NOT NULL DEFAULT 0, window_hits TEXT NOT NULL DEFAULT '[]', recent_jobs TEXT NOT NULL DEFAULT '[]', updated_at {INT} NOT NULL, PRIMARY KEY(server, name, target));
CREATE INDEX IF NOT EXISTS idx_automation_counters_board ON automation_counters(server, name, value DESC, target);
CREATE TABLE IF NOT EXISTS notices(id {ID}, username TEXT NOT NULL, server TEXT REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, channel_id {INT}, kind TEXT NOT NULL, text TEXT NOT NULL, jump TEXT, created_at {INT} NOT NULL, seen {INT} NOT NULL DEFAULT 0, spans TEXT, command_key TEXT);
CREATE INDEX IF NOT EXISTS idx_notices_user ON notices(username, seen, id);
CREATE INDEX IF NOT EXISTS idx_notices_created ON notices(created_at);
CREATE INDEX IF NOT EXISTS idx_notices_server ON notices(server) WHERE server IS NOT NULL;
CREATE TABLE IF NOT EXISTS role_memory(server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, username TEXT NOT NULL, roles TEXT NOT NULL, left_at {INT} NOT NULL, PRIMARY KEY(server, username));
CREATE INDEX IF NOT EXISTS idx_role_memory_left ON role_memory(left_at);
CREATE TABLE IF NOT EXISTS tickets(id {ID}, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, channel_id {INT} REFERENCES channels(id) ON DELETE SET NULL, automation_id {INT} REFERENCES automations(id) ON DELETE SET NULL, number {INT} NOT NULL, opener TEXT, status TEXT NOT NULL DEFAULT 'open', claimed_by TEXT, reason TEXT, opened_at {INT} NOT NULL, closed_at {INT}, closed_by TEXT, close_reason TEXT, delete_at {INT});
CREATE INDEX IF NOT EXISTS idx_tickets_server ON tickets(server, status, id);
CREATE UNIQUE INDEX IF NOT EXISTS idx_tickets_number ON tickets(server, number);
CREATE INDEX IF NOT EXISTS idx_tickets_opener ON tickets(server, opener, status);
CREATE UNIQUE INDEX IF NOT EXISTS idx_tickets_channel ON tickets(channel_id) WHERE channel_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_tickets_automation ON tickets(automation_id) WHERE automation_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_tickets_delete ON tickets(delete_at) WHERE delete_at IS NOT NULL;
CREATE TABLE IF NOT EXISTS reminders(id {ID}, username TEXT NOT NULL, due_at {INT} NOT NULL, note TEXT NOT NULL DEFAULT '', message_id {INT}, server TEXT, channel_id {INT}, dm_id {INT}, created_at {INT} NOT NULL, delivered_at {INT});
CREATE INDEX IF NOT EXISTS idx_reminders_user ON reminders(username, delivered_at, due_at);
CREATE TABLE IF NOT EXISTS move_grants(id TEXT PRIMARY KEY, secret TEXT NOT NULL UNIQUE, username TEXT NOT NULL, issuer TEXT NOT NULL, redeem_key TEXT NOT NULL, pairing TEXT NOT NULL, created_at {INT} NOT NULL, expires_at {INT} NOT NULL, used_at {INT}, used_by TEXT, revoked_at {INT});
CREATE INDEX IF NOT EXISTS idx_move_grants_user ON move_grants(username, created_at);
CREATE INDEX IF NOT EXISTS idx_move_grants_expires ON move_grants(expires_at);
CREATE TABLE IF NOT EXISTS automation_marks(key TEXT PRIMARY KEY, job_id {INT} NOT NULL, automation_id {INT} REFERENCES automations(id) ON DELETE SET NULL, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, at {INT} NOT NULL);
CREATE INDEX IF NOT EXISTS idx_automation_marks_job ON automation_marks(job_id);
CREATE INDEX IF NOT EXISTS idx_automation_marks_automation ON automation_marks(automation_id) WHERE automation_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_automation_marks_server ON automation_marks(server);
CREATE TABLE IF NOT EXISTS member_onboarding(server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, username TEXT NOT NULL, rules_version {INT}, rules_at {INT}, answers TEXT NOT NULL DEFAULT '{}', granted TEXT NOT NULL DEFAULT '[]', application TEXT, sealed {BYTES}, approved_by TEXT, approved_at {INT}, approval_required {INT} NOT NULL DEFAULT 0, hold_kind TEXT, held_by TEXT, held_at {INT}, hold_reason TEXT, hold_snapshot TEXT, grandfathered {INT} NOT NULL DEFAULT 0, admitted_at {INT}, channel_mode TEXT NOT NULL DEFAULT 'all', welcome_seen_at {INT}, todos TEXT NOT NULL DEFAULT '[]', pow_at {INT}, pow_work {INT}, pow_r TEXT, left_at {INT}, created_at {INT} NOT NULL, PRIMARY KEY(server, username));
CREATE INDEX IF NOT EXISTS idx_member_onboarding_left ON member_onboarding(left_at) WHERE left_at IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_member_onboarding_username ON member_onboarding(username);
CREATE INDEX IF NOT EXISTS idx_member_onboarding_held_by ON member_onboarding(held_by) WHERE held_by IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_member_onboarding_approved_by ON member_onboarding(approved_by) WHERE approved_by IS NOT NULL;
CREATE TABLE IF NOT EXISTS member_notes(id {ID}, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, username TEXT NOT NULL, author TEXT, note TEXT NOT NULL, sealed {BYTES}, left_at {INT}, created_at {INT} NOT NULL);
CREATE INDEX IF NOT EXISTS idx_member_notes_user ON member_notes(username);
CREATE INDEX IF NOT EXISTS idx_member_notes_author ON member_notes(author) WHERE author IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_member_notes_member ON member_notes(server, username, id);
CREATE INDEX IF NOT EXISTS idx_member_notes_left ON member_notes(left_at) WHERE left_at IS NOT NULL;
CREATE TABLE IF NOT EXISTS member_channels(server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, username TEXT NOT NULL, channel_id {INT} NOT NULL REFERENCES channels(id) ON DELETE CASCADE, shown {INT} NOT NULL DEFAULT 1, PRIMARY KEY(server, username, channel_id));
CREATE INDEX IF NOT EXISTS idx_member_channels_user ON member_channels(username, server);
CREATE INDEX IF NOT EXISTS idx_member_channels_channel ON member_channels(channel_id);
CREATE TABLE IF NOT EXISTS avatar_images(id TEXT PRIMARY KEY, owner TEXT NOT NULL, server TEXT REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, mime TEXT NOT NULL, s64 {BYTES} NOT NULL, s128 {BYTES} NOT NULL, s512 {BYTES} NOT NULL, a128 {BYTES}, a512 {BYTES}, created_at {INT} NOT NULL, seal_key {INT});
CREATE TABLE IF NOT EXISTS blocks(blocker TEXT NOT NULL, blocked TEXT NOT NULL, created_at {INT} NOT NULL, PRIMARY KEY(blocker, blocked));
CREATE TABLE IF NOT EXISTS friends(username TEXT NOT NULL, friend TEXT NOT NULL, created_at {INT} NOT NULL, PRIMARY KEY(username, friend));
CREATE TABLE IF NOT EXISTS friend_requests(sender TEXT NOT NULL, recipient TEXT NOT NULL, created_at {INT} NOT NULL, PRIMARY KEY(sender, recipient));
CREATE TABLE IF NOT EXISTS friend_pings(id {ID}, username TEXT NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('friend_request','friend_accept')), actor TEXT NOT NULL, created_at {INT} NOT NULL, seen {INT} NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS privacy(username TEXT PRIMARY KEY, dms TEXT NOT NULL DEFAULT 'everyone' CHECK(dms IN ('everyone','friends')), friend_requests TEXT NOT NULL DEFAULT 'everyone' CHECK(friend_requests IN ('everyone','servers','nobody')), profile TEXT, profile_remote TEXT NOT NULL DEFAULT 'known' CHECK(profile_remote IN ('everyone','known','nobody')), letters TEXT NOT NULL DEFAULT 'everyone' CHECK(letters IN ('everyone','known')), letters_remote TEXT NOT NULL DEFAULT 'requests' CHECK(letters_remote IN ('inbox','requests','off')));
CREATE TABLE IF NOT EXISTS fed_known_hosts(username TEXT NOT NULL REFERENCES users(username) ON DELETE CASCADE ON UPDATE CASCADE, host TEXT NOT NULL, since {INT} NOT NULL, last_local {INT} NOT NULL DEFAULT 0, PRIMARY KEY(username,host));
CREATE INDEX IF NOT EXISTS idx_fed_known_hosts_host ON fed_known_hosts(host);
CREATE TABLE IF NOT EXISTS polls(message_id {INT} PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE, kind TEXT NOT NULL CHECK(kind IN ('single','multiple','ranked','rating','yes_no')), question TEXT NOT NULL, anonymous {INT} NOT NULL DEFAULT 0, results TEXT NOT NULL DEFAULT 'always' CHECK(results IN ('always','after_vote','after_close')), allow_change {INT} NOT NULL DEFAULT 1, allow_add {INT} NOT NULL DEFAULT 0, min_choices {INT} NOT NULL DEFAULT 1, max_choices {INT} NOT NULL DEFAULT 1, scale {INT}, closes_at {INT}, closed_at {INT}, closed_by TEXT, created_at {INT} NOT NULL, version {INT} NOT NULL DEFAULT 0, body {BYTES});
CREATE TABLE IF NOT EXISTS poll_options(id {ID}, message_id {INT} NOT NULL REFERENCES messages(id) ON DELETE CASCADE, position {INT} NOT NULL, text TEXT NOT NULL, emoji TEXT, added_by TEXT, created_at {INT} NOT NULL, body {BYTES});
CREATE TABLE IF NOT EXISTS poll_votes(message_id {INT} NOT NULL REFERENCES messages(id) ON DELETE CASCADE, voter TEXT NOT NULL, option_id {INT} NOT NULL, value {INT} NOT NULL, created_at {INT} NOT NULL, PRIMARY KEY(message_id, voter, option_id));
CREATE TABLE IF NOT EXISTS poll_snapshots(message_id {INT} PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE, data TEXT NOT NULL, body {BYTES});
CREATE TABLE IF NOT EXISTS bulk_delete_jobs(id {ID}, username TEXT NOT NULL, scope TEXT NOT NULL, channel_id {INT}, status TEXT NOT NULL DEFAULT 'running' CHECK(status IN ('running','done','cancelled','failed')), except_ids TEXT NOT NULL DEFAULT '[]', after_id {INT} NOT NULL DEFAULT 0, upto_id {INT} NOT NULL DEFAULT 0, cursor_id {INT} NOT NULL DEFAULT 0, estimate {INT} NOT NULL DEFAULT 0, deleted {INT} NOT NULL DEFAULT 0, skipped {INT} NOT NULL DEFAULT 0, authors TEXT NOT NULL DEFAULT '{}', staff {INT} NOT NULL DEFAULT 0, author_filter TEXT, audit_id {INT}, error TEXT, claimed_at {INT} NOT NULL DEFAULT 0, created_at {INT} NOT NULL, finished_at {INT});
CREATE TABLE IF NOT EXISTS webhooks(id {ID}, kind TEXT NOT NULL DEFAULT 'incoming', server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, channel_id {INT} NOT NULL REFERENCES channels(id) ON DELETE CASCADE, name TEXT NOT NULL, avatar_kind TEXT NOT NULL DEFAULT 'identicon' CHECK(avatar_kind IN ('identicon','color')), avatar_color TEXT, token_hash TEXT NOT NULL, creator TEXT, creator_mentions {INT} NOT NULL DEFAULT 0, created_at {INT} NOT NULL, last_used_at {INT});
CREATE TABLE IF NOT EXISTS application_webhooks(hook_id {INT} PRIMARY KEY REFERENCES webhooks(id) ON DELETE CASCADE, grant_id {INT} NOT NULL REFERENCES grants(id) ON DELETE CASCADE);
CREATE INDEX IF NOT EXISTS idx_application_webhooks_grant ON application_webhooks(grant_id);
CREATE TABLE IF NOT EXISTS application_joins(grant_id {INT} PRIMARY KEY REFERENCES grants(id) ON DELETE CASCADE, day {INT} NOT NULL, count {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS channel_follows(hook_id {INT} PRIMARY KEY REFERENCES webhooks(id) ON DELETE CASCADE, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, source_kind TEXT NOT NULL DEFAULT 'hosted', source_channel_id {INT} REFERENCES channels(id) ON DELETE SET NULL, source_server_name TEXT NOT NULL, source_channel_name TEXT NOT NULL, created_at {INT} NOT NULL, ended_at {INT}, ended_reason TEXT, last_delivered_at {INT}, last_error TEXT);
CREATE INDEX IF NOT EXISTS idx_channel_follows_source ON channel_follows(source_channel_id, hook_id);
CREATE INDEX IF NOT EXISTS idx_channel_follows_server ON channel_follows(server, hook_id);
CREATE INDEX IF NOT EXISTS idx_channel_follows_orphan ON channel_follows(hook_id) WHERE source_channel_id IS NULL AND ended_at IS NULL;
CREATE TABLE IF NOT EXISTS follow_copies(id {ID}, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, hook_id {INT} REFERENCES webhooks(id) ON DELETE SET NULL, message_id {INT} REFERENCES messages(id) ON DELETE SET NULL, source_id {INT} REFERENCES published_messages(message_id) ON DELETE SET NULL, source_server_name TEXT NOT NULL, source_channel_name TEXT NOT NULL, published_at {INT} NOT NULL, synced_edit {INT} NOT NULL DEFAULT 0, created_at {INT} NOT NULL, media_id TEXT, media_size {INT}, media_mime TEXT, media_spoiler {INT} NOT NULL DEFAULT 0, UNIQUE(hook_id, source_id));
CREATE UNIQUE INDEX IF NOT EXISTS idx_follow_copies_message ON follow_copies(message_id) WHERE message_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_follow_copies_source ON follow_copies(source_id, server);
CREATE INDEX IF NOT EXISTS idx_follow_copies_gone ON follow_copies(id) WHERE source_id IS NULL;
CREATE INDEX IF NOT EXISTS idx_follow_copies_server ON follow_copies(server);
CREATE TABLE IF NOT EXISTS follow_jobs(id {ID}, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, hook_id {INT} NOT NULL REFERENCES webhooks(id) ON DELETE CASCADE, source_id {INT} NOT NULL, again {INT} NOT NULL DEFAULT 0, attempts {INT} NOT NULL DEFAULT 0, next_at {INT} NOT NULL, claimed_at {INT} NOT NULL DEFAULT 0, last_error TEXT, created_at {INT} NOT NULL);
CREATE UNIQUE INDEX IF NOT EXISTS idx_follow_jobs_one ON follow_jobs(hook_id, source_id);
CREATE INDEX IF NOT EXISTS idx_follow_jobs_due ON follow_jobs(next_at, hook_id);
CREATE INDEX IF NOT EXISTS idx_follow_jobs_server ON follow_jobs(server, id);
CREATE TABLE IF NOT EXISTS missed_publications(message_id {INT} PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE);
CREATE INDEX IF NOT EXISTS idx_missed_publications_server ON missed_publications(server);
CREATE TABLE IF NOT EXISTS presence_choices(server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, username TEXT NOT NULL, choice TEXT NOT NULL CHECK(choice IN ('online','offline')), PRIMARY KEY(server, username));
CREATE INDEX IF NOT EXISTS idx_presence_choices_user ON presence_choices(username);
CREATE TABLE IF NOT EXISTS outgoing_webhooks(id {ID}, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, name TEXT NOT NULL, url TEXT NOT NULL, events TEXT NOT NULL, secret TEXT NOT NULL, creator TEXT, enabled {INT} NOT NULL DEFAULT 1, failures {INT} NOT NULL DEFAULT 0, disabled_at {INT}, disabled_reason TEXT, created_at {INT} NOT NULL, secret_sealed {BYTES});
CREATE TABLE IF NOT EXISTS webhook_deliveries(id {ID}, hook_id {INT} NOT NULL REFERENCES outgoing_webhooks(id) ON DELETE CASCADE, event TEXT NOT NULL, payload TEXT, status TEXT NOT NULL DEFAULT 'pending' CHECK(status IN ('pending','delivered','failed')), attempts {INT} NOT NULL DEFAULT 0, next_at {INT} NOT NULL, claimed_at {INT} NOT NULL DEFAULT 0, last_code {INT}, last_ms {INT}, last_error TEXT, created_at {INT} NOT NULL, finished_at {INT}, payload_sealed {BYTES});
CREATE TABLE IF NOT EXISTS webhook_causes(delivery_id {INT} PRIMARY KEY REFERENCES webhook_deliveries(id) ON DELETE CASCADE, tag TEXT NOT NULL UNIQUE, cause TEXT NOT NULL, answers TEXT);
CREATE TABLE IF NOT EXISTS scheduled_messages(id {ID}, username TEXT NOT NULL, server TEXT REFERENCES servers(name) ON DELETE SET NULL ON UPDATE CASCADE, channel_id {INT}, dm_id {INT}, thread_root_id {INT}, reply_to {INT}, mention_reply {INT} NOT NULL DEFAULT 1, content TEXT NOT NULL, due_at {INT} NOT NULL, next_at {INT} NOT NULL, status TEXT NOT NULL DEFAULT 'waiting', error TEXT, claim TEXT, attempts {INT} NOT NULL DEFAULT 0, sent_message_id {INT}, created_at {INT} NOT NULL, updated_at {INT} NOT NULL, finished_at {INT}, body {BYTES}, media_id TEXT, media_spoiler {INT} NOT NULL DEFAULT 0, media_name TEXT, media_alt TEXT, poll TEXT, embeds TEXT);
CREATE INDEX IF NOT EXISTS idx_messages_channel_id ON messages(channel_id, id);
CREATE INDEX IF NOT EXISTS idx_messages_author ON messages(author);
CREATE INDEX IF NOT EXISTS idx_messages_channel_top ON messages(channel_id, id) WHERE thread_root_id IS NULL;
CREATE INDEX IF NOT EXISTS idx_media_uploaded_at ON media(uploaded_at);
CREATE INDEX IF NOT EXISTS idx_messages_media ON messages(media_id) WHERE media_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_messages_channel_author ON messages(channel_id, author, id);
CREATE INDEX IF NOT EXISTS idx_message_embeds_url ON message_embeds(url);
CREATE INDEX IF NOT EXISTS idx_preview_images_fetched ON preview_images(fetched_at);
CREATE INDEX IF NOT EXISTS idx_user_roles_username ON user_roles(username);
CREATE INDEX IF NOT EXISTS idx_roles_server ON roles(server, id);
CREATE INDEX IF NOT EXISTS idx_tokens_username ON tokens(username);
CREATE INDEX IF NOT EXISTS idx_guest_grants_server ON guest_grants(server);
CREATE INDEX IF NOT EXISTS idx_guest_grants_used ON guest_grants(last_used_at);
CREATE INDEX IF NOT EXISTS idx_guest_grants_password ON guest_grants(password_id) WHERE password_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_server_passwords_server ON server_passwords(server, created_at);
CREATE INDEX IF NOT EXISTS idx_login_attempts_last ON login_attempts(last_at);
CREATE INDEX IF NOT EXISTS idx_change_attempts_last ON change_attempts(last_at);
CREATE INDEX IF NOT EXISTS idx_recovery_challenges_expires ON recovery_challenges(expires_at);
CREATE INDEX IF NOT EXISTS idx_p2p_backups_updated ON p2p_backups(updated_at, username, ik);
CREATE INDEX IF NOT EXISTS idx_instance_audit_actor ON instance_audit(actor);
CREATE INDEX IF NOT EXISTS idx_instance_audit_target ON instance_audit(target);
CREATE INDEX IF NOT EXISTS idx_reports_scope ON reports(kind, server, status, created_at, id);
CREATE INDEX IF NOT EXISTS idx_reports_server ON reports(server) WHERE server IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_reports_reporter ON reports(reporter, kind, created_at);
CREATE INDEX IF NOT EXISTS idx_reports_target ON reports(kind, target_key, created_at);
CREATE INDEX IF NOT EXISTS idx_reports_closed ON reports(resolved_at) WHERE resolved_at IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_reports_form ON reports(kind, form, status, created_at, id);
CREATE INDEX IF NOT EXISTS idx_reports_escalated ON reports(escalated_from) WHERE escalated_from IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_report_events_report ON report_events(report_id, id);
CREATE INDEX IF NOT EXISTS idx_report_pace_last ON report_pace(last_at);
CREATE INDEX IF NOT EXISTS idx_users_purging ON users(username) WHERE password_hash = '!purging';
CREATE INDEX IF NOT EXISTS idx_embeds_fetched ON embeds(fetched_at);
CREATE INDEX IF NOT EXISTS idx_channel_perms_subject ON channel_perms(subject);
CREATE INDEX IF NOT EXISTS idx_interactions_username ON interactions(username);
CREATE INDEX IF NOT EXISTS idx_interactions_recent ON interactions(server, last_at, username);
CREATE INDEX IF NOT EXISTS idx_server_bans_recent ON server_bans(server, created_at, username);
CREATE INDEX IF NOT EXISTS idx_servers_creator ON servers(creator, name);
CREATE INDEX IF NOT EXISTS idx_dms_a_latest ON dms(user_a, last_message_id, id);
CREATE INDEX IF NOT EXISTS idx_pings_user ON pings(username, seen, id);
CREATE INDEX IF NOT EXISTS idx_pings_message ON pings(message_id);
CREATE INDEX IF NOT EXISTS idx_pings_created ON pings(created_at);
CREATE INDEX IF NOT EXISTS idx_pings_seen ON pings(id) WHERE seen <> 0;
CREATE INDEX IF NOT EXISTS idx_pings_actor ON pings(actor);
CREATE INDEX IF NOT EXISTS idx_reactions_username ON reactions(username);
CREATE INDEX IF NOT EXISTS idx_messages_fwd_author ON messages(fwd_author) WHERE fwd_author IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_messages_channel_pins ON messages(channel_id, pinned_at) WHERE pinned_at IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_messages_dm_pins ON messages(dm_id, pinned_at) WHERE pinned_at IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_messages_system ON messages(author, kind, created_at) WHERE kind IN ('join','leave');
CREATE INDEX IF NOT EXISTS idx_config_shares_owner ON config_shares(owner, expires_at);
CREATE INDEX IF NOT EXISTS idx_config_shares_expires ON config_shares(expires_at);
CREATE INDEX IF NOT EXISTS idx_channel_categories_server ON channel_categories(server, position);
CREATE INDEX IF NOT EXISTS idx_channel_separators_server ON channel_separators(server, position);
CREATE INDEX IF NOT EXISTS idx_channel_separators_category ON channel_separators(category_id);
CREATE INDEX IF NOT EXISTS idx_category_perms_server ON category_perms(server);
CREATE INDEX IF NOT EXISTS idx_group_pings_channel ON group_pings(channel_id, message_id);
CREATE INDEX IF NOT EXISTS idx_group_pings_message ON group_pings(message_id);
CREATE INDEX IF NOT EXISTS idx_group_pings_created ON group_pings(created_at);
CREATE INDEX IF NOT EXISTS idx_group_pings_role ON group_pings(role_id) WHERE role_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_here_pings_ping ON here_pings(ping_id);
CREATE INDEX IF NOT EXISTS idx_group_pings_read_message ON group_pings_read(message_id);
CREATE INDEX IF NOT EXISTS idx_group_pings_read_created ON group_pings_read(created_at);
CREATE INDEX IF NOT EXISTS idx_audit_log_server ON audit_log(server, created_at, id);
CREATE INDEX IF NOT EXISTS idx_audit_log_action ON audit_log(server, action, created_at, id);
CREATE INDEX IF NOT EXISTS idx_audit_log_actor ON audit_log(server, actor, created_at, id);
CREATE INDEX IF NOT EXISTS idx_audit_log_created ON audit_log(created_at);
CREATE INDEX IF NOT EXISTS idx_member_timeouts_until ON member_timeouts(until);
CREATE INDEX IF NOT EXISTS idx_avatar_images_owner ON avatar_images(owner);
CREATE INDEX IF NOT EXISTS idx_avatar_images_server ON avatar_images(server);
CREATE INDEX IF NOT EXISTS idx_member_profiles_username ON member_profiles(username);
CREATE INDEX IF NOT EXISTS idx_blocks_recent ON blocks(blocker, created_at, blocked);
CREATE INDEX IF NOT EXISTS idx_blocks_blocked ON blocks(blocked);
CREATE INDEX IF NOT EXISTS idx_friends_friend ON friends(friend);
CREATE INDEX IF NOT EXISTS idx_friend_requests_in ON friend_requests(recipient, created_at, sender);
CREATE INDEX IF NOT EXISTS idx_friend_requests_out ON friend_requests(sender, created_at, recipient);
CREATE INDEX IF NOT EXISTS idx_friend_pings_user ON friend_pings(username, seen, id);
CREATE INDEX IF NOT EXISTS idx_polls_due ON polls(closes_at) WHERE closed_at IS NULL AND closes_at IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_poll_options_message ON poll_options(message_id, position);
CREATE INDEX IF NOT EXISTS idx_poll_votes_option ON poll_votes(message_id, option_id, created_at, voter);
CREATE INDEX IF NOT EXISTS idx_poll_votes_voter ON poll_votes(voter);
CREATE UNIQUE INDEX IF NOT EXISTS idx_bulk_delete_jobs_running ON bulk_delete_jobs(username, scope) WHERE status = 'running';
CREATE INDEX IF NOT EXISTS idx_bulk_delete_jobs_user ON bulk_delete_jobs(username, id);
CREATE INDEX IF NOT EXISTS idx_bulk_delete_jobs_claim ON bulk_delete_jobs(status, claimed_at);
CREATE INDEX IF NOT EXISTS idx_bulk_delete_jobs_finished ON bulk_delete_jobs(finished_at);
CREATE INDEX IF NOT EXISTS idx_seal_jobs_place ON seal_jobs(place, state);
CREATE UNIQUE INDEX IF NOT EXISTS idx_seal_jobs_running ON seal_jobs(place, direction) WHERE state = 'running';
CREATE INDEX IF NOT EXISTS idx_webhooks_server ON webhooks(server, id);
CREATE INDEX IF NOT EXISTS idx_webhooks_channel ON webhooks(channel_id);
CREATE INDEX IF NOT EXISTS idx_outgoing_webhooks_server ON outgoing_webhooks(server, id);
CREATE INDEX IF NOT EXISTS idx_webhook_deliveries_due ON webhook_deliveries(status, next_at);
CREATE INDEX IF NOT EXISTS idx_webhook_deliveries_hook ON webhook_deliveries(hook_id, id);
CREATE INDEX IF NOT EXISTS idx_webhook_deliveries_created ON webhook_deliveries(created_at);
CREATE INDEX IF NOT EXISTS idx_scheduled_user ON scheduled_messages(username, status, due_at);
CREATE INDEX IF NOT EXISTS idx_scheduled_next ON scheduled_messages(status, next_at);
CREATE INDEX IF NOT EXISTS idx_scheduled_server ON scheduled_messages(server);
CREATE INDEX IF NOT EXISTS idx_scheduled_finished ON scheduled_messages(finished_at) WHERE finished_at IS NOT NULL;
CREATE TABLE IF NOT EXISTS e2ee_accounts(username TEXT PRIMARY KEY, identity_pub TEXT NOT NULL, identity_seq {INT} NOT NULL DEFAULT 1, approved_only {INT} NOT NULL DEFAULT 0, account_sig TEXT NOT NULL, account_at {INT} NOT NULL, created_at {INT} NOT NULL, rotated_at {INT});
CREATE TABLE IF NOT EXISTS e2ee_identity_rotations(username TEXT NOT NULL, seq {INT} NOT NULL, old_pub TEXT, new_pub TEXT NOT NULL, sig TEXT, device_id TEXT, at {INT} NOT NULL, PRIMARY KEY(username, seq));
CREATE TABLE IF NOT EXISTS e2ee_devices(id TEXT PRIMARY KEY, username TEXT NOT NULL, kind TEXT NOT NULL DEFAULT 'device' CHECK(kind IN ('device','guest','compliance')), session TEXT, signature_pub TEXT NOT NULL UNIQUE, history_pub TEXT NOT NULL, cert TEXT, label TEXT, state TEXT NOT NULL CHECK(state IN ('pending','active','revoked')), revoked_reason TEXT CHECK(revoked_reason IN ('signout','lost','retired','idle','deleted','replaced')), shared {INT} NOT NULL DEFAULT 0, share TEXT, approval {BYTES}, created_at {INT} NOT NULL, approved_at {INT}, revoked_at {INT}, last_seen_at {INT} NOT NULL, expires_at {INT}, app_id TEXT, cert_version {INT} NOT NULL DEFAULT 1, cert_versions {INT} NOT NULL DEFAULT 1, app_grant {INT} REFERENCES grants(id) ON DELETE SET NULL CHECK((app_id IS NULL AND app_grant IS NULL AND cert_version = 1) OR (app_id IS NOT NULL AND kind = 'device' AND session IS NULL AND cert_version >= 2 AND (app_grant IS NOT NULL OR state = 'revoked'))));
CREATE TABLE IF NOT EXISTS e2ee_challenges(nonce TEXT PRIMARY KEY, device_id TEXT NOT NULL REFERENCES e2ee_devices(id) ON DELETE CASCADE, expires_at {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS e2ee_keypackages(ref TEXT PRIMARY KEY, device_id TEXT NOT NULL REFERENCES e2ee_devices(id) ON DELETE CASCADE, data {BYTES} NOT NULL, last_resort {INT} NOT NULL DEFAULT 0, expires_at {INT} NOT NULL, created_at {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS e2ee_spaces(id TEXT PRIMARY KEY, server TEXT REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, dm_id {INT} REFERENCES dms(id) ON DELETE CASCADE, generation {INT} NOT NULL, state TEXT NOT NULL CHECK(state IN ('on','off')), public {INT} NOT NULL DEFAULT 0, compliance {INT} NOT NULL DEFAULT 0, history_share {INT} NOT NULL DEFAULT 0, link_previews {INT} NOT NULL DEFAULT 0, webhooks_plain {INT} NOT NULL DEFAULT 0, require_e2ee_calls {INT} NOT NULL DEFAULT 0, disappear_secs {INT} NOT NULL DEFAULT 0, rotate_secs {INT} NOT NULL DEFAULT 604800, pad TEXT NOT NULL DEFAULT 'standard' CHECK(pad IN ('standard','large','off')), notice_id {INT}, created_by TEXT NOT NULL, created_at {INT} NOT NULL, updated_at {INT} NOT NULL, CHECK((server IS NULL) <> (dm_id IS NULL)), UNIQUE(server, generation), UNIQUE(dm_id, generation));
CREATE TABLE IF NOT EXISTS e2ee_notices(id {ID}, space_id TEXT NOT NULL REFERENCES e2ee_spaces(id) ON DELETE CASCADE, kind TEXT NOT NULL CHECK(kind IN ('on','off','settings')), actor TEXT NOT NULL, device_id TEXT NOT NULL, body TEXT NOT NULL, sig TEXT NOT NULL, hash TEXT NOT NULL UNIQUE, message_id {INT} REFERENCES messages(id) ON DELETE SET NULL, created_at {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS e2ee_groups(id TEXT PRIMARY KEY, space_id TEXT NOT NULL REFERENCES e2ee_spaces(id) ON DELETE CASCADE, audience TEXT NOT NULL CHECK(audience IN ('dm','everyone','viewset')), viewset_hash TEXT, state TEXT NOT NULL CHECK(state IN ('creating','live','closed')), epoch {INT} NOT NULL DEFAULT 0, public_state {BYTES}, group_info {BYTES}, leaves {INT} NOT NULL DEFAULT 0, guests {INT} NOT NULL DEFAULT 0, compliance {INT} NOT NULL DEFAULT 0, creator_device TEXT, request_kind TEXT CHECK(request_kind IN ('create','commit')), request_device TEXT, request_at {INT}, last_epoch_at {INT} NOT NULL, last_housekeeping_at {INT} NOT NULL DEFAULT 0, created_at {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS e2ee_channels(channel_id {INT} PRIMARY KEY REFERENCES channels(id) ON DELETE CASCADE, group_id TEXT NOT NULL REFERENCES e2ee_groups(id) ON DELETE CASCADE, since_epoch {INT} NOT NULL, assigned_at {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS e2ee_leaves(group_id TEXT NOT NULL REFERENCES e2ee_groups(id) ON DELETE CASCADE, leaf {INT} NOT NULL, device_id TEXT NOT NULL, username TEXT NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('device','guest','compliance')), added_epoch {INT} NOT NULL, last_commit_at {INT} NOT NULL DEFAULT 0, PRIMARY KEY(group_id, leaf));
CREATE TABLE IF NOT EXISTS e2ee_pending(group_id TEXT NOT NULL REFERENCES e2ee_groups(id) ON DELETE CASCADE, device_id TEXT NOT NULL, op TEXT NOT NULL CHECK(op IN ('add','remove')), urgent {INT} NOT NULL DEFAULT 1, reason TEXT NOT NULL, epoch {INT}, proposal_ref TEXT, kp_ref TEXT, due_at {INT} NOT NULL, staff_actor TEXT, created_at {INT} NOT NULL, PRIMARY KEY(group_id, device_id));
CREATE TABLE IF NOT EXISTS e2ee_left(group_id TEXT NOT NULL REFERENCES e2ee_groups(id) ON DELETE CASCADE, device_id TEXT NOT NULL, left_at {INT} NOT NULL, PRIMARY KEY(group_id, device_id));
CREATE TABLE IF NOT EXISTS e2ee_handshakes(id {ID}, group_id TEXT NOT NULL REFERENCES e2ee_groups(id) ON DELETE CASCADE, epoch {INT} NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('proposal','commit','external')), sender TEXT NOT NULL, proposal_ref TEXT, data {BYTES} NOT NULL, created_at {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS e2ee_welcomes(id {ID}, device_id TEXT NOT NULL REFERENCES e2ee_devices(id) ON DELETE CASCADE, group_id TEXT NOT NULL REFERENCES e2ee_groups(id) ON DELETE CASCADE, epoch {INT} NOT NULL, data {BYTES} NOT NULL, created_at {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS e2ee_trees(group_id TEXT NOT NULL REFERENCES e2ee_groups(id) ON DELETE CASCADE, epoch {INT} NOT NULL, tree {BYTES} NOT NULL, group_info {BYTES} NOT NULL, bytes {INT} NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('checkpoint','cache')), created_at {INT} NOT NULL, PRIMARY KEY(group_id, epoch));
CREATE TABLE IF NOT EXISTS e2ee_bodies(message_id {INT} PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE, group_id TEXT NOT NULL, epoch {INT} NOT NULL, sender_leaf {INT} NOT NULL, device_id TEXT NOT NULL, timer {INT} NOT NULL DEFAULT 0, env {BYTES} NOT NULL, frank TEXT NOT NULL, expires_at {INT});
CREATE TABLE IF NOT EXISTS e2ee_annotations(id {ID}, message_id {INT} NOT NULL REFERENCES messages(id) ON DELETE CASCADE, kind TEXT NOT NULL CHECK(kind IN ('edit','react','vote','poll_close')), author TEXT NOT NULL, device_id TEXT NOT NULL, group_id TEXT NOT NULL, epoch {INT} NOT NULL, sender_leaf {INT} NOT NULL, env {BYTES} NOT NULL, frank TEXT NOT NULL, created_at {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS e2ee_edit_trail(annotation_id {INT} PRIMARY KEY, message_id {INT} NOT NULL REFERENCES messages(id) ON DELETE CASCADE, device_id TEXT NOT NULL, group_id TEXT NOT NULL, epoch {INT} NOT NULL, sender_leaf {INT} NOT NULL, frank TEXT NOT NULL, created_at {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS e2ee_history(id {ID}, group_id TEXT NOT NULL REFERENCES e2ee_groups(id) ON DELETE CASCADE, epoch {INT} NOT NULL, device_id TEXT NOT NULL, targets TEXT NOT NULL, data {BYTES} NOT NULL, created_at {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS e2ee_app_chats(device_id TEXT PRIMARY KEY REFERENCES e2ee_devices(id) ON DELETE CASCADE, grant_id {INT} NOT NULL REFERENCES grants(id) ON DELETE CASCADE, seq {INT} NOT NULL, list {BYTES} NOT NULL, sig TEXT NOT NULL, at {INT} NOT NULL, updated_at {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS e2ee_app_device_groups(device_id TEXT NOT NULL REFERENCES e2ee_app_chats(device_id) ON DELETE CASCADE, group_id TEXT NOT NULL REFERENCES e2ee_groups(id) ON DELETE CASCADE, state TEXT NOT NULL DEFAULT 'listed', added_at {INT} NOT NULL, PRIMARY KEY(device_id, group_id));
CREATE INDEX IF NOT EXISTS idx_e2ee_app_device_groups_group ON e2ee_app_device_groups(group_id);
CREATE TABLE IF NOT EXISTS e2ee_app_device_channels(device_id TEXT NOT NULL, group_id TEXT NOT NULL, channel_id {INT} NOT NULL REFERENCES channels(id) ON DELETE CASCADE, PRIMARY KEY(device_id, group_id, channel_id), FOREIGN KEY(device_id, group_id) REFERENCES e2ee_app_device_groups(device_id, group_id) ON DELETE CASCADE);
CREATE INDEX IF NOT EXISTS idx_e2ee_app_device_channels_channel ON e2ee_app_device_channels(channel_id, device_id);
CREATE TABLE IF NOT EXISTS e2ee_backups(username TEXT PRIMARY KEY, version {INT} NOT NULL, phrase_pub TEXT NOT NULL, pubs_sig TEXT NOT NULL, aek_sig TEXT NOT NULL, header {BYTES} NOT NULL, bytes {INT} NOT NULL DEFAULT 0, updated_at {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS e2ee_backup_items(username TEXT NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('epochs','trust')), item TEXT NOT NULL, version {INT} NOT NULL, data {BYTES} NOT NULL, size {INT} NOT NULL, updated_at {INT} NOT NULL, PRIMARY KEY(username, kind, item));
CREATE TABLE IF NOT EXISTS e2ee_problems(group_id TEXT NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('binding','policy','decrypt','late')), count {INT} NOT NULL, last_at {INT} NOT NULL, PRIMARY KEY(group_id, kind));
CREATE INDEX IF NOT EXISTS idx_e2ee_devices_username ON e2ee_devices(username, state);
CREATE INDEX IF NOT EXISTS idx_e2ee_devices_session ON e2ee_devices(session);
CREATE INDEX IF NOT EXISTS idx_e2ee_challenges_expires ON e2ee_challenges(expires_at);
CREATE INDEX IF NOT EXISTS idx_e2ee_keypackages_device ON e2ee_keypackages(device_id, last_resort, expires_at);
CREATE INDEX IF NOT EXISTS idx_e2ee_notices_space ON e2ee_notices(space_id, id);
CREATE INDEX IF NOT EXISTS idx_e2ee_groups_space ON e2ee_groups(space_id, state);
CREATE INDEX IF NOT EXISTS idx_e2ee_groups_request ON e2ee_groups(request_at);
CREATE INDEX IF NOT EXISTS idx_e2ee_channels_group ON e2ee_channels(group_id);
CREATE INDEX IF NOT EXISTS idx_e2ee_leaves_device ON e2ee_leaves(device_id);
CREATE INDEX IF NOT EXISTS idx_e2ee_leaves_user ON e2ee_leaves(group_id, username);
CREATE INDEX IF NOT EXISTS idx_e2ee_pending_due ON e2ee_pending(due_at);
CREATE INDEX IF NOT EXISTS idx_e2ee_handshakes_group ON e2ee_handshakes(group_id, id);
CREATE INDEX IF NOT EXISTS idx_e2ee_handshakes_created ON e2ee_handshakes(created_at);
CREATE INDEX IF NOT EXISTS idx_e2ee_welcomes_device ON e2ee_welcomes(device_id, id);
CREATE INDEX IF NOT EXISTS idx_e2ee_bodies_group ON e2ee_bodies(group_id, epoch);
CREATE INDEX IF NOT EXISTS idx_e2ee_bodies_expires ON e2ee_bodies(expires_at);
CREATE INDEX IF NOT EXISTS idx_e2ee_annotations_message ON e2ee_annotations(message_id, kind, author);
CREATE INDEX IF NOT EXISTS idx_e2ee_edit_trail_message ON e2ee_edit_trail(message_id, annotation_id);
CREATE INDEX IF NOT EXISTS idx_e2ee_history_group ON e2ee_history(group_id, id);
CREATE INDEX IF NOT EXISTS idx_e2ee_history_created ON e2ee_history(created_at);
CREATE INDEX IF NOT EXISTS idx_e2ee_app_chats_grant ON e2ee_app_chats(grant_id);
CREATE INDEX IF NOT EXISTS idx_e2ee_app_device_channels_group ON e2ee_app_device_channels(group_id, device_id);
CREATE INDEX IF NOT EXISTS idx_e2ee_challenges_device ON e2ee_challenges(device_id);
CREATE INDEX IF NOT EXISTS idx_e2ee_notices_message ON e2ee_notices(message_id);
CREATE INDEX IF NOT EXISTS idx_e2ee_welcomes_group ON e2ee_welcomes(group_id);
CREATE TABLE IF NOT EXISTS letter_objects(id TEXT PRIMARY KEY, cid TEXT NOT NULL, parent TEXT, author TEXT NOT NULL, uid TEXT NOT NULL DEFAULT '', local_author TEXT, kind TEXT NOT NULL DEFAULT 'msg' CHECK(kind IN ('msg','fwd','snap')), core {BYTES} NOT NULL, seal {BYTES} NOT NULL, certs {BYTES}, binding TEXT, subject TEXT NOT NULL DEFAULT '', body TEXT, salt {BYTES}, verified {INT} NOT NULL DEFAULT 1, depth {INT} NOT NULL DEFAULT 0, size {INT} NOT NULL, ts {INT} NOT NULL, received_at {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS letter_rcpts(id TEXT NOT NULL REFERENCES letter_objects(id) ON DELETE CASCADE, field TEXT NOT NULL CHECK(field IN ('to','cc')), address TEXT NOT NULL, ord {INT} NOT NULL, PRIMARY KEY(id, field, address));
CREATE TABLE IF NOT EXISTS letter_share(id TEXT NOT NULL REFERENCES letter_objects(id) ON DELETE CASCADE, shared TEXT NOT NULL, ord {INT} NOT NULL, PRIMARY KEY(id, shared));
CREATE TABLE IF NOT EXISTS letter_bcc(id TEXT NOT NULL REFERENCES letter_objects(id) ON DELETE CASCADE, address TEXT NOT NULL, PRIMARY KEY(id, address));
CREATE TABLE IF NOT EXISTS letter_box(username TEXT NOT NULL, cid TEXT NOT NULL, id TEXT NOT NULL REFERENCES letter_objects(id) ON DELETE CASCADE, reasons TEXT NOT NULL, from_addr TEXT NOT NULL, by_id TEXT, at {INT} NOT NULL, is_read {INT} NOT NULL DEFAULT 0, hidden {INT} NOT NULL DEFAULT 0, files {INT} NOT NULL DEFAULT 1, request {INT} NOT NULL DEFAULT 0, mod_removed {INT} NOT NULL DEFAULT 0, PRIMARY KEY(username, cid, id));
CREATE TABLE IF NOT EXISTS letter_keys(username TEXT NOT NULL REFERENCES e2ee_backups(username) ON DELETE CASCADE, uid {INT} NOT NULL, created {INT} NOT NULL, aek TEXT NOT NULL, public TEXT NOT NULL, binding {BYTES} NOT NULL, version {INT} NOT NULL, data {BYTES} NOT NULL, PRIMARY KEY(uid,created), UNIQUE(uid,public));
CREATE INDEX IF NOT EXISTS idx_letter_keys_username ON letter_keys(username);
CREATE TABLE IF NOT EXISTS letter_sealed(id TEXT PRIMARY KEY REFERENCES letter_objects(id) ON DELETE CASCADE, snapshot {BYTES});
CREATE TABLE IF NOT EXISTS letter_wraps(username TEXT NOT NULL, cid TEXT NOT NULL, id TEXT NOT NULL, uid {INT} NOT NULL, wrapped {BYTES} NOT NULL, PRIMARY KEY(username,cid,id), FOREIGN KEY(username,cid,id) REFERENCES letter_box(username,cid,id) ON DELETE CASCADE);
CREATE TABLE IF NOT EXISTS letter_sealed_files(id TEXT NOT NULL REFERENCES letter_sealed(id) ON DELETE CASCADE, ord {INT} NOT NULL, data {BYTES} NOT NULL, PRIMARY KEY(id,ord));
CREATE TABLE IF NOT EXISTS letter_gaps(username TEXT NOT NULL, cid TEXT NOT NULL, id TEXT NOT NULL, why TEXT NOT NULL CHECK(why IN ('unchecked','unavailable')), at {INT} NOT NULL, PRIMARY KEY(username, cid, id));
CREATE TABLE IF NOT EXISTS letter_pulls(username TEXT NOT NULL, cid TEXT NOT NULL, id TEXT NOT NULL, via TEXT NOT NULL, host TEXT NOT NULL, for_request {INT} NOT NULL DEFAULT 0, created_at {INT} NOT NULL, PRIMARY KEY(username, cid, id));
CREATE TABLE IF NOT EXISTS letter_threads(username TEXT NOT NULL, cid TEXT NOT NULL, folder TEXT NOT NULL DEFAULT 'inbox' CHECK(folder IN ('inbox','archive','trash','requests')), pinned {INT} NOT NULL DEFAULT 0, muted {INT} NOT NULL DEFAULT 0, snooze_until {INT}, follow_up_at {INT}, trashed_at {INT}, left_at {INT}, request_from TEXT, request_at {INT}, request_class TEXT CHECK(request_class IN ('local','warm','cold')), last_at {INT} NOT NULL, unread {INT} NOT NULL DEFAULT 0, count {INT} NOT NULL DEFAULT 0, subject TEXT NOT NULL DEFAULT '', PRIMARY KEY(username, cid));
CREATE TABLE IF NOT EXISTS letter_mixed_holders(username TEXT NOT NULL, cid TEXT NOT NULL, uid {INT} NOT NULL, PRIMARY KEY(username,cid), FOREIGN KEY(username,cid) REFERENCES letter_threads(username,cid) ON DELETE CASCADE);
CREATE TABLE IF NOT EXISTS letter_left(username TEXT NOT NULL, cid TEXT NOT NULL, address TEXT NOT NULL, at {INT} NOT NULL, PRIMARY KEY(username, cid, address));
CREATE TABLE IF NOT EXISTS letter_pending(id {ID}, username TEXT NOT NULL, cid TEXT NOT NULL, bundle {BYTES} NOT NULL, from_addr TEXT NOT NULL, created_at {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS letter_anns(aid TEXT PRIMARY KEY, id TEXT NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('edit','retract','react')), actor TEXT NOT NULL, core {BYTES} NOT NULL, seal {BYTES} NOT NULL, emoji TEXT, is_on {INT}, body TEXT, subject TEXT, ts {INT} NOT NULL, received_at {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS letter_ann_box(username TEXT NOT NULL, aid TEXT NOT NULL REFERENCES letter_anns(aid) ON DELETE CASCADE, parked {INT} NOT NULL DEFAULT 0, PRIMARY KEY(username, aid));
CREATE INDEX IF NOT EXISTS idx_letter_ann_box_aid ON letter_ann_box(aid);
CREATE TABLE IF NOT EXISTS letter_files(id TEXT NOT NULL REFERENCES letter_objects(id) ON DELETE CASCADE, ord {INT} NOT NULL, sha256 TEXT NOT NULL, name TEXT NOT NULL, mime TEXT NOT NULL, size {INT} NOT NULL, media_id TEXT, expires_at {INT}, PRIMARY KEY(id, ord));
CREATE TABLE IF NOT EXISTS letter_labels(id {ID}, username TEXT NOT NULL, name TEXT NOT NULL, color TEXT NOT NULL, position {INT} NOT NULL DEFAULT 0, created_at {INT} NOT NULL, UNIQUE(username, name));
CREATE TABLE IF NOT EXISTS letter_thread_labels(username TEXT NOT NULL, cid TEXT NOT NULL, label_id {INT} NOT NULL REFERENCES letter_labels(id) ON DELETE CASCADE, PRIMARY KEY(username, cid, label_id));
CREATE INDEX IF NOT EXISTS idx_letter_thread_labels_label ON letter_thread_labels(label_id);
CREATE TABLE IF NOT EXISTS letter_rules(username TEXT PRIMARY KEY REFERENCES users(username) ON DELETE CASCADE, rules TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS letter_drafts(id TEXT PRIMARY KEY, username TEXT NOT NULL, cid TEXT, parent TEXT, data TEXT NOT NULL, send_at {INT}, updated_at {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS letter_outbox(id {ID}, username TEXT NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('bundle','ann','leave')), host TEXT NOT NULL, cid TEXT NOT NULL, msg TEXT, rcpts TEXT NOT NULL, body {BYTES} NOT NULL, state TEXT NOT NULL DEFAULT 'pending' CHECK(state IN ('pending','leased','done','failed','held')), attempts {INT} NOT NULL DEFAULT 0, next_at {INT} NOT NULL, lease_until {INT} NOT NULL DEFAULT 0, leased_by TEXT, last_error TEXT, created_at {INT} NOT NULL, finished_at {INT}, expires_at {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS letter_delivered(id TEXT NOT NULL, host TEXT NOT NULL, username TEXT NOT NULL, at {INT} NOT NULL, PRIMARY KEY(id, host, username));
CREATE TABLE IF NOT EXISTS letter_known(username TEXT NOT NULL, address TEXT NOT NULL, uid TEXT, since {INT} NOT NULL, PRIMARY KEY(username, address));
CREATE TABLE IF NOT EXISTS letter_blocks(username TEXT NOT NULL, pattern TEXT NOT NULL, subdomains {INT} NOT NULL DEFAULT 0, created_at {INT} NOT NULL, PRIMARY KEY(username, pattern));
CREATE TABLE IF NOT EXISTS letter_notes(id {ID}, username TEXT NOT NULL, kind TEXT NOT NULL, cid TEXT, msg TEXT, actor TEXT NOT NULL DEFAULT '', created_at {INT} NOT NULL, seen {INT} NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS letter_usage(username TEXT PRIMARY KEY, bytes {INT} NOT NULL DEFAULT 0, request_bytes {INT} NOT NULL DEFAULT 0, requests_dropped {INT} NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS letter_host_stats(host TEXT NOT NULL, day TEXT NOT NULL, letters_in {INT} NOT NULL DEFAULT 0, requests {INT} NOT NULL DEFAULT 0, ignored {INT} NOT NULL DEFAULT 0, expired {INT} NOT NULL DEFAULT 0, refused {INT} NOT NULL DEFAULT 0, file_bytes {INT} NOT NULL DEFAULT 0, PRIMARY KEY(host, day));
CREATE TABLE IF NOT EXISTS letter_policies(address TEXT PRIMARY KEY, policy TEXT NOT NULL CHECK(policy IN ('block')), note TEXT, created_at {INT} NOT NULL);
CREATE TABLE IF NOT EXISTS letter_name_holds(username TEXT PRIMARY KEY, until {INT} NOT NULL);
CREATE INDEX IF NOT EXISTS idx_letter_objects_cid ON letter_objects(cid, ts, id);
CREATE INDEX IF NOT EXISTS idx_letter_objects_parent ON letter_objects(parent) WHERE parent IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_letter_objects_local_author ON letter_objects(local_author, ts) WHERE local_author IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_letter_rcpts_address ON letter_rcpts(address, id);
CREATE INDEX IF NOT EXISTS idx_letter_share_shared ON letter_share(shared);
CREATE INDEX IF NOT EXISTS idx_letter_box_id ON letter_box(id);
CREATE INDEX IF NOT EXISTS idx_letter_box_user_at ON letter_box(username, at);
CREATE INDEX IF NOT EXISTS idx_letter_pulls_due ON letter_pulls(for_request, created_at);
CREATE INDEX IF NOT EXISTS idx_letter_threads_list ON letter_threads(username, folder, pinned, last_at, cid);
CREATE INDEX IF NOT EXISTS idx_letter_threads_requests ON letter_threads(username, request_at) WHERE request_at IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_letter_threads_class ON letter_threads(username, request_class) WHERE request_at IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_letter_threads_snooze ON letter_threads(snooze_until) WHERE snooze_until IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_letter_threads_trash ON letter_threads(trashed_at) WHERE trashed_at IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_letter_pending_user ON letter_pending(username, cid);
CREATE INDEX IF NOT EXISTS idx_letter_anns_id ON letter_anns(id, ts);
CREATE INDEX IF NOT EXISTS idx_letter_files_expires ON letter_files(expires_at) WHERE expires_at IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_letter_drafts_user ON letter_drafts(username,updated_at);
CREATE INDEX IF NOT EXISTS idx_letter_drafts_due ON letter_drafts(send_at) WHERE send_at IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_letter_outbox_due ON letter_outbox(state, next_at);
CREATE INDEX IF NOT EXISTS idx_letter_outbox_order ON letter_outbox(host, cid, id);
CREATE INDEX IF NOT EXISTS idx_letter_outbox_user ON letter_outbox(username, id);
CREATE INDEX IF NOT EXISTS idx_letter_outbox_expires ON letter_outbox(expires_at);
CREATE UNIQUE INDEX IF NOT EXISTS idx_letter_outbox_bundle_unique ON letter_outbox(username, kind, host, cid, msg);
CREATE INDEX IF NOT EXISTS idx_letter_delivered_at ON letter_delivered(at);
CREATE INDEX IF NOT EXISTS idx_letter_files_sha ON letter_files(sha256);
CREATE INDEX IF NOT EXISTS idx_letter_notes_user ON letter_notes(username, seen, id);
";

/// Indexes whose form differs between the databases, made after the shared ones.
const SQLITE_INDEXES: &str = "
CREATE INDEX IF NOT EXISTS idx_members_admins ON members(server, username) WHERE is_admin <> 0;
CREATE INDEX IF NOT EXISTS idx_member_profiles_name ON member_profiles(server, lower(name)) WHERE name IS NOT NULL;
";

const POSTGRES_INDEXES: &str = "
CREATE INDEX IF NOT EXISTS idx_members_name_c ON members(server, (username COLLATE \"C\"));
CREATE INDEX IF NOT EXISTS idx_members_admins_c ON members(server, (username COLLATE \"C\")) WHERE is_admin <> 0;
CREATE INDEX IF NOT EXISTS idx_member_profiles_name ON member_profiles(server, (lower(name) COLLATE \"C\")) WHERE name IS NOT NULL;
";

/// The schema for SQLite or Postgres.
pub(super) fn schema(sqlite: bool) -> &'static str {
    static SQLITE: LazyLock<String> = LazyLock::new(|| render(true));
    static POSTGRES: LazyLock<String> = LazyLock::new(|| render(false));
    match sqlite {
        true => &SQLITE,
        false => &POSTGRES,
    }
}

fn render(sqlite: bool) -> String {
    let (id, int, bytes, ints, own) = match sqlite {
        true => (
            "INTEGER PRIMARY KEY AUTOINCREMENT",
            "INTEGER",
            "BLOB",
            "BLOB",
            SQLITE_INDEXES,
        ),
        false => (
            "BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY",
            "BIGINT",
            "BYTEA",
            "INTEGER[]",
            POSTGRES_INDEXES,
        ),
    };
    let shared = [
        SCHEMA,
        include_str!("../api/apps/schema.sql"),
        include_str!("../api/apps/placement.sql"),
        include_str!("../api/apps/records.sql"),
        include_str!("../api/apps/links.sql"),
        include_str!("../api/apps/remote.sql"),
        include_str!("../api/apps/remote/relay.sql"),
        include_str!("../api/apps/grants.sql"),
        include_str!("../api/apps/discussion.sql"),
        include_str!("../api/apps/office.sql"),
        include_str!("../fed/rooms/schema.sql"),
        include_str!("../fed/rooms/files.sql"),
        include_str!("../fed/rooms/history/schema.sql"),
        include_str!("../fed/rooms/interactions.sql"),
        include_str!("../fed/rooms/categories.sql"),
        include_str!("../fed/rooms/hidden.sql"),
        include_str!("../fed/rooms/reconcile.sql"),
        include_str!("../infrastructure/cards/schema.sql"),
        include_str!("../infrastructure/domains/schema.sql"),
        include_str!("../infrastructure/domains/handoff/schema.sql"),
        include_str!("../infrastructure/mesh/schema.sql"),
        include_str!("../infrastructure/mesh/gateway/schema.sql"),
        include_str!("../infrastructure/mesh/broker/schema.sql"),
        include_str!("../infrastructure/placement/schema.sql"),
        include_str!("../infrastructure/placement/buckets.sql"),
        include_str!("../infrastructure/placement/live/schema.sql"),
        include_str!("../infrastructure/stores/schema.sql"),
        include_str!("../infrastructure/stores/public/schema.sql"),
        include_str!("../infrastructure/stores/destinations/schema.sql"),
        include_str!("../api/rooms/schema.sql"),
        include_str!("../api/forum/wiki.sql"),
        include_str!("profile_posts.sql"),
        include_str!("../activitypub/schema.sql"),
        include_str!("../activitypub/delivery.sql"),
        include_str!("../activitypub/client.sql"),
        include_str!("../api/profile_posts/social.sql"),
        include_str!("../api/profile_posts/mutes.sql"),
        include_str!("../api/profile_posts/replies.sql"),
        include_str!("../api/profile_posts/reactions.sql"),
        include_str!("../api/profile_posts/notices.sql"),
        include_str!("../api/profile_posts/polls.sql"),
        include_str!("../api/profile_posts/tags.sql"),
        include_str!("../api/profile_posts/remote.sql"),
        include_str!("../api/social_policy/schema.sql"),
        include_str!("profile_post_media.sql"),
        include_str!("profile_post_av.sql"),
        include_str!("letters/forward.sql"),
        include_str!("../fed/servers/files/schema.sql"),
        include_str!("../fed/servers/activity.sql"),
        include_str!("../fed/servers/notices.sql"),
        include_str!("../fed/reports/schema.sql"),
    ]
    // The migration planner and transfer tool both classify statements by
    // their first words. A comment before CREATE must not hide a whole table.
    .into_iter()
    .flat_map(str::lines)
    .filter(|line| !line.trim_start().starts_with("--"))
    .collect::<Vec<_>>()
    .join("\n")
    .replace("{ID}", id)
    .replace("{INTS}", ints)
    .replace("{INT}", int)
    .replace("{BYTES}", bytes);
    format!("{shared}{own}")
}

const SQLITE_SEARCH: &[&str] = &[
    "CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(content, content='messages', content_rowid='id', tokenize='trigram')",
    "CREATE TRIGGER IF NOT EXISTS messages_fts_insert AFTER INSERT ON messages BEGIN INSERT INTO messages_fts(rowid, content) VALUES(new.id, new.content); END",
    "CREATE TRIGGER IF NOT EXISTS messages_fts_delete AFTER DELETE ON messages BEGIN INSERT INTO messages_fts(messages_fts, rowid, content) VALUES('delete', old.id, old.content); END",
    "CREATE TRIGGER IF NOT EXISTS messages_fts_update AFTER UPDATE OF content ON messages BEGIN INSERT INTO messages_fts(messages_fts, rowid, content) VALUES('delete', old.id, old.content); INSERT INTO messages_fts(rowid, content) VALUES(new.id, new.content); END",
];

pub(super) const SQLITE_TRIGGERS: &[&str] = &[
    "CREATE TRIGGER IF NOT EXISTS profile_servers_rev_insert AFTER INSERT ON profile_servers BEGIN UPDATE profiles SET rev=rev+1, updated_at=unixepoch() WHERE id=NEW.profile_id; END",
    "CREATE TRIGGER IF NOT EXISTS profile_servers_rev_update AFTER UPDATE ON profile_servers BEGIN UPDATE profiles SET rev=rev+1, updated_at=unixepoch() WHERE id IN (OLD.profile_id, NEW.profile_id); END",
    "CREATE TRIGGER IF NOT EXISTS profile_servers_rev_delete AFTER DELETE ON profile_servers BEGIN UPDATE profiles SET rev=rev+1, updated_at=unixepoch() WHERE id=OLD.profile_id; END",
    "CREATE TRIGGER IF NOT EXISTS profile_values_rev_insert AFTER INSERT ON profile_values BEGIN UPDATE profiles SET rev=rev+1, updated_at=unixepoch() WHERE id=NEW.profile_id; END",
    "CREATE TRIGGER IF NOT EXISTS profile_values_rev_update AFTER UPDATE ON profile_values BEGIN UPDATE profiles SET rev=rev+1, updated_at=unixepoch() WHERE id IN (OLD.profile_id, NEW.profile_id); END",
    "CREATE TRIGGER IF NOT EXISTS profile_values_rev_delete AFTER DELETE ON profile_values BEGIN UPDATE profiles SET rev=rev+1, updated_at=unixepoch() WHERE id=OLD.profile_id; END",
    "CREATE TRIGGER IF NOT EXISTS user_policy_rev_insert AFTER INSERT ON user_policy BEGIN UPDATE users SET policy_rev=policy_rev+1 WHERE uid=NEW.uid; END",
    "CREATE TRIGGER IF NOT EXISTS user_policy_rev_update AFTER UPDATE ON user_policy BEGIN UPDATE users SET policy_rev=policy_rev+1 WHERE uid IN (OLD.uid, NEW.uid); END",
    "CREATE TRIGGER IF NOT EXISTS user_policy_rev_delete AFTER DELETE ON user_policy BEGIN UPDATE users SET policy_rev=policy_rev+1 WHERE uid=OLD.uid; END",
    super::uids::SQLITE_ASSIGN,
    super::uids::SQLITE_KEEP,
    "CREATE TRIGGER IF NOT EXISTS messages_dm_latest_insert AFTER INSERT ON messages WHEN new.dm_id IS NOT NULL BEGIN UPDATE dms SET last_message_id = new.id WHERE id = new.dm_id AND last_message_id < new.id; END",
    "CREATE TRIGGER IF NOT EXISTS messages_dm_latest_delete AFTER DELETE ON messages WHEN old.dm_id IS NOT NULL BEGIN UPDATE dms SET last_message_id = COALESCE((SELECT MAX(id) FROM messages WHERE dm_id = old.dm_id), 0) WHERE id = old.dm_id AND last_message_id = old.id; END",
    // Also covers bulk moderation, user erasure and disappearing replies.
    concat!(
        "CREATE TRIGGER IF NOT EXISTS messages_forum_reply_delete AFTER DELETE ON messages WHEN OLD.thread_root_id IS NOT NULL AND OLD.channel_id IS NOT NULL BEGIN ",
        include_str!("forum_reply_deleted.sql"),
        " END"
    ),
    "DROP TRIGGER IF EXISTS members_count_insert",
    "DROP TRIGGER IF EXISTS members_count_delete",
    "DROP TRIGGER IF EXISTS messages_media_release",
    "CREATE TRIGGER messages_media_release AFTER DELETE ON messages WHEN old.media_id IS NOT NULL AND old.media_kind = 'server' AND old.fwd_created_at IS NULL BEGIN UPDATE messages SET media_expires_at = (SELECT uploaded_at + 86400 FROM media WHERE id = old.media_id) WHERE media_id = old.media_id AND media_kind = 'server' AND media_removed = 0 AND EXISTS(SELECT 1 FROM media WHERE id = old.media_id AND ttl IS NOT NULL); UPDATE media SET ttl = NULL, kept_by = NULL WHERE id = old.media_id AND ttl IS NOT NULL; END",
    grant_triggers::SQLITE[0],
    grant_triggers::SQLITE[1],
    grant_triggers::SQLITE[2],
    grant_triggers::SQLITE[3],
    grant_triggers::SQLITE[4],
    grant_triggers::SQLITE[5],
    grant_triggers::SQLITE[6],
    grant_triggers::SQLITE[7],
    grant_triggers::SQLITE[8],
    grant_triggers::SQLITE[9],
    grant_triggers::SQLITE[10],
    grant_triggers::SQLITE[11],
];

pub(super) const POSTGRES_TRIGGERS: &[&str] = &[
    "CREATE OR REPLACE FUNCTION rchat_profile_rev() RETURNS trigger LANGUAGE plpgsql AS $f$ BEGIN IF TG_OP <> 'INSERT' THEN UPDATE profiles SET rev=rev+1, updated_at=CAST(EXTRACT(EPOCH FROM statement_timestamp()) AS BIGINT) WHERE id=OLD.profile_id; END IF; IF TG_OP='INSERT' OR (TG_OP='UPDATE' AND NEW.profile_id IS DISTINCT FROM OLD.profile_id) THEN UPDATE profiles SET rev=rev+1, updated_at=CAST(EXTRACT(EPOCH FROM statement_timestamp()) AS BIGINT) WHERE id=NEW.profile_id; END IF; RETURN NULL; END $f$",
    "DROP TRIGGER IF EXISTS profile_servers_rev ON profile_servers",
    "CREATE TRIGGER profile_servers_rev AFTER INSERT OR UPDATE OR DELETE ON profile_servers FOR EACH ROW EXECUTE FUNCTION rchat_profile_rev()",
    "DROP TRIGGER IF EXISTS profile_values_rev ON profile_values",
    "CREATE TRIGGER profile_values_rev AFTER INSERT OR UPDATE OR DELETE ON profile_values FOR EACH ROW EXECUTE FUNCTION rchat_profile_rev()",
    "CREATE OR REPLACE FUNCTION rchat_user_rev() RETURNS trigger LANGUAGE plpgsql AS $f$ BEGIN IF TG_OP <> 'INSERT' THEN UPDATE users SET policy_rev=policy_rev+1 WHERE uid=OLD.uid; END IF; IF TG_OP='INSERT' OR (TG_OP='UPDATE' AND NEW.uid IS DISTINCT FROM OLD.uid) THEN UPDATE users SET policy_rev=policy_rev+1 WHERE uid=NEW.uid; END IF; RETURN NULL; END $f$",
    "DROP TRIGGER IF EXISTS user_policy_rev ON user_policy",
    "CREATE TRIGGER user_policy_rev AFTER INSERT OR UPDATE OR DELETE ON user_policy FOR EACH ROW EXECUTE FUNCTION rchat_user_rev()",
    super::uids::POSTGRES_FUNCTION,
    super::uids::POSTGRES_DROP,
    super::uids::POSTGRES_TRIGGER,
    "CREATE OR REPLACE FUNCTION rchat_dm_latest_insert() RETURNS trigger LANGUAGE plpgsql AS $f$ BEGIN UPDATE dms SET last_message_id = NEW.id WHERE id = NEW.dm_id AND last_message_id < NEW.id; RETURN NULL; END $f$",
    "CREATE OR REPLACE FUNCTION rchat_dm_latest_delete() RETURNS trigger LANGUAGE plpgsql AS $f$ BEGIN UPDATE dms SET last_message_id = COALESCE((SELECT MAX(id) FROM messages WHERE dm_id = OLD.dm_id), 0) WHERE id = OLD.dm_id AND last_message_id = OLD.id; RETURN NULL; END $f$",
    "DROP TRIGGER IF EXISTS messages_dm_latest_insert ON messages",
    "CREATE TRIGGER messages_dm_latest_insert AFTER INSERT ON messages FOR EACH ROW WHEN (NEW.dm_id IS NOT NULL) EXECUTE FUNCTION rchat_dm_latest_insert()",
    "DROP TRIGGER IF EXISTS messages_dm_latest_delete ON messages",
    "CREATE TRIGGER messages_dm_latest_delete AFTER DELETE ON messages FOR EACH ROW WHEN (OLD.dm_id IS NOT NULL) EXECUTE FUNCTION rchat_dm_latest_delete()",
    concat!(
        "CREATE OR REPLACE FUNCTION rchat_forum_reply_delete() RETURNS trigger LANGUAGE plpgsql AS $f$ BEGIN ",
        include_str!("forum_reply_deleted.sql"),
        " RETURN NULL; END $f$"
    ),
    "DROP TRIGGER IF EXISTS messages_forum_reply_delete ON messages",
    "CREATE TRIGGER messages_forum_reply_delete AFTER DELETE ON messages FOR EACH ROW WHEN (OLD.thread_root_id IS NOT NULL AND OLD.channel_id IS NOT NULL) EXECUTE FUNCTION rchat_forum_reply_delete()",
    "DROP TRIGGER IF EXISTS members_count_insert ON members",
    "DROP TRIGGER IF EXISTS members_count_delete ON members",
    "DROP FUNCTION IF EXISTS rchat_members_count_insert()",
    "DROP FUNCTION IF EXISTS rchat_members_count_delete()",
    "CREATE OR REPLACE FUNCTION rchat_media_release() RETURNS trigger LANGUAGE plpgsql AS $f$ BEGIN UPDATE messages SET media_expires_at = (SELECT uploaded_at + 86400 FROM media WHERE id = OLD.media_id) WHERE media_id = OLD.media_id AND media_kind = 'server' AND media_removed = 0 AND EXISTS(SELECT 1 FROM media WHERE id = OLD.media_id AND ttl IS NOT NULL); UPDATE media SET ttl = NULL, kept_by = NULL WHERE id = OLD.media_id AND ttl IS NOT NULL; RETURN NULL; END $f$",
    "DROP TRIGGER IF EXISTS messages_media_release ON messages",
    "CREATE TRIGGER messages_media_release AFTER DELETE ON messages FOR EACH ROW WHEN (OLD.media_id IS NOT NULL AND OLD.media_kind = 'server' AND OLD.fwd_created_at IS NULL) EXECUTE FUNCTION rchat_media_release()",
    grant_triggers::POSTGRES[0],
    grant_triggers::POSTGRES[1],
    grant_triggers::POSTGRES[2],
    grant_triggers::POSTGRES[3],
    grant_triggers::POSTGRES[4],
    grant_triggers::POSTGRES[5],
    grant_triggers::POSTGRES[6],
    grant_triggers::POSTGRES[7],
    grant_triggers::POSTGRES[8],
    grant_triggers::POSTGRES[9],
    grant_triggers::POSTGRES[10],
    grant_triggers::POSTGRES[11],
    grant_triggers::POSTGRES[12],
    grant_triggers::POSTGRES[13],
    grant_triggers::POSTGRES[14],
    grant_triggers::POSTGRES[15],
    grant_triggers::POSTGRES[16],
];

pub(super) async fn probe_fts(db: &Db) -> bool {
    is_sqlite(db)
        && sqlx::query("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'messages_fts'")
            .fetch_optional(db)
            .await
            .is_ok_and(|r| r.is_some())
}

pub(super) async fn sqlite_search_index(pool: &Db) -> anyhow::Result<()> {
    let existed = probe_fts(pool).await;
    let mut tx = pool.begin().await?;
    for stmt in SQLITE_SEARCH {
        sqlx::query(*stmt).execute(&mut *tx).await?;
    }
    if !existed {
        sqlx::query("INSERT INTO messages_fts(messages_fts) VALUES('rebuild')")
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    if !existed {
        tracing::info!("built message search index");
    }
    Ok(())
}
