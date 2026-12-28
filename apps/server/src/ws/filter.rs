use std::collections::HashSet;

use tokio::time::Instant;

use super::access::{Access, InThread, Rooted, channel_gate, deleted_gate};
use super::audience::Audience;
use super::conn::{forget_server, join, leave};
use super::event::{EditStub, Updated, WsEvent};

use crate::api::access::{
    typing_scope, ws_is_member, ws_sees_automations, ws_sees_reports, ws_sees_room_event,
    ws_sees_timeouts, ws_sees_waiting,
};
use crate::db::MediaKind;
use crate::state::AppState;

/// Seconds after which a `message` event is checked against the read-history floor.
const REPLAY_AGE: i64 = 2;

pub(super) fn self_grant<'a>(ev: &'a WsEvent, me: Option<&str>) -> Option<&'a str> {
    match ev {
        WsEvent::MemberJoined { server, member } if Some(member.user.username.as_str()) == me => {
            Some(server.as_str())
        }
        WsEvent::ServerCreated { server } if me.is_some() && server.creator.as_deref() == me => {
            Some(server.name.as_str())
        }
        _ => None,
    }
}

pub(super) async fn on_event(
    state: &AppState,
    conn: u64,
    access: &mut Access,
    ev: &WsEvent,
) -> Option<bool> {
    if !access.past_deadlines(state, conn).await {
        return None;
    }
    if matches!(
        ev,
        WsEvent::ServerCreated { .. }
            | WsEvent::ServerRenamed { .. }
            | WsEvent::ServerUpdated { .. }
            | WsEvent::ServerDeleted { .. }
            | WsEvent::UserRegistered { .. }
            | WsEvent::ReportsChanged { server: None, .. }
            | WsEvent::SiteAdminChanged { .. }
    ) && !matches!(ev, WsEvent::SiteAdminChanged { uid: Some(uid), .. } if Some(*uid) == access.uid)
        && !access.admin_live(state).await
    {
        return None;
    }
    if let WsEvent::PolicyChanged { .. } = ev {
        if !access.wants(ev) {
            return Some(false);
        }
        access.who.forget();
        access.hosted_scope = None;
        // Read the committed memberships and profile on the writer. Check the
        // routing key again in case a newer assignment has already won.
        if !access.refresh_on(state, conn, &state.db).await {
            return None;
        }
        access.remote.refresh_visibility();
        return Some(access.wants(ev));
    }
    // A message can expire between acceptance and delivery, including on the bus.
    // Deletions must still reach clients that have an older copy.
    let expires_at = match ev {
        WsEvent::Message { message, .. }
        | WsEvent::MessageUpdated {
            update: Updated::Full { message },
            ..
        } => message.expires_at,
        WsEvent::ReactionAdded { line, .. } | WsEvent::ReactionRemoved { line, .. } => {
            line.and_then(|line| line.expires_at)
        }
        _ => None,
    };
    if expires_at.is_some_and(|end| end <= state.clock.unix()) {
        return Some(false);
    }
    if let (Some(server), Some(user)) = (self_grant(ev, access.user.as_deref()), &access.user) {
        let started = Instant::now();
        match ws_is_member(&crate::ws::LAYER, &state.read(), server, user).await {
            Ok(true) => {}
            Ok(false) => return Some(false),
            Err(e) => return access.hold(e, started).then_some(false),
        }
    }
    if let WsEvent::Remote {
        host,
        channel_id: 0,
        target,
        ev,
    } = ev
        && let Some(user) = target.strip_prefix("/member/")
    {
        if access.user.as_deref() != Some(user) || access.retry.pending() || ev["type"] != "resync"
        {
            return Some(false);
        }
        access.remote.prune(state, user, access.uid?, host).await;
        access.topics_dirty = true;
        return Some(true);
    }
    let mut deliver = access.wants(ev);
    if deliver && matches!(ev, WsEvent::Remote { .. }) {
        let user = access.user.as_deref()?;
        return Some(crate::fed::servers::stream::allows(state, user, access.uid?, ev).await);
    }
    if deliver
        && let WsEvent::MemberTimeout {
            server,
            username,
            until: _,
            remaining: _,
            reason: _,
        } = ev
        && let Some(me) = access.user.as_deref()
        && me != username
    {
        let started = Instant::now();
        match ws_sees_timeouts(
            &crate::ws::LAYER,
            &state.read(),
            server,
            me,
            access.site_admin,
        )
        .await
        {
            Ok(sees) => deliver = sees,
            Err(e) => return access.hold(e, started).then_some(false),
        }
    }
    if deliver
        && let WsEvent::PendingCount { server, count: _ } = ev
        && let Some(me) = access.user.as_deref()
    {
        let started = Instant::now();
        match ws_sees_waiting(&crate::ws::LAYER, &state.read(), server, me).await {
            Ok(sees) => deliver = sees,
            Err(e) => return access.hold(e, started).then_some(false),
        }
    }
    if deliver
        && let WsEvent::AutomationsChanged { server, version: _ } = ev
        && let Some(me) = access.user.as_deref()
    {
        let started = Instant::now();
        match ws_sees_automations(&crate::ws::LAYER, &state.read(), server, me).await {
            Ok(sees) => deliver = sees,
            Err(e) => return access.hold(e, started).then_some(false),
        }
    }
    if deliver
        && let WsEvent::ReportsChanged {
            server: Some(server),
            about: _,
            channel,
        } = ev
        && let Some(me) = access.user.as_deref()
    {
        let started = Instant::now();
        match ws_sees_reports(&crate::ws::LAYER, &state.read(), server, me, *channel).await {
            Ok(sees) => deliver = sees,
            Err(e) => return access.hold(e, started).then_some(false),
        }
    }
    if deliver
        && let WsEvent::FollowsChanged { server, .. } | WsEvent::FollowersChanged { server, .. } =
            ev
    {
        let since = Instant::now();
        match crate::api::access::ws_follow_manager(
            &crate::ws::LAYER,
            &state.read(),
            server,
            access.user.as_deref(),
            matches!(ev, WsEvent::FollowersChanged { .. }),
        )
        .await
        {
            Ok(allowed) => deliver = allowed,
            Err(error) => return access.hold(error, since).then_some(false),
        }
    }
    let known = match ev {
        WsEvent::ChannelDeleted {
            server,
            channel_id,
            rules: _,
        } => access
            .seen(*channel_id)
            .map(|(owner, view)| view && owner == server),
        _ => None,
    };
    track(ev, access);
    if access.roster_dirty {
        access.note_closed(&state.read()).await;
    }
    if let WsEvent::MemberLeft { server, username }
    | WsEvent::MemberKicked {
        server,
        username,
        banned: false,
    } = ev
        && access.user.as_deref() == Some(username.as_str())
        && !access.recheck(state, conn, server).await
    {
        return None;
    }
    if let WsEvent::ServerRenamed {
        old_name: _,
        server,
    }
    | WsEvent::ServerUpdated { server }
    | WsEvent::ServerCreated { server } = ev
        && !access.recheck(state, conn, &server.name).await
    {
        return None;
    }
    if let WsEvent::ServerRenamed {
        old_name: _,
        server,
    }
    | WsEvent::ServerUpdated { server } = ev
    {
        deliver &= access.site_admin || access.held(&server.name);
    }
    if access.retry.pending() {
        deliver &= access.wants(ev);
    }
    let audience = super::audience::of(ev);
    if deliver && let Some((server, cid)) = audience.channel() {
        deliver = if matches!(audience, Audience::Schedule { .. }) {
            // A cached channel grant can include waiting-room or temporary staff access.
            let Some(username) = access.user.as_deref() else {
                return Some(false);
            };
            let started = Instant::now();
            match ws_sees_room_event(&crate::ws::LAYER, &state.db, username, ev).await {
                Ok(sees) => sees,
                Err(e) => return access.hold(e, started).then_some(false),
            }
        } else {
            channel_gate(state, access, server, cid).await?
        };
        // Use the original line's time for every change. An old bus event without a time
        // can reach only readers whose channel history has no lower bound.
        let origin = match ev {
            WsEvent::ReactionAdded { line, .. } | WsEvent::ReactionRemoved { line, .. } => {
                Some(line.map(|line| line.created_at))
            }
            WsEvent::PollUpdated { created_at, .. }
            | WsEvent::MessagePublished { created_at, .. }
            | WsEvent::MessageUnpublished { created_at, .. } => Some(Some(*created_at)),
            // A live message is newer than any floor. A replay after an outage may be older.
            WsEvent::Message { message, .. }
                if message.created_at < state.clock.unix() - REPLAY_AGE =>
            {
                Some(Some(message.created_at))
            }
            _ => None,
        };
        if deliver && let Some(at) = origin {
            deliver = access
                .floor(state, server, cid)
                .await
                .is_some_and(|floor| floor.is_none_or(|floor| at.is_some_and(|at| at >= floor)));
        }
    }
    // Someone without read history of a channel reads a thread only when its root is from
    // their join on, as through the access gate.
    if deliver
        && let Some((server, cid)) = audience.channel()
        && let Some(thread) = event_thread(ev)
    {
        deliver = match access.floor(state, server, cid).await {
            Some(Some(floor)) => {
                let started = Instant::now();
                match access.rooted(&state.read(), thread).await {
                    Ok(Rooted::Top) => true,
                    Ok(Rooted::At(at)) => at >= floor,
                    Ok(Rooted::Gone) => false,
                    Err(e) => return access.hold(e, started).then_some(false),
                }
            }
            Some(None) => true,
            None => false,
        };
    }
    if deliver
        && let WsEvent::ChannelDeleted {
            server,
            channel_id: _,
            rules,
        } = ev
    {
        deliver = deleted_gate(state, access, server, known, rules.as_ref()).await?;
    }
    if deliver {
        deliver = !hosting_via_who(access, ev);
    }
    Some(deliver)
}

