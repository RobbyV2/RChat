use super::{Exit, Place, Result, Topic, Watch, requests};
use rchat_client::{Call, api};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;

fn value(row: impl Serialize) -> Result<Value> {
    serde_json::to_value(row).map_err(|_| Exit::Error)
}

// These topics are account lists, not the paged members or messages window.
// Don't accidentally report removals after seeing only the first page.
async fn list<'a, T: Serialize>(
    page: impl Fn(Option<String>) -> Call<'a, Vec<T>, true>,
) -> Result<Value> {
    let mut cursor = None;
    let mut seen = BTreeSet::new();
    let mut rows = Vec::new();
    let mut size = 0;
    loop {
        let reply = page(cursor).send().await.map_err(requests::failure)?;
        size += serde_json::to_vec(&reply.value)
            .map_err(|_| Exit::Error)?
            .len();
        if size > 8 * 1024 * 1024 {
            return Err(Exit::Limit);
        }
        rows.extend(reply.value);
        let Some(next) = reply.next_cursor else {
            return value(rows);
        };
        if next.is_empty() || seen.len() >= 100 || !seen.insert(next.clone()) {
            return Err(Exit::Limit);
        }
        cursor = Some(next);
    }
}

impl Watch {
    pub(super) async fn snapshot(&mut self) -> Result<Value> {
        let api = self.client.api();
        let server = || self.args.server.as_deref().ok_or(Exit::Usage);
        let limit = self.args.limit.unwrap_or(50);
        match self.args.topic {
            Topic::Me => {
                // /me also contains account security details, administration
                // flags and other topics' initial lists. Only expose the profile.
                let profile = value(api.me().send().await.map_err(requests::failure)?.value)?;
                if profile["username"] != self.me {
                    return Err(Exit::Refused);
                }
                let mut row = json!({});
                for field in [
                    "username",
                    "display_name",
                    "avatar_kind",
                    "avatar_color",
                    "avatar_image",
                    "banner_color",
                    "bio",
                    "appear_offline",
                    "reply_preference",
                ] {
                    if let Some(v) = profile.get(field) {
                        row[field] = v.clone();
                    }
                }
                Ok(row)
            }
            Topic::Instance => {
                let site = api
                    .instance()
                    .send()
                    .await
                    .map_err(requests::failure)?
                    .value;
                Ok(json!({
                    "id":site.id, "name":site.name, "host":site.host, "software":site.software,
                    "version":site.version, "api_version":site.api_version, "features":site.features,
                    "public_url":site.public_url, "mark_url":site.mark_url, "e2ee":site.e2ee
                }))
            }
            Topic::Settings => {
                let settings = api
                    .get_settings()
                    .send()
                    .await
                    .map_err(requests::failure)?
                    .value;
                let mut row = value(settings)?;
                // Keep only public settings; omit key material and fields
                // covered by the CLI's general secret-name rule.
                row.as_object_mut().ok_or(Exit::Error)?.retain(|key, v| {
                    !rchat_cli_core::output::secret_name(key)
                        || (key == "backup_phrase" && v.is_boolean())
                });
                Ok(row)
            }
            Topic::Servers => {
                list(|cursor| {
                    api.list_my_servers(&api::ListMyServersParams {
                        cursor,
                        ..Default::default()
                    })
                })
                .await
            }
            Topic::Server => {
                let name = server()?;
                let mut detail = api
                    .get_server(name)
                    .send()
                    .await
                    .map_err(requests::failure)?
                    .value;
                if detail.name != name {
                    return Err(Exit::Refused);
                }
                // Feature choices use the reserved field name "key".
                detail.features = None;
                for channel in &mut detail.channels {
                    channel.features.clear();
                }
                value(detail)
            }
            Topic::Dms => {
                list(|cursor| {
                    api.list_dms(&api::ListDmsParams {
                        cursor,
                        ..Default::default()
                    })
                })
                .await
            }
            Topic::Unreads => value(
                api.unreads(&api::UnreadsParams { all: Some(true) })
                    .send()
                    .await
                    .map_err(requests::failure)?
                    .value,
            ),
            Topic::Friends => {
                list(|cursor| {
                    api.list_friends(&api::ListFriendsParams {
                        cursor,
                        ..Default::default()
                    })
                })
                .await
            }
            Topic::Members | Topic::Presence => {
                let name = server()?;
                let mut rows = Vec::new();
                // The server accepts up to 100 names per lookup. Never issue
                // an unfiltered query for a named presence watch.
                let mut groups = self.args.users.chunks(100);
                loop {
                    let users = groups.next();
                    let params = api::ListMembersParams {
                        usernames: users.map(<[String]>::to_vec),
                        limit: Some(limit),
                        ..Default::default()
                    };
                    let page = api
                        .list_members(name, &params)
                        .send()
                        .await
                        .map_err(requests::failure)?;
                    if self.args.topic == Topic::Members {
                        return value(
                            page.value
                                .into_iter()
                                .take(limit as usize)
                                .collect::<Vec<_>>(),
                        );
                    }
                    rows.extend(
                        page.value
                            .into_iter()
                            .filter(|m| users.is_none_or(|u| u.contains(&m.user.username)))
                            .take(users.map_or(50, <[String]>::len))
                            .map(|m| json!({"username":m.user.username, "online":m.online})),
                    );
                    if groups.len() == 0 {
                        break;
                    }
                }
                Ok(Value::Array(rows))
            }
            Topic::Messages => {
                let window = self.window.as_mut().ok_or(Exit::Error)?;
                let rows = window.chat.history(None, None, Some(limit)).await?;
                if rows.len() > limit as usize {
                    return Err(Exit::Limit);
                }
                let mut result = Vec::with_capacity(rows.len());
                for message in rows {
                    // A thread ID alone must not authorize another channel's
                    // or DM's content. Check the root's resolved parent too.
                    if super::super::messages::home(message.channel_id, message.dm_id)?
                        != window.parent
                    {
                        return Err(Exit::Refused);
                    }
                    let mut row = window.chat.visible(&message).await?;
                    if message.e2ee.is_some() {
                        let obj = row.as_object_mut().ok_or(Exit::Error)?;
                        if obj.remove("e2ee").is_some() {
                            row["content"] = "[Encrypted message unavailable]".into();
                            row["media"] = Value::Null;
                        }
                        row.as_object_mut()
                            .ok_or(Exit::Error)?
                            .remove("annotations");
                        row["encrypted"] = true.into();
                    }
                    result.push(row);
                }
                Ok(Value::Array(result))
            }
            Topic::Calls => value(self.calls.values().collect::<Vec<_>>()),
        }
    }

    pub(super) fn operation(&self) -> Result<&'static str> {
        Ok(match self.args.topic {
            Topic::Me | Topic::Calls => "me",
            Topic::Instance => "instance",
            Topic::Settings => "get_settings",
            Topic::Servers => "list_my_servers",
            Topic::Server => "get_server",
            Topic::Dms => "list_dms",
            Topic::Unreads => "unreads",
            Topic::Members | Topic::Presence => "list_members",
            Topic::Friends => "list_friends",
            Topic::Messages => match self.window.as_ref().ok_or(Exit::Error)?.chat.place {
                Place::Channel(_) => "channel_messages",
                Place::Dm(_) => "dm_messages",
                Place::Thread(_) => "thread_messages",
            },
        })
    }
}
