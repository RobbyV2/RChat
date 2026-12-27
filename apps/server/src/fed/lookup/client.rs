//! Reader-side checks run even on hits. Neither a locally cached hash nor a
//! shared TLS session grants access to a different person's mail.

use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
    time::Duration,
};

use rchat_fed::{
    health::{self, Dir, Gate, Why},
    invites,
    limits::BLOB_MAX,
};
use tokio::sync::oneshot;

use super::*;

const MAX_REPLY: usize = 256 * 1024;
const DEADLINE: Duration = Duration::from_secs(5);
static PASSWORDS: LazyLock<api::budget::Backoff> = LazyLock::new(|| {
    api::budget::Backoff::new(
        invites::HOST_FREE,
        invites::HOT_HOST_FREE,
        Duration::from_secs(3600),
        100_000,
    )
});

pub(super) struct Reader<'a> {
    state: &'a AppState,
    peer: Origin,
    account: String,
    settings: Settings,
    service: Service,
}

fn key(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

async fn call<M: prost::Message + Default>(
    state: &AppState,
    peer: &Origin,
    method: &str,
    request: impl prost::Message,
) -> Result<M, ApiError> {
    let max = if matches!(method, AVATAR | ICON) {
        BLOB_MAX + 1024
    } else {
        MAX_REPLY
    };
    let reply = tokio::time::timeout(
        DEADLINE,
        outgoing::call(state, peer, method, request.encode_to_vec(), max),
    )
    .await
    .map_err(|_| not_found())?
    .map_err(|_| not_found())?;
    match pb::decode(&reply, max) {
        Ok(parsed) => Ok(parsed),
        Err(_) => Err(bad_reply(state, peer, method).await),
    }
}

/// The common transport can check HTTP framing. The service knows whether
/// the answer is a valid projection of the request, including its identity.
async fn bad_reply(state: &AppState, peer: &Origin, method: &str) -> ApiError {
    if let Some(svc) = Service::of_method(method) {
        let at = state.clock.unix();
        if let Err(err) = peers::change(&state.db, peer, at, |row| {
            row.apply(health::Event::OutBadReply { svc }, at)
        })
        .await
        {
            return ApiError::internal(err);
        }
    }
    not_found()
}

/// A blind recipient belongs only to the sender's envelope. Bare To/Cc
/// addresses in an incoming Letter are relative to the sending instance.
pub(crate) async fn context(db: &Db, viewer: &User, host: &str, name: &str) -> sqlx::Result<bool> {
    if !username(name) || peers::origin(host).is_none() {
        return Ok(false);
    }
    let address = format!("{name}@{host}");
    let held = sqlx::query(
        "SELECT 1 FROM letter_box b JOIN letter_threads t ON t.username=b.username AND t.cid=b.cid
         WHERE b.username=$1 AND b.hidden=0 AND b.mod_removed=0 AND (
           b.from_addr=$2 OR EXISTS(SELECT 1 FROM letter_rcpts r WHERE r.id=b.id AND (
             r.address=$2 OR (r.address=$3 AND b.from_addr LIKE $4)))
           OR (b.reasons='author' AND EXISTS(SELECT 1 FROM letter_bcc e WHERE e.id=b.id AND e.address=$2))
         ) LIMIT 1"
    )
    .bind(&viewer.username).bind(&address).bind(name).bind(format!("%@{host}"))
    .fetch_optional(db).await?.is_some();
    if held {
        return Ok(true);
    }
    Ok(sqlx::query(
        "SELECT 1 FROM reports WHERE kind='instance' AND target_key=$1 AND (reporter=$2 OR $3=1) LIMIT 1",
    ).bind(format!("u:{address}")).bind(&viewer.username).bind(i64::from(viewer.staff().is_some()))
     .fetch_optional(db).await?.is_some())
}

impl<'a> Reader<'a> {
    pub(super) async fn new(
        state: &'a AppState,
        viewer: Option<&User>,
        host: &str,
        service: Service,
    ) -> Result<Self, ApiError> {
        let peer = peers::origin(host).ok_or_else(not_found)?;
        api::require_guest_ok(&state.db, viewer).await?;
        let settings = Settings::cached(&state.db).await;
        if !settings.fed || !enabled(&settings, service) || !service.listed_by(peers::local_caps())
        {
            return Err(not_found());
        }
        if service == Service::Directory {
            use rchat_access_policy::Switch;
            let allowed = if let Some(user) = viewer {
                api::access_profiles::enabled(
                    &state.db,
                    &user.username,
                    Switch::FedDirectory,
                    settings.fed_directory,
                )
                .await?
                    && api::access_profiles::enabled(
                        &state.db,
                        &user.username,
                        Switch::ServerSearch,
                        settings.server_search,
                    )
                    .await?
            } else {
                settings.server_search
            };
            if !allowed {
                return Err(not_found());
            }
            api::lookup::take_for(state, LookupClass::Search, viewer).await?;
        }
        if service == Service::Profiles {
            let user = viewer.ok_or_else(not_found)?;
            api::lookup::take_for(state, LookupClass::Profile, viewer).await?;
            if !api::access_profiles::letters_allowed(
                &mut *state.db.acquire().await?,
                &user.username,
                [peer.authority()],
                false,
            )
            .await?
            {
                return Err(not_found());
            }
        }
        let account = viewer
            .map(|u| format!("user:{}", u.username))
            .unwrap_or_else(|| {
                let ip = api::budget::client().map(api::budget::group);
                format!("guest:{ip:?}")
            });
        Ok(Self {
            state,
            peer,
            account,
            settings,
            service,
        })
    }

    pub(super) fn pictures(&self) -> bool {
        self.settings.profile_pictures && self.state.limits.fed_blobs_mib > 0
    }

    async fn budget(&self, key: &str, n: u32, seconds: u64) -> Result<(), ApiError> {
        cache::spend(self.state, key, n, seconds)
            .await
            .map_err(|wait| api::lookup::limited("fed_lookup", api::lookup::TOO_MANY, wait))
    }

    /// A stale Hello must be renewed by the common transport before using
    /// data again. A hold can be served entirely from the local cache.
    async fn cached(&self, kind: &str, key: &str) -> Result<Option<Vec<u8>>, ApiError> {
        let state = self.state;
        let host = self.peer.authority();
        let row = peers::read(&state.db, host).await?;
        let settings = Settings::cached(&state.db).await;
        if !settings.fed
            || !enabled(&settings, self.service)
            || (settings.fed_allowlist && !row.as_ref().is_some_and(|r| r.allowed))
        {
            return Err(not_found());
        }
        if let Some(row) = &row {
            if !peers::sibling_gate(&state.db, row, self.service, Dir::Out, state.clock.unix())
                .await?
                .go()
            {
                return Err(not_found());
            }
            match health::gate(
                &row.health,
                peers::local_caps(),
                self.service,
                Dir::Out,
                state.clock.unix(),
                None,
            ) {
                Gate::Go | Gate::No { why: Why::Held, .. } => {
                    let hit = if kind == "blob" {
                        cache::blob(state, host, key).await?
                    } else {
                        cache::read(state, host, kind, key).await?
                    };
                    if hit.is_some() {
                        return Ok(hit);
                    }
                }
                Gate::No {
                    why: Why::Hello, ..
                } => {}
                _ if health::needs_hello(&row.health, state.clock.unix()) => {}
                _ => return Err(not_found()),
            }
        }
        let limits = &state.limits;
        self.budget(
            &format!("reads:{}", self.account),
            limits.fed_lookups_per_account_hour,
            3600,
        )
        .await?;
        if kind == "directory" {
            self.budget(&format!("search:{}", self.account), 60, 3600)
                .await?;
        }
        if row.is_none() {
            self.budget(
                &format!("new:{}", self.account),
                limits.fed_lookup_new_hosts_per_account_hour as u32,
                3600,
            )
            .await?;
            self.budget("new", limits.fed_lookup_new_hosts_per_minute as u32, 60)
                .await?;
        }
        Ok(None)
    }

    pub(super) async fn preview(
        &self,
        server: &str,
        headers: &HeaderMap,
    ) -> Result<pb::InvitePreview, ApiError> {
        let password = servers::invite_password(headers).unwrap_or_default();
        let server = server.to_lowercase();
        if !server_name(&server) || password.len() > MAX_SECRET {
            return Err(not_found());
        }
        let req = pb::PreviewRequest {
            server: server.clone(),
            password,
        };
        let host = self.peer.authority();
        let k = key(&req.encode_to_vec());
        let _guard = cache::lock(&self.state.db, host, "invite", &k).await;
        let reply = match self.cached("invite", &k).await? {
            Some(hit) => pb::decode(&hit, MAX_REPLY).map_err(|_| not_found())?,
            None => {
                let attempt = (!req.password.is_empty()).then(|| {
                    format!(
                        "{}\n{}\n{}\n{}",
                        db::pool_key(&self.state.db),
                        self.account,
                        host,
                        server
                    )
                });
                if attempt
                    .as_ref()
                    .is_some_and(|a| !PASSWORDS.reserve(a, false))
                {
                    return Err(not_found());
                }
                let result =
                    call::<pb::PreviewResponse>(self.state, &self.peer, PREVIEW, req).await;
                if let Some(a) = attempt {
                    match &result {
                        Ok(answer) if !answer.found => PASSWORDS.failed(&a),
                        _ => PASSWORDS.refund(&a),
                    }
                }
                let reply = result?;
                if reply.found != reply.invite.is_some()
                    || reply.invite.as_ref().is_some_and(|p| {
                        p.server != server
                            || !server_name(&p.name)
                            || p.preview.len() > 3
                            || p.description.chars().count() > 300
                            || !matches!(p.icon_sha256.len(), 0 | 32)
                            || !matches!(
                                p.status(),
                                pb::InviteStatus::Open | pb::InviteStatus::Password
                            )
                            || p.preview
                                .iter()
                                .any(|m| !m.author.ends_with(&format!("@{host}")))
                    })
                {
                    return Err(bad_reply(self.state, &self.peer, PREVIEW).await);
                }
                cache::store(self.state, host, "invite", &k, &reply.encode_to_vec(), 30).await?;
                reply
            }
        };
        let mut preview = reply.invite.ok_or_else(not_found)?;
        if self
            .settings
            .blocks(ProfanityTarget::ServerNames, &preview.name)
        {
            return Err(not_found());
        }
        if self
            .settings
            .blocks(ProfanityTarget::ServerNames, &preview.description)
        {
            preview.description.clear();
        }
        if self
            .settings
            .blocks(ProfanityTarget::ChannelNames, &preview.preview_channel)
        {
            preview.preview_channel.clear();
            preview.preview.clear();
        }
        preview.preview.retain(|m| {
            !self.settings.blocks(ProfanityTarget::Messages, &m.text)
                && !self
                    .settings
                    .blocks(ProfanityTarget::Usernames, &m.display_name)
        });
        Ok(preview)
    }

    pub(super) fn card(&self, p: pb::InvitePreview) -> FedInvite {
        let protected = p.status() == pb::InviteStatus::Password;
        let server = api::ServerSummaryLite {
            name: p.server,
            display_name: p.name,
            creator: None,
            has_password: protected,
            banner_color: None,
            name_color: None,
            public_read: None,
            guest_voice: false,
            guest_chat: false,
            members_visible: false,
            hide_members: true,
            join_mode: if protected {
                JoinMode::Password
            } else {
                JoinMode::Name
            },
            listed: false,
            profiles_mode: Default::default(),
            description: (!p.description.is_empty()).then_some(p.description),
            icon_kind: Default::default(),
            icon_image: None,
            features: Vec::new(),
            seal: Default::default(),
            joins_paused: None,
            mod_totp: false,
        };
        let preview = p
            .preview
            .into_iter()
            .enumerate()
            .map(|(i, m)| {
                let mut author = api::missing_user(&m.author);
                author.display_name = m.display_name;
                api::Message {
                    id: -(i as i64) - 1,
                    channel_id: None,
                    dm_id: None,
                    thread_root_id: None,
                    author,
                    content: m.text,
                    created_at: m.ts,
                    reply_count: 0,
                    media: None,
                    embeds: vec![],
                    no_previews: true,
                    embeds_hidden: false,
                    kind: "user".into(),
                    call: None,
                    reactions: vec![],
                    reply_to: None,
                    edited_at: None,
                    forward: None,
                    published_at: None,
                    publish_missed: false,
                    follow: None,
                    pinned_at: None,
                    pin_message_id: None,
                    group_mentions: vec![],
                    poll: None,
                    webhook: None,
                    rich_embeds: vec![],
                    unreadable: false,
                    e2ee: None,
                    annotations: vec![],
                    annotations_more: false,
                    expires_at: None,
                    components: vec![],
                }
            })
            .collect();
        FedInvite {
            host: self.peer.authority().into(),
            icon: self.pictures() && !p.icon_sha256.is_empty(),
            invite: servers::Invite {
                server,
                status: servers::InviteStatus::Joinable,
                member_count: i64::from(p.members),
                online_count: i64::from(p.online),
                preview_channel: (!p.preview_channel.is_empty()).then_some(p.preview_channel),
                preview,
                preview_channel_id: None,
                preview_sensitive: false,
                password_expires_at: (p.password_expires_at > 0).then_some(p.password_expires_at),
                password_uses_left: (p.password_uses_left > 0)
                    .then_some(i64::from(p.password_uses_left)),
                card: None,
                guests_only: false,
                channel: None,
                inviter: None,
            },
        }
    }

    pub(super) async fn directory(
        &self,
        request: pb::SearchRequest,
    ) -> Result<FedDirectory, ApiError> {
        let host = self.peer.authority();
        let k = key(&request.encode_to_vec());
        let _guard = cache::lock(&self.state.db, host, "directory", &k).await;
        let page = match self.cached("directory", &k).await? {
            Some(hit) => pb::decode(&hit, MAX_REPLY).map_err(|_| not_found())?,
            None => {
                let page: pb::SearchResponse =
                    call(self.state, &self.peer, SEARCH, request).await?;
                if page.next.len() > MAX_CURSOR
                    || page.servers.len() > PAGE
                    || page.servers.iter().any(|s| {
                        !server_name(&s.server)
                            || !server_name(&s.name)
                            || s.description.chars().count() > 300
                            || !matches!(s.icon_sha256.len(), 0 | 32)
                    })
                {
                    return Err(bad_reply(self.state, &self.peer, SEARCH).await);
                }
                cache::store(self.state, host, "directory", &k, &page.encode_to_vec(), 60).await?;
                page
            }
        };
        Ok(FedDirectory {
            next: (!page.next.is_empty()).then(|| URL_SAFE_NO_PAD.encode(page.next)),
            servers: page
                .servers
                .into_iter()
                .filter(|s| !self.settings.blocks(ProfanityTarget::ServerNames, &s.name))
                .map(|s| FedDirectoryEntry {
                    server: s.server,
                    name: s.name,
                    description: if self
                        .settings
                        .blocks(ProfanityTarget::ServerNames, &s.description)
                    {
                        String::new()
                    } else {
                        s.description
                    },
                    icon: self.pictures() && !s.icon_sha256.is_empty(),
                    members: s.members,
                    online: s.online,
                })
                .collect(),
        })
    }

    pub(super) async fn profile(&self, viewer: &User, name: &str) -> Result<pb::Profile, ApiError> {
        let name = name.to_lowercase();
        let host = self.peer.authority();
        if !username(&name) || !context(&self.state.db, viewer, host, &name).await? {
            return Err(not_found());
        }
        let _guard = cache::lock(&self.state.db, host, "profile", &name).await;
        let profile: pb::Profile = match self.cached("profile", &name).await? {
            Some(hit) => pb::decode(&hit, MAX_REPLY).map_err(|_| not_found())?,
            None => batch(self.state, &self.peer, &name).await?,
        };
        if profile.username != name
            || self
                .settings
                .blocks(ProfanityTarget::Usernames, &profile.display_name)
        {
            return Err(not_found());
        }
        Ok(profile)
    }

    pub(super) async fn image(&self, name: &str, hash: &[u8]) -> Result<Response, ApiError> {
        if !self.pictures() || hash.len() != 32 {
            return Err(not_found());
        }
        let host = self.peer.authority();
        let k = hex::encode(hash);
        let _guard = cache::lock(&self.state.db, host, "blob", &k).await;
        if let Some(hit) = self.cached("blob", &k).await? {
            return cache::serve(self.state, host, &k, hit, false).await;
        }
        let data = match self.service {
            Service::Profiles => {
                call::<pb::AvatarResponse>(
                    self.state,
                    &self.peer,
                    AVATAR,
                    pb::AvatarRequest {
                        username: name.into(),
                        sha256: hash.to_vec(),
                    },
                )
                .await?
                .data
            }
            Service::Invites => {
                call::<pb::IconResponse>(
                    self.state,
                    &self.peer,
                    ICON,
                    pb::IconRequest {
                        server: name.into(),
                        sha256: hash.to_vec(),
                    },
                )
                .await?
                .data
            }
            _ => return Err(not_found()),
        };
        cache::serve(self.state, host, &k, data, true).await
    }
}

type Waiting = Vec<(String, oneshot::Sender<pb::Profile>)>;
type Batches = HashMap<(String, String), Waiting>;
static BATCHES: LazyLock<Mutex<Batches>> = LazyLock::new(Default::default);

/// Each name holds its own fill lock. Gather different authorized names on
/// this instance for 200ms and split large bursts into protocol-sized calls.
async fn batch(state: &AppState, peer: &Origin, name: &str) -> Result<pb::Profile, ApiError> {
    let key = (db::pool_key(&state.db), peer.authority().to_owned());
    let (send, recv) = oneshot::channel();
    let first = {
        let mut batches = BATCHES.lock().unwrap_or_else(|e| e.into_inner());
        let waiting = batches.entry(key.clone()).or_default();
        waiting.push((name.to_owned(), send));
        waiting.len() == 1
    };
    if first {
        let state = state.clone();
        let peer = peer.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            let waiting = BATCHES
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key)
                .unwrap_or_default();
            let mut live = waiting.into_iter().filter(|(_, tx)| !tx.is_closed());
            loop {
                let group: Waiting = live.by_ref().take(ranges::USERNAMES_MAX).collect();
                if group.is_empty() {
                    break;
                }
                let usernames = group.iter().map(|(name, _)| name.clone()).collect();
                let Ok(answer) =
                    call::<pb::GetResponse>(&state, &peer, GET, pb::GetRequest { usernames }).await
                else {
                    continue;
                };
                let mut seen = std::collections::HashSet::new();
                if answer.profiles.len() > group.len()
                    || answer.profiles.iter().any(|profile| {
                        !group.iter().any(|(name, _)| name == &profile.username)
                            || !seen.insert(&profile.username)
                            || !matches!(profile.avatar_sha256.len(), 0 | 32)
                            || profile.display_name.chars().count() > api::NAME_MAX
                            || profile.display_name.chars().any(api::names::hidden_char)
                    })
                {
                    bad_reply(&state, &peer, GET).await;
                    continue;
                }
                for (name, tx) in group {
                    let profile = answer
                        .profiles
                        .iter()
                        .find(|p| p.username == name)
                        .cloned()
                        .unwrap_or_default();
                    let ttl = i64::from(state.limits.fed_profile_ttl_secs);
                    let _ = cache::store(
                        &state,
                        peer.authority(),
                        "profile",
                        &name,
                        &profile.encode_to_vec(),
                        ttl,
                    )
                    .await;
                    let _ = tx.send(profile);
                }
            }
        });
    }
    tokio::time::timeout(DEADLINE, recv)
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or_else(not_found)
}
