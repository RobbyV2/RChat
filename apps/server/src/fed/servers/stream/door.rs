use super::*;
use rchat_access_policy::Switch;

struct Link {
    target: String,
    send: mpsc::Sender<Value>,
}

/// The only mapping from a browser socket to random, holder-scoped ids.
/// Dropping this on logout or disconnection closes all the workers.
#[derive(Default)]
pub(crate) struct Links(HashMap<(String, i64), Link>);

pub(super) fn target(host: &str, conn: &[u8]) -> String {
    format!("{host}/{}", hex::encode(conn))
}

/// Runs after committing a local leave or an incoming removal. This address
/// cannot be supplied by a holder, whose only targets are random conn ids.
pub(crate) fn membership_changed(state: &AppState, host: &str, username: &str) {
    state
        .hub
        .broadcast(resync(host, 0, format!("/member/{username}")));
}

impl Links {
    pub(crate) async fn prune(&mut self, state: &AppState, user: &str, uid: i64, host: &str) {
        let keys: Vec<_> = self.0.keys().filter(|(h, _)| h == host).cloned().collect();
        for key in keys {
            if active(&state.db, user, uid, host, key.1).await.is_err() {
                self.0.remove(&key);
            }
        }
    }

    pub(crate) fn topics(&self) -> impl Iterator<Item = Topic> + '_ {
        self.0.iter().flat_map(|((host, _), link)| {
            [
                Topic::Remote(host.clone()),
                Topic::Remote(link.target.clone()),
            ]
        })
    }

    pub(crate) fn wants(&self, event: &WsEvent) -> bool {
        let WsEvent::Remote {
            host,
            channel_id,
            ev,
            target,
        } = event
        else {
            return false;
        };
        if *channel_id == 0 {
            return target == host
                && ev["type"] == "resync"
                && self.0.keys().any(|(h, _)| h == host);
        }
        self.0
            .get(&(host.clone(), *channel_id))
            .is_some_and(|link| {
                link.target == *target && (ev["type"] == "resync" || !link.send.is_closed())
            })
    }

    pub(crate) fn refresh_visibility(&self) {
        for link in self.0.values() {
            let _ = link.send.try_send(json!({"type":"keep"}));
        }
    }

    pub(crate) fn forward(
        &mut self,
        state: &AppState,
        socket: u64,
        (user, uid): (&str, i64),
        host: String,
        channel: i64,
        msg: Value,
    ) {
        let key = (host, channel);
        if msg["type"] == "close" {
            self.0.remove(&key);
            return;
        }
        if let Some(link) = self.0.get(&key) {
            if !link.send.is_closed() {
                if link.send.try_send(msg).is_err() {
                    self.0.remove(&key);
                }
                return;
            }
            self.0.remove(&key);
        }
        let host = &key.0;
        if channel <= 0
            || self.0.len() >= state.limits.fed_server_vconns_per_host
            || self.0.keys().filter(|(h, _)| h == host).count()
                >= state.limits.fed_server_vconns_per_member
            || (msg["type"] != "subscribe" && msg["type"] != "keep")
            || peers::origin(host).is_none_or(|peer| peer.authority() != host)
        {
            return;
        }
        let Ok(conn) = rchat_crypto::random::array::<8>() else {
            return;
        };
        let address = target(host, &conn);
        let (send, rx) = mpsc::channel(32);
        state.hub.listen(
            socket,
            &[Topic::Remote(host.clone()), Topic::Remote(address.clone())],
        );
        let worker = Worker {
            state: state.clone(),
            host: host.clone(),
            channel,
            conn,
            user: user.to_owned(),
            uid,
        };
        self.0.insert(
            key,
            Link {
                target: address,
                send,
            },
        );
        tokio::spawn(worker.run(rx));
    }
}

async fn active(
    db: &Db,
    user: &str,
    uid: i64,
    host: &str,
    channel: i64,
) -> Result<(i64, i64, String), ApiError> {
    sqlx::query_as(
        "SELECT u.appear_offline, u.presence_seq, j.server FROM fed_joined_channels c
        JOIN fed_joined j ON j.username=c.username AND j.host=c.host AND j.server=c.server
        JOIN users u ON u.username=c.username AND u.uid=$4 AND u.suspended_at IS NULL
        WHERE c.username=$1 AND c.host=$2 AND c.channel=$3 AND j.state='active'",
    )
    .bind(user)
    .bind(host)
    .bind(channel)
    .bind(uid)
    .fetch_optional(db)
    .await?
    .ok_or_else(not_found)
}

