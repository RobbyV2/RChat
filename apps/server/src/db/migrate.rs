pub(super) mod plan;

use std::collections::HashMap;

use sha2::{Digest, Sha256};
use sqlx::{AnyConnection, Row};

use super::indexes::{ONLINE_INDEXES, build_inline};

use super::schema::{POSTGRES_TRIGGERS, SQLITE_TRIGGERS, schema};
use super::secrets::secret_key;
use super::{BUILTIN_STATE, NO_EXTRA_HASH, now};
use crate::api::access::perms::{PRE_REPORT_PERMS, PRE_SPLIT_PERMS, Perm};
use crate::api::controls::{Control, ControlSeeds};
use crate::crypt::ring::Ring;
use crate::crypt::secrets::Supplied;

const MIGRATIONS: &[(&str, &str)] = &[
    ("auth_pending", "device_group TEXT"),
    ("e2ee_devices", "app_id TEXT"),
    ("e2ee_devices", "cert_version {INT} NOT NULL DEFAULT 1"),
    ("e2ee_devices", "cert_versions {INT} NOT NULL DEFAULT 1"),
    // A grant can be deleted after its devices are revoked. Keep the certificate and
    // application on each tombstone, and reject detaching a live application device.
    (
        "e2ee_devices",
        "app_grant {INT} REFERENCES grants(id) ON DELETE SET NULL CHECK((app_id IS NULL AND app_grant IS NULL AND cert_version = 1) OR (app_id IS NOT NULL AND kind = 'device' AND session IS NULL AND cert_version >= 2 AND (app_grant IS NOT NULL OR state = 'revoked')))",
    ),
    ("servers", "password_hash TEXT"),
    ("members", "perms {INT} NOT NULL DEFAULT 0"),
    (
        "channels",
        "kind TEXT NOT NULL DEFAULT 'text' CHECK(kind IN ('text','voice'))",
    ),
    ("channels", "disappear_seconds {INT} NOT NULL DEFAULT 0"),
    ("roles", "disappear_seconds {INT} NOT NULL DEFAULT 0"),
    ("media", "disappear_at {INT}"),
    ("channels", "slowmode_seconds {INT} NOT NULL DEFAULT 0"),
    ("channels", "user_limit {INT} NOT NULL DEFAULT 0"),
    ("channels", "member_posts {INT} NOT NULL DEFAULT 1"),
    ("channels", "follows_max {INT}"),
    ("webhooks", "kind TEXT NOT NULL DEFAULT 'incoming'"),
    ("follow_copies", "media_id TEXT"),
    ("follow_copies", "media_size {INT}"),
    ("follow_copies", "media_mime TEXT"),
    ("follow_copies", "media_spoiler {INT} NOT NULL DEFAULT 0"),
    ("channels", "announce {INT} NOT NULL DEFAULT 0"),
    ("channels", "auto_publish {INT} NOT NULL DEFAULT 0"),
    (
        "push_subscriptions",
        "transport TEXT NOT NULL DEFAULT 'web'",
    ),
    ("tokens", "session_id TEXT"),
    ("tokens", "client_label TEXT"),
    ("tokens", "sign_in_method TEXT"),
    ("tokens", "first_address TEXT"),
    ("tokens", "first_network TEXT"),
    ("tokens", "last_address TEXT"),
    ("tokens", "last_network TEXT"),
    ("tokens", "address_at {INT}"),
    ("tokens", "notice_id TEXT"),
    ("tokens", "notice_client TEXT"),
    ("tokens", "notice_at {INT}"),
    ("messages", "search_root_at {INT}"),
    ("messages", "media_spoiler {INT} NOT NULL DEFAULT 0"),
    (
        "messages",
        "media_kind TEXT NOT NULL DEFAULT 'server' CHECK(media_kind IN ('server','p2p'))",
    ),
    ("messages", "media_hoster TEXT"),
    ("messages", "media_expires_at {INT}"),
    ("messages", "media_size {INT}"),
    ("messages", "media_mime TEXT"),
    ("messages", "kind TEXT NOT NULL DEFAULT 'user'"),
    ("messages", "call_answered_at {INT}"),
    ("messages", "call_ended_at {INT}"),
    ("messages", "call_outcome TEXT"),
    ("users", "appear_offline {INT} NOT NULL DEFAULT 0"),
    ("users", "banner_color TEXT"),
    ("users", "bio TEXT"),
    ("media", "uploader TEXT"),
    ("dms", "last_message_id {INT} NOT NULL DEFAULT 0"),
    ("servers", "member_count {INT} NOT NULL DEFAULT 0"),
    ("servers", "banner_color TEXT"),
    ("servers", "name_color TEXT"),
    ("guest_grants", "last_used_at {INT} NOT NULL DEFAULT 0"),
    ("members", "joined_via {INT}"),
    ("members", "joined_kind TEXT"),
    ("servers", "password_scope TEXT"),
    (
        "server_passwords",
        "kind TEXT NOT NULL DEFAULT 'extra' CHECK(kind IN ('extra','permanent'))",
    ),
    ("server_passwords", "identity_lookup TEXT"),
    ("server_passwords", "standing {INT} NOT NULL DEFAULT 0"),
    ("members", "invited_by TEXT"),
    ("server_passwords", "link_code TEXT NOT NULL DEFAULT ''"),
    ("server_passwords", "link_code_sealed {BYTES}"),
    ("server_passwords", "channel_id {INT}"),
    ("server_passwords", "guests_only {INT} NOT NULL DEFAULT 0"),
    ("servers", "joins_paused_at {INT}"),
    ("servers", "joins_paused_until {INT}"),
    ("pings", "thread_root_id {INT}"),
    ("guest_grants", "password_id {INT}"),
    ("messages", "reply_to {INT}"),
    ("messages", "reply_mention {INT} NOT NULL DEFAULT 0"),
    ("messages", "edited_at {INT}"),
    ("messages", "fwd_author TEXT"),
    ("messages", "fwd_created_at {INT}"),
    ("messages", "fwd_source_id {INT}"),
    ("messages", "fwd_origin TEXT"),
    ("messages", "fwd_dropped TEXT"),
    ("messages", "pinned_at {INT}"),
    ("messages", "pinned_by TEXT"),
    ("messages", "pin_message_id {INT}"),
    ("servers", "system_channel_id {INT}"),
    ("servers", "join_messages {INT} NOT NULL DEFAULT 1"),
    ("servers", "leave_messages {INT} NOT NULL DEFAULT 1"),
    ("channels", "restrict_view {INT} NOT NULL DEFAULT 0"),
    ("channels", "restrict_send {INT} NOT NULL DEFAULT 0"),
    ("messages", "media_sha256 TEXT"),
    ("channel_perms", "restrict_set {INT} NOT NULL DEFAULT 0"),
    ("guest_grants", "network TEXT"),
    ("messages", "call_kind TEXT"),
    ("messages", "call_video {INT}"),
    ("channels", "topic TEXT"),
    ("messages", "no_previews {INT} NOT NULL DEFAULT 0"),
    ("messages", "embeds_hidden {INT} NOT NULL DEFAULT 0"),
    ("channels", "text_only {INT} NOT NULL DEFAULT 0"),
    ("channels", "sensitive {INT} NOT NULL DEFAULT 0"),
    ("channels", "category_id {INT}"),
    ("channels", "position {INT} NOT NULL DEFAULT 0"),
    ("servers", "layout_version {INT} NOT NULL DEFAULT 0"),
    ("roles", "mentionable {INT} NOT NULL DEFAULT 0"),
    ("messages", "group_mentions TEXT"),
    ("audit_log", "actor TEXT"),
    ("audit_log", "staff {INT} NOT NULL DEFAULT 0"),
    ("audit_log", "target_kind TEXT"),
    ("audit_log", "target_id {INT}"),
    ("audit_log", "target_name TEXT"),
    ("audit_log", "target_staff {INT} NOT NULL DEFAULT 0"),
    ("audit_log", "details TEXT NOT NULL DEFAULT '{}'"),
    ("users", "presence_seq {INT} NOT NULL DEFAULT 0"),
    ("dms", "closed_a {INT} NOT NULL DEFAULT 0"),
    ("dms", "closed_b {INT} NOT NULL DEFAULT 0"),
    ("polls", "version {INT} NOT NULL DEFAULT 0"),
    ("bulk_delete_jobs", "channel_id {INT}"),
    (
        "bulk_delete_jobs",
        "status TEXT NOT NULL DEFAULT 'running' CHECK(status IN ('running','done','cancelled','failed'))",
    ),
    ("bulk_delete_jobs", "except_ids TEXT NOT NULL DEFAULT '[]'"),
    ("bulk_delete_jobs", "after_id {INT} NOT NULL DEFAULT 0"),
    ("bulk_delete_jobs", "upto_id {INT} NOT NULL DEFAULT 0"),
    ("bulk_delete_jobs", "cursor_id {INT} NOT NULL DEFAULT 0"),
    ("bulk_delete_jobs", "estimate {INT} NOT NULL DEFAULT 0"),
    ("bulk_delete_jobs", "deleted {INT} NOT NULL DEFAULT 0"),
    ("bulk_delete_jobs", "skipped {INT} NOT NULL DEFAULT 0"),
    ("bulk_delete_jobs", "authors TEXT NOT NULL DEFAULT '{}'"),
    ("bulk_delete_jobs", "staff {INT} NOT NULL DEFAULT 0"),
    ("bulk_delete_jobs", "author_filter TEXT"),
    ("bulk_delete_jobs", "audit_id {INT}"),
    ("bulk_delete_jobs", "error TEXT"),
    ("bulk_delete_jobs", "claimed_at {INT} NOT NULL DEFAULT 0"),
    ("bulk_delete_jobs", "finished_at {INT}"),
    ("messages", "webhook_id {INT}"),
    ("messages", "webhook_name TEXT"),
    ("messages", "webhook_avatar TEXT"),
    ("messages", "webhook_embeds TEXT"),
    ("media", "charged_to TEXT"),
    ("media", "charged_server TEXT"),
    ("users", "recovery_pub TEXT"),
    ("users", "recovery_set_at {INT}"),
    ("users", "suspended_at {INT}"),
    ("tokens", "sso_provider TEXT"),
    ("sso_grants", "grp TEXT"),
    ("sso_user_groups", "alias_key TEXT"),
    ("scim_groups", "alias_source TEXT"),
    ("servers", "everyone_perms {INT}"),
    ("channel_perms", "allow {INT} NOT NULL DEFAULT 0"),
    ("channel_perms", "deny {INT} NOT NULL DEFAULT 0"),
    (
        "channel_perms",
        "mode TEXT NOT NULL DEFAULT 'override' CHECK(mode IN ('override','merge'))",
    ),
    ("roles", "position {INT} NOT NULL DEFAULT 0"),
    ("servers", "roles_version {INT} NOT NULL DEFAULT 0"),
    ("servers", "roles_order_confirmed {INT} NOT NULL DEFAULT 0"),
    ("roles", "display_position {INT}"),
    ("roles", "hoist {INT} NOT NULL DEFAULT 0"),
    ("roles", "icon TEXT"),
    ("roles", "color_names {INT} NOT NULL DEFAULT 1"),
    ("channels", "perm_sync {INT} NOT NULL DEFAULT 0"),
    ("tokens", "sso_sid TEXT"),
    ("servers", "upload_expiry {INT}"),
    ("media", "ttl {INT}"),
    ("media", "kept_by TEXT"),
    ("servers", "upload_expiry_by TEXT"),
    ("users", "username_key TEXT"),
    ("users", "username_key_alt TEXT"),
    ("servers", "public_read {INT}"),
    ("privacy", "profile TEXT"),
    (
        "privacy",
        "profile_remote TEXT NOT NULL DEFAULT 'known' CHECK(profile_remote IN ('everyone','known','nobody'))",
    ),
    (
        "privacy",
        "letters TEXT NOT NULL DEFAULT 'everyone' CHECK(letters IN ('everyone','known'))",
    ),
    (
        "privacy",
        "letters_remote TEXT NOT NULL DEFAULT 'requests' CHECK(letters_remote IN ('inbox','requests','off'))",
    ),
    ("channels", "subkind TEXT NOT NULL DEFAULT ''"),
    ("messages", "fwd_post_title TEXT"),
    ("servers", "guest_voice {INT} NOT NULL DEFAULT 1"),
    ("servers", "guest_voice_opt_in {INT} NOT NULL DEFAULT 0"),
    ("servers", "guest_chat_opt_in {INT} NOT NULL DEFAULT 0"),
    ("servers", "members_visible {INT} NOT NULL DEFAULT 1"),
    ("banned_usernames", "username_key TEXT"),
    ("banned_usernames", "username_key_alt TEXT"),
    ("servers", "join_mode TEXT"),
    ("servers", "listed {INT} NOT NULL DEFAULT 1"),
    ("server_passwords", "code TEXT"),
    ("server_passwords", "code_lookup TEXT"),
    ("tokens", "last_used_at {INT} NOT NULL DEFAULT 0"),
    (
        "servers",
        "profiles_mode TEXT NOT NULL DEFAULT 'all' CHECK(profiles_mode IN ('all','no_names','off'))",
    ),
    ("server_bans", "expires_at {INT}"),
    ("server_bans", "reason TEXT"),
    ("pending_purges", "self_requested {INT} NOT NULL DEFAULT 0"),
    ("servers", "description TEXT"),
    ("servers", "icon_kind TEXT"),
    ("messages", "media_alt TEXT"),
    ("outgoing_webhooks", "secret_sealed {BYTES}"),
    ("sso_pending", "data_sealed {BYTES}"),
    ("messages", "body {BYTES}"),
    ("polls", "body {BYTES}"),
    ("poll_options", "body {BYTES}"),
    ("poll_snapshots", "body {BYTES}"),
    ("servers", "seal {INT} NOT NULL DEFAULT 0"),
    ("servers", "seal_since {INT}"),
    ("servers", "seal_forced {INT} NOT NULL DEFAULT 0"),
    ("dms", "seal {INT} NOT NULL DEFAULT 0"),
    ("dms", "seal_since {INT}"),
    ("messages", "grams {INTS}"),
    ("reports", "sealed {BYTES}"),
    ("reports", "application_id TEXT"),
    ("report_events", "detail_sealed {BYTES}"),
    ("webhook_deliveries", "payload_sealed {BYTES}"),
    ("users", "bio_sealed {BYTES}"),
    ("p2p_backups", "data_sealed {BYTES}"),
    ("media", "seal_key {INT}"),
    ("media", "name_sealed {BYTES}"),
    ("media", "plain_object {INT}"),
    (
        "channel_categories",
        "style TEXT NOT NULL DEFAULT 'default' CHECK(style IN ('default','dots','line'))",
    ),
    ("servers", "hide_members {INT} NOT NULL DEFAULT 0"),
    ("users", "avatar_image TEXT"),
    ("member_profiles", "avatar_image TEXT"),
    ("member_profiles", "bio_sealed {BYTES}"),
    ("servers", "icon_image TEXT"),
    ("scheduled_messages", "body {BYTES}"),
    ("scheduled_messages", "media_id TEXT"),
    (
        "scheduled_messages",
        "media_spoiler {INT} NOT NULL DEFAULT 0",
    ),
    ("scheduled_messages", "media_name TEXT"),
    ("scheduled_messages", "media_alt TEXT"),
    ("scheduled_messages", "poll TEXT"),
    ("avatar_images", "seal_key {INT}"),
    ("embeds", "color TEXT"),
    ("embeds", "media_kind TEXT"),
    ("media", "thumbhash TEXT"),
    ("preview_images", "placeholder TEXT"),
    ("media", "width {INT}"),
    ("media", "height {INT}"),
    ("scheduled_messages", "embeds TEXT"),
    ("members", "gate {INT} NOT NULL DEFAULT 0"),
    ("members", "leaderboard_hidden {INT} NOT NULL DEFAULT 0"),
    ("servers", "raid_until {INT}"),
    ("messages", "e2ee {INT} NOT NULL DEFAULT 0"),
    ("media", "e2ee {INT} NOT NULL DEFAULT 0"),
    ("servers", "automations_paused {INT} NOT NULL DEFAULT 0"),
    ("servers", "automations_version {INT} NOT NULL DEFAULT 0"),
    ("servers", "guards_timed_with TEXT"),
    ("audit_log", "automation_id {INT}"),
    ("audit_log", "staff_action {INT} NOT NULL DEFAULT 0"),
    ("messages", "expires_at {INT}"),
    ("users", "reply_preference TEXT"),
    ("automation_posts", "components TEXT"),
    ("servers", "role_memory_by TEXT"),
    ("scim_users", "external_key TEXT"),
    ("scim_users", "profile_id {INT} REFERENCES profiles(id)"),
    ("users", "uid {INT}"),
    ("tokens", "amr TEXT NOT NULL DEFAULT 'pwd'"),
    ("tokens", "auth_time {INT}"),
    ("tokens", "sso_two_factor TEXT"),
    ("users", "totp_at {INT}"),
    ("servers", "mod_totp {INT} NOT NULL DEFAULT 0"),
    ("roles", "requires_totp {INT} NOT NULL DEFAULT 0"),
    ("notices", "spans TEXT"),
    ("notices", "command_key TEXT"),
    ("member_channels", "shown {INT} NOT NULL DEFAULT 1"),
    ("member_onboarding", "pow_at {INT}"),
    ("member_onboarding", "pow_work {INT}"),
    ("member_onboarding", "pow_r TEXT"),
    ("users", "profile_updated_at {INT}"),
    ("users", "site_admin_at {INT}"),
    ("users", "site_admin_by TEXT"),
    ("users", "site_admin_source TEXT"),
    ("users", "site_admin_locked {INT} NOT NULL DEFAULT 0"),
    ("users", "profile_id {INT} REFERENCES profiles(id)"),
    ("users", "profile_source TEXT"),
    ("users", "policy_rev {INT} NOT NULL DEFAULT 0"),
    ("users", "policy_locked {INT} NOT NULL DEFAULT 0"),
    ("users", "registered_with {INT}"),
    ("fed_joined", "generation {INT} NOT NULL DEFAULT 0"),
    ("fed_seen_messages", "thread_root_id {INT}"),
    ("fed_channel_activity", "thread_root_id {INT}"),
    ("installed_apps", "engine TEXT NOT NULL DEFAULT 'sql'"),
    ("installed_apps", "store TEXT"),
    ("settings", "source TEXT"),
    (
        "room_events",
        "kind TEXT NOT NULL DEFAULT 'stage' CHECK(kind IN ('stage','voice','channel','external'))",
    ),
    ("room_events", "location TEXT"),
];

