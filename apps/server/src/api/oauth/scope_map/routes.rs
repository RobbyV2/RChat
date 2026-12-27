use super::{Data::*, Rule, Use};

const fn rule(
    usage: Use,
    permissions: &'static [&'static str],
    data: &'static [super::Data],
) -> Rule {
    Rule {
        usage,
        permissions,
        data,
    }
}

const fn never(usage: Use) -> Rule {
    rule(usage, &[], &[])
}

const NEVER: &[Rule] = &[never(Use::Default)];
const DEVICE: &[Rule] = &[rule(Use::Default, &["encrypted.read"], &[EncryptedContent])];
const ADMIN_ACCESS: Rule = rule(Use::Default, &["admin"], &[Administration]);
const ADMIN: &[Rule] = &[ADMIN_ACCESS];
const ADMIN_PATCH: &[Rule] = &[ADMIN_ACCESS, never(Use::Security)];
const ACCOUNT: &[Rule] = &[rule(Use::Default, &["account"], &[Account])];
const ACCOUNT_SERVER: &[Rule] = &[rule(
    Use::Default,
    &["account", "servers.read"],
    &[Account, Server],
)];
const FRIENDS: &[Rule] = &[rule(Use::Default, &["friends"], &[Friends])];
const FILES: &[Rule] = &[rule(Use::Default, &["files"], &[Upload])];
const PROFILE: &[Rule] = &[rule(Use::Default, &["profile"], &[Profile])];
const CALLS: &[Rule] = &[rule(Use::Default, &["calls"], &[Calls])];
const CALL_SOCKET: &[Rule] = &[rule(
    Use::Default,
    &["calls", "realtime"],
    &[Calls, LiveUpdates],
)];
const REALTIME: &[Rule] = &[rule(Use::Default, &["realtime"], &[LiveUpdates])];
const SERVERS: &[Rule] = &[rule(Use::Default, &["servers"], &[Memberships])];
const MEMBER_DETAILS: &[Rule] = &[rule(
    Use::Default,
    &["servers", "servers.members.read"],
    &[Memberships, MembershipDetails],
)];
const JOIN: &[Rule] = &[rule(Use::Default, &["servers.join"], &[Join])];
const SERVER_READ: &[Rule] = &[rule(Use::Default, &["servers.read"], &[Server])];
const SERVER_CHANGES: Rule = rule(Use::Default, &["servers.manage"], &[ServerChanges]);
const MANAGE: &[Rule] = &[SERVER_CHANGES];
const MODERATION: Rule = rule(Use::Default, &["moderation"], &[Moderation]);
const MODERATE: &[Rule] = &[MODERATION];
const COPY: &[Rule] = &[rule(
    Use::Default,
    &["servers.manage", "messages.read"],
    &[ServerChanges, ChannelMessages],
)];
const AUTOMATE: &[Rule] = &[
    SERVER_CHANGES,
    rule(
        Use::CopiesContent,
        &["servers.manage", "messages.read"],
        &[ServerChanges, ChannelMessages],
    ),
];

const READ_CHANNEL: Rule = rule(Use::Channel, &["messages.read"], &[ChannelMessages]);
const READ_DM: Rule = rule(Use::Dm, &["dms.read"], &[DirectMessages]);
const WRITE_CHANNEL: Rule = rule(Use::Channel, &["messages.send"], &[ChannelPost]);
const WRITE_DM: Rule = rule(Use::Dm, &["dms.send"], &[DirectPost]);
const FRIEND_ITEM: Rule = rule(Use::Friends, &["friends"], &[Friends]);

