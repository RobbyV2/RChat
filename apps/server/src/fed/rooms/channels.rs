//! Text channels use the room's owner-signed channel register. Hosted ids
//! never cross instances. All checks and projection run inside the same
//! transaction as the hosted write or the incoming log entry.
use super::*;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Channel {
    id: String,
    kind: String,
    name: String,
    pos: i64,
    text_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    topic: Option<String>,
}

impl Channel {
    fn check(&self, settings: Option<&Settings>) -> Result<(), ApiError> {
        if self.kind != "text"
            || self.name.trim() != self.name
            || !sharing::text(&self.name)
            || self.pos < 0
            || self.pos > i64::from(i32::MAX)
            || !rchat_p2p_proto::content::is_short_id(&json!(self.id))
            || api::auth::clean_multiline(
                self.topic.as_deref().unwrap_or_default(),
                api::TOPIC_MAX,
                "Topic",
            )? != self.topic
        {
            return Err(unsupported());
        }
        if let Some(settings) = settings {
            settings.check_profanity(api::ProfanityTarget::ChannelNames, &self.name)?;
            if let Some(topic) = &self.topic {
                settings.check_profanity(api::ProfanityTarget::ChannelTopics, topic)?;
            }
        }
        Ok(())
    }

    fn parse(body: &Value, settings: &Settings) -> Result<Self, ApiError> {
        let channel: Self = serde_json::from_value(body.clone()).map_err(|_| invalid())?;
        channel.check(Some(settings))?;
        if serde_json::to_value(&channel).map_err(ApiError::internal)? != *body {
            return Err(invalid());
        }
        Ok(channel)
    }

    async fn insert(
        &self,
        tx: &mut AnyConnection,
        room: &Room,
        pos: i64,
        now: i64,
    ) -> Result<i64, ApiError> {
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO channels(server,name,created_at,position,text_only,topic)
                    VALUES($1,$2,$3,$4,$5,$6) RETURNING id",
        )
        .bind(&room.server)
        .bind(&self.name)
        .bind(now)
        .bind(pos)
        .bind(i64::from(self.text_only))
        .bind(&self.topic)
        .fetch_one(&mut *tx)
        .await?;
        sharing::bind_channel(tx, room, &self.id, id).await?;
        Ok(id)
    }
}

pub(super) fn body(
    id: String,
    name: String,
    pos: i64,
    plain: bool,
    topic: Option<String>,
) -> Result<Value, ApiError> {
    let c = Channel {
        id,
        kind: "text".into(),
        name,
        pos,
        text_only: plain,
        topic,
    };
    c.check(None)?;
    serde_json::to_value(c).map_err(ApiError::internal)
}

pub(super) async fn install(
    tx: &mut AnyConnection,
    room: &Room,
    event: &Event,
    settings: &Settings,
    position: i64,
    now: i64,
) -> Result<(), ApiError> {
    let c = Channel::parse(&event.value["c"], settings)?;
    if c.pos != position {
        return Err(invalid());
    }
    c.insert(tx, room, position, now).await?;
    Ok(())
}

async fn check(tx: &mut AnyConnection, room: &Room, body: Value) -> Result<(), ApiError> {
    let replica = replica(tx, &room.id, None).await?;
    work(move || {
        let mut acl = replica.restore()?;
        let summary = acl.fresh_summary();
        let id = body["id"].as_str().ok_or_else(invalid)?;
        if summary["channels"].get(id) != Some(&body) {
            return Err(invalid());
        }
        Ok(())
    })
    .await
}

#[must_use]
pub(crate) struct Edit(Option<(Room, Option<String>)>);

pub(crate) async fn begin(
    state: &AppState,
    tx: &mut AnyConnection,
    server: &str,
    user: Option<&User>,
    id: Option<i64>,
) -> Result<Edit, ApiError> {
    // An automation or system principal without a signed seat may use the
    // ordinary hosted path only while no shared offer is outstanding.
    let Some(user) = user else {
        db::lock_server(tx, server).await?;
        require_mutable(tx, server).await?;
        return Ok(Edit(None));
    };
    let Some((room, actor)) = roles::acting(state, tx, server, user).await? else {
        return Ok(Edit(None));
    };
    if actor != room.owner {
        return Err(unsupported());
    }
    roles::check(tx, &room).await?;
    sharing::supported(tx, server).await?;
    let existing = if let Some(id) = id {
        Some(
            sqlx::query_scalar(
                "SELECT k.ch FROM fed_room_channels k JOIN channels c ON c.id=k.channel
             WHERE k.room=$1 AND k.channel=$2 AND c.server=$3",
            )
            .bind(&room.id)
            .bind(id)
            .bind(server)
            .fetch_optional(tx)
            .await?
            .ok_or_else(not_found)?,
        )
    } else {
        None
    };
    Ok(Edit(Some((room, existing))))
}

async fn check_size(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
    changing: bool,
) -> Result<(), ApiError> {
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM channels WHERE server=$1")
        .bind(&room.server)
        .fetch_one(tx)
        .await?;
    if count < 1 || changing && count as usize > sharing::channel_limit(state) {
        return Err(unsupported());
    }
    Ok(())
}