const BACKFILLS: &[(&str, &str, &str)] = &[
    (
        "members",
        "invited_by",
        "UPDATE members SET invited_by = (SELECT p.created_by FROM server_passwords p WHERE p.id = members.joined_via AND p.server = members.server AND p.code_lookup IS NOT NULL AND p.code IS NULL) WHERE invited_by IS NULL AND joined_via IS NOT NULL",
    ),
    (
        "dms",
        "last_message_id",
        "UPDATE dms SET last_message_id = COALESCE((SELECT MAX(m.id) FROM messages m WHERE m.dm_id = dms.id), 0)",
    ),
    (
        "servers",
        "member_count",
        "UPDATE servers SET member_count = (SELECT COUNT(*) FROM members m WHERE m.server = servers.name)",
    ),
    (
        "guest_grants",
        "last_used_at",
        "UPDATE guest_grants SET last_used_at = $1",
    ),
    (
        "channel_perms",
        "restrict_set",
        "UPDATE channel_perms SET restrict_set = 1 WHERE EXISTS(SELECT 1 FROM settings WHERE key = 'restrict_backfill_v1')",
    ),
    (
        "channels",
        "position",
        "UPDATE channels SET position = (SELECT COUNT(*) FROM channels c WHERE c.server = channels.server AND ((c.kind = 'text' AND channels.kind <> 'text') OR (c.kind = channels.kind AND c.id < channels.id)))",
    ),
    (
        "media",
        "kept_by",
        "UPDATE media SET kept_by = (SELECT c.server FROM messages m JOIN channels c ON c.id = m.channel_id WHERE m.media_id = media.id AND m.media_kind = 'server' AND m.media_removed = 0 AND m.fwd_created_at IS NULL ORDER BY m.id LIMIT 1) WHERE ttl = 0 OR ttl > 86400",
    ),
    (
        "tokens",
        "last_used_at",
        "UPDATE tokens SET last_used_at = created_at",
    ),
    (
        "servers",
        "upload_expiry_by",
        "UPDATE servers SET upload_expiry_by = creator WHERE (upload_expiry = 0 OR upload_expiry > 86400) AND EXISTS(SELECT 1 FROM users u WHERE u.username = servers.creator AND u.password_hash <> '!purging' AND u.created_at <= servers.created_at + 600)",
    ),
];

const RESTRICT_BACKFILL: &str = "restrict_backfill_v1";

/// Set once the names of deleted accounts were cleared from `servers.creator`, `media.charged_to`
/// and `here_pings`: names no account has, and names registered again more than ten minutes after
/// the row was made. Since then the purge of an account clears them with it.
const CREATOR_CLEANUP: &str = "creator_cleanup_v1";