/// An incoming signed Push still needs a live local grant for this specific
/// channel. A host-wide resync carries no channel data.
pub(crate) async fn allows(state: &AppState, user: &str, uid: i64, event: &WsEvent) -> bool {
    let WsEvent::Remote {
        host,
        channel_id,
        ev,
        ..
    } = event
    else {
        return false;
    };
    if ev["type"] == "resync" {
        return true;
    }
    let Some(peer) = peers::origin(host) else {
        return false;
    };
    if permitted(&state.db, &peer, PUSH, Dir::In).await.is_err() {
        return false;
    }
    let Ok((_, _, server)) = active(&state.db, user, uid, host, *channel_id).await else {
        return false;
    };
    if matches!(ev["type"].as_str(), Some("presence" | "typing"))
        && ev["server"].as_str() != Some(server.as_str())
    {
        return false;
    }
    if ev["type"] == "presence" && !Settings::cached(&state.db).await.member_lists {
        return false;
    }
    if ev["type"] == "typing"
        && access::switches::Switches::site(&Settings::cached(&state.db).await)
            .part::<rchat_settings::features::Typing>()
            .is_none()
    {
        return false;
    }
    let Ok(policy) = api::access_profiles::policy_for(&state.db, user).await else {
        return false;
    };
    policy.enabled(Switch::JoinRemoteServers) && (!is_voice(ev) || policy.enabled(Switch::Calls))
}

fn is_voice(event: &Value) -> bool {
    matches!(
        event["type"].as_str(),
        Some(
            "voice_state"
                | "voice_muted"
                | "voice_audio"
                | "voice_stage"
                | "voice_ended"
                | "voice_sfu"
                | "rtc_signal"
        )
    )
}

fn resync(host: &str, channel: i64, target: String) -> WsEvent {
    WsEvent::Remote {
        host: host.to_owned(),
        channel_id: channel,
        ev: json!({"type":"resync"}),
        target,
    }
}

fn valid_presence(ev: &Value) -> bool {
    ev.as_object().is_some_and(|m| m.len() == 4)
        && ev["type"] == "presence"
        && ev["channel_id"].as_i64().is_some_and(|id| id > 0)
        && ev["server"]
            .as_str()
            .is_some_and(|name| !name.is_empty() && name.len() <= 256)
        && ev
            .get("online_count")
            .is_some_and(|n| n.is_null() || n.as_u64().is_some_and(|n| n <= 256))
}

pub(super) fn deliver(state: &AppState, host: &str, delivery: Delivery<'_>) -> bool {
    let Delivery::Items(items) = delivery else {
        state.hub.broadcast(resync(host, 0, host.into()));
        return true;
    };
    // Validate the whole batch before publishing any part. Bound expansion
    // across the internal bus even for one event with many recipients.
    let mut batch = Vec::new();
    let mut bytes = 0;
    for item in items {
        let Some((ev, cost)) = codec::decode_event(&item.event, media::decode_event) else {
            return false;
        };
        bytes += cost * item.to.len();
        if bytes > 8 * max::BATCH {
            return false;
        }
        let Some(channel) = ev["channel_id"].as_i64().filter(|id| *id > 0) else {
            return false;
        };
        if ev["type"] == "presence" {
            if !valid_presence(&ev) {
                return false;
            }
        } else if !is_voice(&ev)
            && !matches!(ev["type"].as_str(), Some("resync" | "changed" | "typing"))
        {
            return false;
        }
        batch.push((item, channel, ev));
    }
    for (item, channel, ev) in batch {
        for conn in &item.to {
            state.hub.broadcast(WsEvent::Remote {
                host: host.to_owned(),
                channel_id: channel,
                target: target(host, conn),
                ev: ev.clone(),
            });
        }
    }
    true
}

struct Worker {
    state: AppState,
    host: String,
    channel: i64,
    conn: Conn,
    user: String,
    uid: i64,
}