async fn deletable(tx: &mut AnyConnection, id: i64) -> Result<(), ApiError> {
    if sqlx::query("SELECT 1 FROM channel_perms WHERE channel_id=$1 LIMIT 1")
        .bind(id)
        .fetch_optional(tx)
        .await?
        .is_some()
    {
        return Err(unavailable(
            "Clear channel permissions before deleting this shared channel.",
        ));
    }
    Ok(())
}

impl Edit {
    pub(crate) async fn before_delete(
        &self,
        tx: &mut AnyConnection,
        id: i64,
    ) -> Result<(), ApiError> {
        if self.0.is_some() {
            deletable(tx, id).await?;
        }
        Ok(())
    }

    pub(crate) async fn finish(
        self,
        state: &AppState,
        tx: &mut AnyConnection,
        id: i64,
        deleted: bool,
    ) -> Result<(), ApiError> {
        let Some((room, existing)) = self.0 else {
            return Ok(());
        };
        let creating = existing.is_none();
        sharing::supported(tx, &room.server).await?;
        check_size(state, tx, &room, creating).await?;
        let value =
            if deleted {
                json!({"id":existing.ok_or_else(invalid)?,"gone":true})
            } else {
                let (name,pos,text_only,topic):(String,i64,i64,Option<String>)=sqlx::query_as(
                "SELECT name,position,text_only,topic FROM channels WHERE id=$1 AND server=$2")
                .bind(id).bind(&room.server).fetch_one(&mut *tx).await?;
                let ch = match existing {
                    Some(ch) => ch,
                    None => {
                        let ch = b64u(&random::array::<8>().map_err(ApiError::internal)?);
                        sharing::bind_channel(tx, &room, &ch, id).await?;
                        ch
                    }
                };
                body(ch, name, pos, text_only != 0, topic)?
            };
        sign(
            state,
            tx,
            &room,
            &room.owner,
            "channel",
            value.clone(),
            None,
            state.clock.unix_ms(),
        )
        .await?;
        check(tx, &room, value).await?;
        if creating || deleted {
            Box::pin(categories::sync(state, tx, &room)).await?;
        }
        Ok(())
    }
}

pub(super) enum Change {
    Created(i64),
    Updated(i64, String),
    Deleted(i64),
}

impl Change {
    pub(super) async fn announce(self, state: &AppState, server: &str) {
        match self {
            Self::Created(id) => {
                if let Ok(channel) = api::servers::channel_snapshot(state, server, id).await {
                    state.hub.broadcast(crate::ws::WsEvent::ChannelCreated {
                        server: server.to_owned(),
                        channel,
                    });
                }
            }
            Self::Updated(id, old_name) => {
                let _ = api::servers::announce_channel(
                    state,
                    server.to_owned(),
                    id,
                    Default::default(),
                    &old_name,
                )
                .await;
            }
            Self::Deleted(id) => api::servers::announce_removed(state, server, id).await,
        }
    }
}

pub(super) async fn receive(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
    event: &Event,
    settings: &Settings,
) -> Result<Change, ApiError> {
    if room.local_home() || event.field("a") != room.owner {
        return Err(invalid());
    }
    let body = &event.value["c"];
    let ch = event.body("id");
    if !rchat_p2p_proto::content::is_short_id(&body["id"]) {
        return Err(invalid());
    }
    let existing: Option<(i64, String)> = sqlx::query_as(
        "SELECT k.channel,c.name FROM fed_room_channels k JOIN channels c ON c.id=k.channel
       WHERE k.room=$1 AND k.ch=$2 AND c.server=$3",
    )
    .bind(&room.id)
    .bind(ch)
    .bind(&room.server)
    .fetch_optional(&mut *tx)
    .await?;
    append(tx, room, event, false, None).await?;
    check(tx, room, body.clone()).await?;
    let change = if *body == json!({"id":ch,"gone":true}) {
        let (id, _) = existing.ok_or_else(invalid)?;
        deletable(tx, id).await?;
        sqlx::query(
            "UPDATE servers SET system_channel_id=NULL WHERE name=$1 AND system_channel_id=$2",
        )
        .bind(&room.server)
        .bind(id)
        .execute(&mut *tx)
        .await?;
        sqlx::query("DELETE FROM channels WHERE id=$1 AND server=$2")
            .bind(id)
            .bind(&room.server)
            .execute(&mut *tx)
            .await?;
        check_size(state, tx, room, false).await?;
        Change::Deleted(id)
    } else {
        let value = Channel::parse(body, settings)?;
        if let Some((id, old)) = existing {
            sqlx::query(
                "UPDATE channels SET name=$1,text_only=$2,topic=$3 WHERE id=$4 AND server=$5",
            )
            .bind(value.name)
            .bind(i64::from(value.text_only))
            .bind(value.topic)
            .bind(id)
            .bind(&room.server)
            .execute(&mut *tx)
            .await?;
            Change::Updated(id, old)
        } else {
            let id = value
                .insert(tx, room, value.pos, state.clock.unix())
                .await?;
            check_size(state, tx, room, true).await?;
            Change::Created(id)
        }
    };
    api::categories::bump(tx, &room.server, None).await?;
    Ok(change)
}