/// The newest schema this binary knows. Raise it with every schema change (new tables, columns,
/// indexes or data conversions), or older binaries of this line keep starting on a database they
/// do not understand. A database marked with a newer version was upgraded by a newer binary,
/// and this one refuses to start on it.
/// 1: hashed secrets and indexes. 2: `channel_perms.restrict_set` and
/// `guest_grants.network`. 3: channel categories and channel positions. 4: group mentions
/// (`group_pings`, `here_pings`, `roles.mentionable`, `messages.group_mentions`) and the Mention
/// everyone permission bit. 5: the audit log (`audit_log`) and the View audit log permission bit.
/// 6: `users.presence_seq`, the version of the appear-offline setting. 7: timeouts
/// (`member_timeouts`) and the Timeout members permission bit.
/// 8: `dms.closed_a` and `dms.closed_b`.
/// 9: `blocks`.
/// 10: `friends`, `friend_requests`, `friend_pings` and `privacy`.
/// 11: polls (`polls`, `poll_options`, `poll_votes`, `poll_snapshots`).
/// 12: `group_pings_read` (group mentions marked read in the inbox) and the
/// `group_pings(server, created_at, message_id)` index.
/// 13: bulk delete jobs (`bulk_delete_jobs`).
/// 14: webhooks (`webhooks`, `outgoing_webhooks`, `webhook_deliveries`, the `messages.webhook_*`
/// columns) and the Manage webhooks permission bit.
/// 15: `preview_images` (the cache of link preview images served by the instance).
/// 16: `media.charged_to` and `media.charged_server` (webhook uploads count against the
/// webhook's owner and its server's webhooks).
/// 17: stored names of uploaded files cleaned like new uploads (`messages.media_filename`).
/// 18: the Manage reports permission bit.
/// 19: recovery phrase columns (`users.recovery_pub`, `users.recovery_set_at`) and
/// `recovery_challenges`.
/// 20: the instance audit log (`instance_audit`).
/// 21: per-server upload expiry (`servers.upload_expiry`), `media.ttl` with its sweep and cap
/// indexes, and the `messages_media_release` trigger.
/// 22: `media.kept_by` (a file kept longer than the default counts against its server),
/// `servers.upload_expiry_by` (the account charged for a server's longer choice), their indexes
/// and the indexes of the upload budget sums.
/// 23: the look-alike keys of usernames (`users.username_key`, `users.username_key_alt`).
/// 24: the `pings(server)` index, and without the indexes that another index covers
/// (`idx_members_username`, `idx_dms_user_b`, `idx_reactions_message`, `idx_group_pings_server`).
/// 25: the DM and thread indexes of `messages` hold only DM messages and thread replies
/// (`idx_messages_dm`, `idx_messages_thread`).
/// 26: reports (`reports`, `report_events`, `report_mutes`, `instance_report_mutes`,
/// `report_pace`).
/// 27: `servers.public_read`, the per-server "anyone can read this server" option.
/// 28: P2P backup versions (`p2p_backups`, `p2p_backup_seq`).
/// 29: the profile visibility choice (`privacy.profile`) and the `messages(author, dm_id)` index
/// of DM messages (`idx_messages_dm_author`).
/// 30: `servers.guest_voice`, the per-server "guests can use voice" option.
/// 31: P2P identity records (`p2p_identities`).
/// 32: `servers.members_visible`, the per-server "Members can be seen by people outside this
/// server" option.
/// 33: the look-alike keys of banned usernames (`banned_usernames.username_key`,
/// `banned_usernames.username_key_alt`).
/// 34: channel-scoped message search and the thread root timestamp for indexed replies.
/// 35: guest chat sessions, channel widgets and explicit server opt-ins for guest text and voice.
/// 36: `channels.sensitive`, the shared sensitive channel label.
/// 37: join modes (`servers.join_mode`, `servers.listed`) and invite codes
/// (`server_passwords.code`, `server_passwords.code_lookup` with its unique index).
/// 38: `tokens.last_used_at`, when a session was last used, for the idle timeout.
/// 39: temporary passwords (`temp_passwords`), the mark of an account whose password was issued
/// for it and that its owner has not replaced.
/// 40: brand images (`brand_assets`), the logo and the mark an instance uploads.
/// 41: scheduled announcements and account dismissals.
/// 42: text-only channels.
/// 43: independent server management permissions.
/// 44: account suspension, sign-in providers and provisioning.
/// 45: configured group responsible for each managed membership or role.
/// 46: provider ownership of directory group aliases and indexed claim digests.
/// 47: server profiles (`member_profiles`, `servers.profiles_mode`).
/// 48: the Reset server profiles permission, given to roles and admin permission sets with Kick.
/// 49: timed bans with a reason (`server_bans.expires_at`, `server_bans.reason`).
/// 50: account deletions their owners asked for (`pending_purges.self_requested`).
/// 51: server descriptions and icon looks (`servers.description`, `servers.icon_kind`).
/// 52: the @everyone permissions of a server and allow/deny channel overwrites.
/// 53: the indexes of thread replies by channel and by DM (`idx_messages_channel_threads`,
/// `idx_messages_dm_threads`), for the thread lists.
/// 54: the Pin messages and Bypass slow mode permission bits.
/// 55: the rank order of a server's roles.
/// 56: how roles show (display order, groups in the member list, icon, name color) and the
/// `user_roles(role_id, username)` index in place of `idx_user_roles_role`.
/// 57: descriptions of attached images (`messages.media_alt`).
/// 58: wrapped data keys for encryption at rest.
/// 59: category permission rules and channels that copy their category's rules.
/// 60: sealed instance secrets, outgoing webhook secrets and pending sign-in data.
/// 61: scheduled messages (`scheduled_messages`).
/// 62: sealed message and poll text, and the storage switches of servers and DMs.
/// 63: keyed search grams of sealed messages (`messages.grams`).
/// 64: sealed copies: report text and notes, webhook delivery payloads, bios and P2P backups.
/// 65: sealed uploads (`media.seal_key`, `media.name_sealed`, `media.plain_object`).
/// 66: jobs that encrypt or decrypt the stored messages of a place (`seal_jobs`).
/// 67: decorative channel separators (`channel_separators`) and category styles
/// (`channel_categories.style`).
/// 68: member list visibility (`servers.hide_members`) and the View members permission, given to
/// the stored @everyone permissions of every server.
/// 69: uploaded pictures (`avatar_images`, `users.avatar_image`,
/// `member_profiles.avatar_image`, `servers.icon_image`).
/// 70: the Change server profile permission, given to the stored @everyone permissions of every
/// server.
/// 71: sealed scheduled messages (`scheduled_messages.body`).
/// 72: files and polls of scheduled messages (`scheduled_messages.media_id`, `media_spoiler`,
/// `media_name`, `media_alt`, `poll`).
/// 73: sealed descriptions of server profiles (`member_profiles.bio_sealed`).
/// 74: sealed pictures (`avatar_images.seal_key`).
/// 75: the accent colors of link previews (`embeds.color`).
/// 76: links that lead straight to a picture (`embeds.media_kind`).
/// 77: image placeholders of uploads (`media.thumbhash`, `width`, `height`).
/// 78: the Ban permission, given to everyone who holds Kick (admin masks, roles and stored
/// @everyone permissions).
/// 79: the Create invites permission, given to everyone who holds Manage invites.
/// 80: P2P rooms listed in server search (`p2p_listings`).
/// 81: Create invites for @everyone in servers people join by name or with an invite (password
/// and closed servers keep their defaults stored), and who invited each member
/// (`members.invited_by`).
/// 82: invite link codes kept for their makers, sealed while a key seals secrets, and the
/// channel a link lands in (`server_passwords.link_code`, `link_code_sealed`, `channel_id`).
/// 83: paused invites (`servers.joins_paused_at`, `joins_paused_until`).
/// 84: features turned on or off per server (`server_features`).
/// 85: invite links that admit visitors as guests only (`server_passwords.guests_only`).
/// 86: features turned on or off per channel (`channel_features`).
/// 87: rich embeds on scheduled messages (`scheduled_messages.embeds`).
/// 88: the index of plaintext account pictures awaiting site encryption.
/// 89: the dimensions and ThumbHash of a cached link preview image.
/// 90: reversible suppression of a message's link previews.
/// 91: the optional occupancy limit of a voice channel and the Move members permission.
/// 92: opaque session handles, sign-in details and account sign-in notices.
/// 93: account-owned browser push subscriptions, notification rules and pending deliveries.
/// 94: who can post in a channel and its limit on followed channels.
/// 95: announcement channels and their published messages.
/// 96: channel subscriptions, delivered copies and pending delivery jobs.
/// 97: the files that delivered copies carry (`follow_copies.media_id`).
/// 98: accepted signed peer wake routes, replay protection and per-identity delivery limits.
/// 99: attach a mobile notification token to the issuing account session.
/// 100: the Manage automations permission, given to everyone who holds Manage server settings
/// (admin masks, roles and stored @everyone permissions).
/// 101: incoming webhooks of P2P rooms and their waiting posts (`p2p_hooks`, `p2p_hook_posts`).
/// 102: a member's choice to show online or appear offline in one server (`presence_choices`).
/// 103: server onboarding (`server_onboarding`, `member_onboarding`, `member_channels`,
/// `members.gate`, `servers.raid_until`).
/// 104: P2P rooms published through the widget bridge (`room_publications`).
/// 105: outgoing webhooks of P2P rooms and their deliveries (`p2p_out_hooks`,
/// `p2p_out_deliveries`).
/// 106: end-to-end encryption tables, `messages.e2ee`, `media.e2ee`.
/// 107: frames of published P2P rooms (`room_widgets`).
/// 108: guest sessions of published P2P rooms (`room_guest_sessions`).
/// 109: server automations (`automations`, `servers.automations_paused`,
/// `servers.automations_version`, `audit_log.automation_id`).
/// 110: the automation queue and its records (`automation_jobs`, `automation_dedupe`,
/// `automation_effects`, `automation_runs`).
/// 111: when a DM message disappears (`messages.expires_at`).
/// 112: the cause of each automation post (`automation_posts`).
/// 113: undo markers of automations' timed changes (`automation_marks`).
/// 114: the version of the shared rules a server's guards were timed with
/// (`servers.guards_timed_with`).
/// 115: how an account asks to be answered (`users.reply_preference`).
/// 116: the buttons and menus of automation posts (`automation_posts.components`).
/// 117: replies only one member sees (`notices`).
/// 118: the roles given back when members rejoin (`servers.role_memory_by`, `role_memory`).
/// 119: tickets (`tickets`).
/// 120: reminders (`reminders`).
/// 121: disappearing messages by channel and sender role, and deadlines on their uploads.
/// 122: the lookup key of a SCIM account's `externalId` (`scim_users.external_key`).
/// 123: sign-in grants of a move to another device (`move_grants`).
/// 124: server card layouts (`server_previews`).
/// 125: account numbers (`account_uids`, `users.uid`).
/// 126: how and when each session last proved its account (`tokens.amr`, `tokens.auth_time`),
/// and the steps of a sign-in or set-up in progress (`auth_pending`).
/// 127: authenticator codes and recovery codes (`account_factors`, `recovery_codes`,
/// `users.totp_at`).
/// 128: wrong second-factor codes per account and network (`second_factor_failures`).
/// 129: devices that skip the authenticator code (`trusted_devices`).
/// 130: when each account's required protections were first required (`protection_grace`).
/// 131: the provider proof that met the second factor for this session (`tokens.sso_two_factor`).
/// 132: hosted server and role requirements for moderator two-factor authentication.
/// 133: notice argument spans and the command run that produced each reply.
/// 134: application and personal token grants, including scopes, expiry and revocation.
/// 135: channel choices and the proof of work used to join a server.
/// 136: application registration, owners, decisions, client secrets and audit.
/// 137: signed OpenID tokens and versioned pairwise subjects.
/// 138: provider sessions, code replay tracking and profile update times.
/// 139: connected application activity and daily read and write counts.
/// 140: network quotas on pending OAuth device sign-ins.
/// 141: durable gathered automation cards.
/// 142: application join budgets and webhook ownership.
/// 143: cached client metadata, adopted keys and used client assertions.
/// 144: application requests for permission to ask for site administration.
/// 145: per-server automation counters and their bounded rate windows.
/// 146: application report identifiers.
/// 147: server seats and application endorsements.
/// 148: per-member leaderboard visibility.
/// 149: server-bound automation causes for outgoing deliveries.
/// 150: OpenID back-channel logout subscriptions, session watches and deliveries.
/// 151: protected sites, account rules and forward-auth sessions.
/// 152: staff action eligibility at the time of each audit entry.
/// 153: member warnings and moderator notes.
/// 154: giveaway entries and repeatable draws.
/// 155: grant-bound application devices and their signed chat lists.
/// 156: hosted Letters objects, recipient boxes, delivery jobs and privacy choices.
/// 157: forum channel subkind metadata and the forum channel kind.
/// 158: access profiles, account exceptions and registration codes.
/// 159: stable server password ids, including permanent and previously removed passwords.
/// 160: site administration history and durable federation state.
/// 161: application management permissions and project services.
/// 162: event kinds, external locations and multiple simultaneous timed events.
pub const SCHEMA_VERSION: i64 = 162;