// Hosted ids are read capabilities, and the broadcast of a hoster goes to all who share a server
// with them. So others learn about hosting only through p2p_who: filtered to the ids they can
// read. Answers carry no peer ids: a peer id reaches a reader only through a p2p release.
fn hosting_via_who(access: &mut Access, ev: &WsEvent) -> bool {
    let me = access.user.as_deref();
    match ev {
        WsEvent::P2pAvailability {
            hoster,
            peer_id: _,
            ids: _,
            online: true,
            scope_servers: _,
            scope_users: _,
        } if me != Some(hoster.as_str()) => {
            access.who.soon(hoster, Instant::now());
            true
        }
        WsEvent::Message { at: _, message } => {
            if let Some(media) = &message.media
                && media.kind == MediaKind::P2p
                && let Some(hoster) = &media.hoster
                && me != Some(hoster.as_str())
            {
                access.who.media.remove(&(hoster.clone(), media.id.clone()));
                access.who.soon(hoster, Instant::now());
            }
            false
        }
        _ => false,
    }
}

pub(super) fn track(ev: &WsEvent, access: &mut Access) {
    let me = access.user.as_deref();
    match ev {
        WsEvent::MemberJoined { server, member } => {
            if Some(member.user.username.as_str()) == me {
                join(access, server.clone());
            }
        }
        WsEvent::MemberLeft { server, username }
        | WsEvent::MemberKicked {
            server,
            username,
            banned: false,
        } => {
            if Some(username.as_str()) == me {
                leave(access, server);
            }
        }
        WsEvent::MemberKicked {
            server,
            username,
            banned: true,
        }
        | WsEvent::ServerBanned { server, username } => {
            if Some(username.as_str()) == me {
                leave(access, server);
                access.subs.remove(server);
                access.grants.remove(server);
                if access.looking.as_deref() == Some(server.as_str()) {
                    access.looking = None;
                }
            }
        }
        WsEvent::MembersPurged { server, usernames } => {
            if me.is_some_and(|me| usernames.iter().any(|u| u == me)) {
                leave(access, server);
            }
        }
        WsEvent::ServerCreated { server } => {
            if server.creator.as_deref() == me {
                join(access, server.name.clone());
            }
        }
        WsEvent::PresenceChoice {
            username,
            server,
            choice: _,
        } => {
            if Some(username.as_str()) == me && access.member_servers.contains(server) {
                access.unread_rules.push(server.clone());
            }
        }
        WsEvent::AdminChanged {
            server,
            username,
            is_admin: _,
            perms: _,
        }
        | WsEvent::MemberRolesChanged {
            server,
            username,
            role_ids: _,
        } => {
            if Some(username.as_str()) == me {
                forget_server(access, server);
            }
        }
        WsEvent::RolesChanged { server } | WsEvent::OnboardingChanged { server, version: _ } => {
            forget_server(access, server)
        }
        WsEvent::MemberGate {
            server,
            username,
            state,
            missing: _,
        } => {
            if Some(username.as_str()) == me {
                access.gate_changed(server, state);
                forget_server(access, server);
            }
        }
        WsEvent::ChannelPermsChanged {
            server: _,
            channel_id,
        }
        | WsEvent::ChannelDeleted {
            server: _,
            channel_id,
            rules: _,
        } => {
            access.viewable.remove(channel_id);
            access.floors.clear();
            access.who.forget();
        }
        WsEvent::ChannelsPermsChanged {
            server: _,
            channel_ids,
        } => {
            for id in channel_ids {
                access.viewable.remove(id);
            }
            access.floors.clear();
            access.who.forget();
        }
        WsEvent::ServerRenamed { old_name, server } => {
            access.topics_dirty |= access.held(old_name);
            if access.member_servers.remove(old_name) {
                access.member_servers.insert(server.name.clone());
                access.rename_rules(old_name, &server.name);
                access.moved.extend([old_name.clone(), server.name.clone()]);
                access.hosted_scope = None;
            }
            if access.subs.remove(old_name) {
                access.subs.insert(server.name.clone());
            }
            access.closed.remove(old_name);
            access.note_option(&server.name, server.members_visible);
            if let Some(at) = access.deadlines.remove(old_name) {
                access.deadlines.insert(server.name.clone(), at);
            }
            if let Some(grant) = access.grants.remove(old_name) {
                access.grants.insert(server.name.clone(), grant);
            }
            for slot in [&mut access.viewing, &mut access.peek, &mut access.looking] {
                if slot.as_deref() == Some(old_name.as_str()) {
                    *slot = Some(server.name.clone());
                }
            }
            forget_server(access, old_name);
        }
        WsEvent::ServerUpdated { server } => {
            access.note_option(&server.name, server.members_visible);
            access.note_can_hide(
                &server.name,
                crate::api::access::members_can_hide(&server.features),
            );
            forget_server(access, &server.name);
        }
        WsEvent::StaffViewOpened {
            username,
            channel_id,
        } => {
            if Some(username.as_str()) == me {
                access.viewable.remove(channel_id);
                access.floors.remove(channel_id);
                access.who.forget();
            }
        }
        WsEvent::ServerDeleted { name } => {
            access.topics_dirty |= access.held(name);
            if access.member_servers.remove(name) {
                access.moved.push(name.clone());
                access.hosted_scope = None;
            }
            access.forget_rules(name);
            access.subs.remove(name);
            access.closed.remove(name);
            if access.viewing.as_deref() == Some(name.as_str()) {
                access.viewing = None;
            }
            if access.looking.as_deref() == Some(name.as_str()) {
                access.looking = None;
            }
            forget_server(access, name);
        }
        _ => {}
    }
    access.tidy_peek();
}

