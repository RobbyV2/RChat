use crate::api::PublicSettingsExt as _;
use std::time::Duration;

use super::calls::finalize_call_log;
use super::event::{Updated, WsEvent};
use super::p2p::announce_drop;
use super::{PURGE_CHUNK, evict_unviewable};

use crate::api::access::{
    presence_mode, servers_with_expired_passwords, ws_banned, ws_channel_now, ws_is_member,
    ws_member_role, ws_server_lite, ws_voice_viewable,
};
use crate::api::messages::{Quotes, load_broadcast, load_message};
use crate::api::{PublicSettings, UserRef};
use crate::db::get_user;
use crate::hub::{Aftermath, Hub, Op, Purge};
use crate::state::AppState;

/// Asks the connections on servers whose extra passwords expired in `(since, until]` to
/// recheck their access, so guests let in through those passwords are cut even when idle.
pub(crate) async fn announce_expired_passwords(
    job: crate::run::Jobs<'_>,
    since: i64,
    until: i64,
) -> sqlx::Result<()> {
    let state = job.state();
    let db = &state.read();
    for name in servers_with_expired_passwords(db, since, until).await? {
        if let Some(server) = ws_server_lite(&crate::ws::LAYER, db, &name).await? {
            state.hub.broadcast(WsEvent::ServerUpdated { server });
        }
    }
    Ok(())
}

pub(crate) async fn sweep_and_log(job: crate::run::Jobs<'_>) {
    let state = job.state();
    for end in state.hub.sweep_voice(state.limits.voice_idle_secs).await {
        finalize_call_log(state, end, false).await;
    }
}

pub async fn settle(state: &AppState, purge: Purge) {
    let Purge { ends, p2p } = purge;
    for end in ends {
        finalize_call_log(state, end, false).await;
    }
    for (user, drop) in p2p {
        announce_drop(state, &user, drop, None).await;
    }
}

/// Starts the tasks that follow up on what the hub did. Returns them.
pub fn spawn_aftermath(state: &AppState) -> Vec<tokio::task::JoinHandle<()>> {
    let mut tasks = Vec::new();
    if let Some(mut shown) = state.hub.take_shown() {
        let state = state.clone();
        tasks.push(tokio::spawn(async move {
            while let Some((user, online)) = shown.recv().await {
                crate::api::friends::tell_friends(&state, &user, online).await;
            }
        }));
    }
    if let Some(mut rx) = state.hub.take_aftermath() {
        let state = state.clone();
        tasks.push(tokio::spawn(async move {
            while let Some(job) = rx.recv().await {
                match job {
                    Aftermath::Settle(purge) => settle(&state, purge).await,
                    Aftermath::Repost(ops) => {
                        for op in ops {
                            repost(&state, op).await;
                        }
                    }
                }
            }
        }));
    }
    tasks
}