const ROOM_EVENT_KINDS_VERSION: i64 = 162;
const SERVER_CODE_IDS_VERSION: i64 = 159;
pub(super) const MANAGE_APPS_VERSION: i64 = 161;

/// The schema version that numbers accounts.
pub(super) const ACCOUNT_UIDS_VERSION: i64 = 125;

/// The schema version that has the Reset server profiles permission.
pub(super) const MANAGE_PROFILES_SINCE: i64 = 48;
/// The schema version whose init gives Pin messages and Bypass slow mode to their holders.
pub(super) const SPLIT_BITS_VERSION: i64 = 54;
/// The schema version whose init ranks the roles of every server.
pub(super) const ROLE_ORDER_VERSION: i64 = 55;
/// The schema version that adds how roles show.
#[cfg(test)]
pub(super) const ROLE_LOOKS_VERSION: i64 = 56;
/// The schema version that adds category permission rules.
#[cfg(test)]
pub(super) const CATEGORY_PERMS_VERSION: i64 = 59;
/// The schema version that adds channel separators and category styles.
#[cfg(test)]
pub(super) const SEPARATORS_VERSION: i64 = 67;
/// The schema version whose init gives View members to the stored @everyone permissions.
pub(super) const VIEW_MEMBERS_VERSION: i64 = 68;
/// The schema version whose init gives Change server profile to the stored @everyone
/// permissions.
pub(super) const CHANGE_PROFILE_VERSION: i64 = 70;
/// The schema version that adds sealed descriptions of server profiles.
#[cfg(test)]
pub(super) const SERVER_BIOS_VERSION: i64 = 73;
/// The schema version that adds sealed pictures.
#[cfg(test)]
pub(super) const SEALED_PICTURES_VERSION: i64 = 74;
/// The schema version that adds the accent colors of link previews.
#[cfg(test)]
pub(super) const EMBED_COLOR_VERSION: i64 = 75;
/// The schema version that adds picture links.
#[cfg(test)]
pub(super) const PICTURE_LINKS_VERSION: i64 = 76;
/// The schema version that adds image placeholders.
#[cfg(test)]
pub(super) const PLACEHOLDERS_VERSION: i64 = 77;
/// The schema version whose init gives Manage automations to every holder of Manage server
/// settings.
pub(super) const MANAGE_AUTOMATIONS_VERSION: i64 = 100;
/// The schema version that adds server onboarding.
#[cfg(test)]
pub(super) const ONBOARDING_VERSION: i64 = 103;
/// The schema version that adds server automations.
#[cfg(test)]
pub(super) const AUTOMATIONS_VERSION: i64 = 109;
/// The schema version that adds the automation queue.
#[cfg(test)]
pub(super) const AUTOMATION_QUEUE_VERSION: i64 = 110;
/// The schema version that keeps the cause of automation posts.
#[cfg(test)]
pub(super) const AUTOMATION_POSTS_VERSION: i64 = 112;
/// The schema version that has undo markers.
#[cfg(test)]
pub(super) const AUTOMATION_MARKS_VERSION: i64 = 113;

/// The schema version that records the rules a server's guards were timed with.
#[cfg(test)]
pub(super) const GUARDS_TIMED_VERSION: i64 = 114;
/// The schema version that keeps the components of automation posts.
#[cfg(test)]
pub(super) const POST_COMPONENTS_VERSION: i64 = 116;
/// The schema version that has notices.
#[cfg(test)]
pub(super) const NOTICES_VERSION: i64 = 117;
/// The schema version that has role memory.
#[cfg(test)]
pub(super) const ROLE_MEMORY_VERSION: i64 = 118;
/// The schema version that has tickets.
#[cfg(test)]
pub(super) const TICKETS_VERSION: i64 = 119;
#[cfg(test)]
pub(super) const REMINDERS_VERSION: i64 = 120;
/// The schema version that keys SCIM accounts by their `externalId`.
#[cfg(test)]
pub(super) const SCIM_EXTERNAL_KEY_VERSION: i64 = 122;
/// The schema version that has the sign-in grants of a move.
#[cfg(test)]
pub(super) const MOVE_GRANTS_VERSION: i64 = 123;
/// The schema version whose init gives Ban to every holder of Kick.
pub(super) const BAN_MEMBERS_VERSION: i64 = 78;
/// The schema version whose init gives Create invites to every holder of Manage invites.
pub(super) const CREATE_INVITES_VERSION: i64 = 79;
/// The schema version that adds P2P listings.
#[cfg(test)]
pub(super) const P2P_LISTINGS_VERSION: i64 = 80;
/// The schema version that has the rooms published through the widget bridge.
#[cfg(test)]
pub(super) const ROOM_PUBLICATIONS_VERSION: i64 = 104;
/// The schema version that has the frames of published P2P rooms.
#[cfg(test)]
pub(super) const ROOM_WIDGETS_VERSION: i64 = 107;
/// The schema version that has the guest sessions of published P2P rooms.
#[cfg(test)]
pub(super) const ROOM_GUEST_SESSIONS_VERSION: i64 = 108;
/// The schema version whose init gives @everyone Create invites where people join by name or
/// with an invite.
pub(super) const EVERYONE_INVITES_VERSION: i64 = 81;
/// The schema version that keeps invite link codes and their landing channels.
#[cfg(test)]
pub(super) const LINK_CODES_VERSION: i64 = 82;
/// The schema version that keeps paused invites.
#[cfg(test)]
pub(super) const JOINS_PAUSED_VERSION: i64 = 83;
/// The schema version that adds server feature choices.
#[cfg(test)]
pub(super) const SERVER_FEATURES_VERSION: i64 = 84;
/// The schema version that adds channel feature choices.
#[cfg(test)]
pub(super) const CHANNEL_FEATURES_VERSION: i64 = 86;

/// Indexes on columns that `MIGRATIONS` may add, created after the columns.
pub(super) fn late_indexes(is_sqlite: bool) -> [&'static str; 43] {
    [
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_room_events_live ON room_events(channel_id) WHERE status = 'live' AND kind = 'stage'",
        // Lead with status so SQLite uses the time bounds even before ANALYZE.
        "CREATE INDEX IF NOT EXISTS idx_room_events_timed_start ON room_events(status, starts_at, id) WHERE status = 'scheduled' AND kind IN ('channel','voice','external')",
        "CREATE INDEX IF NOT EXISTS idx_room_events_timed_end ON room_events(status, ends_at, id) WHERE status IN ('scheduled','live') AND kind IN ('channel','voice','external')",
        "CREATE INDEX IF NOT EXISTS idx_e2ee_devices_app ON e2ee_devices(app_grant) WHERE app_grant IS NOT NULL",
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_e2ee_devices_live_app ON e2ee_devices(app_grant) WHERE app_grant IS NOT NULL AND state <> 'revoked'",
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_server_passwords_permanent ON server_passwords(server) WHERE kind = 'permanent' AND revoked_at IS NULL",
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_server_passwords_identity ON server_passwords(server, identity_lookup) WHERE identity_lookup IS NOT NULL",
        "CREATE INDEX IF NOT EXISTS idx_server_passwords_page ON server_passwords(server, id)",
        "CREATE INDEX IF NOT EXISTS idx_server_passwords_creator ON server_passwords(server, created_by)",
        "CREATE INDEX IF NOT EXISTS idx_avatar_images_seal_key ON avatar_images(seal_key) WHERE seal_key IS NOT NULL",
        "CREATE INDEX IF NOT EXISTS idx_avatar_images_plain_accounts ON avatar_images(id) WHERE server IS NULL AND seal_key IS NULL",
        "CREATE INDEX IF NOT EXISTS idx_users_avatar_image ON users(avatar_image) WHERE avatar_image IS NOT NULL",
        "CREATE INDEX IF NOT EXISTS idx_member_profiles_avatar_image ON member_profiles(avatar_image) WHERE avatar_image IS NOT NULL",
        "CREATE INDEX IF NOT EXISTS idx_scheduled_media ON scheduled_messages(media_id) WHERE media_id IS NOT NULL",
        "CREATE INDEX IF NOT EXISTS idx_servers_icon_image ON servers(icon_image) WHERE icon_image IS NOT NULL",
        "CREATE INDEX IF NOT EXISTS idx_roles_position ON roles(server, position)",
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_tokens_session_id ON tokens(session_id) WHERE session_id IS NOT NULL",
        "CREATE INDEX IF NOT EXISTS idx_tokens_sso ON tokens(sso_provider, sso_sid) WHERE sso_sid IS NOT NULL",
        "CREATE INDEX IF NOT EXISTS idx_users_username_key ON users(username_key)",
        "CREATE INDEX IF NOT EXISTS idx_users_username_key_alt ON users(username_key_alt)",
        "CREATE INDEX IF NOT EXISTS idx_banned_usernames_username_key ON banned_usernames(username_key)",
        "CREATE INDEX IF NOT EXISTS idx_banned_usernames_username_key_alt ON banned_usernames(username_key_alt)",
        "CREATE INDEX IF NOT EXISTS idx_server_passwords_revoked ON server_passwords(revoked_at) WHERE revoked_at IS NOT NULL",
        "CREATE INDEX IF NOT EXISTS idx_server_passwords_expires ON server_passwords(expires_at) WHERE expires_at IS NOT NULL",
        "CREATE INDEX IF NOT EXISTS idx_server_passwords_used_up ON server_passwords(used_up_at) WHERE used_up_at IS NOT NULL",
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_server_passwords_code ON server_passwords(code_lookup) WHERE code_lookup IS NOT NULL",
        match is_sqlite {
            true => {
                "CREATE INDEX IF NOT EXISTS idx_users_display_lower ON users(lower(display_name))"
            }
            false => {
                "CREATE INDEX IF NOT EXISTS idx_users_display_lower ON users((lower(display_name) COLLATE \"C\"))"
            }
        },
        "CREATE INDEX IF NOT EXISTS idx_pings_kept ON pings(username, id) WHERE seen <> 0",
        "CREATE INDEX IF NOT EXISTS idx_messages_system_channel ON messages(channel_id, created_at) WHERE kind IN ('join','leave')",
        "CREATE INDEX IF NOT EXISTS idx_messages_pin_notice ON messages(pin_message_id, created_at) WHERE kind = 'pin'",
        "CREATE INDEX IF NOT EXISTS idx_guest_grants_network ON guest_grants(server, network) WHERE network IS NOT NULL",
        "CREATE INDEX IF NOT EXISTS idx_media_default_expiry ON media(uploaded_at) WHERE ttl IS NULL",
        "CREATE INDEX IF NOT EXISTS idx_media_timed_expiry ON media((uploaded_at + ttl)) WHERE ttl > 0",
        "CREATE INDEX IF NOT EXISTS idx_media_kept ON media(ttl) WHERE ttl IS NOT NULL",
        "CREATE INDEX IF NOT EXISTS idx_servers_upload_expiry_by ON servers(upload_expiry_by) WHERE upload_expiry_by IS NOT NULL",
        "CREATE INDEX IF NOT EXISTS idx_server_bans_expires ON server_bans(expires_at) WHERE expires_at IS NOT NULL",
        "CREATE INDEX IF NOT EXISTS idx_follow_copies_media ON follow_copies(media_id, server) WHERE media_id IS NOT NULL",
        "CREATE INDEX IF NOT EXISTS idx_scim_users_external_key ON scim_users(external_key) WHERE external_key IS NOT NULL",
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_users_uid ON users(uid)",
        "CREATE INDEX IF NOT EXISTS idx_scim_users_profile ON scim_users(profile_id) WHERE profile_id IS NOT NULL",
        "CREATE INDEX IF NOT EXISTS idx_users_profile ON users(profile_id) WHERE profile_id IS NOT NULL",
        "CREATE INDEX IF NOT EXISTS idx_users_registered_with ON users(registered_with) WHERE registered_with IS NOT NULL",
        "CREATE INDEX IF NOT EXISTS idx_users_totp ON users(totp_at) WHERE totp_at IS NOT NULL",
    ]
}

