use std::collections::HashSet;
use std::sync::{LazyLock, Mutex};

use super::pool::{Db, is_sqlite, pool_key};

pub(super) const SQLITE_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS users(
  username TEXT PRIMARY KEY, display_name TEXT NOT NULL, password_hash TEXT NOT NULL,
  password_kind TEXT NOT NULL CHECK(password_kind IN ('text','words')),
  avatar_kind TEXT NOT NULL CHECK(avatar_kind IN ('identicon','color')), avatar_color TEXT, avatar_image TEXT, banner_color TEXT, bio TEXT,
  is_site_admin INTEGER NOT NULL DEFAULT 0, appear_offline INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL, presence_seq INTEGER NOT NULL DEFAULT 0, recovery_pub TEXT, recovery_set_at INTEGER, suspended_at INTEGER, username_key TEXT, username_key_alt TEXT, bio_sealed BLOB, reply_preference TEXT);
CREATE TABLE IF NOT EXISTS tokens(token TEXT PRIMARY KEY, username TEXT NOT NULL, created_at INTEGER NOT NULL, last_used_at INTEGER NOT NULL DEFAULT 0, sso_provider TEXT, sso_sid TEXT, session_id TEXT, client_label TEXT, sign_in_method TEXT, first_address TEXT, first_network TEXT, last_address TEXT, last_network TEXT, address_at INTEGER, notice_id TEXT, notice_client TEXT, notice_at INTEGER);
CREATE TABLE IF NOT EXISTS push_subscriptions(id INTEGER PRIMARY KEY AUTOINCREMENT, username TEXT NOT NULL REFERENCES users(username) ON DELETE CASCADE, session_key TEXT NOT NULL REFERENCES tokens(token) ON DELETE CASCADE, device TEXT NOT NULL, transport TEXT NOT NULL DEFAULT 'web', endpoint_hash TEXT NOT NULL, service TEXT NOT NULL, attachment BLOB NOT NULL, label TEXT NOT NULL, previews INTEGER NOT NULL DEFAULT 0, sound INTEGER NOT NULL DEFAULT 1, created_at INTEGER NOT NULL, last_ok INTEGER, expires_at INTEGER, UNIQUE(username, device), UNIQUE(username, endpoint_hash));
CREATE TABLE IF NOT EXISTS push_pace(username TEXT PRIMARY KEY REFERENCES users(username) ON DELETE CASCADE, minute INTEGER NOT NULL, used INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS push_rules(username TEXT PRIMARY KEY REFERENCES users(username) ON DELETE CASCADE, revision INTEGER NOT NULL, document TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS push_wake_routes(target TEXT NOT NULL, subscription INTEGER NOT NULL REFERENCES push_subscriptions(id) ON DELETE CASCADE, changed_at INTEGER NOT NULL, expires_at INTEGER NOT NULL, PRIMARY KEY(target,subscription));
CREATE INDEX IF NOT EXISTS idx_push_wake_devices ON push_wake_routes(subscription);
CREATE INDEX IF NOT EXISTS idx_push_wake_expiry ON push_wake_routes(expires_at);
CREATE TABLE IF NOT EXISTS push_wake_accept(target TEXT NOT NULL,subscription INTEGER NOT NULL,sender TEXT NOT NULL,PRIMARY KEY(target,subscription,sender),FOREIGN KEY(target,subscription) REFERENCES push_wake_routes(target,subscription) ON DELETE CASCADE);
CREATE INDEX IF NOT EXISTS idx_push_wake_recipient ON push_wake_accept(target,sender);
CREATE TABLE IF NOT EXISTS push_wake_nonces(nonce TEXT PRIMARY KEY,expires_at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS idx_push_wake_nonce_expiry ON push_wake_nonces(expires_at);
CREATE TABLE IF NOT EXISTS push_wake_pace(bucket TEXT PRIMARY KEY,minute INTEGER NOT NULL,used INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS idx_push_wake_minute ON push_wake_pace(minute);
CREATE TABLE IF NOT EXISTS push_jobs(id INTEGER PRIMARY KEY AUTOINCREMENT, subscription INTEGER NOT NULL REFERENCES push_subscriptions(id) ON DELETE CASCADE, event_key TEXT NOT NULL, kind TEXT NOT NULL, reference TEXT NOT NULL, created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL, available_at INTEGER NOT NULL, attempts INTEGER NOT NULL DEFAULT 0, UNIQUE(subscription, event_key));
CREATE INDEX IF NOT EXISTS idx_push_subscriptions_session ON push_subscriptions(session_key);
CREATE INDEX IF NOT EXISTS idx_push_jobs_due ON push_jobs(available_at, id);
CREATE INDEX IF NOT EXISTS idx_push_jobs_expiry ON push_jobs(expires_at);
CREATE INDEX IF NOT EXISTS idx_push_subscription_expiry ON push_subscriptions(expires_at) WHERE expires_at IS NOT NULL;
CREATE TABLE IF NOT EXISTS login_attempts(username TEXT PRIMARY KEY, day TEXT NOT NULL, count INTEGER NOT NULL, last_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS change_attempts(session TEXT PRIMARY KEY, day TEXT NOT NULL, failures INTEGER NOT NULL, last_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS recovery_challenges(nonce TEXT PRIMARY KEY, username TEXT NOT NULL, expires_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS p2p_backups(username TEXT NOT NULL, ik TEXT NOT NULL, version INTEGER NOT NULL, size INTEGER NOT NULL, updated_at INTEGER NOT NULL, data BLOB NOT NULL, data_sealed BLOB, PRIMARY KEY(username, ik, version));
CREATE TABLE IF NOT EXISTS p2p_backup_seq(username TEXT NOT NULL, ik TEXT NOT NULL, latest INTEGER NOT NULL, PRIMARY KEY(username, ik));
CREATE TABLE IF NOT EXISTS p2p_identities(username TEXT NOT NULL, ik TEXT NOT NULL, record TEXT NOT NULL, updated_at INTEGER NOT NULL, PRIMARY KEY(username, ik));
CREATE TABLE IF NOT EXISTS p2p_listings(room TEXT NOT NULL, username TEXT NOT NULL REFERENCES users(username) ON DELETE CASCADE ON UPDATE CASCADE, ik TEXT NOT NULL, name TEXT NOT NULL, about TEXT NOT NULL DEFAULT '', by_name TEXT NOT NULL DEFAULT '', mode TEXT NOT NULL CHECK(mode IN ('name','password')), peers TEXT NOT NULL, sig TEXT NOT NULL, signed_at INTEGER NOT NULL, refreshed_at INTEGER NOT NULL, created_at INTEGER NOT NULL, PRIMARY KEY(room, username));
CREATE INDEX IF NOT EXISTS idx_p2p_listings_refreshed ON p2p_listings(refreshed_at);
CREATE INDEX IF NOT EXISTS idx_p2p_listings_username ON p2p_listings(username);
CREATE TABLE IF NOT EXISTS p2p_hooks(id INTEGER PRIMARY KEY AUTOINCREMENT, username TEXT NOT NULL REFERENCES users(username) ON DELETE CASCADE ON UPDATE CASCADE, ik TEXT NOT NULL, room TEXT NOT NULL, hook TEXT NOT NULL, token_hash TEXT NOT NULL, created_at INTEGER NOT NULL, last_used_at INTEGER, UNIQUE(username, room, hook));
CREATE TABLE IF NOT EXISTS p2p_hook_posts(id INTEGER PRIMARY KEY AUTOINCREMENT, hook_id INTEGER NOT NULL REFERENCES p2p_hooks(id) ON DELETE CASCADE, body TEXT, body_sealed BLOB, created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS idx_p2p_hook_posts_hook ON p2p_hook_posts(hook_id, id);
CREATE INDEX IF NOT EXISTS idx_p2p_hook_posts_expiry ON p2p_hook_posts(expires_at);
CREATE TABLE IF NOT EXISTS room_publications(id TEXT PRIMARY KEY, room TEXT NOT NULL UNIQUE, bridge_ik TEXT NOT NULL, read INTEGER NOT NULL DEFAULT 0, chat INTEGER NOT NULL DEFAULT 0, voice INTEGER NOT NULL DEFAULT 0, name TEXT NOT NULL DEFAULT '', created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS idx_room_publications_created ON room_publications(created_at);
CREATE TABLE IF NOT EXISTS room_widgets(id TEXT PRIMARY KEY, publication TEXT NOT NULL REFERENCES room_publications(id) ON DELETE CASCADE, frame TEXT NOT NULL, ch TEXT NOT NULL, mode TEXT NOT NULL, enabled INTEGER NOT NULL DEFAULT 0, composer INTEGER NOT NULL DEFAULT 0, origins TEXT NOT NULL DEFAULT '[]', rev INTEGER NOT NULL DEFAULT 0, revision TEXT NOT NULL, UNIQUE(publication, frame));
CREATE TABLE IF NOT EXISTS room_guest_sessions(secret TEXT PRIMARY KEY, publication TEXT NOT NULL REFERENCES room_publications(id) ON DELETE CASCADE, author TEXT NOT NULL, address TEXT NOT NULL, last_used INTEGER NOT NULL, blocked_until INTEGER NOT NULL DEFAULT 0, UNIQUE(publication, author));
CREATE INDEX IF NOT EXISTS room_guest_address ON room_guest_sessions(publication, address, blocked_until);
CREATE INDEX IF NOT EXISTS room_guest_expiry ON room_guest_sessions(last_used);
CREATE TABLE IF NOT EXISTS p2p_out_hooks(id INTEGER PRIMARY KEY AUTOINCREMENT, username TEXT NOT NULL REFERENCES users(username) ON DELETE CASCADE ON UPDATE CASCADE, ik TEXT NOT NULL, room TEXT NOT NULL, hook TEXT NOT NULL, url TEXT NOT NULL, events TEXT NOT NULL, secret TEXT NOT NULL DEFAULT '', secret_sealed BLOB, enabled INTEGER NOT NULL DEFAULT 1, disabled_at INTEGER, disabled_reason TEXT, failures INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL, UNIQUE(username, room, hook));
CREATE TABLE IF NOT EXISTS p2p_out_deliveries(id INTEGER PRIMARY KEY AUTOINCREMENT, hook_id INTEGER NOT NULL REFERENCES p2p_out_hooks(id) ON DELETE CASCADE, event TEXT NOT NULL, event_key TEXT NOT NULL, payload TEXT, payload_sealed BLOB, status TEXT NOT NULL DEFAULT 'pending', attempts INTEGER NOT NULL DEFAULT 0, last_code INTEGER, last_ms INTEGER, last_error TEXT, next_at INTEGER NOT NULL, claimed_at INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL, finished_at INTEGER, UNIQUE(hook_id, event_key));
CREATE INDEX IF NOT EXISTS idx_p2p_out_deliveries_due ON p2p_out_deliveries(status, next_at);
CREATE INDEX IF NOT EXISTS idx_p2p_out_deliveries_created ON p2p_out_deliveries(created_at);
CREATE TABLE IF NOT EXISTS instance_audit(id INTEGER PRIMARY KEY AUTOINCREMENT, at INTEGER NOT NULL, actor TEXT, action TEXT NOT NULL, target TEXT, detail TEXT NOT NULL DEFAULT '{}');
CREATE TABLE IF NOT EXISTS temp_passwords(username TEXT PRIMARY KEY, issued_at INTEGER NOT NULL, expires_at INTEGER, issued_by TEXT);
CREATE TABLE IF NOT EXISTS brand_assets(kind TEXT PRIMARY KEY, bytes BLOB NOT NULL, etag TEXT NOT NULL, updated_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS announcements(id TEXT PRIMARY KEY, message TEXT NOT NULL, starts_at INTEGER NOT NULL, ends_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS announcement_dismissals(username TEXT NOT NULL REFERENCES users(username) ON DELETE CASCADE, announcement_id TEXT NOT NULL REFERENCES announcements(id) ON DELETE CASCADE, PRIMARY KEY(username, announcement_id));
CREATE INDEX IF NOT EXISTS idx_announcement_dismissals_announcement ON announcement_dismissals(announcement_id);
CREATE TABLE IF NOT EXISTS banned_usernames(username TEXT PRIMARY KEY, username_key TEXT, username_key_alt TEXT);
CREATE TABLE IF NOT EXISTS pending_purges(kind TEXT NOT NULL, key TEXT NOT NULL, created_at INTEGER NOT NULL, claimed_at INTEGER NOT NULL DEFAULT 0, self_requested INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(kind, key));
CREATE TABLE IF NOT EXISTS servers(name TEXT PRIMARY KEY, display_name TEXT NOT NULL, creator TEXT, password_hash TEXT, member_count INTEGER NOT NULL DEFAULT 0, banner_color TEXT, name_color TEXT, system_channel_id INTEGER, join_messages INTEGER NOT NULL DEFAULT 1, leave_messages INTEGER NOT NULL DEFAULT 1, layout_version INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL, upload_expiry INTEGER, upload_expiry_by TEXT, public_read INTEGER, guest_voice INTEGER NOT NULL DEFAULT 1, guest_voice_opt_in INTEGER NOT NULL DEFAULT 0, guest_chat_opt_in INTEGER NOT NULL DEFAULT 0, members_visible INTEGER NOT NULL DEFAULT 1, join_mode TEXT, listed INTEGER NOT NULL DEFAULT 1, profiles_mode TEXT NOT NULL DEFAULT 'all' CHECK(profiles_mode IN ('all','no_names','off')), description TEXT, icon_kind TEXT, everyone_perms INTEGER, roles_version INTEGER NOT NULL DEFAULT 0, roles_order_confirmed INTEGER NOT NULL DEFAULT 0, seal INTEGER NOT NULL DEFAULT 0, seal_since INTEGER, seal_forced INTEGER NOT NULL DEFAULT 0, hide_members INTEGER NOT NULL DEFAULT 0, icon_image TEXT, joins_paused_at INTEGER, joins_paused_until INTEGER, raid_until INTEGER, automations_paused INTEGER NOT NULL DEFAULT 0, automations_version INTEGER NOT NULL DEFAULT 0, guards_timed_with TEXT, role_memory_by TEXT);
CREATE TABLE IF NOT EXISTS sso_links(issuer TEXT NOT NULL, subject TEXT NOT NULL, provider TEXT NOT NULL, username TEXT NOT NULL, linked_at INTEGER NOT NULL, last_login_at INTEGER NOT NULL, PRIMARY KEY(issuer,subject), UNIQUE(username,issuer));
CREATE TABLE IF NOT EXISTS sso_pending(id TEXT NOT NULL PRIMARY KEY, kind TEXT NOT NULL, provider TEXT NOT NULL, data TEXT NOT NULL, expires_at INTEGER NOT NULL, data_sealed BLOB);
CREATE TABLE IF NOT EXISTS scim_users(id TEXT NOT NULL PRIMARY KEY, username TEXT NOT NULL UNIQUE, user_name_key TEXT NOT NULL UNIQUE, external_id TEXT, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, deleted_at INTEGER);
CREATE TABLE IF NOT EXISTS scim_groups(id TEXT NOT NULL PRIMARY KEY, alias_source TEXT, display_name TEXT NOT NULL UNIQUE, external_id TEXT, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS scim_group_members(group_id TEXT NOT NULL REFERENCES scim_groups(id) ON DELETE CASCADE, username TEXT NOT NULL, PRIMARY KEY(group_id, username));
CREATE TABLE IF NOT EXISTS scim_owned_aliases(source TEXT NOT NULL, alias_key TEXT NOT NULL, grp TEXT NOT NULL, PRIMARY KEY(alias_key,source));
CREATE TABLE IF NOT EXISTS sso_user_groups(username TEXT NOT NULL, source TEXT NOT NULL, grp TEXT NOT NULL, alias_key TEXT, PRIMARY KEY(username,source,grp));
CREATE TABLE IF NOT EXISTS sso_grants(username TEXT NOT NULL, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, role_id INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL, grp TEXT, PRIMARY KEY(username,server,role_id));
CREATE INDEX IF NOT EXISTS idx_sso_pending_expires ON sso_pending(expires_at);
CREATE TABLE IF NOT EXISTS data_keys(id INTEGER PRIMARY KEY AUTOINCREMENT, purpose TEXT NOT NULL CHECK(purpose IN ('content','media','secrets','search','bus')), gen INTEGER NOT NULL, kek TEXT NOT NULL, wrapped TEXT NOT NULL, state TEXT NOT NULL DEFAULT 'active' CHECK(state IN ('active','retiring','retired','destroyed')), created_at INTEGER NOT NULL, retired_at INTEGER, destroyed_at INTEGER, UNIQUE(purpose, gen));
CREATE TABLE IF NOT EXISTS seal_jobs(id INTEGER PRIMARY KEY AUTOINCREMENT, place TEXT NOT NULL, direction TEXT NOT NULL CHECK(direction IN ('seal','unseal')), upto_id INTEGER NOT NULL, done_id INTEGER NOT NULL DEFAULT 0, state TEXT NOT NULL DEFAULT 'running' CHECK(state IN ('running','done','failed')), started_by TEXT, created_at INTEGER NOT NULL, finished_at INTEGER, runner TEXT, lease_until INTEGER);
CREATE INDEX IF NOT EXISTS idx_scim_group_members_username ON scim_group_members(username);
CREATE INDEX IF NOT EXISTS idx_sso_user_groups_key ON sso_user_groups(source,alias_key);
CREATE INDEX IF NOT EXISTS idx_sso_grants_server ON sso_grants(server);
CREATE TABLE IF NOT EXISTS channels(id INTEGER PRIMARY KEY AUTOINCREMENT, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, name TEXT NOT NULL, kind TEXT NOT NULL DEFAULT 'text' CHECK(kind IN ('text','voice')), slowmode_seconds INTEGER NOT NULL DEFAULT 0, user_limit INTEGER NOT NULL DEFAULT 0, member_posts INTEGER NOT NULL DEFAULT 1, announce INTEGER NOT NULL DEFAULT 0, auto_publish INTEGER NOT NULL DEFAULT 0, follows_max INTEGER, created_at INTEGER NOT NULL, restrict_view INTEGER NOT NULL DEFAULT 0, restrict_send INTEGER NOT NULL DEFAULT 0, topic TEXT, category_id INTEGER, position INTEGER NOT NULL DEFAULT 0, sensitive INTEGER NOT NULL DEFAULT 0, text_only INTEGER NOT NULL DEFAULT 0, perm_sync INTEGER NOT NULL DEFAULT 0, UNIQUE(server, name));
CREATE TABLE IF NOT EXISTS widgets(id TEXT PRIMARY KEY, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, channel_id INTEGER NOT NULL REFERENCES channels(id) ON DELETE CASCADE, mode TEXT NOT NULL, enabled INTEGER NOT NULL, composer INTEGER NOT NULL, origins TEXT NOT NULL, revision TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS widgets_server_id ON widgets(server, id);
CREATE INDEX IF NOT EXISTS widgets_channel ON widgets(channel_id);
CREATE TABLE IF NOT EXISTS channel_categories(id INTEGER PRIMARY KEY AUTOINCREMENT, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, name TEXT NOT NULL, position INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL, style TEXT NOT NULL DEFAULT 'default' CHECK(style IN ('default','dots','line')));
CREATE TABLE IF NOT EXISTS channel_separators(id INTEGER PRIMARY KEY AUTOINCREMENT, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, category_id INTEGER REFERENCES channel_categories(id) ON DELETE SET NULL, label TEXT NOT NULL DEFAULT '', style TEXT NOT NULL DEFAULT 'dots' CHECK(style IN ('dots','line','plain')), position INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS category_perms(category_id INTEGER NOT NULL REFERENCES channel_categories(id) ON DELETE CASCADE, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, subject TEXT NOT NULL, allow INTEGER NOT NULL DEFAULT 0, deny INTEGER NOT NULL DEFAULT 0, mode TEXT NOT NULL DEFAULT 'override' CHECK(mode IN ('override','merge')), PRIMARY KEY(category_id, subject));
CREATE TABLE IF NOT EXISTS members(server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, username TEXT NOT NULL, is_admin INTEGER NOT NULL DEFAULT 0, perms INTEGER NOT NULL DEFAULT 0, joined_at INTEGER NOT NULL, joined_via INTEGER, invited_by TEXT, gate INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(server, username));
CREATE TABLE IF NOT EXISTS roles(id INTEGER PRIMARY KEY AUTOINCREMENT, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, name TEXT NOT NULL, color TEXT NOT NULL, perms INTEGER NOT NULL DEFAULT 0, mentionable INTEGER NOT NULL DEFAULT 0, position INTEGER NOT NULL DEFAULT 0, display_position INTEGER, hoist INTEGER NOT NULL DEFAULT 0, icon TEXT, color_names INTEGER NOT NULL DEFAULT 1);
CREATE TABLE IF NOT EXISTS user_roles(server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, username TEXT NOT NULL, role_id INTEGER NOT NULL REFERENCES roles(id) ON DELETE CASCADE, PRIMARY KEY(server, username, role_id));
CREATE TABLE IF NOT EXISTS channel_perms(channel_id INTEGER NOT NULL REFERENCES channels(id) ON DELETE CASCADE, subject TEXT NOT NULL, can_view INTEGER NOT NULL DEFAULT 1, can_send INTEGER NOT NULL DEFAULT 1, can_read_history INTEGER NOT NULL DEFAULT 1, restrict_set INTEGER NOT NULL DEFAULT 0, allow INTEGER NOT NULL DEFAULT 0, deny INTEGER NOT NULL DEFAULT 0, mode TEXT NOT NULL DEFAULT 'override' CHECK(mode IN ('override','merge')), PRIMARY KEY(channel_id, subject));
CREATE TABLE IF NOT EXISTS dms(id INTEGER PRIMARY KEY AUTOINCREMENT, user_a TEXT NOT NULL, user_b TEXT NOT NULL, last_message_id INTEGER NOT NULL DEFAULT 0, closed_a INTEGER NOT NULL DEFAULT 0, closed_b INTEGER NOT NULL DEFAULT 0, seal INTEGER NOT NULL DEFAULT 0, seal_since INTEGER, UNIQUE(user_a, user_b));
CREATE TABLE IF NOT EXISTS messages(id INTEGER PRIMARY KEY AUTOINCREMENT, channel_id INTEGER REFERENCES channels(id) ON DELETE CASCADE, dm_id INTEGER REFERENCES dms(id) ON DELETE CASCADE, thread_root_id INTEGER REFERENCES messages(id) ON DELETE CASCADE, search_root_at INTEGER, no_previews INTEGER NOT NULL DEFAULT 0, embeds_hidden INTEGER NOT NULL DEFAULT 0, author TEXT NOT NULL, content TEXT NOT NULL, media_id TEXT, media_filename TEXT, media_removed INTEGER NOT NULL DEFAULT 0, media_spoiler INTEGER NOT NULL DEFAULT 0, media_kind TEXT NOT NULL DEFAULT 'server' CHECK(media_kind IN ('server','p2p')), media_hoster TEXT, media_expires_at INTEGER, media_size INTEGER, media_mime TEXT, media_sha256 TEXT, media_alt TEXT, kind TEXT NOT NULL DEFAULT 'user', call_answered_at INTEGER, call_ended_at INTEGER, call_outcome TEXT, call_kind TEXT, call_video INTEGER, reply_to INTEGER, reply_mention INTEGER NOT NULL DEFAULT 0, edited_at INTEGER, fwd_author TEXT, fwd_created_at INTEGER, fwd_source_id INTEGER, fwd_origin TEXT, fwd_dropped TEXT, pinned_at INTEGER, pinned_by TEXT, pin_message_id INTEGER, group_mentions TEXT, webhook_id INTEGER, webhook_name TEXT, webhook_avatar TEXT, webhook_embeds TEXT, created_at INTEGER NOT NULL, body BLOB, grams BLOB, e2ee INTEGER NOT NULL DEFAULT 0, expires_at INTEGER);
CREATE TABLE IF NOT EXISTS media(id TEXT PRIMARY KEY, filename TEXT NOT NULL, mime TEXT NOT NULL, size INTEGER NOT NULL, data BLOB, uploader TEXT, uploaded_at INTEGER NOT NULL, charged_to TEXT, charged_server TEXT, ttl INTEGER, kept_by TEXT, seal_key INTEGER, name_sealed BLOB, plain_object INTEGER, thumbhash TEXT, width INTEGER, height INTEGER, e2ee INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS media_chunks(media_id TEXT NOT NULL REFERENCES media(id) ON DELETE CASCADE, seq INTEGER NOT NULL, data BLOB NOT NULL, PRIMARY KEY(media_id, seq));
CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS embeds(url TEXT PRIMARY KEY, site_name TEXT, title TEXT, description TEXT, image_url TEXT, fetched_at INTEGER NOT NULL, color TEXT, media_kind TEXT);
CREATE TABLE IF NOT EXISTS preview_images(key TEXT PRIMARY KEY, mime TEXT NOT NULL, data BLOB NOT NULL, size INTEGER NOT NULL, fetched_at INTEGER NOT NULL, placeholder TEXT);
CREATE TABLE IF NOT EXISTS message_embeds(message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE, ord INTEGER NOT NULL, url TEXT NOT NULL, banner_removed INTEGER NOT NULL DEFAULT 0, removed INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(message_id, ord));
CREATE TABLE IF NOT EXISTS interactions(server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, username TEXT NOT NULL, last_at INTEGER NOT NULL, PRIMARY KEY(server, username));
CREATE TABLE IF NOT EXISTS guest_chat_sessions(secret TEXT PRIMARY KEY, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, author TEXT NOT NULL, address TEXT NOT NULL, last_used INTEGER NOT NULL, blocked_until INTEGER NOT NULL DEFAULT 0, UNIQUE(server, author));
CREATE INDEX IF NOT EXISTS guest_chat_address ON guest_chat_sessions(server, address, blocked_until);
CREATE INDEX IF NOT EXISTS guest_chat_expiry ON guest_chat_sessions(last_used);
CREATE TABLE IF NOT EXISTS guest_grants(\"grant\" TEXT PRIMARY KEY, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, created_at INTEGER NOT NULL, last_used_at INTEGER NOT NULL DEFAULT 0, password_id INTEGER, network TEXT);
CREATE TABLE IF NOT EXISTS server_passwords(id INTEGER PRIMARY KEY AUTOINCREMENT, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, label TEXT, hash TEXT NOT NULL, lookup TEXT NOT NULL, created_by TEXT, created_at INTEGER NOT NULL, expires_at INTEGER, max_uses INTEGER, uses INTEGER NOT NULL DEFAULT 0, revoked_at INTEGER, used_up_at INTEGER, code TEXT, code_lookup TEXT, link_code TEXT NOT NULL DEFAULT '', link_code_sealed BLOB, channel_id INTEGER, guests_only INTEGER NOT NULL DEFAULT 0, UNIQUE(server, lookup));
CREATE TABLE IF NOT EXISTS read_state(username TEXT NOT NULL, scope TEXT NOT NULL, last_read INTEGER NOT NULL, PRIMARY KEY(username, scope));
CREATE TABLE IF NOT EXISTS server_bans(server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, username TEXT NOT NULL, banned_by TEXT, created_at INTEGER NOT NULL, expires_at INTEGER, reason TEXT, PRIMARY KEY(server, username));
CREATE TABLE IF NOT EXISTS server_features(server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, feature TEXT NOT NULL, enabled INTEGER NOT NULL, PRIMARY KEY(server, feature));
CREATE TABLE IF NOT EXISTS channel_features(channel_id INTEGER NOT NULL REFERENCES channels(id) ON DELETE CASCADE, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, feature TEXT NOT NULL, enabled INTEGER NOT NULL, PRIMARY KEY(channel_id, feature));
CREATE INDEX IF NOT EXISTS channel_features_server ON channel_features(server, channel_id);
CREATE TABLE IF NOT EXISTS reports(id INTEGER PRIMARY KEY AUTOINCREMENT, kind TEXT NOT NULL CHECK(kind IN ('server','instance')), server TEXT REFERENCES servers(name) ON DELETE SET NULL ON UPDATE CASCADE, server_name TEXT, target_kind TEXT NOT NULL CHECK(target_kind IN ('message','user','server','none')), target_key TEXT NOT NULL, target_user TEXT, message_id INTEGER, channel_id INTEGER, channel_private INTEGER NOT NULL DEFAULT 0, dm_id INTEGER, role_id INTEGER, role_name TEXT, reporter TEXT, form TEXT NOT NULL, form_label TEXT NOT NULL, form_rev INTEGER, reason TEXT NOT NULL, reason_label TEXT, note TEXT, answers TEXT NOT NULL DEFAULT '[]', snapshot TEXT NOT NULL, franking TEXT, status TEXT NOT NULL DEFAULT 'open', action TEXT, assignee TEXT, escalated_from INTEGER REFERENCES reports(id) ON DELETE SET NULL, escalated_to INTEGER, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, resolved_at INTEGER, sealed BLOB);
CREATE TABLE IF NOT EXISTS report_events(id INTEGER PRIMARY KEY AUTOINCREMENT, report_id INTEGER NOT NULL REFERENCES reports(id) ON DELETE CASCADE, actor TEXT, kind TEXT NOT NULL, detail TEXT NOT NULL DEFAULT '{}', created_at INTEGER NOT NULL, detail_sealed BLOB);
CREATE TABLE IF NOT EXISTS report_mutes(server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, username TEXT NOT NULL, muted_by TEXT, created_at INTEGER NOT NULL, PRIMARY KEY(server, username));
CREATE TABLE IF NOT EXISTS instance_report_mutes(username TEXT PRIMARY KEY, created_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS report_pace(reporter TEXT NOT NULL, kind TEXT NOT NULL, last_at INTEGER NOT NULL, PRIMARY KEY(reporter, kind));
CREATE TABLE IF NOT EXISTS pings(id INTEGER PRIMARY KEY AUTOINCREMENT, username TEXT NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('mention','reply','reaction')), scope TEXT NOT NULL, server TEXT REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE, thread_root_id INTEGER, actor TEXT NOT NULL, emoji TEXT, created_at INTEGER NOT NULL, seen INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS published_messages(message_id INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, channel_id INTEGER NOT NULL REFERENCES channels(id) ON DELETE CASCADE, published_at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS idx_published_channel ON published_messages(channel_id, message_id);
CREATE INDEX IF NOT EXISTS idx_published_server ON published_messages(server);
CREATE TABLE IF NOT EXISTS reactions(message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE, username TEXT NOT NULL, emoji TEXT NOT NULL, created_at INTEGER NOT NULL, PRIMARY KEY(message_id, username, emoji));
CREATE TABLE IF NOT EXISTS config_shares(id TEXT PRIMARY KEY, owner TEXT NOT NULL, blob TEXT NOT NULL, created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS group_pings(id INTEGER PRIMARY KEY AUTOINCREMENT, message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE, channel_id INTEGER NOT NULL REFERENCES channels(id) ON DELETE CASCADE, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, kind TEXT NOT NULL CHECK(kind IN ('everyone','here','role')), role_id INTEGER REFERENCES roles(id) ON DELETE CASCADE, actor TEXT NOT NULL, created_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS here_pings(ping_id INTEGER NOT NULL REFERENCES group_pings(id) ON DELETE CASCADE, username TEXT NOT NULL, PRIMARY KEY(username, ping_id));
CREATE TABLE IF NOT EXISTS group_pings_read(username TEXT NOT NULL, message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE, created_at INTEGER NOT NULL, PRIMARY KEY(username, message_id));
CREATE TABLE IF NOT EXISTS audit_log(id INTEGER PRIMARY KEY AUTOINCREMENT, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, actor TEXT, staff INTEGER NOT NULL DEFAULT 0, action TEXT NOT NULL, target_kind TEXT, target_id INTEGER, target_name TEXT, target_staff INTEGER NOT NULL DEFAULT 0, details TEXT NOT NULL DEFAULT '{}', created_at INTEGER NOT NULL, automation_id INTEGER);
CREATE TABLE IF NOT EXISTS audit_channels(entry_id INTEGER NOT NULL REFERENCES audit_log(id) ON DELETE CASCADE, channel_id INTEGER NOT NULL, private INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(entry_id, channel_id));
CREATE TABLE IF NOT EXISTS member_timeouts(server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, username TEXT NOT NULL, until INTEGER NOT NULL, reason TEXT, set_by TEXT, created_at INTEGER NOT NULL, PRIMARY KEY(server, username));
CREATE TABLE IF NOT EXISTS member_profiles(server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, username TEXT NOT NULL, name TEXT, bio TEXT, avatar_kind TEXT CHECK(avatar_kind IN ('identicon','color')), avatar_color TEXT, banner_color TEXT, locked_until INTEGER, updated_at INTEGER NOT NULL, avatar_image TEXT, bio_sealed BLOB, PRIMARY KEY(server, username));
CREATE TABLE IF NOT EXISTS server_onboarding(server TEXT PRIMARY KEY REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, enabled INTEGER NOT NULL DEFAULT 0, pending_view TEXT NOT NULL DEFAULT 'read_only', config TEXT NOT NULL DEFAULT '{}', rules_version INTEGER NOT NULL DEFAULT 0, owner TEXT, status TEXT NOT NULL DEFAULT 'ok', status_detail TEXT, version INTEGER NOT NULL DEFAULT 0, updated_by TEXT, updated_at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS idx_server_onboarding_owner ON server_onboarding(owner) WHERE owner IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_server_onboarding_updated_by ON server_onboarding(updated_by) WHERE updated_by IS NOT NULL;
CREATE TABLE IF NOT EXISTS automations(id INTEGER PRIMARY KEY AUTOINCREMENT, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, name TEXT NOT NULL, enabled INTEGER NOT NULL DEFAULT 1, kit TEXT, body TEXT NOT NULL, events INTEGER NOT NULL DEFAULT 0, guard INTEGER NOT NULL DEFAULT 0, owner TEXT, status TEXT NOT NULL DEFAULT 'ok', status_detail TEXT, runs INTEGER NOT NULL DEFAULT 0, last_run_at INTEGER, created_by TEXT, created_at INTEGER NOT NULL, updated_by TEXT, updated_at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS idx_automations_server ON automations(server, id);
CREATE INDEX IF NOT EXISTS idx_automations_owner ON automations(owner);
CREATE INDEX IF NOT EXISTS idx_automations_created_by ON automations(created_by) WHERE created_by IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_automations_updated_by ON automations(updated_by) WHERE updated_by IS NOT NULL;
CREATE TABLE IF NOT EXISTS automation_jobs(id INTEGER PRIMARY KEY AUTOINCREMENT, server TEXT REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, username TEXT, automation_id INTEGER REFERENCES automations(id) ON DELETE SET NULL, kind TEXT NOT NULL, payload TEXT NOT NULL DEFAULT '{}', cause TEXT NOT NULL DEFAULT '[]', due_at INTEGER NOT NULL, claimed_by TEXT, claimed_until INTEGER NOT NULL DEFAULT 0, attempts INTEGER NOT NULL DEFAULT 0, dedupe TEXT, created_at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS idx_automation_jobs_due ON automation_jobs(due_at, claimed_until);
CREATE UNIQUE INDEX IF NOT EXISTS idx_automation_jobs_dedupe ON automation_jobs(dedupe) WHERE dedupe IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_automation_jobs_server ON automation_jobs(server, id);
CREATE INDEX IF NOT EXISTS idx_automation_jobs_automation ON automation_jobs(automation_id, id) WHERE automation_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_automation_jobs_username ON automation_jobs(username) WHERE username IS NOT NULL;
CREATE TABLE IF NOT EXISTS automation_dedupe(key TEXT PRIMARY KEY, until INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS idx_automation_dedupe_until ON automation_dedupe(until);
CREATE TABLE IF NOT EXISTS automation_effects(key TEXT PRIMARY KEY, at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS idx_automation_effects_at ON automation_effects(at);
CREATE TABLE IF NOT EXISTS automation_runs(id INTEGER PRIMARY KEY AUTOINCREMENT, automation_id INTEGER NOT NULL REFERENCES automations(id) ON DELETE CASCADE, at INTEGER NOT NULL, outcome TEXT NOT NULL, detail TEXT NOT NULL DEFAULT '{}');
CREATE INDEX IF NOT EXISTS idx_automation_runs_automation ON automation_runs(automation_id, id);
CREATE INDEX IF NOT EXISTS idx_automation_runs_at ON automation_runs(at);
CREATE TABLE IF NOT EXISTS automation_posts(message_id INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, cause TEXT NOT NULL DEFAULT '[]', answers TEXT, components TEXT);
CREATE INDEX IF NOT EXISTS idx_automation_posts_server ON automation_posts(server);
CREATE INDEX IF NOT EXISTS idx_automation_posts_answers ON automation_posts(answers) WHERE answers IS NOT NULL;
CREATE TABLE IF NOT EXISTS notices(id INTEGER PRIMARY KEY AUTOINCREMENT, username TEXT NOT NULL, server TEXT REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, channel_id INTEGER, kind TEXT NOT NULL, text TEXT NOT NULL, jump TEXT, created_at INTEGER NOT NULL, seen INTEGER NOT NULL DEFAULT 0);
CREATE INDEX IF NOT EXISTS idx_notices_user ON notices(username, seen, id);
CREATE INDEX IF NOT EXISTS idx_notices_created ON notices(created_at);
CREATE INDEX IF NOT EXISTS idx_notices_server ON notices(server) WHERE server IS NOT NULL;
CREATE TABLE IF NOT EXISTS role_memory(server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, username TEXT NOT NULL, roles TEXT NOT NULL, left_at INTEGER NOT NULL, PRIMARY KEY(server, username));
CREATE INDEX IF NOT EXISTS idx_role_memory_left ON role_memory(left_at);
CREATE TABLE IF NOT EXISTS tickets(id INTEGER PRIMARY KEY AUTOINCREMENT, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, channel_id INTEGER REFERENCES channels(id) ON DELETE SET NULL, automation_id INTEGER REFERENCES automations(id) ON DELETE SET NULL, number INTEGER NOT NULL, opener TEXT, status TEXT NOT NULL DEFAULT 'open', claimed_by TEXT, reason TEXT, opened_at INTEGER NOT NULL, closed_at INTEGER, closed_by TEXT, close_reason TEXT, delete_at INTEGER);
CREATE INDEX IF NOT EXISTS idx_tickets_server ON tickets(server, status, id);
CREATE UNIQUE INDEX IF NOT EXISTS idx_tickets_number ON tickets(server, number);
CREATE INDEX IF NOT EXISTS idx_tickets_opener ON tickets(server, opener, status);
CREATE UNIQUE INDEX IF NOT EXISTS idx_tickets_channel ON tickets(channel_id) WHERE channel_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_tickets_automation ON tickets(automation_id) WHERE automation_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_tickets_delete ON tickets(delete_at) WHERE delete_at IS NOT NULL;
CREATE TABLE IF NOT EXISTS reminders(id INTEGER PRIMARY KEY AUTOINCREMENT, username TEXT NOT NULL, due_at INTEGER NOT NULL, note TEXT NOT NULL DEFAULT '', message_id INTEGER, server TEXT, channel_id INTEGER, dm_id INTEGER, created_at INTEGER NOT NULL, delivered_at INTEGER);
CREATE INDEX IF NOT EXISTS idx_reminders_user ON reminders(username, delivered_at, due_at);
CREATE TABLE IF NOT EXISTS automation_marks(key TEXT PRIMARY KEY, job_id INTEGER NOT NULL, automation_id INTEGER REFERENCES automations(id) ON DELETE SET NULL, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS idx_automation_marks_job ON automation_marks(job_id);
CREATE INDEX IF NOT EXISTS idx_automation_marks_automation ON automation_marks(automation_id) WHERE automation_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_automation_marks_server ON automation_marks(server);
CREATE TABLE IF NOT EXISTS member_onboarding(server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, username TEXT NOT NULL, rules_version INTEGER, rules_at INTEGER, answers TEXT NOT NULL DEFAULT '{}', granted TEXT NOT NULL DEFAULT '[]', application TEXT, sealed BLOB, approved_by TEXT, approved_at INTEGER, approval_required INTEGER NOT NULL DEFAULT 0, hold_kind TEXT, held_by TEXT, held_at INTEGER, hold_reason TEXT, hold_snapshot TEXT, grandfathered INTEGER NOT NULL DEFAULT 0, admitted_at INTEGER, channel_mode TEXT NOT NULL DEFAULT 'all', welcome_seen_at INTEGER, todos TEXT NOT NULL DEFAULT '[]', left_at INTEGER, created_at INTEGER NOT NULL, PRIMARY KEY(server, username));
CREATE INDEX IF NOT EXISTS idx_member_onboarding_left ON member_onboarding(left_at) WHERE left_at IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_member_onboarding_username ON member_onboarding(username);
CREATE INDEX IF NOT EXISTS idx_member_onboarding_held_by ON member_onboarding(held_by) WHERE held_by IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_member_onboarding_approved_by ON member_onboarding(approved_by) WHERE approved_by IS NOT NULL;
CREATE TABLE IF NOT EXISTS member_channels(server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, username TEXT NOT NULL, channel_id INTEGER NOT NULL REFERENCES channels(id) ON DELETE CASCADE, PRIMARY KEY(server, username, channel_id));
CREATE INDEX IF NOT EXISTS idx_member_channels_user ON member_channels(username, server);
CREATE INDEX IF NOT EXISTS idx_member_channels_channel ON member_channels(channel_id);
CREATE TABLE IF NOT EXISTS avatar_images(id TEXT PRIMARY KEY, owner TEXT NOT NULL, server TEXT REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, mime TEXT NOT NULL, s64 BLOB NOT NULL, s128 BLOB NOT NULL, s512 BLOB NOT NULL, a128 BLOB, a512 BLOB, created_at INTEGER NOT NULL, seal_key INTEGER);
CREATE TABLE IF NOT EXISTS blocks(blocker TEXT NOT NULL, blocked TEXT NOT NULL, created_at INTEGER NOT NULL, PRIMARY KEY(blocker, blocked));
CREATE TABLE IF NOT EXISTS friends(username TEXT NOT NULL, friend TEXT NOT NULL, created_at INTEGER NOT NULL, PRIMARY KEY(username, friend));
CREATE TABLE IF NOT EXISTS friend_requests(sender TEXT NOT NULL, recipient TEXT NOT NULL, created_at INTEGER NOT NULL, PRIMARY KEY(sender, recipient));
CREATE TABLE IF NOT EXISTS friend_pings(id INTEGER PRIMARY KEY AUTOINCREMENT, username TEXT NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('friend_request','friend_accept')), actor TEXT NOT NULL, created_at INTEGER NOT NULL, seen INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS privacy(username TEXT PRIMARY KEY, dms TEXT NOT NULL DEFAULT 'everyone' CHECK(dms IN ('everyone','friends')), friend_requests TEXT NOT NULL DEFAULT 'everyone' CHECK(friend_requests IN ('everyone','servers','nobody')), profile TEXT);
CREATE TABLE IF NOT EXISTS polls(message_id INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE, kind TEXT NOT NULL CHECK(kind IN ('single','multiple','ranked','rating','yes_no')), question TEXT NOT NULL, anonymous INTEGER NOT NULL DEFAULT 0, results TEXT NOT NULL DEFAULT 'always' CHECK(results IN ('always','after_vote','after_close')), allow_change INTEGER NOT NULL DEFAULT 1, allow_add INTEGER NOT NULL DEFAULT 0, min_choices INTEGER NOT NULL DEFAULT 1, max_choices INTEGER NOT NULL DEFAULT 1, scale INTEGER, closes_at INTEGER, closed_at INTEGER, closed_by TEXT, created_at INTEGER NOT NULL, version INTEGER NOT NULL DEFAULT 0, body BLOB);
CREATE TABLE IF NOT EXISTS poll_options(id INTEGER PRIMARY KEY AUTOINCREMENT, message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE, position INTEGER NOT NULL, text TEXT NOT NULL, emoji TEXT, added_by TEXT, created_at INTEGER NOT NULL, body BLOB);
CREATE TABLE IF NOT EXISTS poll_votes(message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE, voter TEXT NOT NULL, option_id INTEGER NOT NULL, value INTEGER NOT NULL, created_at INTEGER NOT NULL, PRIMARY KEY(message_id, voter, option_id));
CREATE TABLE IF NOT EXISTS poll_snapshots(message_id INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE, data TEXT NOT NULL, body BLOB);
CREATE TABLE IF NOT EXISTS bulk_delete_jobs(id INTEGER PRIMARY KEY AUTOINCREMENT, username TEXT NOT NULL, scope TEXT NOT NULL, channel_id INTEGER, status TEXT NOT NULL DEFAULT 'running' CHECK(status IN ('running','done','cancelled','failed')), except_ids TEXT NOT NULL DEFAULT '[]', after_id INTEGER NOT NULL DEFAULT 0, upto_id INTEGER NOT NULL DEFAULT 0, cursor_id INTEGER NOT NULL DEFAULT 0, estimate INTEGER NOT NULL DEFAULT 0, deleted INTEGER NOT NULL DEFAULT 0, skipped INTEGER NOT NULL DEFAULT 0, authors TEXT NOT NULL DEFAULT '{}', staff INTEGER NOT NULL DEFAULT 0, author_filter TEXT, audit_id INTEGER, error TEXT, claimed_at INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL, finished_at INTEGER);
CREATE TABLE IF NOT EXISTS webhooks(id INTEGER PRIMARY KEY AUTOINCREMENT, kind TEXT NOT NULL DEFAULT 'incoming', server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, channel_id INTEGER NOT NULL REFERENCES channels(id) ON DELETE CASCADE, name TEXT NOT NULL, avatar_kind TEXT NOT NULL DEFAULT 'identicon' CHECK(avatar_kind IN ('identicon','color')), avatar_color TEXT, token_hash TEXT NOT NULL, creator TEXT, creator_mentions INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL, last_used_at INTEGER);
CREATE TABLE IF NOT EXISTS channel_follows(hook_id INTEGER PRIMARY KEY REFERENCES webhooks(id) ON DELETE CASCADE, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, source_kind TEXT NOT NULL DEFAULT 'hosted', source_channel_id INTEGER REFERENCES channels(id) ON DELETE SET NULL, source_server_name TEXT NOT NULL, source_channel_name TEXT NOT NULL, created_at INTEGER NOT NULL, ended_at INTEGER, ended_reason TEXT, last_delivered_at INTEGER, last_error TEXT);
CREATE INDEX IF NOT EXISTS idx_channel_follows_source ON channel_follows(source_channel_id, hook_id);
CREATE INDEX IF NOT EXISTS idx_channel_follows_server ON channel_follows(server, hook_id);
CREATE INDEX IF NOT EXISTS idx_channel_follows_orphan ON channel_follows(hook_id) WHERE source_channel_id IS NULL AND ended_at IS NULL;
CREATE TABLE IF NOT EXISTS follow_copies(id INTEGER PRIMARY KEY AUTOINCREMENT, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, hook_id INTEGER REFERENCES webhooks(id) ON DELETE SET NULL, message_id INTEGER REFERENCES messages(id) ON DELETE SET NULL, source_id INTEGER REFERENCES published_messages(message_id) ON DELETE SET NULL, source_server_name TEXT NOT NULL, source_channel_name TEXT NOT NULL, published_at INTEGER NOT NULL, synced_edit INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL, media_id TEXT, media_size INTEGER, media_mime TEXT, media_spoiler INTEGER NOT NULL DEFAULT 0, UNIQUE(hook_id, source_id));
CREATE UNIQUE INDEX IF NOT EXISTS idx_follow_copies_message ON follow_copies(message_id) WHERE message_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_follow_copies_source ON follow_copies(source_id, server);
CREATE INDEX IF NOT EXISTS idx_follow_copies_gone ON follow_copies(id) WHERE source_id IS NULL;
CREATE INDEX IF NOT EXISTS idx_follow_copies_server ON follow_copies(server);
CREATE TABLE IF NOT EXISTS follow_jobs(id INTEGER PRIMARY KEY AUTOINCREMENT, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, hook_id INTEGER NOT NULL REFERENCES webhooks(id) ON DELETE CASCADE, source_id INTEGER NOT NULL, again INTEGER NOT NULL DEFAULT 0, attempts INTEGER NOT NULL DEFAULT 0, next_at INTEGER NOT NULL, claimed_at INTEGER NOT NULL DEFAULT 0, last_error TEXT, created_at INTEGER NOT NULL);
CREATE UNIQUE INDEX IF NOT EXISTS idx_follow_jobs_one ON follow_jobs(hook_id, source_id);
CREATE INDEX IF NOT EXISTS idx_follow_jobs_due ON follow_jobs(next_at, hook_id);
CREATE INDEX IF NOT EXISTS idx_follow_jobs_server ON follow_jobs(server, id);
CREATE TABLE IF NOT EXISTS missed_publications(message_id INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE);
CREATE INDEX IF NOT EXISTS idx_missed_publications_server ON missed_publications(server);
CREATE TABLE IF NOT EXISTS presence_choices(server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, username TEXT NOT NULL, choice TEXT NOT NULL CHECK(choice IN ('online','offline')), PRIMARY KEY(server, username));
CREATE INDEX IF NOT EXISTS idx_presence_choices_user ON presence_choices(username);
CREATE TABLE IF NOT EXISTS outgoing_webhooks(id INTEGER PRIMARY KEY AUTOINCREMENT, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, name TEXT NOT NULL, url TEXT NOT NULL, events TEXT NOT NULL, secret TEXT NOT NULL, creator TEXT, enabled INTEGER NOT NULL DEFAULT 1, failures INTEGER NOT NULL DEFAULT 0, disabled_at INTEGER, disabled_reason TEXT, created_at INTEGER NOT NULL, secret_sealed BLOB);
CREATE TABLE IF NOT EXISTS webhook_deliveries(id INTEGER PRIMARY KEY AUTOINCREMENT, hook_id INTEGER NOT NULL REFERENCES outgoing_webhooks(id) ON DELETE CASCADE, event TEXT NOT NULL, payload TEXT, status TEXT NOT NULL DEFAULT 'pending' CHECK(status IN ('pending','delivered','failed')), attempts INTEGER NOT NULL DEFAULT 0, next_at INTEGER NOT NULL, claimed_at INTEGER NOT NULL DEFAULT 0, last_code INTEGER, last_ms INTEGER, last_error TEXT, created_at INTEGER NOT NULL, finished_at INTEGER, payload_sealed BLOB);
CREATE TABLE IF NOT EXISTS scheduled_messages(id INTEGER PRIMARY KEY AUTOINCREMENT, username TEXT NOT NULL, server TEXT REFERENCES servers(name) ON DELETE SET NULL ON UPDATE CASCADE, channel_id INTEGER, dm_id INTEGER, thread_root_id INTEGER, reply_to INTEGER, mention_reply INTEGER NOT NULL DEFAULT 1, content TEXT NOT NULL, due_at INTEGER NOT NULL, next_at INTEGER NOT NULL, status TEXT NOT NULL DEFAULT 'waiting', error TEXT, claim TEXT, attempts INTEGER NOT NULL DEFAULT 0, sent_message_id INTEGER, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, finished_at INTEGER, body BLOB, media_id TEXT, media_spoiler INTEGER NOT NULL DEFAULT 0, media_name TEXT, media_alt TEXT, poll TEXT, embeds TEXT);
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
CREATE INDEX IF NOT EXISTS idx_members_admins ON members(server, username) WHERE is_admin <> 0;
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
CREATE INDEX IF NOT EXISTS idx_member_profiles_name ON member_profiles(server, lower(name)) WHERE name IS NOT NULL;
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
CREATE TABLE IF NOT EXISTS e2ee_accounts(username TEXT PRIMARY KEY, identity_pub TEXT NOT NULL, identity_seq INTEGER NOT NULL DEFAULT 1, approved_only INTEGER NOT NULL DEFAULT 0, account_sig TEXT NOT NULL, account_at INTEGER NOT NULL, created_at INTEGER NOT NULL, rotated_at INTEGER);
CREATE TABLE IF NOT EXISTS e2ee_identity_rotations(username TEXT NOT NULL, seq INTEGER NOT NULL, old_pub TEXT, new_pub TEXT NOT NULL, sig TEXT, device_id TEXT, at INTEGER NOT NULL, PRIMARY KEY(username, seq));
CREATE TABLE IF NOT EXISTS e2ee_devices(id TEXT PRIMARY KEY, username TEXT NOT NULL, kind TEXT NOT NULL DEFAULT 'device' CHECK(kind IN ('device','guest','compliance')), session TEXT, signature_pub TEXT NOT NULL UNIQUE, history_pub TEXT NOT NULL, cert TEXT, label TEXT, state TEXT NOT NULL CHECK(state IN ('pending','active','revoked')), revoked_reason TEXT CHECK(revoked_reason IN ('signout','lost','retired','idle','deleted','replaced')), shared INTEGER NOT NULL DEFAULT 0, share TEXT, approval BLOB, created_at INTEGER NOT NULL, approved_at INTEGER, revoked_at INTEGER, last_seen_at INTEGER NOT NULL, expires_at INTEGER);
CREATE TABLE IF NOT EXISTS e2ee_challenges(nonce TEXT PRIMARY KEY, device_id TEXT NOT NULL REFERENCES e2ee_devices(id) ON DELETE CASCADE, expires_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS e2ee_keypackages(ref TEXT PRIMARY KEY, device_id TEXT NOT NULL REFERENCES e2ee_devices(id) ON DELETE CASCADE, data BLOB NOT NULL, last_resort INTEGER NOT NULL DEFAULT 0, expires_at INTEGER NOT NULL, created_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS e2ee_spaces(id TEXT PRIMARY KEY, server TEXT REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, dm_id INTEGER REFERENCES dms(id) ON DELETE CASCADE, generation INTEGER NOT NULL, state TEXT NOT NULL CHECK(state IN ('on','off')), public INTEGER NOT NULL DEFAULT 0, compliance INTEGER NOT NULL DEFAULT 0, history_share INTEGER NOT NULL DEFAULT 0, link_previews INTEGER NOT NULL DEFAULT 0, webhooks_plain INTEGER NOT NULL DEFAULT 0, require_e2ee_calls INTEGER NOT NULL DEFAULT 0, disappear_secs INTEGER NOT NULL DEFAULT 0, rotate_secs INTEGER NOT NULL DEFAULT 604800, pad TEXT NOT NULL DEFAULT 'standard' CHECK(pad IN ('standard','large','off')), notice_id INTEGER, created_by TEXT NOT NULL, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, CHECK((server IS NULL) <> (dm_id IS NULL)), UNIQUE(server, generation), UNIQUE(dm_id, generation));
CREATE TABLE IF NOT EXISTS e2ee_notices(id INTEGER PRIMARY KEY AUTOINCREMENT, space_id TEXT NOT NULL REFERENCES e2ee_spaces(id) ON DELETE CASCADE, kind TEXT NOT NULL CHECK(kind IN ('on','off','settings')), actor TEXT NOT NULL, device_id TEXT NOT NULL, body TEXT NOT NULL, sig TEXT NOT NULL, hash TEXT NOT NULL UNIQUE, message_id INTEGER REFERENCES messages(id) ON DELETE SET NULL, created_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS e2ee_groups(id TEXT PRIMARY KEY, space_id TEXT NOT NULL REFERENCES e2ee_spaces(id) ON DELETE CASCADE, audience TEXT NOT NULL CHECK(audience IN ('dm','everyone','viewset')), viewset_hash TEXT, state TEXT NOT NULL CHECK(state IN ('creating','live','closed')), epoch INTEGER NOT NULL DEFAULT 0, public_state BLOB, group_info BLOB, leaves INTEGER NOT NULL DEFAULT 0, guests INTEGER NOT NULL DEFAULT 0, compliance INTEGER NOT NULL DEFAULT 0, creator_device TEXT, request_kind TEXT CHECK(request_kind IN ('create','commit')), request_device TEXT, request_at INTEGER, last_epoch_at INTEGER NOT NULL, last_housekeeping_at INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS e2ee_channels(channel_id INTEGER PRIMARY KEY REFERENCES channels(id) ON DELETE CASCADE, group_id TEXT NOT NULL REFERENCES e2ee_groups(id) ON DELETE CASCADE, since_epoch INTEGER NOT NULL, assigned_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS e2ee_leaves(group_id TEXT NOT NULL REFERENCES e2ee_groups(id) ON DELETE CASCADE, leaf INTEGER NOT NULL, device_id TEXT NOT NULL, username TEXT NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('device','guest','compliance')), added_epoch INTEGER NOT NULL, last_commit_at INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(group_id, leaf));
CREATE TABLE IF NOT EXISTS e2ee_pending(group_id TEXT NOT NULL REFERENCES e2ee_groups(id) ON DELETE CASCADE, device_id TEXT NOT NULL, op TEXT NOT NULL CHECK(op IN ('add','remove')), urgent INTEGER NOT NULL DEFAULT 1, reason TEXT NOT NULL, epoch INTEGER, proposal_ref TEXT, kp_ref TEXT, due_at INTEGER NOT NULL, staff_actor TEXT, created_at INTEGER NOT NULL, PRIMARY KEY(group_id, device_id));
CREATE TABLE IF NOT EXISTS e2ee_left(group_id TEXT NOT NULL REFERENCES e2ee_groups(id) ON DELETE CASCADE, device_id TEXT NOT NULL, left_at INTEGER NOT NULL, PRIMARY KEY(group_id, device_id));
CREATE TABLE IF NOT EXISTS e2ee_handshakes(id INTEGER PRIMARY KEY AUTOINCREMENT, group_id TEXT NOT NULL REFERENCES e2ee_groups(id) ON DELETE CASCADE, epoch INTEGER NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('proposal','commit','external')), sender TEXT NOT NULL, proposal_ref TEXT, data BLOB NOT NULL, created_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS e2ee_welcomes(id INTEGER PRIMARY KEY AUTOINCREMENT, device_id TEXT NOT NULL REFERENCES e2ee_devices(id) ON DELETE CASCADE, group_id TEXT NOT NULL REFERENCES e2ee_groups(id) ON DELETE CASCADE, epoch INTEGER NOT NULL, data BLOB NOT NULL, created_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS e2ee_trees(group_id TEXT NOT NULL REFERENCES e2ee_groups(id) ON DELETE CASCADE, epoch INTEGER NOT NULL, tree BLOB NOT NULL, group_info BLOB NOT NULL, bytes INTEGER NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('checkpoint','cache')), created_at INTEGER NOT NULL, PRIMARY KEY(group_id, epoch));
CREATE TABLE IF NOT EXISTS e2ee_bodies(message_id INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE, group_id TEXT NOT NULL, epoch INTEGER NOT NULL, sender_leaf INTEGER NOT NULL, device_id TEXT NOT NULL, timer INTEGER NOT NULL DEFAULT 0, env BLOB NOT NULL, frank TEXT NOT NULL, expires_at INTEGER);
CREATE TABLE IF NOT EXISTS e2ee_annotations(id INTEGER PRIMARY KEY AUTOINCREMENT, message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE, kind TEXT NOT NULL CHECK(kind IN ('edit','react','vote','poll_close')), author TEXT NOT NULL, device_id TEXT NOT NULL, group_id TEXT NOT NULL, epoch INTEGER NOT NULL, sender_leaf INTEGER NOT NULL, env BLOB NOT NULL, frank TEXT NOT NULL, created_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS e2ee_edit_trail(annotation_id INTEGER PRIMARY KEY, message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE, device_id TEXT NOT NULL, group_id TEXT NOT NULL, epoch INTEGER NOT NULL, sender_leaf INTEGER NOT NULL, frank TEXT NOT NULL, created_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS e2ee_history(id INTEGER PRIMARY KEY AUTOINCREMENT, group_id TEXT NOT NULL REFERENCES e2ee_groups(id) ON DELETE CASCADE, epoch INTEGER NOT NULL, device_id TEXT NOT NULL, targets TEXT NOT NULL, data BLOB NOT NULL, created_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS e2ee_backups(username TEXT PRIMARY KEY, version INTEGER NOT NULL, phrase_pub TEXT NOT NULL, pubs_sig TEXT NOT NULL, aek_sig TEXT NOT NULL, header BLOB NOT NULL, bytes INTEGER NOT NULL DEFAULT 0, updated_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS e2ee_backup_items(username TEXT NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('epochs','trust')), item TEXT NOT NULL, version INTEGER NOT NULL, data BLOB NOT NULL, size INTEGER NOT NULL, updated_at INTEGER NOT NULL, PRIMARY KEY(username, kind, item));
CREATE TABLE IF NOT EXISTS e2ee_problems(group_id TEXT NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('binding','policy','decrypt','late')), count INTEGER NOT NULL, last_at INTEGER NOT NULL, PRIMARY KEY(group_id, kind));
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
CREATE INDEX IF NOT EXISTS idx_e2ee_challenges_device ON e2ee_challenges(device_id);
CREATE INDEX IF NOT EXISTS idx_e2ee_notices_message ON e2ee_notices(message_id);
CREATE INDEX IF NOT EXISTS idx_e2ee_welcomes_group ON e2ee_welcomes(group_id);
";

pub(super) const POSTGRES_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS users(
  username TEXT PRIMARY KEY, display_name TEXT NOT NULL, password_hash TEXT NOT NULL,
  password_kind TEXT NOT NULL CHECK(password_kind IN ('text','words')),
  avatar_kind TEXT NOT NULL CHECK(avatar_kind IN ('identicon','color')), avatar_color TEXT, avatar_image TEXT, banner_color TEXT, bio TEXT,
  is_site_admin BIGINT NOT NULL DEFAULT 0, appear_offline BIGINT NOT NULL DEFAULT 0, created_at BIGINT NOT NULL, presence_seq BIGINT NOT NULL DEFAULT 0, recovery_pub TEXT, recovery_set_at BIGINT, suspended_at BIGINT, username_key TEXT, username_key_alt TEXT, bio_sealed BYTEA, reply_preference TEXT);
CREATE TABLE IF NOT EXISTS tokens(token TEXT PRIMARY KEY, username TEXT NOT NULL, created_at BIGINT NOT NULL, last_used_at BIGINT NOT NULL DEFAULT 0, sso_provider TEXT, sso_sid TEXT, session_id TEXT, client_label TEXT, sign_in_method TEXT, first_address TEXT, first_network TEXT, last_address TEXT, last_network TEXT, address_at BIGINT, notice_id TEXT, notice_client TEXT, notice_at BIGINT);
CREATE TABLE IF NOT EXISTS push_subscriptions(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, username TEXT NOT NULL REFERENCES users(username) ON DELETE CASCADE, session_key TEXT NOT NULL REFERENCES tokens(token) ON DELETE CASCADE, device TEXT NOT NULL, transport TEXT NOT NULL DEFAULT 'web', endpoint_hash TEXT NOT NULL, service TEXT NOT NULL, attachment BYTEA NOT NULL, label TEXT NOT NULL, previews BIGINT NOT NULL DEFAULT 0, sound BIGINT NOT NULL DEFAULT 1, created_at BIGINT NOT NULL, last_ok BIGINT, expires_at BIGINT, UNIQUE(username, device), UNIQUE(username, endpoint_hash));
CREATE TABLE IF NOT EXISTS push_pace(username TEXT PRIMARY KEY REFERENCES users(username) ON DELETE CASCADE, minute BIGINT NOT NULL, used BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS push_rules(username TEXT PRIMARY KEY REFERENCES users(username) ON DELETE CASCADE, revision BIGINT NOT NULL, document TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS push_wake_routes(target TEXT NOT NULL, subscription BIGINT NOT NULL REFERENCES push_subscriptions(id) ON DELETE CASCADE, changed_at BIGINT NOT NULL, expires_at BIGINT NOT NULL, PRIMARY KEY(target,subscription));
CREATE INDEX IF NOT EXISTS idx_push_wake_devices ON push_wake_routes(subscription);
CREATE INDEX IF NOT EXISTS idx_push_wake_expiry ON push_wake_routes(expires_at);
CREATE TABLE IF NOT EXISTS push_wake_accept(target TEXT NOT NULL,subscription BIGINT NOT NULL,sender TEXT NOT NULL,PRIMARY KEY(target,subscription,sender),FOREIGN KEY(target,subscription) REFERENCES push_wake_routes(target,subscription) ON DELETE CASCADE);
CREATE INDEX IF NOT EXISTS idx_push_wake_recipient ON push_wake_accept(target,sender);
CREATE TABLE IF NOT EXISTS push_wake_nonces(nonce TEXT PRIMARY KEY,expires_at BIGINT NOT NULL);
CREATE INDEX IF NOT EXISTS idx_push_wake_nonce_expiry ON push_wake_nonces(expires_at);
CREATE TABLE IF NOT EXISTS push_wake_pace(bucket TEXT PRIMARY KEY,minute BIGINT NOT NULL,used BIGINT NOT NULL);
CREATE INDEX IF NOT EXISTS idx_push_wake_minute ON push_wake_pace(minute);
CREATE TABLE IF NOT EXISTS push_jobs(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, subscription BIGINT NOT NULL REFERENCES push_subscriptions(id) ON DELETE CASCADE, event_key TEXT NOT NULL, kind TEXT NOT NULL, reference TEXT NOT NULL, created_at BIGINT NOT NULL, expires_at BIGINT NOT NULL, available_at BIGINT NOT NULL, attempts BIGINT NOT NULL DEFAULT 0, UNIQUE(subscription, event_key));
CREATE INDEX IF NOT EXISTS idx_push_subscriptions_session ON push_subscriptions(session_key);
CREATE INDEX IF NOT EXISTS idx_push_jobs_due ON push_jobs(available_at, id);
CREATE INDEX IF NOT EXISTS idx_push_jobs_expiry ON push_jobs(expires_at);
CREATE INDEX IF NOT EXISTS idx_push_subscription_expiry ON push_subscriptions(expires_at) WHERE expires_at IS NOT NULL;
CREATE TABLE IF NOT EXISTS login_attempts(username TEXT PRIMARY KEY, day TEXT NOT NULL, count BIGINT NOT NULL, last_at BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS change_attempts(session TEXT PRIMARY KEY, day TEXT NOT NULL, failures BIGINT NOT NULL, last_at BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS recovery_challenges(nonce TEXT PRIMARY KEY, username TEXT NOT NULL, expires_at BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS p2p_backups(username TEXT NOT NULL, ik TEXT NOT NULL, version BIGINT NOT NULL, size BIGINT NOT NULL, updated_at BIGINT NOT NULL, data BYTEA NOT NULL, data_sealed BYTEA, PRIMARY KEY(username, ik, version));
CREATE TABLE IF NOT EXISTS p2p_backup_seq(username TEXT NOT NULL, ik TEXT NOT NULL, latest BIGINT NOT NULL, PRIMARY KEY(username, ik));
CREATE TABLE IF NOT EXISTS p2p_identities(username TEXT NOT NULL, ik TEXT NOT NULL, record TEXT NOT NULL, updated_at BIGINT NOT NULL, PRIMARY KEY(username, ik));
CREATE TABLE IF NOT EXISTS p2p_listings(room TEXT NOT NULL, username TEXT NOT NULL REFERENCES users(username) ON DELETE CASCADE ON UPDATE CASCADE, ik TEXT NOT NULL, name TEXT NOT NULL, about TEXT NOT NULL DEFAULT '', by_name TEXT NOT NULL DEFAULT '', mode TEXT NOT NULL CHECK(mode IN ('name','password')), peers TEXT NOT NULL, sig TEXT NOT NULL, signed_at BIGINT NOT NULL, refreshed_at BIGINT NOT NULL, created_at BIGINT NOT NULL, PRIMARY KEY(room, username));
CREATE INDEX IF NOT EXISTS idx_p2p_listings_refreshed ON p2p_listings(refreshed_at);
CREATE INDEX IF NOT EXISTS idx_p2p_listings_username ON p2p_listings(username);
CREATE TABLE IF NOT EXISTS p2p_hooks(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, username TEXT NOT NULL REFERENCES users(username) ON DELETE CASCADE ON UPDATE CASCADE, ik TEXT NOT NULL, room TEXT NOT NULL, hook TEXT NOT NULL, token_hash TEXT NOT NULL, created_at BIGINT NOT NULL, last_used_at BIGINT, UNIQUE(username, room, hook));
CREATE TABLE IF NOT EXISTS p2p_hook_posts(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, hook_id BIGINT NOT NULL REFERENCES p2p_hooks(id) ON DELETE CASCADE, body TEXT, body_sealed BYTEA, created_at BIGINT NOT NULL, expires_at BIGINT NOT NULL);
CREATE INDEX IF NOT EXISTS idx_p2p_hook_posts_hook ON p2p_hook_posts(hook_id, id);
CREATE INDEX IF NOT EXISTS idx_p2p_hook_posts_expiry ON p2p_hook_posts(expires_at);
CREATE TABLE IF NOT EXISTS room_publications(id TEXT PRIMARY KEY, room TEXT NOT NULL UNIQUE, bridge_ik TEXT NOT NULL, read BIGINT NOT NULL DEFAULT 0, chat BIGINT NOT NULL DEFAULT 0, voice BIGINT NOT NULL DEFAULT 0, name TEXT NOT NULL DEFAULT '', created_at BIGINT NOT NULL, updated_at BIGINT NOT NULL);
CREATE INDEX IF NOT EXISTS idx_room_publications_created ON room_publications(created_at);
CREATE TABLE IF NOT EXISTS room_widgets(id TEXT PRIMARY KEY, publication TEXT NOT NULL REFERENCES room_publications(id) ON DELETE CASCADE, frame TEXT NOT NULL, ch TEXT NOT NULL, mode TEXT NOT NULL, enabled BIGINT NOT NULL DEFAULT 0, composer BIGINT NOT NULL DEFAULT 0, origins TEXT NOT NULL DEFAULT '[]', rev BIGINT NOT NULL DEFAULT 0, revision TEXT NOT NULL, UNIQUE(publication, frame));
CREATE TABLE IF NOT EXISTS room_guest_sessions(secret TEXT PRIMARY KEY, publication TEXT NOT NULL REFERENCES room_publications(id) ON DELETE CASCADE, author TEXT NOT NULL, address TEXT NOT NULL, last_used BIGINT NOT NULL, blocked_until BIGINT NOT NULL DEFAULT 0, UNIQUE(publication, author));
CREATE INDEX IF NOT EXISTS room_guest_address ON room_guest_sessions(publication, address, blocked_until);
CREATE INDEX IF NOT EXISTS room_guest_expiry ON room_guest_sessions(last_used);
CREATE TABLE IF NOT EXISTS p2p_out_hooks(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, username TEXT NOT NULL REFERENCES users(username) ON DELETE CASCADE ON UPDATE CASCADE, ik TEXT NOT NULL, room TEXT NOT NULL, hook TEXT NOT NULL, url TEXT NOT NULL, events TEXT NOT NULL, secret TEXT NOT NULL DEFAULT '', secret_sealed BYTEA, enabled BIGINT NOT NULL DEFAULT 1, disabled_at BIGINT, disabled_reason TEXT, failures BIGINT NOT NULL DEFAULT 0, created_at BIGINT NOT NULL, UNIQUE(username, room, hook));
CREATE TABLE IF NOT EXISTS p2p_out_deliveries(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, hook_id BIGINT NOT NULL REFERENCES p2p_out_hooks(id) ON DELETE CASCADE, event TEXT NOT NULL, event_key TEXT NOT NULL, payload TEXT, payload_sealed BYTEA, status TEXT NOT NULL DEFAULT 'pending', attempts BIGINT NOT NULL DEFAULT 0, last_code BIGINT, last_ms BIGINT, last_error TEXT, next_at BIGINT NOT NULL, claimed_at BIGINT NOT NULL DEFAULT 0, created_at BIGINT NOT NULL, finished_at BIGINT, UNIQUE(hook_id, event_key));
CREATE INDEX IF NOT EXISTS idx_p2p_out_deliveries_due ON p2p_out_deliveries(status, next_at);
CREATE INDEX IF NOT EXISTS idx_p2p_out_deliveries_created ON p2p_out_deliveries(created_at);
CREATE TABLE IF NOT EXISTS instance_audit(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, at BIGINT NOT NULL, actor TEXT, action TEXT NOT NULL, target TEXT, detail TEXT NOT NULL DEFAULT '{}');
CREATE TABLE IF NOT EXISTS temp_passwords(username TEXT PRIMARY KEY, issued_at BIGINT NOT NULL, expires_at BIGINT, issued_by TEXT);
CREATE TABLE IF NOT EXISTS brand_assets(kind TEXT PRIMARY KEY, bytes BYTEA NOT NULL, etag TEXT NOT NULL, updated_at BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS announcements(id TEXT PRIMARY KEY, message TEXT NOT NULL, starts_at BIGINT NOT NULL, ends_at BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS announcement_dismissals(username TEXT NOT NULL REFERENCES users(username) ON DELETE CASCADE, announcement_id TEXT NOT NULL REFERENCES announcements(id) ON DELETE CASCADE, PRIMARY KEY(username, announcement_id));
CREATE INDEX IF NOT EXISTS idx_announcement_dismissals_announcement ON announcement_dismissals(announcement_id);
CREATE TABLE IF NOT EXISTS banned_usernames(username TEXT PRIMARY KEY, username_key TEXT, username_key_alt TEXT);
CREATE TABLE IF NOT EXISTS pending_purges(kind TEXT NOT NULL, key TEXT NOT NULL, created_at BIGINT NOT NULL, claimed_at BIGINT NOT NULL DEFAULT 0, self_requested BIGINT NOT NULL DEFAULT 0, PRIMARY KEY(kind, key));
CREATE TABLE IF NOT EXISTS servers(name TEXT PRIMARY KEY, display_name TEXT NOT NULL, creator TEXT, password_hash TEXT, member_count BIGINT NOT NULL DEFAULT 0, banner_color TEXT, name_color TEXT, system_channel_id BIGINT, join_messages BIGINT NOT NULL DEFAULT 1, leave_messages BIGINT NOT NULL DEFAULT 1, layout_version BIGINT NOT NULL DEFAULT 0, created_at BIGINT NOT NULL, upload_expiry BIGINT, upload_expiry_by TEXT, public_read BIGINT, guest_voice BIGINT NOT NULL DEFAULT 1, guest_voice_opt_in BIGINT NOT NULL DEFAULT 0, guest_chat_opt_in BIGINT NOT NULL DEFAULT 0, members_visible BIGINT NOT NULL DEFAULT 1, join_mode TEXT, listed BIGINT NOT NULL DEFAULT 1, profiles_mode TEXT NOT NULL DEFAULT 'all' CHECK(profiles_mode IN ('all','no_names','off')), description TEXT, icon_kind TEXT, everyone_perms BIGINT, roles_version BIGINT NOT NULL DEFAULT 0, roles_order_confirmed BIGINT NOT NULL DEFAULT 0, seal BIGINT NOT NULL DEFAULT 0, seal_since BIGINT, seal_forced BIGINT NOT NULL DEFAULT 0, hide_members BIGINT NOT NULL DEFAULT 0, icon_image TEXT, joins_paused_at BIGINT, joins_paused_until BIGINT, raid_until BIGINT, automations_paused BIGINT NOT NULL DEFAULT 0, automations_version BIGINT NOT NULL DEFAULT 0, guards_timed_with TEXT, role_memory_by TEXT);
CREATE TABLE IF NOT EXISTS sso_links(issuer TEXT NOT NULL, subject TEXT NOT NULL, provider TEXT NOT NULL, username TEXT NOT NULL, linked_at BIGINT NOT NULL, last_login_at BIGINT NOT NULL, PRIMARY KEY(issuer,subject), UNIQUE(username,issuer));
CREATE TABLE IF NOT EXISTS sso_pending(id TEXT NOT NULL PRIMARY KEY, kind TEXT NOT NULL, provider TEXT NOT NULL, data TEXT NOT NULL, expires_at BIGINT NOT NULL, data_sealed BYTEA);
CREATE TABLE IF NOT EXISTS scim_users(id TEXT NOT NULL PRIMARY KEY, username TEXT NOT NULL UNIQUE, user_name_key TEXT NOT NULL UNIQUE, external_id TEXT, created_at BIGINT NOT NULL, updated_at BIGINT NOT NULL, deleted_at BIGINT);
CREATE TABLE IF NOT EXISTS scim_groups(id TEXT NOT NULL PRIMARY KEY, alias_source TEXT, display_name TEXT NOT NULL UNIQUE, external_id TEXT, created_at BIGINT NOT NULL, updated_at BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS scim_group_members(group_id TEXT NOT NULL REFERENCES scim_groups(id) ON DELETE CASCADE, username TEXT NOT NULL, PRIMARY KEY(group_id, username));
CREATE TABLE IF NOT EXISTS scim_owned_aliases(source TEXT NOT NULL, alias_key TEXT NOT NULL, grp TEXT NOT NULL, PRIMARY KEY(alias_key,source));
CREATE TABLE IF NOT EXISTS sso_user_groups(username TEXT NOT NULL, source TEXT NOT NULL, grp TEXT NOT NULL, alias_key TEXT, PRIMARY KEY(username,source,grp));
CREATE TABLE IF NOT EXISTS sso_grants(username TEXT NOT NULL, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, role_id BIGINT NOT NULL DEFAULT 0, created_at BIGINT NOT NULL, grp TEXT, PRIMARY KEY(username,server,role_id));
CREATE INDEX IF NOT EXISTS idx_sso_pending_expires ON sso_pending(expires_at);
CREATE TABLE IF NOT EXISTS data_keys(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, purpose TEXT NOT NULL CHECK(purpose IN ('content','media','secrets','search','bus')), gen BIGINT NOT NULL, kek TEXT NOT NULL, wrapped TEXT NOT NULL, state TEXT NOT NULL DEFAULT 'active' CHECK(state IN ('active','retiring','retired','destroyed')), created_at BIGINT NOT NULL, retired_at BIGINT, destroyed_at BIGINT, UNIQUE(purpose, gen));
CREATE TABLE IF NOT EXISTS seal_jobs(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, place TEXT NOT NULL, direction TEXT NOT NULL CHECK(direction IN ('seal','unseal')), upto_id BIGINT NOT NULL, done_id BIGINT NOT NULL DEFAULT 0, state TEXT NOT NULL DEFAULT 'running' CHECK(state IN ('running','done','failed')), started_by TEXT, created_at BIGINT NOT NULL, finished_at BIGINT, runner TEXT, lease_until BIGINT);
CREATE INDEX IF NOT EXISTS idx_scim_group_members_username ON scim_group_members(username);
CREATE INDEX IF NOT EXISTS idx_sso_user_groups_key ON sso_user_groups(source,alias_key);
CREATE INDEX IF NOT EXISTS idx_sso_grants_server ON sso_grants(server);
CREATE TABLE IF NOT EXISTS channels(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, name TEXT NOT NULL, kind TEXT NOT NULL DEFAULT 'text' CHECK(kind IN ('text','voice')), slowmode_seconds BIGINT NOT NULL DEFAULT 0, user_limit BIGINT NOT NULL DEFAULT 0, member_posts BIGINT NOT NULL DEFAULT 1, announce BIGINT NOT NULL DEFAULT 0, auto_publish BIGINT NOT NULL DEFAULT 0, follows_max BIGINT, created_at BIGINT NOT NULL, restrict_view BIGINT NOT NULL DEFAULT 0, restrict_send BIGINT NOT NULL DEFAULT 0, topic TEXT, category_id BIGINT, position BIGINT NOT NULL DEFAULT 0, sensitive BIGINT NOT NULL DEFAULT 0, text_only BIGINT NOT NULL DEFAULT 0, perm_sync BIGINT NOT NULL DEFAULT 0, UNIQUE(server, name));
CREATE TABLE IF NOT EXISTS widgets(id TEXT PRIMARY KEY, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, channel_id BIGINT NOT NULL REFERENCES channels(id) ON DELETE CASCADE, mode TEXT NOT NULL, enabled BIGINT NOT NULL, composer BIGINT NOT NULL, origins TEXT NOT NULL, revision TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS widgets_server_id ON widgets(server, id);
CREATE INDEX IF NOT EXISTS widgets_channel ON widgets(channel_id);
CREATE TABLE IF NOT EXISTS channel_categories(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, name TEXT NOT NULL, position BIGINT NOT NULL DEFAULT 0, created_at BIGINT NOT NULL, style TEXT NOT NULL DEFAULT 'default' CHECK(style IN ('default','dots','line')));
CREATE TABLE IF NOT EXISTS channel_separators(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, category_id BIGINT REFERENCES channel_categories(id) ON DELETE SET NULL, label TEXT NOT NULL DEFAULT '', style TEXT NOT NULL DEFAULT 'dots' CHECK(style IN ('dots','line','plain')), position BIGINT NOT NULL DEFAULT 0, created_at BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS category_perms(category_id BIGINT NOT NULL REFERENCES channel_categories(id) ON DELETE CASCADE, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, subject TEXT NOT NULL, allow BIGINT NOT NULL DEFAULT 0, deny BIGINT NOT NULL DEFAULT 0, mode TEXT NOT NULL DEFAULT 'override' CHECK(mode IN ('override','merge')), PRIMARY KEY(category_id, subject));
CREATE TABLE IF NOT EXISTS members(server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, username TEXT NOT NULL, is_admin BIGINT NOT NULL DEFAULT 0, perms BIGINT NOT NULL DEFAULT 0, joined_at BIGINT NOT NULL, joined_via BIGINT, invited_by TEXT, gate BIGINT NOT NULL DEFAULT 0, PRIMARY KEY(server, username));
CREATE TABLE IF NOT EXISTS roles(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, name TEXT NOT NULL, color TEXT NOT NULL, perms BIGINT NOT NULL DEFAULT 0, mentionable BIGINT NOT NULL DEFAULT 0, position BIGINT NOT NULL DEFAULT 0, display_position BIGINT, hoist BIGINT NOT NULL DEFAULT 0, icon TEXT, color_names BIGINT NOT NULL DEFAULT 1);
CREATE TABLE IF NOT EXISTS user_roles(server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, username TEXT NOT NULL, role_id BIGINT NOT NULL REFERENCES roles(id) ON DELETE CASCADE, PRIMARY KEY(server, username, role_id));
CREATE TABLE IF NOT EXISTS channel_perms(channel_id BIGINT NOT NULL REFERENCES channels(id) ON DELETE CASCADE, subject TEXT NOT NULL, can_view BIGINT NOT NULL DEFAULT 1, can_send BIGINT NOT NULL DEFAULT 1, can_read_history BIGINT NOT NULL DEFAULT 1, restrict_set BIGINT NOT NULL DEFAULT 0, allow BIGINT NOT NULL DEFAULT 0, deny BIGINT NOT NULL DEFAULT 0, mode TEXT NOT NULL DEFAULT 'override' CHECK(mode IN ('override','merge')), PRIMARY KEY(channel_id, subject));
CREATE TABLE IF NOT EXISTS dms(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, user_a TEXT NOT NULL, user_b TEXT NOT NULL, last_message_id BIGINT NOT NULL DEFAULT 0, closed_a BIGINT NOT NULL DEFAULT 0, closed_b BIGINT NOT NULL DEFAULT 0, seal BIGINT NOT NULL DEFAULT 0, seal_since BIGINT, UNIQUE(user_a, user_b));
CREATE TABLE IF NOT EXISTS messages(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, channel_id BIGINT REFERENCES channels(id) ON DELETE CASCADE, dm_id BIGINT REFERENCES dms(id) ON DELETE CASCADE, thread_root_id BIGINT REFERENCES messages(id) ON DELETE CASCADE, search_root_at BIGINT, no_previews BIGINT NOT NULL DEFAULT 0, embeds_hidden BIGINT NOT NULL DEFAULT 0, author TEXT NOT NULL, content TEXT NOT NULL, media_id TEXT, media_filename TEXT, media_removed BIGINT NOT NULL DEFAULT 0, media_spoiler BIGINT NOT NULL DEFAULT 0, media_kind TEXT NOT NULL DEFAULT 'server' CHECK(media_kind IN ('server','p2p')), media_hoster TEXT, media_expires_at BIGINT, media_size BIGINT, media_mime TEXT, media_sha256 TEXT, media_alt TEXT, kind TEXT NOT NULL DEFAULT 'user', call_answered_at BIGINT, call_ended_at BIGINT, call_outcome TEXT, call_kind TEXT, call_video BIGINT, reply_to BIGINT, reply_mention BIGINT NOT NULL DEFAULT 0, edited_at BIGINT, fwd_author TEXT, fwd_created_at BIGINT, fwd_source_id BIGINT, fwd_origin TEXT, fwd_dropped TEXT, pinned_at BIGINT, pinned_by TEXT, pin_message_id BIGINT, group_mentions TEXT, webhook_id BIGINT, webhook_name TEXT, webhook_avatar TEXT, webhook_embeds TEXT, created_at BIGINT NOT NULL, body BYTEA, grams INTEGER[], e2ee BIGINT NOT NULL DEFAULT 0, expires_at BIGINT);
CREATE TABLE IF NOT EXISTS media(id TEXT PRIMARY KEY, filename TEXT NOT NULL, mime TEXT NOT NULL, size BIGINT NOT NULL, data BYTEA, uploader TEXT, uploaded_at BIGINT NOT NULL, charged_to TEXT, charged_server TEXT, ttl BIGINT, kept_by TEXT, seal_key BIGINT, name_sealed BYTEA, plain_object BIGINT, thumbhash TEXT, width BIGINT, height BIGINT, e2ee BIGINT NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS media_chunks(media_id TEXT NOT NULL REFERENCES media(id) ON DELETE CASCADE, seq BIGINT NOT NULL, data BYTEA NOT NULL, PRIMARY KEY(media_id, seq));
CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS embeds(url TEXT PRIMARY KEY, site_name TEXT, title TEXT, description TEXT, image_url TEXT, fetched_at BIGINT NOT NULL, color TEXT, media_kind TEXT);
CREATE TABLE IF NOT EXISTS preview_images(key TEXT PRIMARY KEY, mime TEXT NOT NULL, data BYTEA NOT NULL, size BIGINT NOT NULL, fetched_at BIGINT NOT NULL, placeholder TEXT);
CREATE TABLE IF NOT EXISTS message_embeds(message_id BIGINT NOT NULL REFERENCES messages(id) ON DELETE CASCADE, ord BIGINT NOT NULL, url TEXT NOT NULL, banner_removed BIGINT NOT NULL DEFAULT 0, removed BIGINT NOT NULL DEFAULT 0, PRIMARY KEY(message_id, ord));
CREATE TABLE IF NOT EXISTS interactions(server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, username TEXT NOT NULL, last_at BIGINT NOT NULL, PRIMARY KEY(server, username));
CREATE TABLE IF NOT EXISTS guest_chat_sessions(secret TEXT PRIMARY KEY, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, author TEXT NOT NULL, address TEXT NOT NULL, last_used BIGINT NOT NULL, blocked_until BIGINT NOT NULL DEFAULT 0, UNIQUE(server, author));
CREATE INDEX IF NOT EXISTS guest_chat_address ON guest_chat_sessions(server, address, blocked_until);
CREATE INDEX IF NOT EXISTS guest_chat_expiry ON guest_chat_sessions(last_used);
CREATE TABLE IF NOT EXISTS guest_grants(\"grant\" TEXT PRIMARY KEY, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, created_at BIGINT NOT NULL, last_used_at BIGINT NOT NULL DEFAULT 0, password_id BIGINT, network TEXT);
CREATE TABLE IF NOT EXISTS server_passwords(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, label TEXT, hash TEXT NOT NULL, lookup TEXT NOT NULL, created_by TEXT, created_at BIGINT NOT NULL, expires_at BIGINT, max_uses BIGINT, uses BIGINT NOT NULL DEFAULT 0, revoked_at BIGINT, used_up_at BIGINT, code TEXT, code_lookup TEXT, link_code TEXT NOT NULL DEFAULT '', link_code_sealed BYTEA, channel_id BIGINT, guests_only BIGINT NOT NULL DEFAULT 0, UNIQUE(server, lookup));
CREATE TABLE IF NOT EXISTS read_state(username TEXT NOT NULL, scope TEXT NOT NULL, last_read BIGINT NOT NULL, PRIMARY KEY(username, scope));
CREATE TABLE IF NOT EXISTS server_bans(server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, username TEXT NOT NULL, banned_by TEXT, created_at BIGINT NOT NULL, expires_at BIGINT, reason TEXT, PRIMARY KEY(server, username));
CREATE TABLE IF NOT EXISTS server_features(server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, feature TEXT NOT NULL, enabled BIGINT NOT NULL, PRIMARY KEY(server, feature));
CREATE TABLE IF NOT EXISTS channel_features(channel_id BIGINT NOT NULL REFERENCES channels(id) ON DELETE CASCADE, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, feature TEXT NOT NULL, enabled BIGINT NOT NULL, PRIMARY KEY(channel_id, feature));
CREATE INDEX IF NOT EXISTS channel_features_server ON channel_features(server, channel_id);
CREATE TABLE IF NOT EXISTS reports(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, kind TEXT NOT NULL CHECK(kind IN ('server','instance')), server TEXT REFERENCES servers(name) ON DELETE SET NULL ON UPDATE CASCADE, server_name TEXT, target_kind TEXT NOT NULL CHECK(target_kind IN ('message','user','server','none')), target_key TEXT NOT NULL, target_user TEXT, message_id BIGINT, channel_id BIGINT, channel_private BIGINT NOT NULL DEFAULT 0, dm_id BIGINT, role_id BIGINT, role_name TEXT, reporter TEXT, form TEXT NOT NULL, form_label TEXT NOT NULL, form_rev BIGINT, reason TEXT NOT NULL, reason_label TEXT, note TEXT, answers TEXT NOT NULL DEFAULT '[]', snapshot TEXT NOT NULL, franking TEXT, status TEXT NOT NULL DEFAULT 'open', action TEXT, assignee TEXT, escalated_from BIGINT REFERENCES reports(id) ON DELETE SET NULL, escalated_to BIGINT, created_at BIGINT NOT NULL, updated_at BIGINT NOT NULL, resolved_at BIGINT, sealed BYTEA);
CREATE TABLE IF NOT EXISTS report_events(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, report_id BIGINT NOT NULL REFERENCES reports(id) ON DELETE CASCADE, actor TEXT, kind TEXT NOT NULL, detail TEXT NOT NULL DEFAULT '{}', created_at BIGINT NOT NULL, detail_sealed BYTEA);
CREATE TABLE IF NOT EXISTS report_mutes(server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, username TEXT NOT NULL, muted_by TEXT, created_at BIGINT NOT NULL, PRIMARY KEY(server, username));
CREATE TABLE IF NOT EXISTS instance_report_mutes(username TEXT PRIMARY KEY, created_at BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS report_pace(reporter TEXT NOT NULL, kind TEXT NOT NULL, last_at BIGINT NOT NULL, PRIMARY KEY(reporter, kind));
CREATE TABLE IF NOT EXISTS pings(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, username TEXT NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('mention','reply','reaction')), scope TEXT NOT NULL, server TEXT REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, message_id BIGINT NOT NULL REFERENCES messages(id) ON DELETE CASCADE, thread_root_id BIGINT, actor TEXT NOT NULL, emoji TEXT, created_at BIGINT NOT NULL, seen BIGINT NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS published_messages(message_id BIGINT PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, channel_id BIGINT NOT NULL REFERENCES channels(id) ON DELETE CASCADE, published_at BIGINT NOT NULL);
CREATE INDEX IF NOT EXISTS idx_published_channel ON published_messages(channel_id, message_id);
CREATE INDEX IF NOT EXISTS idx_published_server ON published_messages(server);
CREATE TABLE IF NOT EXISTS reactions(message_id BIGINT NOT NULL REFERENCES messages(id) ON DELETE CASCADE, username TEXT NOT NULL, emoji TEXT NOT NULL, created_at BIGINT NOT NULL, PRIMARY KEY(message_id, username, emoji));
CREATE TABLE IF NOT EXISTS config_shares(id TEXT PRIMARY KEY, owner TEXT NOT NULL, blob TEXT NOT NULL, created_at BIGINT NOT NULL, expires_at BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS group_pings(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, message_id BIGINT NOT NULL REFERENCES messages(id) ON DELETE CASCADE, channel_id BIGINT NOT NULL REFERENCES channels(id) ON DELETE CASCADE, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, kind TEXT NOT NULL CHECK(kind IN ('everyone','here','role')), role_id BIGINT REFERENCES roles(id) ON DELETE CASCADE, actor TEXT NOT NULL, created_at BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS here_pings(ping_id BIGINT NOT NULL REFERENCES group_pings(id) ON DELETE CASCADE, username TEXT NOT NULL, PRIMARY KEY(username, ping_id));
CREATE TABLE IF NOT EXISTS group_pings_read(username TEXT NOT NULL, message_id BIGINT NOT NULL REFERENCES messages(id) ON DELETE CASCADE, created_at BIGINT NOT NULL, PRIMARY KEY(username, message_id));
CREATE TABLE IF NOT EXISTS audit_log(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, actor TEXT, staff BIGINT NOT NULL DEFAULT 0, action TEXT NOT NULL, target_kind TEXT, target_id BIGINT, target_name TEXT, target_staff BIGINT NOT NULL DEFAULT 0, details TEXT NOT NULL DEFAULT '{}', created_at BIGINT NOT NULL, automation_id BIGINT);
CREATE TABLE IF NOT EXISTS audit_channels(entry_id BIGINT NOT NULL REFERENCES audit_log(id) ON DELETE CASCADE, channel_id BIGINT NOT NULL, private BIGINT NOT NULL DEFAULT 0, PRIMARY KEY(entry_id, channel_id));
CREATE TABLE IF NOT EXISTS member_timeouts(server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, username TEXT NOT NULL, until BIGINT NOT NULL, reason TEXT, set_by TEXT, created_at BIGINT NOT NULL, PRIMARY KEY(server, username));
CREATE TABLE IF NOT EXISTS member_profiles(server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, username TEXT NOT NULL, name TEXT, bio TEXT, avatar_kind TEXT CHECK(avatar_kind IN ('identicon','color')), avatar_color TEXT, banner_color TEXT, locked_until BIGINT, updated_at BIGINT NOT NULL, avatar_image TEXT, bio_sealed BYTEA, PRIMARY KEY(server, username));
CREATE TABLE IF NOT EXISTS server_onboarding(server TEXT PRIMARY KEY REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, enabled BIGINT NOT NULL DEFAULT 0, pending_view TEXT NOT NULL DEFAULT 'read_only', config TEXT NOT NULL DEFAULT '{}', rules_version BIGINT NOT NULL DEFAULT 0, owner TEXT, status TEXT NOT NULL DEFAULT 'ok', status_detail TEXT, version BIGINT NOT NULL DEFAULT 0, updated_by TEXT, updated_at BIGINT NOT NULL);
CREATE INDEX IF NOT EXISTS idx_server_onboarding_owner ON server_onboarding(owner) WHERE owner IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_server_onboarding_updated_by ON server_onboarding(updated_by) WHERE updated_by IS NOT NULL;
CREATE TABLE IF NOT EXISTS automations(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, name TEXT NOT NULL, enabled BIGINT NOT NULL DEFAULT 1, kit TEXT, body TEXT NOT NULL, events BIGINT NOT NULL DEFAULT 0, guard BIGINT NOT NULL DEFAULT 0, owner TEXT, status TEXT NOT NULL DEFAULT 'ok', status_detail TEXT, runs BIGINT NOT NULL DEFAULT 0, last_run_at BIGINT, created_by TEXT, created_at BIGINT NOT NULL, updated_by TEXT, updated_at BIGINT NOT NULL);
CREATE INDEX IF NOT EXISTS idx_automations_server ON automations(server, id);
CREATE INDEX IF NOT EXISTS idx_automations_owner ON automations(owner);
CREATE INDEX IF NOT EXISTS idx_automations_created_by ON automations(created_by) WHERE created_by IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_automations_updated_by ON automations(updated_by) WHERE updated_by IS NOT NULL;
CREATE TABLE IF NOT EXISTS automation_jobs(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, server TEXT REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, username TEXT, automation_id BIGINT REFERENCES automations(id) ON DELETE SET NULL, kind TEXT NOT NULL, payload TEXT NOT NULL DEFAULT '{}', cause TEXT NOT NULL DEFAULT '[]', due_at BIGINT NOT NULL, claimed_by TEXT, claimed_until BIGINT NOT NULL DEFAULT 0, attempts BIGINT NOT NULL DEFAULT 0, dedupe TEXT, created_at BIGINT NOT NULL);
CREATE INDEX IF NOT EXISTS idx_automation_jobs_due ON automation_jobs(due_at, claimed_until);
CREATE UNIQUE INDEX IF NOT EXISTS idx_automation_jobs_dedupe ON automation_jobs(dedupe) WHERE dedupe IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_automation_jobs_server ON automation_jobs(server, id);
CREATE INDEX IF NOT EXISTS idx_automation_jobs_automation ON automation_jobs(automation_id, id) WHERE automation_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_automation_jobs_username ON automation_jobs(username) WHERE username IS NOT NULL;
CREATE TABLE IF NOT EXISTS automation_dedupe(key TEXT PRIMARY KEY, until BIGINT NOT NULL);
CREATE INDEX IF NOT EXISTS idx_automation_dedupe_until ON automation_dedupe(until);
CREATE TABLE IF NOT EXISTS automation_effects(key TEXT PRIMARY KEY, at BIGINT NOT NULL);
CREATE INDEX IF NOT EXISTS idx_automation_effects_at ON automation_effects(at);
CREATE TABLE IF NOT EXISTS automation_runs(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, automation_id BIGINT NOT NULL REFERENCES automations(id) ON DELETE CASCADE, at BIGINT NOT NULL, outcome TEXT NOT NULL, detail TEXT NOT NULL DEFAULT '{}');
CREATE INDEX IF NOT EXISTS idx_automation_runs_automation ON automation_runs(automation_id, id);
CREATE INDEX IF NOT EXISTS idx_automation_runs_at ON automation_runs(at);
CREATE TABLE IF NOT EXISTS automation_posts(message_id BIGINT PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, cause TEXT NOT NULL DEFAULT '[]', answers TEXT, components TEXT);
CREATE INDEX IF NOT EXISTS idx_automation_posts_server ON automation_posts(server);
CREATE INDEX IF NOT EXISTS idx_automation_posts_answers ON automation_posts(answers) WHERE answers IS NOT NULL;
CREATE TABLE IF NOT EXISTS notices(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, username TEXT NOT NULL, server TEXT REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, channel_id BIGINT, kind TEXT NOT NULL, text TEXT NOT NULL, jump TEXT, created_at BIGINT NOT NULL, seen BIGINT NOT NULL DEFAULT 0);
CREATE INDEX IF NOT EXISTS idx_notices_user ON notices(username, seen, id);
CREATE INDEX IF NOT EXISTS idx_notices_created ON notices(created_at);
CREATE INDEX IF NOT EXISTS idx_notices_server ON notices(server) WHERE server IS NOT NULL;
CREATE TABLE IF NOT EXISTS role_memory(server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, username TEXT NOT NULL, roles TEXT NOT NULL, left_at BIGINT NOT NULL, PRIMARY KEY(server, username));
CREATE INDEX IF NOT EXISTS idx_role_memory_left ON role_memory(left_at);
CREATE TABLE IF NOT EXISTS tickets(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, channel_id BIGINT REFERENCES channels(id) ON DELETE SET NULL, automation_id BIGINT REFERENCES automations(id) ON DELETE SET NULL, number BIGINT NOT NULL, opener TEXT, status TEXT NOT NULL DEFAULT 'open', claimed_by TEXT, reason TEXT, opened_at BIGINT NOT NULL, closed_at BIGINT, closed_by TEXT, close_reason TEXT, delete_at BIGINT);
CREATE INDEX IF NOT EXISTS idx_tickets_server ON tickets(server, status, id);
CREATE UNIQUE INDEX IF NOT EXISTS idx_tickets_number ON tickets(server, number);
CREATE INDEX IF NOT EXISTS idx_tickets_opener ON tickets(server, opener, status);
CREATE UNIQUE INDEX IF NOT EXISTS idx_tickets_channel ON tickets(channel_id) WHERE channel_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_tickets_automation ON tickets(automation_id) WHERE automation_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_tickets_delete ON tickets(delete_at) WHERE delete_at IS NOT NULL;
CREATE TABLE IF NOT EXISTS reminders(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, username TEXT NOT NULL, due_at BIGINT NOT NULL, note TEXT NOT NULL DEFAULT '', message_id BIGINT, server TEXT, channel_id BIGINT, dm_id BIGINT, created_at BIGINT NOT NULL, delivered_at BIGINT);
CREATE INDEX IF NOT EXISTS idx_reminders_user ON reminders(username, delivered_at, due_at);
CREATE TABLE IF NOT EXISTS automation_marks(key TEXT PRIMARY KEY, job_id BIGINT NOT NULL, automation_id BIGINT REFERENCES automations(id) ON DELETE SET NULL, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, at BIGINT NOT NULL);
CREATE INDEX IF NOT EXISTS idx_automation_marks_job ON automation_marks(job_id);
CREATE INDEX IF NOT EXISTS idx_automation_marks_automation ON automation_marks(automation_id) WHERE automation_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_automation_marks_server ON automation_marks(server);
CREATE TABLE IF NOT EXISTS member_onboarding(server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, username TEXT NOT NULL, rules_version BIGINT, rules_at BIGINT, answers TEXT NOT NULL DEFAULT '{}', granted TEXT NOT NULL DEFAULT '[]', application TEXT, sealed BYTEA, approved_by TEXT, approved_at BIGINT, approval_required BIGINT NOT NULL DEFAULT 0, hold_kind TEXT, held_by TEXT, held_at BIGINT, hold_reason TEXT, hold_snapshot TEXT, grandfathered BIGINT NOT NULL DEFAULT 0, admitted_at BIGINT, channel_mode TEXT NOT NULL DEFAULT 'all', welcome_seen_at BIGINT, todos TEXT NOT NULL DEFAULT '[]', left_at BIGINT, created_at BIGINT NOT NULL, PRIMARY KEY(server, username));
CREATE INDEX IF NOT EXISTS idx_member_onboarding_left ON member_onboarding(left_at) WHERE left_at IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_member_onboarding_username ON member_onboarding(username);
CREATE INDEX IF NOT EXISTS idx_member_onboarding_held_by ON member_onboarding(held_by) WHERE held_by IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_member_onboarding_approved_by ON member_onboarding(approved_by) WHERE approved_by IS NOT NULL;
CREATE TABLE IF NOT EXISTS member_channels(server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, username TEXT NOT NULL, channel_id BIGINT NOT NULL REFERENCES channels(id) ON DELETE CASCADE, PRIMARY KEY(server, username, channel_id));
CREATE INDEX IF NOT EXISTS idx_member_channels_user ON member_channels(username, server);
CREATE INDEX IF NOT EXISTS idx_member_channels_channel ON member_channels(channel_id);
CREATE TABLE IF NOT EXISTS avatar_images(id TEXT PRIMARY KEY, owner TEXT NOT NULL, server TEXT REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, mime TEXT NOT NULL, s64 BYTEA NOT NULL, s128 BYTEA NOT NULL, s512 BYTEA NOT NULL, a128 BYTEA, a512 BYTEA, created_at BIGINT NOT NULL, seal_key BIGINT);
CREATE TABLE IF NOT EXISTS blocks(blocker TEXT NOT NULL, blocked TEXT NOT NULL, created_at BIGINT NOT NULL, PRIMARY KEY(blocker, blocked));
CREATE TABLE IF NOT EXISTS friends(username TEXT NOT NULL, friend TEXT NOT NULL, created_at BIGINT NOT NULL, PRIMARY KEY(username, friend));
CREATE TABLE IF NOT EXISTS friend_requests(sender TEXT NOT NULL, recipient TEXT NOT NULL, created_at BIGINT NOT NULL, PRIMARY KEY(sender, recipient));
CREATE TABLE IF NOT EXISTS friend_pings(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, username TEXT NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('friend_request','friend_accept')), actor TEXT NOT NULL, created_at BIGINT NOT NULL, seen BIGINT NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS privacy(username TEXT PRIMARY KEY, dms TEXT NOT NULL DEFAULT 'everyone' CHECK(dms IN ('everyone','friends')), friend_requests TEXT NOT NULL DEFAULT 'everyone' CHECK(friend_requests IN ('everyone','servers','nobody')), profile TEXT);
CREATE TABLE IF NOT EXISTS polls(message_id BIGINT PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE, kind TEXT NOT NULL CHECK(kind IN ('single','multiple','ranked','rating','yes_no')), question TEXT NOT NULL, anonymous BIGINT NOT NULL DEFAULT 0, results TEXT NOT NULL DEFAULT 'always' CHECK(results IN ('always','after_vote','after_close')), allow_change BIGINT NOT NULL DEFAULT 1, allow_add BIGINT NOT NULL DEFAULT 0, min_choices BIGINT NOT NULL DEFAULT 1, max_choices BIGINT NOT NULL DEFAULT 1, scale BIGINT, closes_at BIGINT, closed_at BIGINT, closed_by TEXT, created_at BIGINT NOT NULL, version BIGINT NOT NULL DEFAULT 0, body BYTEA);
CREATE TABLE IF NOT EXISTS poll_options(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, message_id BIGINT NOT NULL REFERENCES messages(id) ON DELETE CASCADE, position BIGINT NOT NULL, text TEXT NOT NULL, emoji TEXT, added_by TEXT, created_at BIGINT NOT NULL, body BYTEA);
CREATE TABLE IF NOT EXISTS poll_votes(message_id BIGINT NOT NULL REFERENCES messages(id) ON DELETE CASCADE, voter TEXT NOT NULL, option_id BIGINT NOT NULL, value BIGINT NOT NULL, created_at BIGINT NOT NULL, PRIMARY KEY(message_id, voter, option_id));
CREATE TABLE IF NOT EXISTS poll_snapshots(message_id BIGINT PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE, data TEXT NOT NULL, body BYTEA);
CREATE TABLE IF NOT EXISTS bulk_delete_jobs(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, username TEXT NOT NULL, scope TEXT NOT NULL, channel_id BIGINT, status TEXT NOT NULL DEFAULT 'running' CHECK(status IN ('running','done','cancelled','failed')), except_ids TEXT NOT NULL DEFAULT '[]', after_id BIGINT NOT NULL DEFAULT 0, upto_id BIGINT NOT NULL DEFAULT 0, cursor_id BIGINT NOT NULL DEFAULT 0, estimate BIGINT NOT NULL DEFAULT 0, deleted BIGINT NOT NULL DEFAULT 0, skipped BIGINT NOT NULL DEFAULT 0, authors TEXT NOT NULL DEFAULT '{}', staff BIGINT NOT NULL DEFAULT 0, author_filter TEXT, audit_id BIGINT, error TEXT, claimed_at BIGINT NOT NULL DEFAULT 0, created_at BIGINT NOT NULL, finished_at BIGINT);
CREATE TABLE IF NOT EXISTS webhooks(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, kind TEXT NOT NULL DEFAULT 'incoming', server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, channel_id BIGINT NOT NULL REFERENCES channels(id) ON DELETE CASCADE, name TEXT NOT NULL, avatar_kind TEXT NOT NULL DEFAULT 'identicon' CHECK(avatar_kind IN ('identicon','color')), avatar_color TEXT, token_hash TEXT NOT NULL, creator TEXT, creator_mentions BIGINT NOT NULL DEFAULT 0, created_at BIGINT NOT NULL, last_used_at BIGINT);
CREATE TABLE IF NOT EXISTS channel_follows(hook_id BIGINT PRIMARY KEY REFERENCES webhooks(id) ON DELETE CASCADE, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, source_kind TEXT NOT NULL DEFAULT 'hosted', source_channel_id BIGINT REFERENCES channels(id) ON DELETE SET NULL, source_server_name TEXT NOT NULL, source_channel_name TEXT NOT NULL, created_at BIGINT NOT NULL, ended_at BIGINT, ended_reason TEXT, last_delivered_at BIGINT, last_error TEXT);
CREATE INDEX IF NOT EXISTS idx_channel_follows_source ON channel_follows(source_channel_id, hook_id);
CREATE INDEX IF NOT EXISTS idx_channel_follows_server ON channel_follows(server, hook_id);
CREATE INDEX IF NOT EXISTS idx_channel_follows_orphan ON channel_follows(hook_id) WHERE source_channel_id IS NULL AND ended_at IS NULL;
CREATE TABLE IF NOT EXISTS follow_copies(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, hook_id BIGINT REFERENCES webhooks(id) ON DELETE SET NULL, message_id BIGINT REFERENCES messages(id) ON DELETE SET NULL, source_id BIGINT REFERENCES published_messages(message_id) ON DELETE SET NULL, source_server_name TEXT NOT NULL, source_channel_name TEXT NOT NULL, published_at BIGINT NOT NULL, synced_edit BIGINT NOT NULL DEFAULT 0, created_at BIGINT NOT NULL, media_id TEXT, media_size BIGINT, media_mime TEXT, media_spoiler BIGINT NOT NULL DEFAULT 0, UNIQUE(hook_id, source_id));
CREATE UNIQUE INDEX IF NOT EXISTS idx_follow_copies_message ON follow_copies(message_id) WHERE message_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_follow_copies_source ON follow_copies(source_id, server);
CREATE INDEX IF NOT EXISTS idx_follow_copies_gone ON follow_copies(id) WHERE source_id IS NULL;
CREATE INDEX IF NOT EXISTS idx_follow_copies_server ON follow_copies(server);
CREATE TABLE IF NOT EXISTS follow_jobs(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, hook_id BIGINT NOT NULL REFERENCES webhooks(id) ON DELETE CASCADE, source_id BIGINT NOT NULL, again BIGINT NOT NULL DEFAULT 0, attempts BIGINT NOT NULL DEFAULT 0, next_at BIGINT NOT NULL, claimed_at BIGINT NOT NULL DEFAULT 0, last_error TEXT, created_at BIGINT NOT NULL);
CREATE UNIQUE INDEX IF NOT EXISTS idx_follow_jobs_one ON follow_jobs(hook_id, source_id);
CREATE INDEX IF NOT EXISTS idx_follow_jobs_due ON follow_jobs(next_at, hook_id);
CREATE INDEX IF NOT EXISTS idx_follow_jobs_server ON follow_jobs(server, id);
CREATE TABLE IF NOT EXISTS missed_publications(message_id BIGINT PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE);
CREATE INDEX IF NOT EXISTS idx_missed_publications_server ON missed_publications(server);
CREATE TABLE IF NOT EXISTS presence_choices(server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, username TEXT NOT NULL, choice TEXT NOT NULL CHECK(choice IN ('online','offline')), PRIMARY KEY(server, username));
CREATE INDEX IF NOT EXISTS idx_presence_choices_user ON presence_choices(username);
CREATE TABLE IF NOT EXISTS outgoing_webhooks(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, server TEXT NOT NULL REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, name TEXT NOT NULL, url TEXT NOT NULL, events TEXT NOT NULL, secret TEXT NOT NULL, creator TEXT, enabled BIGINT NOT NULL DEFAULT 1, failures BIGINT NOT NULL DEFAULT 0, disabled_at BIGINT, disabled_reason TEXT, created_at BIGINT NOT NULL, secret_sealed BYTEA);
CREATE TABLE IF NOT EXISTS webhook_deliveries(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, hook_id BIGINT NOT NULL REFERENCES outgoing_webhooks(id) ON DELETE CASCADE, event TEXT NOT NULL, payload TEXT, status TEXT NOT NULL DEFAULT 'pending' CHECK(status IN ('pending','delivered','failed')), attempts BIGINT NOT NULL DEFAULT 0, next_at BIGINT NOT NULL, claimed_at BIGINT NOT NULL DEFAULT 0, last_code BIGINT, last_ms BIGINT, last_error TEXT, created_at BIGINT NOT NULL, finished_at BIGINT, payload_sealed BYTEA);
CREATE TABLE IF NOT EXISTS scheduled_messages(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, username TEXT NOT NULL, server TEXT REFERENCES servers(name) ON DELETE SET NULL ON UPDATE CASCADE, channel_id BIGINT, dm_id BIGINT, thread_root_id BIGINT, reply_to BIGINT, mention_reply BIGINT NOT NULL DEFAULT 1, content TEXT NOT NULL, due_at BIGINT NOT NULL, next_at BIGINT NOT NULL, status TEXT NOT NULL DEFAULT 'waiting', error TEXT, claim TEXT, attempts BIGINT NOT NULL DEFAULT 0, sent_message_id BIGINT, created_at BIGINT NOT NULL, updated_at BIGINT NOT NULL, finished_at BIGINT, body BYTEA, media_id TEXT, media_spoiler BIGINT NOT NULL DEFAULT 0, media_name TEXT, media_alt TEXT, poll TEXT, embeds TEXT);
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
CREATE INDEX IF NOT EXISTS idx_members_name_c ON members(server, (username COLLATE \"C\"));
CREATE INDEX IF NOT EXISTS idx_members_admins_c ON members(server, (username COLLATE \"C\")) WHERE is_admin <> 0;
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
CREATE INDEX IF NOT EXISTS idx_member_profiles_name ON member_profiles(server, (lower(name) COLLATE \"C\")) WHERE name IS NOT NULL;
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
CREATE TABLE IF NOT EXISTS e2ee_accounts(username TEXT PRIMARY KEY, identity_pub TEXT NOT NULL, identity_seq BIGINT NOT NULL DEFAULT 1, approved_only BIGINT NOT NULL DEFAULT 0, account_sig TEXT NOT NULL, account_at BIGINT NOT NULL, created_at BIGINT NOT NULL, rotated_at BIGINT);
CREATE TABLE IF NOT EXISTS e2ee_identity_rotations(username TEXT NOT NULL, seq BIGINT NOT NULL, old_pub TEXT, new_pub TEXT NOT NULL, sig TEXT, device_id TEXT, at BIGINT NOT NULL, PRIMARY KEY(username, seq));
CREATE TABLE IF NOT EXISTS e2ee_devices(id TEXT PRIMARY KEY, username TEXT NOT NULL, kind TEXT NOT NULL DEFAULT 'device' CHECK(kind IN ('device','guest','compliance')), session TEXT, signature_pub TEXT NOT NULL UNIQUE, history_pub TEXT NOT NULL, cert TEXT, label TEXT, state TEXT NOT NULL CHECK(state IN ('pending','active','revoked')), revoked_reason TEXT CHECK(revoked_reason IN ('signout','lost','retired','idle','deleted','replaced')), shared BIGINT NOT NULL DEFAULT 0, share TEXT, approval BYTEA, created_at BIGINT NOT NULL, approved_at BIGINT, revoked_at BIGINT, last_seen_at BIGINT NOT NULL, expires_at BIGINT);
CREATE TABLE IF NOT EXISTS e2ee_challenges(nonce TEXT PRIMARY KEY, device_id TEXT NOT NULL REFERENCES e2ee_devices(id) ON DELETE CASCADE, expires_at BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS e2ee_keypackages(ref TEXT PRIMARY KEY, device_id TEXT NOT NULL REFERENCES e2ee_devices(id) ON DELETE CASCADE, data BYTEA NOT NULL, last_resort BIGINT NOT NULL DEFAULT 0, expires_at BIGINT NOT NULL, created_at BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS e2ee_spaces(id TEXT PRIMARY KEY, server TEXT REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, dm_id BIGINT REFERENCES dms(id) ON DELETE CASCADE, generation BIGINT NOT NULL, state TEXT NOT NULL CHECK(state IN ('on','off')), public BIGINT NOT NULL DEFAULT 0, compliance BIGINT NOT NULL DEFAULT 0, history_share BIGINT NOT NULL DEFAULT 0, link_previews BIGINT NOT NULL DEFAULT 0, webhooks_plain BIGINT NOT NULL DEFAULT 0, require_e2ee_calls BIGINT NOT NULL DEFAULT 0, disappear_secs BIGINT NOT NULL DEFAULT 0, rotate_secs BIGINT NOT NULL DEFAULT 604800, pad TEXT NOT NULL DEFAULT 'standard' CHECK(pad IN ('standard','large','off')), notice_id BIGINT, created_by TEXT NOT NULL, created_at BIGINT NOT NULL, updated_at BIGINT NOT NULL, CHECK((server IS NULL) <> (dm_id IS NULL)), UNIQUE(server, generation), UNIQUE(dm_id, generation));
CREATE TABLE IF NOT EXISTS e2ee_notices(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, space_id TEXT NOT NULL REFERENCES e2ee_spaces(id) ON DELETE CASCADE, kind TEXT NOT NULL CHECK(kind IN ('on','off','settings')), actor TEXT NOT NULL, device_id TEXT NOT NULL, body TEXT NOT NULL, sig TEXT NOT NULL, hash TEXT NOT NULL UNIQUE, message_id BIGINT REFERENCES messages(id) ON DELETE SET NULL, created_at BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS e2ee_groups(id TEXT PRIMARY KEY, space_id TEXT NOT NULL REFERENCES e2ee_spaces(id) ON DELETE CASCADE, audience TEXT NOT NULL CHECK(audience IN ('dm','everyone','viewset')), viewset_hash TEXT, state TEXT NOT NULL CHECK(state IN ('creating','live','closed')), epoch BIGINT NOT NULL DEFAULT 0, public_state BYTEA, group_info BYTEA, leaves BIGINT NOT NULL DEFAULT 0, guests BIGINT NOT NULL DEFAULT 0, compliance BIGINT NOT NULL DEFAULT 0, creator_device TEXT, request_kind TEXT CHECK(request_kind IN ('create','commit')), request_device TEXT, request_at BIGINT, last_epoch_at BIGINT NOT NULL, last_housekeeping_at BIGINT NOT NULL DEFAULT 0, created_at BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS e2ee_channels(channel_id BIGINT PRIMARY KEY REFERENCES channels(id) ON DELETE CASCADE, group_id TEXT NOT NULL REFERENCES e2ee_groups(id) ON DELETE CASCADE, since_epoch BIGINT NOT NULL, assigned_at BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS e2ee_leaves(group_id TEXT NOT NULL REFERENCES e2ee_groups(id) ON DELETE CASCADE, leaf BIGINT NOT NULL, device_id TEXT NOT NULL, username TEXT NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('device','guest','compliance')), added_epoch BIGINT NOT NULL, last_commit_at BIGINT NOT NULL DEFAULT 0, PRIMARY KEY(group_id, leaf));
CREATE TABLE IF NOT EXISTS e2ee_pending(group_id TEXT NOT NULL REFERENCES e2ee_groups(id) ON DELETE CASCADE, device_id TEXT NOT NULL, op TEXT NOT NULL CHECK(op IN ('add','remove')), urgent BIGINT NOT NULL DEFAULT 1, reason TEXT NOT NULL, epoch BIGINT, proposal_ref TEXT, kp_ref TEXT, due_at BIGINT NOT NULL, staff_actor TEXT, created_at BIGINT NOT NULL, PRIMARY KEY(group_id, device_id));
CREATE TABLE IF NOT EXISTS e2ee_left(group_id TEXT NOT NULL REFERENCES e2ee_groups(id) ON DELETE CASCADE, device_id TEXT NOT NULL, left_at BIGINT NOT NULL, PRIMARY KEY(group_id, device_id));
CREATE TABLE IF NOT EXISTS e2ee_handshakes(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, group_id TEXT NOT NULL REFERENCES e2ee_groups(id) ON DELETE CASCADE, epoch BIGINT NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('proposal','commit','external')), sender TEXT NOT NULL, proposal_ref TEXT, data BYTEA NOT NULL, created_at BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS e2ee_welcomes(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, device_id TEXT NOT NULL REFERENCES e2ee_devices(id) ON DELETE CASCADE, group_id TEXT NOT NULL REFERENCES e2ee_groups(id) ON DELETE CASCADE, epoch BIGINT NOT NULL, data BYTEA NOT NULL, created_at BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS e2ee_trees(group_id TEXT NOT NULL REFERENCES e2ee_groups(id) ON DELETE CASCADE, epoch BIGINT NOT NULL, tree BYTEA NOT NULL, group_info BYTEA NOT NULL, bytes BIGINT NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('checkpoint','cache')), created_at BIGINT NOT NULL, PRIMARY KEY(group_id, epoch));
CREATE TABLE IF NOT EXISTS e2ee_bodies(message_id BIGINT PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE, group_id TEXT NOT NULL, epoch BIGINT NOT NULL, sender_leaf BIGINT NOT NULL, device_id TEXT NOT NULL, timer BIGINT NOT NULL DEFAULT 0, env BYTEA NOT NULL, frank TEXT NOT NULL, expires_at BIGINT);
CREATE TABLE IF NOT EXISTS e2ee_annotations(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, message_id BIGINT NOT NULL REFERENCES messages(id) ON DELETE CASCADE, kind TEXT NOT NULL CHECK(kind IN ('edit','react','vote','poll_close')), author TEXT NOT NULL, device_id TEXT NOT NULL, group_id TEXT NOT NULL, epoch BIGINT NOT NULL, sender_leaf BIGINT NOT NULL, env BYTEA NOT NULL, frank TEXT NOT NULL, created_at BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS e2ee_edit_trail(annotation_id BIGINT PRIMARY KEY, message_id BIGINT NOT NULL REFERENCES messages(id) ON DELETE CASCADE, device_id TEXT NOT NULL, group_id TEXT NOT NULL, epoch BIGINT NOT NULL, sender_leaf BIGINT NOT NULL, frank TEXT NOT NULL, created_at BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS e2ee_history(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, group_id TEXT NOT NULL REFERENCES e2ee_groups(id) ON DELETE CASCADE, epoch BIGINT NOT NULL, device_id TEXT NOT NULL, targets TEXT NOT NULL, data BYTEA NOT NULL, created_at BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS e2ee_backups(username TEXT PRIMARY KEY, version BIGINT NOT NULL, phrase_pub TEXT NOT NULL, pubs_sig TEXT NOT NULL, aek_sig TEXT NOT NULL, header BYTEA NOT NULL, bytes BIGINT NOT NULL DEFAULT 0, updated_at BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS e2ee_backup_items(username TEXT NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('epochs','trust')), item TEXT NOT NULL, version BIGINT NOT NULL, data BYTEA NOT NULL, size BIGINT NOT NULL, updated_at BIGINT NOT NULL, PRIMARY KEY(username, kind, item));
CREATE TABLE IF NOT EXISTS e2ee_problems(group_id TEXT NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('binding','policy','decrypt','late')), count BIGINT NOT NULL, last_at BIGINT NOT NULL, PRIMARY KEY(group_id, kind));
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
CREATE INDEX IF NOT EXISTS idx_e2ee_challenges_device ON e2ee_challenges(device_id);
CREATE INDEX IF NOT EXISTS idx_e2ee_notices_message ON e2ee_notices(message_id);
CREATE INDEX IF NOT EXISTS idx_e2ee_welcomes_group ON e2ee_welcomes(group_id);
";

const SQLITE_SEARCH: &[&str] = &[
    "CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(content, content='messages', content_rowid='id', tokenize='trigram')",
    "CREATE TRIGGER IF NOT EXISTS messages_fts_insert AFTER INSERT ON messages BEGIN INSERT INTO messages_fts(rowid, content) VALUES(new.id, new.content); END",
    "CREATE TRIGGER IF NOT EXISTS messages_fts_delete AFTER DELETE ON messages BEGIN INSERT INTO messages_fts(messages_fts, rowid, content) VALUES('delete', old.id, old.content); END",
    "CREATE TRIGGER IF NOT EXISTS messages_fts_update AFTER UPDATE OF content ON messages BEGIN INSERT INTO messages_fts(messages_fts, rowid, content) VALUES('delete', old.id, old.content); INSERT INTO messages_fts(rowid, content) VALUES(new.id, new.content); END",
];

pub(super) const SQLITE_TRIGGERS: &[&str] = &[
    "CREATE TRIGGER IF NOT EXISTS messages_dm_latest_insert AFTER INSERT ON messages WHEN new.dm_id IS NOT NULL BEGIN UPDATE dms SET last_message_id = new.id WHERE id = new.dm_id AND last_message_id < new.id; END",
    "CREATE TRIGGER IF NOT EXISTS messages_dm_latest_delete AFTER DELETE ON messages WHEN old.dm_id IS NOT NULL BEGIN UPDATE dms SET last_message_id = COALESCE((SELECT MAX(id) FROM messages WHERE dm_id = old.dm_id), 0) WHERE id = old.dm_id AND last_message_id = old.id; END",
    "DROP TRIGGER IF EXISTS members_count_insert",
    "DROP TRIGGER IF EXISTS members_count_delete",
    "DROP TRIGGER IF EXISTS messages_media_release",
    "CREATE TRIGGER messages_media_release AFTER DELETE ON messages WHEN old.media_id IS NOT NULL AND old.media_kind = 'server' AND old.fwd_created_at IS NULL BEGIN UPDATE messages SET media_expires_at = (SELECT uploaded_at + 86400 FROM media WHERE id = old.media_id) WHERE media_id = old.media_id AND media_kind = 'server' AND media_removed = 0 AND EXISTS(SELECT 1 FROM media WHERE id = old.media_id AND ttl IS NOT NULL); UPDATE media SET ttl = NULL, kept_by = NULL WHERE id = old.media_id AND ttl IS NOT NULL; END",
];

pub(super) const POSTGRES_TRIGGERS: &[&str] = &[
    "CREATE OR REPLACE FUNCTION rchat_dm_latest_insert() RETURNS trigger LANGUAGE plpgsql AS $f$ BEGIN UPDATE dms SET last_message_id = NEW.id WHERE id = NEW.dm_id AND last_message_id < NEW.id; RETURN NULL; END $f$",
    "CREATE OR REPLACE FUNCTION rchat_dm_latest_delete() RETURNS trigger LANGUAGE plpgsql AS $f$ BEGIN UPDATE dms SET last_message_id = COALESCE((SELECT MAX(id) FROM messages WHERE dm_id = OLD.dm_id), 0) WHERE id = OLD.dm_id AND last_message_id = OLD.id; RETURN NULL; END $f$",
    "DROP TRIGGER IF EXISTS messages_dm_latest_insert ON messages",
    "CREATE TRIGGER messages_dm_latest_insert AFTER INSERT ON messages FOR EACH ROW WHEN (NEW.dm_id IS NOT NULL) EXECUTE FUNCTION rchat_dm_latest_insert()",
    "DROP TRIGGER IF EXISTS messages_dm_latest_delete ON messages",
    "CREATE TRIGGER messages_dm_latest_delete AFTER DELETE ON messages FOR EACH ROW WHEN (OLD.dm_id IS NOT NULL) EXECUTE FUNCTION rchat_dm_latest_delete()",
    "DROP TRIGGER IF EXISTS members_count_insert ON members",
    "DROP TRIGGER IF EXISTS members_count_delete ON members",
    "DROP FUNCTION IF EXISTS rchat_members_count_insert()",
    "DROP FUNCTION IF EXISTS rchat_members_count_delete()",
    "CREATE OR REPLACE FUNCTION rchat_media_release() RETURNS trigger LANGUAGE plpgsql AS $f$ BEGIN UPDATE messages SET media_expires_at = (SELECT uploaded_at + 86400 FROM media WHERE id = OLD.media_id) WHERE media_id = OLD.media_id AND media_kind = 'server' AND media_removed = 0 AND EXISTS(SELECT 1 FROM media WHERE id = OLD.media_id AND ttl IS NOT NULL); UPDATE media SET ttl = NULL, kept_by = NULL WHERE id = OLD.media_id AND ttl IS NOT NULL; RETURN NULL; END $f$",
    "DROP TRIGGER IF EXISTS messages_media_release ON messages",
    "CREATE TRIGGER messages_media_release AFTER DELETE ON messages FOR EACH ROW WHEN (OLD.media_id IS NOT NULL AND OLD.media_kind = 'server' AND OLD.fwd_created_at IS NULL) EXECUTE FUNCTION rchat_media_release()",
];

static FTS_READY: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);

pub fn has_fts(db: &Db) -> bool {
    FTS_READY
        .lock()
        .is_ok_and(|ready| ready.contains(&pool_key(db)))
}

pub(crate) fn set_fts(db: &Db, ready: bool) {
    if let Ok(mut set) = FTS_READY.lock() {
        match ready {
            true => {
                set.insert(pool_key(db));
            }
            false => {
                set.remove(&pool_key(db));
            }
        }
    }
}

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