pub(crate) async fn current(state: &AppState, ev: WsEvent) -> Option<WsEvent> {
    let db = &state.read();
    match ev {
        WsEvent::Message {
            at:
                crate::ws::At {
                    server,
                    channel_id,
                    dm_id,
                    dm_users,
                },
            message,
        } => {
            let message = load_broadcast(db, message.id).await.ok().flatten()?;
            Some(WsEvent::Message {
                at: crate::ws::At {
                    server,
                    channel_id,
                    dm_id,
                    dm_users,
                },
                message: Box::new(message),
            })
        }
        WsEvent::MessageUpdated {
            server,
            channel_id,
            update,
            dm_users,
        } => {
            let message = load_broadcast(db, update.id()).await.ok().flatten()?;
            let update = match update {
                Updated::Stub(_) => {
                    Updated::stub(message.id, message.thread_root_id, message.edited_at)
                }
                Updated::Full { message: _ } => Updated::full(message),
            };
            Some(WsEvent::MessageUpdated {
                server,
                channel_id,
                update,
                dm_users,
            })
        }
        WsEvent::EmbedsResolved {
            at:
                crate::ws::At {
                    server,
                    channel_id,
                    dm_id,
                    dm_users,
                },
            message_id,
            embeds: _,
        } => {
            let message = load_broadcast(db, message_id).await.ok().flatten()?;
            Some(WsEvent::EmbedsResolved {
                at: crate::ws::At {
                    server,
                    channel_id,
                    dm_id,
                    dm_users,
                },
                message_id,
                embeds: message.embeds,
            })
        }
        WsEvent::ReactionAdded {
            at:
                crate::ws::At {
                    server,
                    channel_id,
                    dm_id,
                    dm_users,
                },
            message_id,
            thread_root_id,
            line,
            emoji,
            username,
            count: _,
        } => {
            let (stored, count) =
                crate::api::reactions::reaction_state(db, message_id, &username, &emoji)
                    .await
                    .ok()?;
            stored.then_some(WsEvent::ReactionAdded {
                at: crate::ws::At {
                    server,
                    channel_id,
                    dm_id,
                    dm_users,
                },
                message_id,
                thread_root_id,
                line,
                emoji,
                username,
                count,
            })
        }
        WsEvent::ReactionRemoved {
            at:
                crate::ws::At {
                    server,
                    channel_id,
                    dm_id,
                    dm_users,
                },
            message_id,
            thread_root_id,
            line,
            emoji,
            username,
            count: _,
        } => {
            let (stored, count) =
                crate::api::reactions::reaction_state(db, message_id, &username, &emoji)
                    .await
                    .ok()?;
            (!stored).then_some(WsEvent::ReactionRemoved {
                at: crate::ws::At {
                    server,
                    channel_id,
                    dm_id,
                    dm_users,
                },
                message_id,
                thread_root_id,
                line,
                emoji,
                username,
                count,
            })
        }
        WsEvent::PollUpdated {
            at: _,
            message_id,
            thread_root_id: _,
            created_at: _,
            poll: _,
        } => crate::api::polls::update_event(db, message_id)
            .await
            .ok()
            .flatten(),
        WsEvent::MessagePinned {
            at:
                crate::ws::At {
                    server,
                    channel_id,
                    dm_id,
                    dm_users,
                },
            message_id,
            pinned_at: _,
            pinned_by,
        } => {
            let pinned_at = crate::api::pins::pinned_at(db, message_id).await.ok()??;
            Some(WsEvent::MessagePinned {
                at: crate::ws::At {
                    server,
                    channel_id,
                    dm_id,
                    dm_users,
                },
                message_id,
                pinned_at,
                pinned_by,
            })
        }
        WsEvent::MessageUnpinned {
            at:
                crate::ws::At {
                    server,
                    channel_id,
                    dm_id,
                    dm_users,
                },
            message_id,
        } => match crate::api::pins::pinned_at(db, message_id).await.ok()? {
            Some(_) => None,
            None => Some(WsEvent::MessageUnpinned {
                at: crate::ws::At {
                    server,
                    channel_id,
                    dm_id,
                    dm_users,
                },
                message_id,
            }),
        },
        WsEvent::FollowsChanged { channel_id, .. } => {
            crate::api::follows::counts_event(db, channel_id, false)
                .await
                .ok()
                .flatten()
        }
        WsEvent::FollowersChanged { channel_id, .. } => {
            crate::api::follows::counts_event(db, channel_id, true)
                .await
                .ok()
                .flatten()
        }
        WsEvent::MessagePublished { channel_id, id, .. }
        | WsEvent::MessageUnpublished { channel_id, id, .. } => {
            crate::api::follows::publication_event(db, channel_id, id)
                .await
                .ok()
                .flatten()
        }
        WsEvent::ChannelCreated { server, channel } => {
            let (owner, channel) = ws_channel_now(&crate::ws::LAYER, db, channel.id)
                .await
                .ok()
                .flatten()?;
            (owner == server).then_some(WsEvent::ChannelCreated { server, channel })
        }
        WsEvent::ChannelRenamed { server, channel } => {
            let (owner, channel) = ws_channel_now(&crate::ws::LAYER, db, channel.id)
                .await
                .ok()
                .flatten()?;
            (owner == server).then_some(WsEvent::ChannelRenamed { server, channel })
        }
        WsEvent::ChannelUpdated { server, channel } => {
            let (owner, channel) = ws_channel_now(&crate::ws::LAYER, db, channel.id)
                .await
                .ok()
                .flatten()?;
            (owner == server).then_some(WsEvent::ChannelUpdated { server, channel })
        }
        WsEvent::LayoutChanged {
            server,
            layout,
            created,
            deleted,
            before,
            after,
        } => {
            let current = crate::api::categories::current_layout(db, &server)
                .await
                .ok()
                .flatten()?;
            Some(WsEvent::LayoutChanged {
                server,
                after: after.or_else(|| (*layout != current).then_some(layout)),
                layout: current.into(),
                created,
                deleted,
                before,
            })
        }
        WsEvent::ServerCreated { server } => {
            let server = ws_server_lite(&crate::ws::LAYER, db, &server.name)
                .await
                .ok()
                .flatten()?;
            Some(WsEvent::ServerCreated { server })
        }
        WsEvent::ServerRenamed { old_name, server } => {
            let reused = old_name != server.name
                && !matches!(
                    ws_server_lite(&crate::ws::LAYER, db, &old_name).await,
                    Ok(None)
                );
            let server = ws_server_lite(&crate::ws::LAYER, db, &server.name)
                .await
                .ok()
                .flatten()?;
            (!reused).then_some(WsEvent::ServerRenamed { old_name, server })
        }
        WsEvent::ServerUpdated { server } => {
            let server = ws_server_lite(&crate::ws::LAYER, db, &server.name)
                .await
                .ok()
                .flatten()?;
            Some(WsEvent::ServerUpdated { server })
        }
        WsEvent::ServerDeleted { name } => match ws_server_lite(&crate::ws::LAYER, db, &name).await
        {
            Ok(Some(_)) => None,
            Ok(None) | Err(_) => Some(WsEvent::ServerDeleted { name }),
        },
        WsEvent::MemberJoined { server, member } => {
            match ws_is_member(&crate::ws::LAYER, db, &server, &member.user.username).await {
                Ok(true) => Some(WsEvent::MemberJoined { server, member }),
                Ok(false) | Err(_) => None,
            }
        }
        WsEvent::MemberLeft { server, username } => {
            match ws_is_member(&crate::ws::LAYER, db, &server, &username).await {
                Ok(true) => {
                    evict_unviewable(state, &server, None).await;
                    None
                }
                Ok(false) | Err(_) => Some(WsEvent::MemberLeft { server, username }),
            }
        }
        WsEvent::MemberKicked {
            server,
            username,
            banned,
        } => match ws_is_member(&crate::ws::LAYER, db, &server, &username).await {
            Ok(true) => {
                evict_unviewable(state, &server, None).await;
                None
            }
            Ok(false) | Err(_) => Some(WsEvent::MemberKicked {
                server,
                username,
                banned,
            }),
        },
        WsEvent::MembersChanged {
            server,
            joined,
            left,
        } => {
            // A later move may have reversed some of the batch while the bus
            // was unavailable. Never grant a stale voice or presence scope.
            let mut present = Vec::new();
            let mut gone = Vec::new();
            for name in joined {
                if matches!(
                    ws_is_member(&crate::ws::LAYER, &state.db, &server, &name).await,
                    Ok(true)
                ) {
                    present.push(name);
                }
            }
            for name in left {
                if !matches!(
                    ws_is_member(&crate::ws::LAYER, &state.db, &server, &name).await,
                    Ok(true)
                ) {
                    gone.push(name);
                }
            }
            Some(WsEvent::MembersChanged {
                server,
                joined: crate::bounded::Bounded::cut(present),
                left: crate::bounded::Bounded::cut(gone),
            })
        }
        WsEvent::MembersPurged { server, usernames } => {
            let mut gone = Vec::new();
            let mut stayed = false;
            for username in usernames {
                match ws_is_member(&crate::ws::LAYER, db, &server, &username).await {
                    Ok(true) => stayed = true,
                    Ok(false) | Err(_) => gone.push(username),
                }
            }
            if stayed {
                evict_unviewable(state, &server, None).await;
            }
            (!gone.is_empty()).then_some(WsEvent::MembersPurged {
                server,
                usernames: crate::bounded::Bounded::cut(gone),
            })
        }
        WsEvent::ServerBanned { server, username } => {
            match ws_banned(&crate::ws::LAYER, db, &server, &username).await {
                Ok(true) => Some(WsEvent::ServerBanned { server, username }),
                Ok(false) | Err(_) => None,
            }
        }
        WsEvent::PresenceMode {
            username,
            appear_offline: _,
            seq: _,
        } => {
            let (appear_offline, seq) = presence_mode(&state.db, &username).await.ok().flatten()?;
            Some(WsEvent::PresenceMode {
                username,
                appear_offline,
                seq,
            })
        }
        WsEvent::RoleUpdated { server, role } => {
            let role = crate::api::servers::role_in(db, &server, role.id)
                .await
                .ok()
                .flatten()?;
            Some(WsEvent::RoleUpdated { server, role })
        }
        WsEvent::RolesReordered {
            server,
            order: _,
            display: _,
            version: _,
        } => {
            let (order, display, version) = crate::api::servers::role_places(db, &server)
                .await
                .ok()
                .flatten()?;
            Some(WsEvent::RolesReordered {
                server,
                order,
                display,
                version,
            })
        }
        WsEvent::MemberRolesChanged {
            server,
            username,
            role_ids: _,
        } => {
            let role_ids = crate::api::servers::member_role_ids(db, &server, &username)
                .await
                .ok()
                .flatten()?;
            Some(WsEvent::MemberRolesChanged {
                server,
                username,
                role_ids,
            })
        }
        WsEvent::AdminChanged {
            server,
            username,
            is_admin: _,
            perms: _,
        } => {
            let (is_admin, perms) = ws_member_role(&crate::ws::LAYER, db, &server, &username)
                .await
                .ok()
                .flatten()?;
            Some(WsEvent::AdminChanged {
                server,
                username,
                is_admin,
                perms,
            })
        }
        WsEvent::MemberProfile {
            server,
            username,
            profile: _,
            bio,
            view_only,
        } => {
            let profile = crate::api::profiles::look_of(db, &server, &username)
                .await
                .ok()?;
            Some(WsEvent::MemberProfile {
                server,
                username,
                profile,
                bio,
                view_only,
            })
        }
        WsEvent::UserUpdated { user, scope } => {
            let user = get_user(db, &user.username).await.ok().flatten()?;
            Some(WsEvent::UserUpdated {
                user: UserRef::from(&user),
                scope,
            })
        }
        WsEvent::UserRegistered { user } => {
            let user = get_user(db, &user.username).await.ok().flatten()?;
            Some(WsEvent::UserRegistered {
                user: UserRef::from(&user),
            })
        }
        WsEvent::Banned { username } => match get_user(db, &username).await {
            Ok(Some(_)) => None,
            Ok(None) | Err(_) => Some(WsEvent::Banned { username }),
        },
        WsEvent::SiteAdminChanged {
            username: Some(name),
            uid: Some(uid),
            ..
        } => {
            let user = get_user(&state.db, &name).await.ok().flatten()?;
            (user.uid == uid).then(|| {
                crate::api::access_profiles::events::admin(uid, &name, user.staff().is_some())
            })
        }
        WsEvent::SettingsChanged { settings: _ } => Some(WsEvent::SettingsChanged {
            settings: PublicSettings::load(db).await,
        }),
        WsEvent::BrandChanged { brand: _ } => Some(WsEvent::BrandChanged {
            brand: crate::api::policy::Policy::load(db).await.brand.view(),
        }),
        WsEvent::RtcSignal {
            to,
            from,
            channel_id,
            dm_id,
            payload,
        } => state
            .hub
            .rtc_shared(&from, &to, channel_id, dm_id)
            .then_some(WsEvent::RtcSignal {
                to,
                from,
                channel_id,
                dm_id,
                payload,
            }),
        WsEvent::Typing {
            at: _,
            scope: _,
            username: _,
            display_name: _,
            until: _,
        } => None,
        other => Some(other),
    }
}