async fn stored_setting(conn: &mut AnyConnection, key: &str) -> sqlx::Result<Option<String>> {
    sqlx::query("SELECT value FROM settings WHERE key = $1")
        .bind(key)
        .fetch_optional(&mut *conn)
        .await?
        .map(|r| r.try_get(0))
        .transpose()
}

async fn store_setting(conn: &mut AnyConnection, key: &str, value: &str) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO settings(key, value) VALUES($1, $2) ON CONFLICT(key) DO UPDATE SET value = excluded.value")
        .bind(key)
        .bind(value)
        .execute(&mut *conn)
        .await
        .map(|_| ())
}

async fn seed_setting(conn: &mut AnyConnection, key: &str, value: &str) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO settings(key, value) VALUES($1, $2) ON CONFLICT(key) DO NOTHING")
        .bind(key)
        .bind(value)
        .execute(&mut *conn)
        .await
        .map(|_| ())
}

pub(super) async fn schema_version(conn: &mut AnyConnection) -> anyhow::Result<i64> {
    let have = stored_setting(conn, "schema_version").await?;
    Ok(have.and_then(|v| v.trim().parse().ok()).unwrap_or(0))
}

const HASH_BATCH: i64 = 500;

/// Replaces stored session tokens and guest grants that are still raw with their
/// `secret_key`. Keyed on the stored form, so rows that an older binary writes are converted
/// on the next start. The clients keep their raw values, which still match.
async fn hash_stored_secrets(conn: &mut AnyConnection) -> anyhow::Result<()> {
    for (table, col) in [("tokens", "token"), ("guest_grants", "\"grant\"")] {
        let mut total = 0;
        loop {
            let sql = format!(
                "SELECT {col} FROM {table} WHERE substr({col}, 1, 2) <> 'h:' LIMIT {HASH_BATCH}"
            );
            let raw: Vec<String> = sqlx::query(sqlx::AssertSqlSafe(sql))
                .fetch_all(&mut *conn)
                .await?
                .iter()
                .map(|r| r.try_get(0))
                .collect::<Result<_, _>>()?;
            if raw.is_empty() {
                break;
            }
            let update = format!("UPDATE {table} SET {col} = $1 WHERE {col} = $2");
            for value in &raw {
                sqlx::query(sqlx::AssertSqlSafe(update.clone()))
                    .bind(secret_key(value))
                    .bind(value)
                    .execute(&mut *conn)
                    .await?;
            }
            total += raw.len();
        }
        if total > 0 {
            tracing::info!("hashed {total} stored {table} rows");
        }
    }
    Ok(())
}

/// Stores the lookup key (`accounts::oidc_key`) of every SCIM account's `externalId` that has
/// none: rows from before the column existed.
async fn key_scim_externals(conn: &mut AnyConnection) -> anyhow::Result<()> {
    let mut total = 0;
    loop {
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT id, external_id FROM scim_users WHERE external_id IS NOT NULL AND external_key IS NULL LIMIT 500",
        )
        .fetch_all(&mut *conn)
        .await?;
        if rows.is_empty() {
            break;
        }
        for (id, external) in &rows {
            sqlx::query(
                "UPDATE scim_users SET external_key = $1 WHERE id = $2 AND external_id = $3",
            )
            .bind(crate::sso::accounts::oidc_key(external).as_str())
            .bind(id)
            .bind(external)
            .execute(&mut *conn)
            .await?;
        }
        total += rows.len();
    }
    if total > 0 {
        tracing::info!("keyed {total} SCIM accounts by their external id");
    }
    Ok(())
}

/// Stores the look-alike keys (`names::username_keys`) of usernames and banned usernames that
/// have none: rows from before the columns existed. Keyed on the stored form and the display
/// name (of the banned account while its row is still there), so a row that was written without
/// keys gets them on the next start. Keys made by another `names::KEY_VERSION` are all made
/// again.
async fn key_usernames(conn: &mut AnyConnection) -> anyhow::Result<()> {
    const VERSION: &str = "username_key_version";
    const TABLES: [(&str, &str, &str); 2] = [
        (
            "users",
            "usernames",
            "SELECT username, display_name FROM users WHERE username_key IS NULL LIMIT 500",
        ),
        (
            "banned_usernames",
            "banned usernames",
            "SELECT b.username, u.display_name FROM banned_usernames b LEFT JOIN users u ON u.username = b.username WHERE b.username_key IS NULL LIMIT 500",
        ),
    ];
    let current = crate::api::names::KEY_VERSION.to_string();
    if stored_setting(conn, VERSION).await?.as_deref() != Some(current.as_str()) {
        for (table, _, _) in TABLES {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "UPDATE {table} SET username_key = NULL, username_key_alt = NULL WHERE username_key IS NOT NULL"
            )))
            .execute(&mut *conn)
            .await?;
        }
        store_setting(conn, VERSION, &current).await?;
    }
    for (table, what, unkeyed) in TABLES {
        let mut total = 0;
        loop {
            let names: Vec<(String, Option<String>)> = sqlx::query(unkeyed)
                .fetch_all(&mut *conn)
                .await?
                .iter()
                .map(|r| Ok((r.try_get(0)?, r.try_get(1)?)))
                .collect::<sqlx::Result<_>>()?;
            if names.is_empty() {
                break;
            }
            for (name, shown) in &names {
                let shown = shown.as_deref().unwrap_or(name);
                let (key, alt) = crate::api::names::username_keys(name, shown);
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "UPDATE {table} SET username_key = $1, username_key_alt = $2 WHERE username = $3"
                )))
                .bind(key)
                .bind(alt)
                .bind(name)
                .execute(&mut *conn)
                .await?;
            }
            total += names.len();
        }
        if total > 0 {
            tracing::info!("stored the name keys of {total} {what}");
        }
    }
    Ok(())
}

/// A `MIGRATIONS` column with its placeholders filled: `{INT}`, `{BYTES}` (BLOB or BYTEA) and
/// `{INTS}` (`INTEGER[]` on Postgres; a BLOB that stays NULL on SQLite).
pub(super) fn column_definition(col: &str, int: &str, bytes: &str, ints: &str) -> String {
    col.replace("{INTS}", ints)
        .replace("{INT}", int)
        .replace("{BYTES}", bytes)
}

async fn reconcile_columns(
    conn: &mut AnyConnection,
    is_sqlite: bool,
    columns: Vec<(&'static str, &'static str)>,
) -> anyhow::Result<Vec<(&'static str, String)>> {
    let int = match is_sqlite {
        true => "INTEGER",
        false => "BIGINT",
    };
    let (bytes, ints) = match is_sqlite {
        true => ("BLOB", "BLOB"),
        false => ("BYTEA", "INTEGER[]"),
    };
    let mut added = Vec::new();
    for (table, col) in columns {
        let coldef = column_definition(col, int, bytes, ints);
        let name = coldef.split_whitespace().next().expect("column");
        let sql = format!("ALTER TABLE {table} ADD COLUMN {coldef}");
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(&mut *conn)
            .await?;
        tracing::info!("added missing column {table}.{name}");
        added.push((table, name.to_string()));
    }
    Ok(added)
}

/// Every permission before `MentionEveryone` existed.
const OLD_ALL_PERMS: i64 = 31;
/// Every permission before `ViewAuditLog` existed.
const PRE_AUDIT_PERMS: i64 = 63;
/// Every permission before `TimeoutMembers` existed.
const PRE_TIMEOUT_PERMS: i64 = 127;
/// Every permission before `ManageWebhooks` existed.
const PRE_WEBHOOK_PERMS: i64 = 255;