/// The thread a channel event is about, for the read-history rule: the root it names (a reply,
/// its edit, reactions, deletion, poll or typing), or the message whose thread is looked up
/// (embeds and media). `None` for events outside any thread.
pub(super) fn event_thread(ev: &WsEvent) -> Option<InThread> {
    match ev {
        WsEvent::Message { at: _, message } => message.thread_root_id.map(InThread::Root),
        WsEvent::MessageUpdated {
            server: _,
            channel_id: _,
            update,
            dm_users: _,
        } => match update {
            Updated::Stub(EditStub {
                id: _,
                thread_root_id,
                edited_at: _,
                stub: _,
            }) => thread_root_id.map(InThread::Root),
            Updated::Full { message } => message.thread_root_id.map(InThread::Root),
        },
        WsEvent::MessageDeleted {
            at: _,
            id: _,
            thread_root_id,
            notice: _,
        }
        | WsEvent::MessagesDeleted {
            at: _,
            thread_root_id,
            ids: _,
            created: _,
            notices: _,
        }
        | WsEvent::ReactionAdded {
            at: _,
            message_id: _,
            thread_root_id,
            line: _,
            emoji: _,
            username: _,
            count: _,
        }
        | WsEvent::ReactionRemoved {
            at: _,
            message_id: _,
            thread_root_id,
            line: _,
            emoji: _,
            username: _,
            count: _,
        }
        | WsEvent::PollUpdated {
            at: _,
            message_id: _,
            thread_root_id,
            created_at: _,
            poll: _,
        } => thread_root_id.map(InThread::Root),
        WsEvent::MediaRemoved {
            at: _,
            message_id,
            removed_by_author: _,
        }
        | WsEvent::EmbedsResolved {
            at: _,
            message_id,
            embeds: _,
        }
        | WsEvent::EmbedsRemoved {
            at: _,
            message_id,
            ord: _,
            banner: _,
        } => Some(InThread::Of(*message_id)),
        WsEvent::Typing {
            at: _,
            scope,
            username: _,
            display_name: _,
            until: _,
        } => match typing_scope(scope) {
            Some(("t", root)) => Some(InThread::Root(root)),
            Some(_) | None => None,
        },
        _ => None,
    }
}