// Route-specific targets have a default use. For mixed lists, apply the rule
// for each item's resolved place, including the separate friend inbox.
const READ: Rule = Rule {
    usage: Use::Default,
    ..READ_CHANNEL
};
const POST: Rule = Rule {
    usage: Use::Default,
    ..WRITE_CHANNEL
};
const POST_DM: Rule = Rule {
    usage: Use::Default,
    ..WRITE_DM
};
const CHANNEL_READ: &[Rule] = &[READ];
const DM_READ: &[Rule] = &[Rule {
    usage: Use::Default,
    ..READ_DM
}];
const SEND: &[Rule] = &[POST];
const DM_SEND: &[Rule] = &[POST_DM];
const NOTICE: &[Rule] = &[READ, never(Use::Security)];
const INBOX: &[Rule] = &[READ_CHANNEL, READ_DM, FRIEND_ITEM];
const INBOX_MARK: &[Rule] = &[WRITE_CHANNEL, WRITE_DM, FRIEND_ITEM];
const REMINDERS: &[Rule] = &[READ, READ_CHANNEL, READ_DM];
const REMIND: &[Rule] = &[POST, WRITE_CHANNEL, WRITE_DM];
const READ_AT: &[Rule] = &[READ_CHANNEL, READ_DM];
const SEND_AT: &[Rule] = &[WRITE_CHANNEL, WRITE_DM];
const CIPHER_CHANNEL_READ: Rule = rule(
    Use::EncryptedChannel,
    &["messages.read", "encrypted.read"],
    &[ChannelMessages, EncryptedContent],
);
const CIPHER_DM_READ: Rule = rule(
    Use::EncryptedDm,
    &["dms.read", "encrypted.read"],
    &[DirectMessages, EncryptedContent],
);
const CIPHER_READ: &[Rule] = &[CIPHER_CHANNEL_READ, CIPHER_DM_READ];
const MEDIA: &[Rule] = &[READ_CHANNEL, READ_DM, CIPHER_CHANNEL_READ, CIPHER_DM_READ];
const CIPHER_CHANNEL_WRITE: Rule = rule(
    Use::EncryptedChannel,
    &["messages.send", "encrypted.send"],
    &[ChannelPost, EncryptedPost],
);
const CIPHER_DM_WRITE: Rule = rule(
    Use::EncryptedDm,
    &["dms.send", "encrypted.send"],
    &[DirectPost, EncryptedPost],
);
const CIPHER_WRITE: &[Rule] = &[CIPHER_CHANNEL_WRITE, CIPHER_DM_WRITE];
const CHANNEL_WRITE: &[Rule] = &[POST, CIPHER_CHANNEL_WRITE];
const DM_WRITE: &[Rule] = &[POST_DM, CIPHER_DM_WRITE];
const WRITE_AT: &[Rule] = &[
    WRITE_CHANNEL,
    WRITE_DM,
    CIPHER_CHANNEL_WRITE,
    CIPHER_DM_WRITE,
];

const OWN_CHANNEL: Rule = Rule {
    usage: Use::OwnChannel,
    ..WRITE_CHANNEL
};
const OWN_DM: Rule = Rule {
    usage: Use::OwnDm,
    ..WRITE_DM
};
const REMOVE: &[Rule] = &[
    OWN_CHANNEL,
    Rule {
        usage: Use::OtherChannel,
        ..MODERATION
    },
    OWN_DM,
    never(Use::OtherDm),
];
const EDIT: &[Rule] = &[
    OWN_CHANNEL,
    never(Use::OtherChannel),
    OWN_DM,
    never(Use::OtherDm),
    Rule {
        usage: Use::EncryptedOwnChannel,
        ..CIPHER_CHANNEL_WRITE
    },
    Rule {
        usage: Use::EncryptedOwnDm,
        ..CIPHER_DM_WRITE
    },
];
const PIN: &[Rule] = &[
    Rule {
        usage: Use::Channel,
        ..MODERATION
    },
    WRITE_DM,
];
const BULK_DELETE: &[Rule] = &[
    Rule {
        usage: Use::Channel,
        ..MODERATION
    },
    rule(
        Use::Dm,
        &["moderation", "dms.send"],
        &[Moderation, DirectPost],
    ),
];
const PUBLISH: &[Rule] = &[rule(
    Use::Default,
    &["messages.read", "messages.send"],
    &[ChannelMessages, ChannelPost],
)];
const FORWARD: &[Rule] = &[
    rule(
        Use::Channel,
        &["messages.send", "encrypted.read"],
        &[ChannelPost, EncryptedContent],
    ),
    rule(
        Use::Dm,
        &["dms.send", "encrypted.read"],
        &[DirectPost, EncryptedContent],
    ),
];
const REPORT: &[Rule] = &[
    MODERATION,
    rule(
        Use::EncryptedEvidence,
        &["moderation", "encrypted.read"],
        &[Moderation, EncryptedContent],
    ),
];