pub fn trigger_version(stmts: &[&str]) -> String {
    let hash = Sha256::digest(stmts.join(";\n").as_bytes());
    hash.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

async fn postgres_triggers(conn: &mut AnyConnection) -> anyhow::Result<()> {
    let want = trigger_version(POSTGRES_TRIGGERS);
    for stmt in POSTGRES_TRIGGERS {
        sqlx::query(*stmt).execute(&mut *conn).await?;
    }
    store_setting(conn, "trigger_version", &want).await?;
    tracing::info!("installed database triggers version {want}");
    Ok(())
}

/// Reserve dangling ids before allocating new ones. A previous sweep may have removed
/// their passwords, but the members who joined with them still identify their server.
async fn server_code_ids(conn: &mut AnyConnection, sqlite: bool) -> sqlx::Result<()> {
    let override_id = if sqlite {
        ""
    } else {
        "OVERRIDING SYSTEM VALUE"
    };
    let sql = format!(
        "INSERT INTO server_passwords(id, server, kind, lookup, hash, created_at, revoked_at, uses) {override_id}
         SELECT m.joined_via, m.server, 'extra', 'removed:' || CAST(m.joined_via AS TEXT), $1, 0, $2, COUNT(*)
         FROM members m WHERE m.joined_via IS NOT NULL
           AND NOT EXISTS (SELECT 1 FROM server_passwords p WHERE p.id = m.joined_via)
         GROUP BY m.server, m.joined_via"
    );
    let t = now();
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(NO_EXTRA_HASH)
        .bind(t)
        .execute(&mut *conn)
        .await?;
    sqlx::query("INSERT INTO server_passwords(server, kind, lookup, hash, created_at, created_by)
        SELECT s.name, 'permanent', 'legacy:', $1, s.created_at, s.creator FROM servers s
        WHERE s.password_hash IS NOT NULL AND s.password_hash NOT IN ('!none','!purging')
          AND NOT EXISTS (SELECT 1 FROM server_passwords p WHERE p.server = s.name AND p.kind = 'permanent')")
        .bind(NO_EXTRA_HASH)
        .execute(&mut *conn)
        .await?;
    sqlx::query("UPDATE server_passwords SET standing = 1 WHERE code IS NOT NULL")
        .execute(&mut *conn)
        .await?;
    sqlx::query("UPDATE server_passwords SET code = NULL, link_code = '', link_code_sealed = NULL WHERE revoked_at IS NOT NULL OR expires_at <= $1 OR used_up_at IS NOT NULL OR uses >= max_uses")
        .bind(t)
        .execute(conn)
        .await?;
    Ok(())
}

pub(super) async fn init_schema(
    conn: &mut AnyConnection,
    is_sqlite: bool,
    controls: Option<(&ControlSeeds, &super::DbOptions)>,
    ring: Option<&Ring>,
    supplied: Supplied,
) -> anyhow::Result<ConfigStart> {
    let plan = plan::Plan::read(conn, is_sqlite).await?;
    plan.compatible()?;
    let version = plan.version.unwrap_or(0);
    for stmt in plan.tables {
        sqlx::query(stmt).execute(&mut *conn).await?;
    }
    let added = reconcile_columns(conn, is_sqlite, plan.columns).await?;
    if plan.clock {
        let view = match is_sqlite {
            true => "CREATE VIEW message_clock AS SELECT unixepoch() AS instant",
            false => {
                "CREATE VIEW message_clock AS SELECT CAST(floor(extract(epoch FROM statement_timestamp())) AS BIGINT) AS instant"
            }
        };
        sqlx::query(view).execute(&mut *conn).await?;
    }
    if plan.replace_live_stage_index {
        sqlx::query("DROP INDEX idx_room_events_live")
            .execute(&mut *conn)
            .await?;
    }
    // Even CREATE INDEX IF NOT EXISTS can block writes behind a concurrent build.
    for stmt in plan.indexes {
        sqlx::query(stmt).execute(&mut *conn).await?;
    }
    if !is_sqlite {
        super::channel_index::postgres::install(conn).await?;
    }
    build_inline(conn, is_sqlite, ONLINE_INDEXES).await?;
    hash_stored_secrets(conn).await?;
    if version < 92 {
        crate::api::sessions::assign_handles(conn, None).await?;
    }
    key_usernames(conn).await?;
    key_scim_externals(conn).await?;
    sqlx::query("UPDATE server_passwords SET hash = $1 WHERE kind = 'extra' AND hash <> $1")
        .bind(NO_EXTRA_HASH)
        .execute(&mut *conn)
        .await?;
    match is_sqlite {
        true => {
            for stmt in SQLITE_TRIGGERS {
                sqlx::query(*stmt).execute(&mut *conn).await?;
            }
        }
        false if plan.triggers => postgres_triggers(conn).await?,
        false => {}
    }
    if version < 160 {
        sqlx::query("UPDATE users SET site_admin_at = created_at, site_admin_source = 'first' WHERE is_site_admin <> 0 AND site_admin_at IS NULL")
            .execute(&mut *conn).await?;
    }
    sqlx::query("INSERT INTO profiles(name, name_key, is_default, created_at, updated_at) SELECT 'Default', 'default', 1, $1, $1 WHERE NOT EXISTS (SELECT 1 FROM profiles WHERE is_default = 1) ON CONFLICT DO NOTHING")
        .bind(now())
        .execute(&mut *conn)
        .await?;
    if version < ACCOUNT_UIDS_VERSION {
        let n = super::uids::assign(conn).await?;
        if n > 0 {
            tracing::info!("numbered {n} accounts");
        }
    }
    if added
        .iter()
        .any(|(t, c)| *t == "privacy" && c == "profile_remote")
    {
        // Older Letters stored the relationship by address. Pending requests
        // must never give an unsolicited sender access to the recipient's name.
        let host = if is_sqlite {
            "lower(substr(address, instr(address, '@') + 1))"
        } else {
            "lower(split_part(address, '@', 2))"
        };
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO fed_known_hosts(username,host,since,last_local)
             SELECT a.username,{host},MIN(a.since),MAX(a.since) FROM (
                 SELECT username,address,since FROM letter_known
                 UNION ALL SELECT username,from_addr,at FROM letter_box WHERE request=0 AND reasons IN ('to','cc','bcc')
                 UNION ALL SELECT username,'sent@' || host,created_at FROM letter_outbox WHERE kind='bundle'
             ) a JOIN users u ON u.username=a.username
             WHERE address LIKE '_%@_%' AND address NOT LIKE '%@%@%' AND a.since >= u.created_at
             GROUP BY a.username,{host} ON CONFLICT(username,host) DO NOTHING"
        )))
        .execute(&mut *conn)
        .await?;
    }
    for (table, col, sql) in BACKFILLS {
        if added.iter().any(|(t, c)| t == table && c == col) {
            let query = sqlx::query(*sql);
            let query = match sql.contains("$1") {
                true => query.bind(now()),
                false => query,
            };
            query.execute(&mut *conn).await?;
            tracing::info!("backfilled {table}.{col}");
        }
    }
    if plan.seeds.contains(&RESTRICT_BACKFILL) {
        let n = sqlx::query("UPDATE channels SET restrict_view = 1 WHERE restrict_view = 0 AND EXISTS(SELECT 1 FROM channel_perms cp WHERE cp.channel_id = channels.id)")
            .execute(&mut *conn)
            .await?
            .rows_affected();
        seed_setting(conn, RESTRICT_BACKFILL, "1").await?;
        tracing::info!("backfilled channels.restrict_view on {n} channels with rules");
    }
    if plan.seeds.contains(&CREATOR_CLEANUP) {
        let servers = sqlx::query("UPDATE servers SET creator = NULL WHERE creator IS NOT NULL AND NOT EXISTS(SELECT 1 FROM users u WHERE u.username = servers.creator AND u.created_at <= servers.created_at + 600)")
            .execute(&mut *conn)
            .await?
            .rows_affected();
        let files = sqlx::query("UPDATE media SET charged_to = NULL WHERE charged_to IS NOT NULL AND NOT EXISTS(SELECT 1 FROM users u WHERE u.username = media.charged_to AND u.created_at <= media.uploaded_at + 600)")
            .execute(&mut *conn)
            .await?
            .rows_affected();
        let pings = sqlx::query("DELETE FROM here_pings WHERE NOT EXISTS(SELECT 1 FROM users u JOIN group_pings g ON g.id = here_pings.ping_id WHERE u.username = here_pings.username AND u.created_at <= g.created_at + 600)")
            .execute(&mut *conn)
            .await?
            .rows_affected();
        seed_setting(conn, CREATOR_CLEANUP, "1").await?;
        if servers + files + pings > 0 {
            tracing::info!(
                "cleared the creator of {servers} servers, the owner of {files} webhook files and {pings} @here pings left by deleted accounts"
            );
        }
    }
    restrict_old_rules(conn).await?;
    if version < 4 {
        let n = sqlx::query("UPDATE members SET perms = $1 WHERE is_admin <> 0 AND perms = $2")
            .bind(PRE_AUDIT_PERMS)
            .bind(OLD_ALL_PERMS)
            .execute(&mut *conn)
            .await?
            .rows_affected();
        if n > 0 {
            tracing::info!("gave {n} admins with every permission the Mention everyone permission");
        }
    }
    if version < 5 {
        let n = sqlx::query("UPDATE members SET perms = $1 WHERE is_admin <> 0 AND perms = $2")
            .bind(PRE_TIMEOUT_PERMS)
            .bind(PRE_AUDIT_PERMS)
            .execute(&mut *conn)
            .await?
            .rows_affected();
        if n > 0 {
            tracing::info!("gave {n} admins with every permission the View audit log permission");
        }
    }
    if version < 7 {
        let n = sqlx::query("UPDATE members SET perms = $1 WHERE is_admin <> 0 AND perms = $2")
            .bind(PRE_WEBHOOK_PERMS)
            .bind(PRE_TIMEOUT_PERMS)
            .execute(&mut *conn)
            .await?
            .rows_affected();
        if n > 0 {
            tracing::info!("gave {n} admins with every permission the Timeout members permission");
        }
    }
    if version < 12 {
        sqlx::query("DELETE FROM pings WHERE seen = 3")
            .execute(&mut *conn)
            .await?;
    }
    if version < 14 {
        let n = sqlx::query("UPDATE members SET perms = $1 WHERE is_admin <> 0 AND perms = $2")
            .bind(PRE_REPORT_PERMS)
            .bind(PRE_WEBHOOK_PERMS)
            .execute(&mut *conn)
            .await?
            .rows_affected();
        if n > 0 {
            tracing::info!("gave {n} admins with every permission the Manage webhooks permission");
        }
    }
    if version < 17 {
        clean_file_names(conn).await?;
    }
    if version < 18 {
        grant_manage_reports(conn).await?;
    }
    if version < 43 {
        for (previous, additional) in [
            (
                Perm::DeleteServer,
                Perm::ManageServer as i64 | Perm::ManageInvites as i64,
            ),
            (
                Perm::ManageAdmins,
                Perm::ManageRoles as i64 | Perm::AssignRoles as i64,
            ),
        ] {
            for sql in [
                "UPDATE members SET perms = perms | $1 WHERE is_admin <> 0 AND (perms & $2) <> 0",
                "UPDATE roles SET perms = perms | $1 WHERE (perms & $2) <> 0",
            ] {
                sqlx::query(sql)
                    .bind(additional)
                    .bind(previous as i64)
                    .execute(&mut *conn)
                    .await?;
            }
        }
    }
    if version < MANAGE_PROFILES_SINCE {
        grant_manage_profiles(conn).await?;
    }
    if version < SPLIT_BITS_VERSION {
        grant_split_bits(conn).await?;
    }
    if version < ROLE_ORDER_VERSION {
        order_roles(conn).await?;
    }
    if version < VIEW_MEMBERS_VERSION {
        grant_view_members(conn).await?;
    }
    if version < CHANGE_PROFILE_VERSION {
        grant_change_profile(conn).await?;
    }
    if version < BAN_MEMBERS_VERSION {
        grant_ban_members(conn).await?;
    }
    if version < CREATE_INVITES_VERSION {
        grant_create_invites(conn).await?;
    }
    if version < EVERYONE_INVITES_VERSION {
        grant_everyone_invites(conn).await?;
    }
    if version < 91 {
        grant_move_members(conn).await?;
    }
    if version < MANAGE_AUTOMATIONS_VERSION {
        grant_manage_automations(conn).await?;
    }
    if version < MANAGE_APPS_VERSION {
        grant_manage_apps(conn).await?;
    }
    if version < SERVER_CODE_IDS_VERSION {
        server_code_ids(conn, is_sqlite).await?;
    }
    if plan.seeds.contains(&BUILTIN_STATE) {
        let t = now();
        sqlx::query("INSERT INTO servers(name, display_name, creator, created_at, roles_order_confirmed) VALUES('rchat', 'RChat', NULL, $1, 1) ON CONFLICT(name) DO NOTHING")
            .bind(t)
            .execute(&mut *conn)
            .await?;
        sqlx::query("INSERT INTO channels(server, name, created_at) SELECT 'rchat', 'general', $1 WHERE NOT EXISTS(SELECT 1 FROM channels WHERE server = 'rchat')")
            .bind(t)
            .execute(&mut *conn)
            .await?;
        seed_setting(conn, BUILTIN_STATE, "kept").await?;
    }
    if plan.seeds.contains(&"instance_id") {
        seed_setting(conn, "instance_id", &crate::identity::random_id()).await?;
    }
    crate::crypt::secrets::settle(conn, ring, supplied).await?;
    // The first start may have just made the pepper used by registration codes.
    // Keep migrations, control records and the entire apply in one transaction.
    let started = match controls {
        Some((seeds, opts)) => crate::api::config_file::start(conn, seeds, opts).await?,
        None => ConfigStart::default(),
    };
    if version == 33 {
        store_setting(conn, "channel_search_predecessor", "33").await?;
    }
    store_setting(conn, "schema_version", &SCHEMA_VERSION.to_string()).await?;
    Ok(started)
}