impl Worker {
    async fn send(
        &self,
        msg: Value,
        joined: bool,
        format: Payload,
    ) -> Result<Option<String>, ApiError> {
        let state = &self.state;
        let actor = db::get_user(&state.db, &self.user)
            .await?
            .filter(|user| user.uid == self.uid && user.suspended_at.is_none())
            .ok_or_else(not_found)?;
        let peer = member::check(state, &actor, &self.host, REALTIME).await?;
        let (hidden, revision, _) =
            active(&state.db, &self.user, self.uid, &self.host, self.channel).await?;
        let mut command = Command {
            channel: self.channel,
            msg,
        };
        match command.kind() {
            "typing" | "typing_stop"
                if hidden != 0
                    || access::switches::Switches::site(&Settings::cached(&state.db).await)
                        .part::<rchat_settings::features::Typing>()
                        .is_none() =>
            {
                return Ok(None);
            }
            "keep" | "subscribe" if joined => {
                voice::outbound(
                    state,
                    &self.user,
                    &ClientMsg::VoiceJoin {
                        channel_id: self.channel,
                        muted: true,
                        deafened: true,
                    },
                )
                .await?;
            }
            "subscribe" | "keep" | "close" => {}
            "voice_sfu" if joined => {
                command.msg =
                    voice::sfu_outbound(state, &self.user, self.channel, &command.msg).await?;
            }
            _ => {
                let action = channel_msg(self.channel, &command.msg).ok_or_else(not_found)?;
                voice::outbound(state, &self.user, &action).await?;
                command.msg = serde_json::to_value(action).map_err(ApiError::internal)?;
            }
        }
        match command.kind() {
            "subscribe" | "keep" => {
                // Only a primary read of the signed-in account can set these fields.
                command.msg =
                    json!({"type":command.kind(),"visible":hidden==0,"revision":revision});
            }
            "close" => command.msg = json!({"type":"close"}),
            _ => {}
        }
        let frame = pb::Frame {
            username: self.user.clone(),
            conn: self.conn.to_vec(),
            msg: command
                .encode(format, media::encode_command)
                .ok_or_else(not_found)?,
        };
        let payload = pb::RealtimeRequest {
            frames: vec![frame],
        }
        .encode_to_vec();
        let response = member::send(state, &peer, REALTIME, payload).await?;
        let reply: pb::RealtimeResponse =
            pb::decode_ranged(&response, max::FRAME).map_err(|_| not_found())?;
        Ok(reply.refused.into_iter().next().map(|r| r.reason))
    }

    async fn run(self, mut rx: mpsc::Receiver<Value>) {
        // Select the encoding once per connection. The holder mirrors this
        // subscription for events, so no capability lookup is needed per frame.
        let format = peers::read(&self.state.db, &self.host)
            .await
            .ok()
            .flatten()
            .map_or(Payload::Json, |peer| peer.payload("servers"));
        let mut msg = json!({"type":"subscribe"});
        let mut joined = false;
        loop {
            let kind = msg["type"].as_str().unwrap_or("").to_owned();
            match self.send(msg, joined, format).await {
                Ok(None) => {
                    if kind == "voice_join" {
                        joined = true;
                    }
                    if kind == "voice_leave" {
                        joined = false;
                    }
                }
                result => {
                    self.state.hub.deliver_local(resync(
                        &self.host,
                        self.channel,
                        target(&self.host, &self.conn),
                    ));
                    if !matches!(result, Ok(Some(ref reason)) if reason == "unknown_conn")
                        || kind == "subscribe"
                    {
                        break;
                    }
                    joined = false;
                    msg = json!({"type":"subscribe"});
                    continue;
                }
            }
            let Ok(Some(next)) = tokio::time::timeout(Duration::from_secs(60), rx.recv()).await
            else {
                break;
            };
            if rx.is_closed() {
                break;
            }
            msg = next;
        }
        let _ = self.send(json!({"type":"close"}), false, format).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_roster_update_carries_no_names_or_member_specific_metadata() {
        let event = json!({"type":"presence","server":"club","channel_id":7,"online_count":12});
        assert!(valid_presence(&event));
        for (field, value) in [
            ("online_count", json!(-1)),
            ("online_count", json!(257)),
            ("server", json!("")),
            ("channel_id", json!(0)),
            ("username", json!("alice")),
            ("online", json!(["alice"])),
        ] {
            let mut bad = event.clone();
            bad[field] = value;
            assert!(!valid_presence(&bad), "{field}");
        }
        let mut hidden = event;
        hidden["online_count"] = Value::Null;
        assert!(valid_presence(&hidden));
    }

    #[test]
    fn a_closed_worker_can_end_its_own_voice_seat() {
        let mut links = Links::default();
        let host = "holder.example";
        let address = target(host, &[4; 8]);
        let (send, rx) = mpsc::channel(1);
        links.0.insert(
            (host.to_owned(), 7),
            Link {
                target: address.clone(),
                send,
            },
        );
        drop(rx);
        assert!(links.wants(&resync(host, 7, address.clone())));
        assert!(!links.wants(&resync(host, 8, address.clone())));
        assert!(!links.wants(&resync(host, 7, target(host, &[5; 8]))));
        assert!(!links.wants(&WsEvent::Remote {
            host: host.to_owned(),
            channel_id: 7,
            target: address,
            ev: json!({"type":"voice_state"})
        }));
    }
}