pub(super) fn wants(
    ev: &WsEvent,
    me: Option<&str>,
    is_site_admin: bool,
    member_servers: &HashSet<String>,
    subs: &HashSet<String>,
) -> bool {
    let in_server = |s: &String| member_servers.contains(s) || subs.contains(s);
    let scoped = |server: &Option<String>, dm_users: &Option<Vec<String>>| match server {
        Some(s) => in_server(s),
        None => match (me, dm_users) {
            (Some(user), Some(list)) => list.iter().any(|u| u == user),
            (_, _) => false,
        },
    };
    match ev {
        // Only the connection's own follows decide these (`RoomFollows::wants`).
        WsEvent::RoomContent {
            publication: _,
            channel: _,
            message: _,
        }
        | WsEvent::RoomUpdated { publication: _ } => false,
        WsEvent::Message { at, message } if message.kind == "stage_start" => {
            me.is_some()
                && at
                    .server
                    .as_ref()
                    .is_some_and(|name| member_servers.contains(name))
        }
        WsEvent::Message { at, .. }
        | WsEvent::MessageDeleted { at, .. }
        | WsEvent::MessagesDeleted { at, .. }
        | WsEvent::MediaRemoved { at, .. }
        | WsEvent::EmbedsResolved { at, .. }
        | WsEvent::EmbedsRemoved { at, .. }
        | WsEvent::ReactionAdded { at, .. }
        | WsEvent::ReactionRemoved { at, .. }
        | WsEvent::PollUpdated { at, .. }
        | WsEvent::MessagePinned { at, .. }
        | WsEvent::MessageUnpinned { at, .. }
        | WsEvent::E2eeAnnotation { at, .. }
        | WsEvent::E2eeAnnotationRemoved { at, .. }
        | WsEvent::VoiceEnded { at, .. } => scoped(&at.server, &at.dm_users),
        WsEvent::MessageUpdated {
            server: Some(server),
            channel_id: _,
            update: _,
            dm_users: _,
        } => in_server(server),
        WsEvent::MessageUpdated {
            server: None,
            channel_id: _,
            update: _,
            dm_users,
        } => me.is_some_and(|user| dm_users.iter().any(|u| u == user)),
        WsEvent::FollowsChanged {
            server,
            channel_id: _,
            counts: _,
        }
        | WsEvent::FollowersChanged {
            server,
            channel_id: _,
            count: _,
        }
        | WsEvent::MessagePublished {
            server,
            channel_id: _,
            id: _,
            published_at: _,
            created_at: _,
        }
        | WsEvent::MessageUnpublished {
            server,
            channel_id: _,
            id: _,
            created_at: _,
        } => in_server(server),
        WsEvent::ChannelCreated { server, channel: _ }
        | WsEvent::ChannelRenamed { server, channel: _ }
        | WsEvent::ChannelUpdated { server, channel: _ } => in_server(server),
        WsEvent::ChannelDeleted {
            server,
            channel_id: _,
            rules: _,
        } => in_server(server),
        WsEvent::MemberJoined { server, member } => {
            in_server(server) || Some(member.user.username.as_str()) == me
        }
        WsEvent::MemberLeft { server, username }
        | WsEvent::MemberKicked {
            server,
            username,
            banned: _,
        } => in_server(server) || Some(username.as_str()) == me,
        WsEvent::MembersPurged { server, usernames } => {
            in_server(server) || me.is_some_and(|user| usernames.iter().any(|u| u == user))
        }
        WsEvent::AdminChanged {
            server,
            username: _,
            is_admin: _,
            perms: _,
        } => in_server(server),
        WsEvent::RolesChanged { server }
        | WsEvent::UploadExpiryChanged { server }
        | WsEvent::OnboardingChanged { server, version: _ } => in_server(server),
        WsEvent::RoleUpdated { server, role: _ }
        | WsEvent::RolesReordered {
            server,
            order: _,
            display: _,
            version: _,
        } => in_server(server),
        WsEvent::MemberRolesChanged {
            server,
            username,
            role_ids: _,
        } => in_server(server) || Some(username.as_str()) == me,
        WsEvent::ChannelPermsChanged {
            server,
            channel_id: _,
        }
        | WsEvent::ChannelsPermsChanged {
            server,
            channel_ids: _,
        } => in_server(server),
        WsEvent::LayoutChanged {
            server,
            layout: _,
            created: _,
            deleted: _,
            before: _,
            after: _,
        } => in_server(server),
        WsEvent::UserUpdated { user, scope } => {
            Some(user.username.as_str()) == me
                || scope
                    .servers
                    .iter()
                    .chain(scope.views.iter())
                    .any(in_server)
                || me.is_some_and(|me| scope.users.iter().any(|u| u == me))
        }
        WsEvent::UserRegistered { user: _ } => is_site_admin,
        WsEvent::PresenceChanged {
            server,
            username: _,
            online: _,
            online_count: _,
        } => in_server(server),
        WsEvent::PresenceSnapshot {
            server: _,
            online: _,
            online_count: _,
        } => false,
        WsEvent::ServerBanned {
            server: _,
            username,
        }
        | WsEvent::PresenceMode {
            username,
            appear_offline: _,
            seq: _,
        }
        | WsEvent::PresenceChoice {
            username,
            server: _,
            choice: _,
        }
        | WsEvent::ReadUpdated {
            username,
            scope: _,
            last_read: _,
            pings_until: _,
        }
        | WsEvent::ReadMarkedUnread {
            username,
            scope: _,
            last_read: _,
        }
        | WsEvent::Ping { username, ping: _ }
        | WsEvent::PingCount {
            username,
            scope: _,
            pings: _,
            pings_until: _,
            mention_until: _,
            thread_pings: _,
        }
        | WsEvent::DmClosed { username, dm_id: _ }
        | WsEvent::DmReopened { username, dm_id: _ }
        | WsEvent::GroupPingsSeen {
            username,
            scope: _,
            message_ids: _,
        }
        | WsEvent::UserBlocked {
            username,
            blocked: _,
        }
        | WsEvent::UserUnblocked {
            username,
            blocked: _,
        }
        | WsEvent::PollVoted {
            username,
            message_id: _,
        }
        | WsEvent::BulkDeleteProgress { username, job: _ }
        | WsEvent::P2pHookQueued {
            username,
            hook_id: _,
            pending: _,
        }
        | WsEvent::Notice {
            username,
            notice: _,
        }
        | WsEvent::SecurityNotice { username, kind: _ }
        | WsEvent::ScheduledUpdated {
            username,
            scheduled: _,
        }
        | WsEvent::ScheduledRemoved {
            username,
            id: _,
            sent_message_id: _,
        }
        | WsEvent::StaffViewOpened {
            username,
            channel_id: _,
        }
        | WsEvent::SealJobProgress { username, job: _ }
        | WsEvent::MemberGate {
            server: _,
            username,
            state: _,
            missing: _,
        }
        | WsEvent::FriendRequestAdded {
            username,
            request: _,
        }
        | WsEvent::FriendRequestRemoved { username, other: _ }
        | WsEvent::FriendAdded {
            username,
            friend: _,
        }
        | WsEvent::FriendRemoved {
            username,
            friend: _,
        }
        | WsEvent::FriendPresence {
            username,
            friend: _,
            online: _,
        }
        | WsEvent::ApplicationChanged {
            username,
            application: _,
        }
        | WsEvent::GrantsChanged { username }
        | WsEvent::SessionsChanged { username }
        | WsEvent::TwoFactorChanged { username, on: _ }
        | WsEvent::ProtectionsChanged {
            username,
            restricted: _,
            next: _,
        }
        | WsEvent::PrivacyChanged {
            username,
            privacy: _,
        } => Some(username.as_str()) == me,
        WsEvent::ServerCreated { server } => {
            is_site_admin || (me.is_some() && server.creator.as_deref() == me)
        }
        WsEvent::ServerRenamed {
            old_name,
            server: _,
        } => is_site_admin || in_server(old_name),
        WsEvent::ServerUpdated { server } => is_site_admin || in_server(&server.name),
        WsEvent::ServerDeleted { name } => is_site_admin || in_server(name),
        WsEvent::Banned { username } => Some(username.as_str()) == me,
        WsEvent::SettingsChanged { settings: _ } | WsEvent::BrandChanged { brand: _ } => true,
        // These require the socket's stable identity or current open server.
        WsEvent::PolicyChanged { .. }
        | WsEvent::SiteAdminChanged { .. }
        | WsEvent::MembersChanged { .. } => false,
        WsEvent::DmCreated { dm_id: _, dm_users }
        | WsEvent::DmUpdated {
            dm_id: _,
            dm_users,
            seal: _,
        } => me.is_some_and(|user| dm_users.iter().any(|u| u == user)),
        WsEvent::VoiceState {
            server,
            channel_id: _,
            users: _,
            audio: _,
        } => in_server(server),
        WsEvent::VoiceMuted {
            server,
            channel_id: _,
            username: _,
            muted: _,
            staff: _,
        }
        | WsEvent::VoiceAudio {
            server,
            channel_id: _,
            username: _,
            muted: _,
            deafened: _,
            camera: _,
            screen: _,
        } => in_server(server),
        WsEvent::RoomEvent { server, .. } => me.is_some() && member_servers.contains(server),
        WsEvent::Inbox {
            username, server, ..
        } => me == Some(username.as_str()) && member_servers.contains(server),
        WsEvent::VoiceStage {
            server,
            channel_id: _,
            stage: _,
        } => in_server(server),
        WsEvent::MemberTimeout {
            server,
            username,
            until: _,
            remaining: _,
            reason: _,
        } => Some(username.as_str()) == me || (me.is_some() && in_server(server)),
        WsEvent::MemberProfile {
            server,
            username,
            profile: _,
            bio: _,
            view_only: _,
        } => Some(username.as_str()) == me || in_server(server),
        WsEvent::ReportsChanged {
            server: Some(server),
            about,
            channel: _,
        } => me.is_some() && about.as_deref() != me && member_servers.contains(server),
        WsEvent::PendingCount { server, count: _ } => {
            me.is_some() && member_servers.contains(server)
        }
        WsEvent::AutomationsChanged { server, version: _ }
        | WsEvent::CommandsChanged { server, version: _ } => {
            me.is_some() && member_servers.contains(server)
        }
        WsEvent::ReportsChanged {
            server: None,
            about,
            channel: _,
        } => is_site_admin && about.as_deref() != me,
        WsEvent::CallState {
            dm_id: _,
            dm_users,
            state: _,
            from: _,
            kind: _,
            video: _,
            call_id: _,
            answered_at: _,
            peers: _,
            relays: _,
        } => me.is_some_and(|user| dm_users.iter().any(|u| u == user)),
        WsEvent::P2pAvailability {
            hoster,
            peer_id: _,
            ids: _,
            online: _,
            scope_servers,
            scope_users,
        } => {
            Some(hoster.as_str()) == me
                || scope_servers.iter().any(in_server)
                || me.is_some_and(|user| scope_users.iter().any(|u| u == user))
        }
        WsEvent::RtcSignal {
            to,
            from: _,
            channel_id: _,
            dm_id: _,
            payload: _,
        } => Some(to.as_str()) == me,
        WsEvent::E2eeDevice {
            username,
            device_id: _,
            state: _,
            peers,
        }
        | WsEvent::E2eeIdentity {
            username,
            identity_seq: _,
            peers,
        } => me.is_some_and(|user| user == username || peers.iter().any(|u| u == user)),
        WsEvent::E2eeKeypackagesLow {
            device_id: _,
            count: _,
            username,
        }
        | WsEvent::E2eeWelcome {
            id: _,
            group: _,
            epoch: _,
            device_id: _,
            username,
        }
        | WsEvent::E2eeCommitRequest {
            group: _,
            epoch: _,
            after: _,
            refs: _,
            reason: _,
            deadline: _,
            device_id: _,
            username,
        }
        | WsEvent::E2eeCreateRequest {
            space: _,
            group: _,
            audience: _,
            compliance: _,
            public: _,
            deadline: _,
            device_id: _,
            username,
        }
        | WsEvent::E2eeApproval {
            device_id: _,
            username,
        }
        | WsEvent::E2eeVerify {
            from: _,
            device: _,
            to_device: _,
            txn: _,
            payload: _,
            username,
        } => Some(username.as_str()) == me,
        WsEvent::E2eeCall {
            scope: _,
            from: _,
            device: _,
            payload: _,
            to,
        } => me.is_some_and(|user| to.iter().any(|u| u == user)),
        WsEvent::E2eeHandshake {
            group: _,
            id: _,
            epoch: _,
            kind: _,
            bytes: _,
            data: _,
            users,
        } => me.is_some_and(|user| users.iter().any(|u| u == user)),
        WsEvent::Typing {
            at:
                crate::ws::At {
                    server,
                    channel_id: _,
                    dm_id: _,
                    dm_users,
                },
            scope: _,
            username,
            display_name: _,
            until: _,
        } => me != Some(username.as_str()) && scoped(server, dm_users),
        WsEvent::Error {
            request: _,
            message: _,
            reason: _,
        }
        | WsEvent::TokensRevoked { username: _ }
        | WsEvent::P2pHosted {
            live: _,
            checked: _,
            key: _,
            peer_id: _,
            now: _,
        }
        | WsEvent::P2pPeer {
            message_id: _,
            peer_id: _,
            token: _,
            expires_at: _,
            error: _,
            relays: _,
        }
        | WsEvent::UserShown {
            username: _,
            online: _,
        }
        | WsEvent::GuestName { name: _ }
        | WsEvent::Remote { .. }
        | WsEvent::RoomVoice { .. }
        | WsEvent::RoomRtc { .. }
        | WsEvent::Resync => false,
    }
}