/// The audit action of the entry `order_roles` leaves in each server it orders.
pub const ROLE_ORDER_INIT: &str = "role.order_init";

/// The rank order of roles that have none: more permissions rank higher, so a role whose
/// permissions include another's ranks above it, and among equal permissions the older role
/// ranks higher. Positions run from 1 at the bottom.
pub fn initial_order(mut roles: Vec<(i64, i64)>) -> Vec<i64> {
    roles.sort_by_key(|(id, perms)| (perms.count_ones(), *perms, std::cmp::Reverse(*id)));
    roles.into_iter().map(|(id, _)| id).collect()
}

/// Ranks the roles of every server whose roles have no positions yet, and notes it in the
/// server's audit log.
async fn order_roles(conn: &mut AnyConnection) -> anyhow::Result<()> {
    let rows = sqlx::query("SELECT r.server, r.id, r.perms FROM roles r WHERE NOT EXISTS(SELECT 1 FROM roles o WHERE o.server = r.server AND o.position <> 0) ORDER BY r.server, r.id")
        .fetch_all(&mut *conn)
        .await?;
    let mut servers: Vec<(String, Vec<(i64, i64)>)> = Vec::new();
    for r in &rows {
        let server: String = r.try_get(0)?;
        let role = (r.try_get(1)?, r.try_get(2)?);
        match servers.last_mut() {
            Some((name, roles)) if *name == server => roles.push(role),
            Some(_) | None => servers.push((server, vec![role])),
        }
    }
    let n = servers.len();
    for (server, roles) in servers {
        let order = initial_order(roles);
        for (i, id) in order.iter().enumerate() {
            sqlx::query("UPDATE roles SET position = $1 WHERE id = $2")
                .bind(i as i64 + 1)
                .bind(id)
                .execute(&mut *conn)
                .await?;
        }
        sqlx::query("UPDATE servers SET roles_version = roles_version + 1 WHERE name = $1")
            .bind(&server)
            .execute(&mut *conn)
            .await?;
        sqlx::query("INSERT INTO audit_log(server, actor, staff, action, details, created_at) VALUES($1, NULL, 1, $2, $3, $4)")
            .bind(&server)
            .bind(ROLE_ORDER_INIT)
            .bind(serde_json::json!({ "ranked": order.len() }).to_string())
            .bind(now())
            .execute(&mut *conn)
            .await?;
    }
    if n > 0 {
        tracing::info!("ranked the roles of {n} servers");
    }
    Ok(())
}

/// Gives Pin messages to every admin permission set and role that includes Manage messages, and
/// Bypass slow mode to those that include Manage channels or Manage messages.
async fn grant_split_bits(conn: &mut AnyConnection) -> anyhow::Result<()> {
    let (channels, messages) = (Perm::ManageChannels as i64, Perm::DeleteMessages as i64);
    let mut n = 0;
    for (bit, holders) in [
        (Perm::PinMessages as i64, messages),
        (Perm::BypassSlowmode as i64, channels | messages),
    ] {
        for sql in [
            "UPDATE members SET perms = perms | $1 WHERE is_admin <> 0 AND perms <> 0 AND (perms & $2) <> 0 AND (perms & $1) = 0",
            "UPDATE roles SET perms = perms | $1 WHERE (perms & $2) <> 0 AND (perms & $1) = 0",
        ] {
            n += sqlx::query(sql)
                .bind(bit)
                .bind(holders)
                .execute(&mut *conn)
                .await?
                .rows_affected();
        }
    }
    if n > 0 {
        tracing::info!(
            "gave Pin messages and Bypass slow mode to {n} admin and role permission sets"
        );
    }
    Ok(())
}

/// Gives Change server profile to the @everyone permissions every server stores, so every member
/// who could set their profile in a server before still can.
async fn grant_change_profile(conn: &mut AnyConnection) -> anyhow::Result<()> {
    let bit = rchat_perms::registry::value("ChangeProfile") as i64;
    let n = sqlx::query("UPDATE servers SET everyone_perms = everyone_perms | $1 WHERE everyone_perms IS NOT NULL AND (everyone_perms & $1) = 0")
        .bind(bit)
        .execute(&mut *conn)
        .await?
        .rows_affected();
    if n > 0 {
        tracing::info!("gave Change server profile to the @everyone permissions of {n} servers");
    }
    Ok(())
}

/// Only channel-managing admins and roles inherit Manage apps. Zero admin
/// masks already mean every permission. The server default must not change.
async fn grant_manage_apps(conn: &mut AnyConnection) -> anyhow::Result<()> {
    for sql in [
        "UPDATE members SET perms = perms | $1 WHERE is_admin <> 0 AND (perms & $2) <> 0 AND (perms & $1) = 0",
        "UPDATE roles SET perms = perms | $1 WHERE (perms & $2) <> 0 AND (perms & $1) = 0",
    ] {
        sqlx::query(sql)
            .bind(Perm::ManageApps as i64)
            .bind(Perm::ManageChannels as i64)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

/// Gives Ban to every admin permission set, role and stored @everyone permission set that holds
/// Kick, so everyone who could ban before still can. An admin with every permission (`perms` 0)
/// holds it already.
async fn grant_ban_members(conn: &mut AnyConnection) -> anyhow::Result<()> {
    grant_with(conn, Perm::BanMembers, Perm::Kick).await
}

/// Gives Manage automations to every admin permission set, role and stored @everyone permission
/// set that holds Manage server settings. An admin with every permission (`perms` 0) holds it
/// already.
async fn grant_manage_automations(conn: &mut AnyConnection) -> anyhow::Result<()> {
    grant_with(conn, Perm::ManageAutomations, Perm::ManageServer).await
}

/// Gives Create invites to every admin permission set, role and stored @everyone permission set
/// that holds Manage invites, which makes every kind of invite.
async fn grant_create_invites(conn: &mut AnyConnection) -> anyhow::Result<()> {
    grant_with(conn, Perm::CreateInvites, Perm::ManageInvites).await
}

/// Gives Move members to admins and roles that held every v90 administration permission.
/// Roles can also carry member permissions. An admin with the zero mask already holds every
/// administration permission.
async fn grant_move_members(conn: &mut AnyConnection) -> anyhow::Result<()> {
    const V90_ADMIN_PERMS: i64 = PRE_SPLIT_PERMS
        | Perm::PinMessages as i64
        | Perm::BypassSlowmode as i64
        | Perm::BanMembers as i64;
    for sql in [
        "UPDATE members SET perms = perms | $1 WHERE is_admin <> 0 AND (perms & $2) = $2 AND (perms & $1) = 0",
        "UPDATE roles SET perms = perms | $1 WHERE (perms & $2) = $2 AND (perms & $1) = 0",
    ] {
        sqlx::query(sql)
            .bind(Perm::MoveMembers as i64)
            .bind(V90_ADMIN_PERMS)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

/// Create invites joins @everyone's defaults. Servers people join by name or with an invite that
/// store their @everyone permissions gain it; password and closed servers that store none keep
/// the defaults without it. The mode test is `join_mode_of` with `legacy_mode`.
async fn grant_everyone_invites(conn: &mut AnyConnection) -> anyhow::Result<()> {
    let bit = Perm::CreateInvites as i64;
    let before = (rchat_perms::masks::BASE as i64) & !bit;
    const INVITE: &str = "(password_hash = '!none' AND (COALESCE(join_mode, '') = 'invite' OR (COALESCE(join_mode, '') NOT IN ('invite', 'closed') AND EXISTS(SELECT 1 FROM server_passwords p WHERE p.server = servers.name AND p.revoked_at IS NULL AND (p.expires_at IS NULL OR p.expires_at > $2) AND (p.max_uses IS NULL OR p.uses < p.max_uses)))))";
    let t = now();
    let kept = sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE servers SET everyone_perms = $1 WHERE everyone_perms IS NULL AND name <> 'rchat' AND password_hash IS NOT NULL AND password_hash <> '!purging' AND NOT {INVITE}"
    )))
    .bind(before)
    .bind(t)
    .execute(&mut *conn)
    .await?
    .rows_affected();
    let gained = sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE servers SET everyone_perms = everyone_perms | $1 WHERE everyone_perms IS NOT NULL AND (everyone_perms & $1) = 0 AND name <> 'rchat' AND (password_hash IS NULL OR {INVITE})"
    )))
    .bind(bit)
    .bind(t)
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if kept + gained > 0 {
        tracing::info!(
            "kept the @everyone defaults of {kept} password and closed servers; gave Create invites to @everyone of {gained} more"
        );
    }
    Ok(())
}

/// Gives `bit` to every admin permission set (but every permission, `perms` 0), role and stored
/// @everyone permission set that holds `holders`.
async fn grant_with(conn: &mut AnyConnection, bit: Perm, holders: Perm) -> anyhow::Result<()> {
    let (given, held) = (bit as i64, holders as i64);
    for (sql, who) in [
        (
            "UPDATE members SET perms = perms | $1 WHERE is_admin <> 0 AND perms <> 0 AND (perms & $2) <> 0 AND (perms & $1) = 0",
            "admins",
        ),
        (
            "UPDATE roles SET perms = perms | $1 WHERE (perms & $2) <> 0 AND (perms & $1) = 0",
            "roles",
        ),
        (
            "UPDATE servers SET everyone_perms = everyone_perms | $1 WHERE everyone_perms IS NOT NULL AND (everyone_perms & $2) <> 0 AND (everyone_perms & $1) = 0",
            "@everyone permission sets",
        ),
    ] {
        let n = sqlx::query(sql)
            .bind(given)
            .bind(held)
            .execute(&mut *conn)
            .await?
            .rows_affected();
        if n > 0 {
            tracing::info!(
                "gave {n} {who} with {} the {} permission",
                holders.name(),
                bit.name()
            );
        }
    }
    Ok(())
}

/// Gives View members to the @everyone permissions every server stores, so everyone who saw
/// member lists before still does.
async fn grant_view_members(conn: &mut AnyConnection) -> anyhow::Result<()> {
    let bit = rchat_perms::masks::VIEW_MEMBERS as i64;
    let n = sqlx::query("UPDATE servers SET everyone_perms = everyone_perms | $1 WHERE everyone_perms IS NOT NULL AND (everyone_perms & $1) = 0")
        .bind(bit)
        .execute(&mut *conn)
        .await?
        .rows_affected();
    if n > 0 {
        tracing::info!("gave View members to the @everyone permissions of {n} servers");
    }
    Ok(())
}