// One row per OpenAPI operation id. Derive the lookup key from each identifier
// so renames and additions have to pass the complete document walk.
macro_rules! operations {
    ($($rules:ident => [$($op:ident),+ $(,)?];)+) => {
        pub(super) const OPERATIONS: &[(&str, &[Rule])] = &[
            $($( (stringify!($op), $rules), )+)+
        ];
    };
}

operations! {

    // Discovery, health, other protocols and public resources use their own credentials or none.
    NEVER => [
        jwks, well_known, oauth_jwks, openid_configuration, authorization_server,
        user_info, user_info_form, provider_avatar,
        request_logout, request_logout_form, review_logout, confirm_logout, logout_deliveries,
        device_authorization, review_device, decide_device,
        authorize, authorize_form, push_authorization, oauth_token, register_oauth_client, introspect_token, revoke_application_token, authorization_request, decide_authorization, scrape, get_brand, get_asset, bridge_card, bridge_join,
        bridge_publication, health, ready, instance, network_self, get_settings, about, socket, peerjs_challenge,
        new_id,
    ];
    NEVER => [
        group_list, group_create, group_one, group_put, group_delete, group_edit, types, schemas,
        config, scim_list_users, scim_create_user, one, put, delete, patch,
    ];
    NEVER => [
        guest_chat_status, guest_chat_post, server_guest_access, room_view, room_guest_status,
        room_guest_post, room_messages, framing, widget_guest_access, locations, widget_post,
        metadata, open, view, widget_forum_posts,
    ];
    NEVER => [
        webhook_info, execute, delete_hook_message, edit_hook_message, list_hooks, create_hook,
        delete_hook, list_posts, ack_posts, reset_hook_token, execute_hook, list_out_hooks,
        create_out_hook, delete_out_hook, update_out_hook, list_out_deliveries, push_out_events,
        reset_out_secret, test_out_hook,
    ];
    NEVER => [
        search_listings, list_listings, put_listing, delete_listing, pipe, pow_challenge, pow_pass,
        pow_status, pow_token, push_config, request_peer_wake,
    ];

    // Accounts, provider links, sign-in, trust and device credentials stay with the session.
    NEVER => [
        login, logout, redeem_move_grant, client_consent, exchange, exchange_confirmation, forward_exchange,
        backchannel_logout, callback, start, recover, challenge, register, finish, words,
        check_registration_code, registration_codes, create_registration_code, get_registration_code,
        edit_registration_code, revoke_registration_code, registration_accounts,
    ];
    NEVER => [
        list_shares, create_share, get_share, delete_share, request, cancel, media_cookie,
        assertion, p2p_binding, list_backups, get_backup, put_backup, delete_backup, list_versions,
        get_version, delete_version, list_identities, get_identity, put_identity, delete_identity,
    ];
    NEVER => [
        change_password, status, register_mobile_push, push_subscriptions,
        register_push_subscription, delete_push_subscription, accept_peer_wakes, end_peer_wakes,
        recovery_status, set_phrase, remove_phrase,
    ];
    NEVER => [
        account_sessions, session_notice, dismiss_session_notice, sign_out_others, revoke_session,
        list_applications, register_application, preview_metadata, adopt_metadata, get_application, application_card, application_audit, application_admin_request, request_application_admin,
        admin_review_application, admin_moderate_application,
        admin_proxy_applications, admin_create_proxy_application, admin_update_proxy_application,
        admin_delete_proxy_application, admin_test_proxy_application,
        request_seat, request_endorsement, withdraw_endorsement, accept_seat, remove_seat, accept_endorsement, withdraw_server_endorsement, application_servers, server_applications, seat_proposals, vote_seat,
        application_icon, set_application_icon, reset_application_icon,
        issue_application_secret, revoke_application_secret,
        edit_application, delete_application, application_members, invite_application_member,
        remove_application_member, application_invitations, answer_application_invitation,
        application_proposals, vote_application, application_removals, restore_application,
        connected_applications, narrow_grant, remove_connection, sign_out_application, application_activity,
        list_tokens, create_token, patch_token, rotate_token, revoke_token, revoke_tokens,
        sso_list, ticket, unlink_ticket_provider, unlink, forget_every, forget_one,
        trusted_devices_list, two_factor_status, two_factor_off, two_factor_recovery_codes, two_factor_confirm,
        two_factor_begin,
    ];
    NEVER => [
        claim_move_slot, create_move_grant, revoke_move_grant, relay_socket, relay_stream, create_move_slot,
        put_dm_seal, list_seal_jobs, start_job, get_job,
    ];

    // Following and publishing to a profile require the account's own session.
    NEVER => [
        profile_posts_list, profile_posts_get_post, profile_posts_create, profile_posts_edit,
        social_feed,
        profile_posts_delete_post, profile_posts_follow, profile_posts_unfollow,
        profile_posts_following, profile_posts_followed_accounts, profile_posts_rss, profile_posts_media,
        channel_messages_rss, room_messages_rss,
        profile_posts_muted, profile_posts_mute, profile_posts_unmute,
        profile_posts_context, profile_posts_tags, profile_posts_search, profile_posts_follow_tag,
        profile_posts_unfollow_tag, profile_posts_poll_vote, profile_posts_poll_close,
        profile_posts_put_reaction, profile_posts_delete_reaction, profile_posts_saved,
        profile_posts_notices, profile_posts_notices_read, profile_posts_remote_read,
        profile_posts_remote_follow, profile_posts_remote_unfollow, profile_posts_remote_following,
    ];

    // Direct sessions manage infrastructure, storage policy and paired mesh devices.
    NEVER => [
        domain_challenge,
        handoff_pair, handoff_mint, handoff_exchange,
        mesh_settings, set_mesh_settings,
        pin_device_media, open_device_media, remove_device_media,
        waku_nodes,
        waku_mesh,
        social_policy, update_social_policy,
        admin_hidden_mirrors, admin_verify_hidden,
        admin_resolve_ens,
        stage_filecoin_piece,
        group_handler, pin_ipfs_media, open_ipfs_media, unpin_ipfs_media, admin_domain_sso,
        admin_add_domain, admin_edit_domain, admin_disable_domain,
        admin_check_domain,
        get_address_card, resolve_network_name, admin_renew_address_card,
        admin_infrastructure, admin_update_infrastructure, admin_domains, admin_domain,
        placement_groups, create_placement_group, placement_group, patch_placement_group,
        delete_placement_group, placement_servers, place_server, list_copies, get_copy,
        storage_offer, media_where, server_storage, put_server_storage,
        mesh_devices, pair_mesh_device, unpair_mesh_device, mesh_pairings,
        mesh_uplink, server_mesh, set_server_mesh,
    ];

    // Identity and backup operations never belong to a delegated encryption device.
    NEVER => [
        letters_own_keys, letters_put_key, letters_lookup_key, letters_send_sealed,
        letters_sealed_file, letters_report_sealed, letters_mixed_send, letters_mixed_file,
        fed_letter_keys, letters_forward,
        e2ee_get_backup, e2ee_put_backup, e2ee_delete_backup, e2ee_backup_items,
        e2ee_put_backup_items, e2ee_register_device, e2ee_rename_device, e2ee_approval,
        e2ee_approve, e2ee_bind_challenge, e2ee_bind, e2ee_revoke, e2ee_share, e2ee_create_group,
        e2ee_me, e2ee_put_account, e2ee_put_identity,
        e2ee_application_device, e2ee_register_application_device, e2ee_update_application_device,
    ];
    DEVICE => [
        e2ee_application_state, e2ee_dm_group, e2ee_upload_keypackages, e2ee_group, e2ee_commit, e2ee_external_commit,
        e2ee_group_info, e2ee_handshakes, e2ee_leave, e2ee_members, e2ee_problem, e2ee_rejoin,
        e2ee_self_update, e2ee_tree, e2ee_user_devices, e2ee_welcomes, e2ee_delete_welcome,
    ];

    NEVER => [
        admin_profile_catalog, admin_profiles, admin_profile_create, admin_profile, admin_profile_update,
        admin_sso_rules, admin_sso_rules_update,
        admin_profile_delete, admin_profile_archive, admin_profile_unarchive, admin_user_policy,
        admin_profile_members, admin_profile_move, admin_profile_jobs, admin_profile_job,
        admin_profile_pause, admin_profile_resume,
        admin_user_policy_update, admin_user_profile, account_policy, account_policy_servers,
    ];
    // Site administration. Security, credentials, branding and exports stay closed even with admin.
    NEVER => [
        admin_list_applications, admin_allow_admin_scope, admin_disallow_admin_scope,
        admin_put_brand_asset, admin_delete_brand_asset, admin_e2ee_compliance_export,
        admin_e2ee_problems, admin_encryption, admin_keys_backed_up, admin_confirm_copies,
        admin_require_encryption, admin_rotate_keys, rotate_provider_keys, admin_pow_patch, admin_pow_rotate,
        admin_export_reports, admin_require_server_encryption, admin_config_reload, admin_config_export,
    ];
    NEVER => [
        admin_create_account, admin_delete_user, admin_more_time, admin_remove_phrase,
        site_admins, grant_site_admin, revoke_site_admin, admin_site_action, fed_hosts, fed_action, fed_status,
        admin_sign_out, admin_temp_password, admin_reset_two_factor,
    ];
    ADMIN => [
        admin_list_announcements, admin_schedule_announcement, admin_remove_announcement,
        admin_audit, admin_ban_user, admin_staff_view, admin_config, gated_counts, admin_delete_message,
        admin_overview, admin_network, admin_pow, admin_pow_stats, admin_protections, admin_list_publications,
        admin_remove_publication, admin_get_report_forms, admin_put_report_forms,
        admin_list_report_mutes, admin_mute_reporter, admin_unmute_reporter, admin_list_reports,
        admin_report_groups, admin_reports_open, admin_resolve_reports, admin_list_servers,
        admin_create_server, admin_delete_server, admin_set_invite_code, admin_list_users,
        admin_get_account, admin_user_servers, admin_add_to_server,
    ];
    ADMIN_PATCH => [
        admin_patch_settings,
    ];

    // Scheduled stages. Listings follow channel visibility, roster access also needs moderation.
    NEVER => [
        app_action, app_usage, app_shrink, app_retention, app_share_links, app_share_link,
        app_end_share_link, app_claim_share_link, app_links, app_link_offer, app_link_decide,
        app_migration, app_link_remote,
        app_remote_access, app_remote_manage, remote_app_call,
        workspace_apps, install_workspace, workspace_app, update_workspace, remove_workspace,
        dm_apps, install_dm_app, clear_dm_apps, open_workspace, app_mark, app_unmark, app_marks, app_replies,
        app_reply, app_edit_reply, app_delete_reply, app_export, app_import, app_grants, app_grant,
        app_revoke,
        app_query, app_record, app_write, app_signals, send_app_signal, doc_state, doc_edit,
        doc_versions, doc_save, doc_version, doc_restore, sheet_values, sheet_export, sheet_import,
        admin_plugins, admin_plugins_switch,
    ];
    CHANNEL_READ => [upcoming_events, server_events, channel_events];
    MODERATE => [create_event, edit_event, cancel_event, interested];
    ACCOUNT => [notify_me, stop_notifying];
    CALLS => [
        start_event, end_event, room_status, mute_member, unmute_member,
        disconnect_member, start_stage, answer_invite, offer_speaker, lower_hands,
    ];

    // The person's own account, notifications, friendships and uploads.
    ACCOUNT => [
        me, patch_me, put_my_avatar, delete_my_avatar, my_presence, get_privacy, patch_privacy,
        push_rules, update_push_rules, active, dismiss,
        forum_get, forum_patch, forum_posts_list, forum_posts_create, forum_post_state,
        forum_vote, forum_clear_vote, forum_follow, forum_unfollow, forum_post_edit, forum_engagement,
        forum_post_move, forum_post_share, forum_revisions, forum_wiki_edit,
        forum_revision_hide, forum_revision_restore,
        forum_answer, forum_clear_answer, forum_tag_create, forum_tag_patch, forum_tag_delete,
        forum_moderators_list, forum_moderators_add, forum_moderators_remove,
        letters_list, letters_counts, letters_create, letters_get, letters_reply, letters_timer,
        letters_drafts_list, letters_draft_save, letters_draft_delete,
        letters_rules, letters_rules_save,
        letters_mark_read, letters_accept, letters_ignore, letters_archive, letters_trash,
        letters_restore, letters_pin, letters_mute, letters_leave, letters_rejoin,
    ];
    ACCOUNT_SERVER => [
        put_presence, delete_profile, patch_profile, put_profile_avatar, delete_profile_avatar,
    ];
    FRIENDS => [
        list_blocks, block_user, blocked_usernames, unblock_user, list_friends, list_requests,
        send_request, cancel_request, accept_request, deny_request, mark_seen, summary, friendship,
        remove_friend,
    ];
    FILES => [
        upload_media,
    ];
    MEDIA => [
        download_media,
    ];
    PROFILE => [
        get_avatar, get_animated,
    ];
    CALLS => [
        ice, relay_ticket,
    ];
    CALL_SOCKET => [
        sfu_socket,
    ];
    REALTIME => [
        handler,
    ];

    // Server membership, discovery, configuration and member powers.
    // A server grant here cannot be extended to another instance.
    NEVER => [
        remote_upload, remote_media,
        remote_servers, remote_instance, remote_join, remote_leave, remote_server, remote_members,
        remote_messages, remote_send, remote_thread, remote_reply,
        remote_react, remote_unreact, remote_edit, remote_delete,
        remote_read, remote_search, remote_pins, remote_pin, remote_unpin, remote_poll, remote_vote, remote_retract_vote,
        remote_add_option, remote_close_poll, remote_reopen_poll, remote_voters,
        server_federation, update_server_federation, server_federation_hosts,
        put_server_federation_host, delete_server_federation_host,
        server_policies, put_server_policy, delete_server_policy,
        activitypub_discover, activitypub_accounts, activitypub_feed,
        activitypub_follow, activitypub_reaction, activitypub_reply,
        activitypub_interactions, activitypub_remove_reply, activitypub_moderate,
        activitypub_report,
        list_partners, add_partner, remove_partner,
        admin_fed_rooms, admin_fed_room_hides, admin_fed_room_action,
        fed_invite, fed_icon, fed_profile, fed_avatar, fed_directory,
        fed_reports, fed_report, patch_fed_report, report_receipt,
    ];
    SERVERS => [
        list_my_servers,approved_servers,
    ];
    MEMBER_DETAILS => [approved_member];
    JOIN => [
        join_server, leave_server,
    ];
    SERVER_READ => [
        list_category_perms, list_channel_perms, channel_location, get_ticket,
        suggest_channel_links, list_followers, list_follows, get_invite_code, get_invite,
        invite_metadata, list_interacted, list_members, search_members, mentions, search_servers,
        get_server, server_available, list_commands, get_standing_invite, server_location,
        get_onboarding, get_profile, get_system_messages, list_tickets, get_upload_expiry,
        search_users, card, profile, get_leaderboard,
    ];
    MANAGE => [
        delete_category, rename_category, set_category_perm, clear_category_perm, delete_channel,
        update_channel, update_channel_features, set_channel_perm, sync_channel_perms,
        clear_channel_perm, delete_separator, update_separator, create_category, create_channel,
        reorder_layout, create_separator,
    ];
    MANAGE => [
        claim_ticket, close_ticket, add_ticket_person, remove_ticket_person, reopen_ticket,
        create_server, delete_server, update_server, grant_admin, revoke_admin, set_admin_perms,
        set_everyone_perms, update_server_features, put_server_icon, delete_server_icon,
        make_standing_invite, delete_standing_invite, set_invite_code, remove_invite_code,
        pause_invites, resume_invites,
    ];
    MANAGE => [
        put_onboarding, reprompt, list_passwords, create_password, revoke_links_of,
        revoke_password, set_role_memory, create_role, set_role_display, follow_role_order,
        reorder_roles, confirm_role_order, delete_role, update_role, assign_role, unassign_role,
        update_system_messages, set_upload_expiry, transfer_admin, list_webhooks, create_webhook,
        delete_webhook, update_webhook, reset_token, widget_list, widget_create, update,
    ];
    JOIN => [
        set_leaderboard_hidden, put_answers, check_onboarding, agree_rules, pick_channels, see_welcome, complete_todo, prove_device,
    ];
    MODERATE => [
        list_member_notes, add_member_note, delete_member_note, warn_member,
        pause, list_audit, list_bans, ban_member, unban_member, kick_member, unlock_member_profile,
        reset_member_profile, moderators_without_two_factor, set_timeout, remove_timeout,
        disconnect_guest, mute_guest, unmute_guest, list_waiting, admit, admit_all, hold, restore_quarantine,
    ];

    // Anything that copies server messages to another destination has a read requirement too.
    COPY => [
        create_follow, update_follow, list_runs, list_deliveries, create_outgoing, delete_outgoing,
        update_outgoing, reset_secret, test_outgoing,
    ];
    MANAGE => [
        remove_follower, delete_follow, list_automations, get_automation, member_counters, list_outgoing,
    ];
    AUTOMATE => [
        create_automation, pause_automations, try_automation, delete_automation, update_automation,
        post_role_panel, take_over_automation, end_giveaway, reroll_giveaway,
    ];

    // Channel, DM, thread and mixed message routes. Uses refer to the resolved target.
    CHANNEL_READ => [
        channel_messages, channel_pins, channel_threads, forum_follows, forum_follows_unread,
    ];
    INBOX => [
        list_inbox, unreads,
    ];
    INBOX_MARK => [
        read_item, read_all,
    ];
    REMINDERS => [
        list_reminders,
    ];
    REMIND => [
        create_reminder, delete_reminder, snooze_reminder,
    ];
    CHANNEL_WRITE => [
        send_channel_message,
    ];
    SEND => [
        run_command,
    ];
    DM_READ => [
        list_dms, dm_messages, dm_pins, dm_threads, suggest_dm_links,
    ];
    DM_WRITE => [
        send_dm_message,
    ];
    DM_SEND => [
        open_dm, close_dm,
    ];
    NOTICE => [
        list_notices, mark_notices_seen,
    ];
    READ_AT => [
        list_scheduled, message_locations, preview_image, message_lookup, list_reactors,
        bulk_messages, thread_messages, place_locations, get_giveaway, get_poll, list_voters, search_messages, unread_count,
    ];
    SEND_AT => [
        press_component, add_reaction, get_forms, create_report, my_open, mark_read,
        mark_read_batch, mark_unread, close_poll, add_option, reopen_poll, vote, retract_vote,
    ];
    WRITE_AT => [
        create_scheduled, update_scheduled, send_scheduled_now, send_thread_message,
    ];
    SEND_AT => [
        delete_scheduled, gif_file, search_gifs, trending_gifs, link_previews, link_preview_image,
    ];
    BULK_DELETE => [
        bulk_delete, list_jobs, cancel_job,
    ];
    REMOVE => [
        delete_message, delete_embed, delete_media, remove_reaction, delete_rich_embed,
    ];
    EDIT => [
        edit_message,
    ];
    PIN => [
        pin_message, unpin_message,
    ];
    PUBLISH => [
        publish_message, unpublish_message,
    ];
    CIPHER_READ => [
        e2ee_annotations,
    ];
    CIPHER_WRITE => [
        e2ee_annotate, e2ee_remove_annotation,
    ];
    FORWARD => [
        e2ee_forward_plain,
    ];

    // Report evidence requires its own authorization even when the report is visible.
    REPORT => [
        get_report, list_reports, list_groups, export_reports,
    ];
    MODERATE => [
        patch_report, escalate, list_events, add_note, list_mutes, mute_reporter, unmute_reporter,
        server_open, bulk_resolve,
    ];
}