async fn repost_event(state: &AppState, event: WsEvent) {
    loop {
        let Some(ev) = current(state, event.clone()).await else {
            return;
        };
        let WsEvent::Message {
            at:
                crate::ws::At {
                    server,
                    channel_id,
                    dm_id,
                    dm_users,
                },
            message,
        } = &ev
        else {
            state.hub.broadcast(ev);
            return;
        };
        let id = message.id;
        let deleted = WsEvent::MessageDeleted {
            at: crate::ws::At {
                server: server.clone(),
                channel_id: *channel_id,
                dm_id: *dm_id,
                dm_users: dm_users.clone(),
            },
            id,
            thread_root_id: message.thread_root_id,
            notice: Some(crate::api::access::is_membership_notice(&message.kind)),
        };
        if state.hub.broadcast_confirmed(ev).await {
            if matches!(
                load_message(&state.read(), id, Quotes::Skip).await,
                Ok(None)
            ) {
                state.hub.broadcast(deleted);
            }
            return;
        }
    }
}

pub(crate) async fn repost(state: &AppState, op: Op) {
    match op {
        Op::Broadcast { event } => repost_event(state, event).await,
        Op::ForceOffline { server, user } => {
            if !ws_is_member(&crate::ws::LAYER, &state.db, &server, &user)
                .await
                .unwrap_or(false)
            {
                state.hub.force_offline(&server, &user);
            }
        }
        Op::EvictVoice {
            user: _,
            channel_id: _,
            reason: Some(_),
        } => crate::ws::end_switched_off(state).await,
        Op::EvictVoice {
            user,
            channel_id,
            reason: None,
        } => {
            let allowed = match ws_channel_now(&crate::ws::LAYER, &state.read(), channel_id).await {
                Ok(Some((server, _))) => {
                    ws_voice_viewable(&crate::ws::LAYER, &state.read(), &server, channel_id, &user)
                        .await
                }
                Ok(None) | Err(_) => false,
            };
            if !allowed {
                state.hub.evict_voice(&user, channel_id);
            }
        }
        Op::VoiceKick {
            user,
            server,
            reason,
            block_ms,
            addr,
        } => state.hub.kick_from_voice(
            &user,
            &server,
            addr.as_deref(),
            &reason,
            Duration::from_millis(u64::try_from(block_ms).unwrap_or(0)),
        ),
        Op::VoiceHush {
            user,
            server,
            muted,
            addr,
        } => state.hub.hush_voice(&user, &server, addr.as_deref(), muted),
        _ => {}
    }
}

pub fn announce_purge(hub: &Hub, server: &str, usernames: &[String]) {
    for chunk in usernames.chunks(PURGE_CHUNK) {
        hub.broadcast(WsEvent::MembersPurged {
            server: server.to_string(),
            usernames: crate::bounded::Bounded::cut(chunk.to_vec()),
        });
    }
}

pub async fn depart(state: &AppState) {
    let wait = Duration::from_secs(3);
    if let Ok(Some(purge)) = tokio::time::timeout(wait, state.hub.depart()).await {
        let _ = tokio::time::timeout(wait, settle(state, purge)).await;
    }
    let _ = tokio::time::timeout(wait, state.hub.flush()).await;
}