/// Gives Manage reports to admins with every permission, and to every admin permission set and
/// role that includes Kick.
async fn grant_manage_reports(conn: &mut AnyConnection) -> anyhow::Result<()> {
    let (reports, kick) = (Perm::ManageReports as i64, Perm::Kick as i64);
    let n = sqlx::query("UPDATE members SET perms = $1 WHERE is_admin <> 0 AND perms = $2")
        .bind(1023_i64)
        .bind(PRE_REPORT_PERMS)
        .execute(&mut *conn)
        .await?
        .rows_affected();
    if n > 0 {
        tracing::info!("gave {n} admins with every permission the Manage reports permission");
    }
    let n = sqlx::query("UPDATE members SET perms = perms | $1 WHERE is_admin <> 0 AND perms <> 0 AND (perms & $2) <> 0 AND (perms & $1) = 0")
        .bind(reports)
        .bind(kick)
        .execute(&mut *conn)
        .await?
        .rows_affected();
    if n > 0 {
        tracing::info!("gave {n} admins with Kick the Manage reports permission");
    }
    let n = sqlx::query(
        "UPDATE roles SET perms = perms | $1 WHERE (perms & $2) <> 0 AND (perms & $1) = 0",
    )
    .bind(reports)
    .bind(kick)
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if n > 0 {
        tracing::info!("gave {n} roles with Kick the Manage reports permission");
    }
    Ok(())
}

/// Gives Reset server profiles to every admin permission set and role that includes Kick. An
/// admin with every permission (`perms` 0) holds it already.
async fn grant_manage_profiles(conn: &mut AnyConnection) -> anyhow::Result<()> {
    let (profiles, kick) = (Perm::ManageProfiles as i64, Perm::Kick as i64);
    for (sql, who) in [
        (
            "UPDATE members SET perms = perms | $1 WHERE is_admin <> 0 AND perms <> 0 AND (perms & $2) <> 0 AND (perms & $1) = 0",
            "admins",
        ),
        (
            "UPDATE roles SET perms = perms | $1 WHERE (perms & $2) <> 0 AND (perms & $1) = 0",
            "roles",
        ),
    ] {
        let n = sqlx::query(sql)
            .bind(profiles)
            .bind(kick)
            .execute(&mut *conn)
            .await?
            .rows_affected();
        if n > 0 {
            tracing::info!("gave {n} {who} with Kick the Reset server profiles permission");
        }
    }
    Ok(())
}

/// Stored file names may be as their uploader sent them. Cleans them like new uploads
/// (`media::clean_filename`: no control or bidi override characters, at most 255 bytes). P2P
/// file names stay as their sender wrote them.
async fn clean_file_names(conn: &mut AnyConnection) -> anyhow::Result<()> {
    let mut after = 0i64;
    let mut cleaned = 0u64;
    loop {
        let rows = super::content::message_file_names(&mut *conn, after).await?;
        let Some(last) = rows.last() else {
            break;
        };
        after = last.try_get(0)?;
        for row in &rows {
            let (id, name): (i64, String) = (row.try_get(0)?, row.try_get(1)?);
            let clean = crate::api::media::clean_filename(&name);
            if clean != name {
                sqlx::query("UPDATE messages SET media_filename = $1 WHERE id = $2")
                    .bind(clean)
                    .bind(id)
                    .execute(&mut *conn)
                    .await?;
                cleaned += 1;
            }
        }
    }
    if cleaned > 0 {
        tracing::info!("cleaned {cleaned} stored file names");
    }
    Ok(())
}

/// Rules that a binary without `restrict_view` wrote (`restrict_set` = 0) made their channel
/// private there, so the channel needs the view restriction here too. Runs at every start, so
/// rules that an older binary adds after the first upgrade are covered as well. Rules this
/// binary writes are marked, so a channel an admin opened stays open.
async fn restrict_old_rules(conn: &mut AnyConnection) -> sqlx::Result<()> {
    let n = sqlx::query("UPDATE channels SET restrict_view = 1 WHERE restrict_view = 0 AND EXISTS(SELECT 1 FROM channel_perms cp WHERE cp.channel_id = channels.id AND cp.restrict_set = 0)")
        .execute(&mut *conn)
        .await?
        .rows_affected();
    sqlx::query("UPDATE channel_perms SET restrict_set = 1 WHERE restrict_set = 0")
        .execute(&mut *conn)
        .await?;
    if n > 0 {
        tracing::info!("restricted {n} channels with rules from an older binary");
    }
    Ok(())
}

/// A stored control that a start changed because the server config changed or pins it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigChange {
    pub key: &'static str,
    /// The stored value before.
    pub from: String,
    pub to: String,
    /// Another start recorded a different env value in the last 10 minutes.
    pub flips: bool,
}

/// What a start did to the stored controls.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConfigStart {
    /// The stored values it changed because the server config changed or pins them.
    pub changes: Vec<ConfigChange>,
    /// Controls this start's env leaves unset although another start set them in the last 10
    /// minutes: copies are running with different settings.
    pub forgotten: Vec<&'static str>,
    pub(crate) access: crate::api::config_file::Changes,
}

/// Set once a start has recorded the env values of the controls.
const RECORDS: &str = "env:records";
/// The keys of the pinned controls, comma separated.
pub(crate) const PINNED: &str = "env:pinned";
/// How recent a record of another env value is for `ConfigChange::flips`.
const FLIP_SECS: i64 = 600;

async fn drop_setting(conn: &mut AnyConnection, key: &str) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM settings WHERE key = $1")
        .bind(key)
        .execute(&mut *conn)
        .await
        .map(|_| ())
}

/// Brings the stored controls in line with the server config. A control the env sets is
/// written when nothing is stored, when the env value differs from the one recorded at the
/// last start that set it (`env:<key>`), when it was unset at a start with records and is set
/// again, or when it is pinned. Otherwise the stored value stays, so a change made in the admin
/// page stands. The first start with records only records. Unset controls lose their record
/// and get their default when nothing is stored. Each change of a stored value is noted in the
/// instance audit log as `settings.config`, made by the server config. Only a server start
/// runs this: a tool that opens the database without the server's env must leave the records
/// alone, or the next start would apply its env over what the admin page chose.
pub(crate) async fn apply_controls(
    conn: &mut AnyConnection,
    seeds: &ControlSeeds,
    file: Option<&std::collections::BTreeMap<String, String>>,
) -> sqlx::Result<ConfigStart> {
    let mut table = HashMap::new();
    let mut locked = std::collections::HashSet::new();
    for row in sqlx::query("SELECT key, value, source FROM settings")
        .fetch_all(&mut *conn)
        .await?
    {
        let key: String = row.try_get(0)?;
        if row.try_get::<Option<String>, _>(2)?.as_deref() == Some("file") {
            locked.insert(key.clone());
        }
        table.insert(key, row.try_get::<String, _>(1)?);
    }
    let records = table.contains_key(RECORDS);
    let t = now();
    let recent = |at_key: &str| {
        table
            .get(at_key)
            .and_then(|at| at.parse::<i64>().ok())
            .is_some_and(|at| t - at < FLIP_SECS)
    };
    let (mut changes, mut forgotten) = (Vec::new(), Vec::new());
    for control in Control::all() {
        let stored = control.read(&table);
        let (record_key, at_key) = (
            format!("env:{}", control.key),
            format!("env_at:{}", control.key),
        );
        let record = table.get(&record_key);
        let env = seeds.value(control.key);
        let named = file.and_then(|f| f.get(control.key));
        let held = control.keys().iter().any(|key| locked.contains(*key));
        if let Some(value) = named {
            let from = stored.as_deref().unwrap_or(control.default);
            let to = if control.same(from, value) {
                from.to_owned()
            } else {
                control.applied(from, value)
            };
            for (key, value) in control.rows(&to) {
                if !locked.contains(key) || table.get(key) != Some(&value) {
                    crate::api::config_file::set(conn, key, &value).await?;
                }
            }
            if from != to {
                on_control_change(conn, control.key, &to, t).await?;
                crate::api::instance_audit::record_config(
                    conn, "settings.config", Some(control.key),
                    serde_json::json!({"via":"file", "key":control.key, "from":control.shown(from), "to":control.shown(&to)}), t,
                ).await?;
                changes.push(ConfigChange {
                    key: control.key,
                    from: from.to_owned(),
                    to,
                    flips: false,
                });
            }
        } else if held {
            // Only a successful apply can release an existing file lock. The
            // value remains as it was, even if the environment also changed.
            if file.is_some() {
                for key in control.keys() {
                    sqlx::query("UPDATE settings SET source=NULL WHERE key=$1 AND source='file'")
                        .bind(key)
                        .execute(&mut *conn)
                        .await?;
                }
            }
        } else if let (Some(env), Some(stored)) = (env, &stored) {
            let changed = match record {
                Some(record) => record != env,
                None => records,
            };
            if (changed || seeds.pins(control.key)) && !control.same(stored, env) {
                let to = control.applied(stored, env);
                for (key, value) in control.rows(&to) {
                    store_setting(conn, key, &value).await?;
                }
                on_control_change(conn, control.key, &to, t).await?;
                crate::api::instance_audit::record_config(
                    conn,
                    "settings.config",
                    Some(control.key),
                    serde_json::json!({
                        "key": control.key,
                        "from": control.shown(stored),
                        "to": control.shown(&to),
                    }),
                    t,
                )
                .await?;
                changes.push(ConfigChange {
                    key: control.key,
                    from: stored.clone(),
                    to,
                    flips: record.is_some_and(|record| record != env) && recent(&at_key),
                });
            }
        }
        if named.is_none() && !held {
            for (key, value) in control.rows(env.unwrap_or(control.default)) {
                if !table.contains_key(key) {
                    seed_setting(conn, key, &value).await?;
                }
            }
        }
        match (env, record) {
            (Some(env), Some(record)) if record == env => {}
            (Some(env), _) => {
                store_setting(conn, &record_key, env).await?;
                store_setting(conn, &at_key, &t.to_string()).await?;
            }
            (None, Some(_)) => {
                if recent(&at_key) {
                    forgotten.push(control.key);
                }
                drop_setting(conn, &record_key).await?;
                drop_setting(conn, &at_key).await?;
            }
            (None, None) => {}
        }
    }
    let pins = seeds.pinned.join(",");
    match (pins.is_empty(), table.get(PINNED)) {
        (true, Some(_)) => drop_setting(conn, PINNED).await?,
        (false, prior) if prior != Some(&pins) => store_setting(conn, PINNED, &pins).await?,
        _ => {}
    }
    if !records {
        seed_setting(conn, RECORDS, "1").await?;
    }
    Ok(ConfigStart {
        changes,
        forgotten,
        ..Default::default()
    })
}

async fn on_control_change(
    conn: &mut AnyConnection,
    key: &str,
    to: &str,
    t: i64,
) -> sqlx::Result<()> {
    if key == crate::api::upload_expiry::CAP_KEY {
        crate::api::upload_expiry::queue_retime(conn, to).await?;
    }
    if key == "application_admin_scope" && to == "0" {
        crate::api::oauth::admin_scope::remove_all(conn, t).await?;
    }
    if matches!(
        key,
        "application_encrypted_access" | "e2ee" | "oauth_provider"
    ) && to == "0"
    {
        crate::e2ee::application::disable(conn, None, None, t).await?;
    }
    Ok(())
}
