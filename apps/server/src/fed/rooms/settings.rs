//! A shared server's display settings follow the owner-signed registers.
//! Each holder keeps its own routing key, credentials and access policy.
use super::*;
use api::server_about::{ABOUT_MAX, IconKind};
use rchat_wire::ProfilesMode;

#[cfg(test)]
mod tests;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Name {
    name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct About {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    icon: IconKind,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Colors {
    name: Option<String>,
    banner: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct MemberList {
    hide: bool,
    members_visible: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Profiles {
    mode: ProfilesMode,
}

#[derive(Clone, Debug, PartialEq)]
struct View {
    display: Name,
    about: About,
    colors: Colors,
    list: MemberList,
    profiles: Profiles,
}

impl View {
    fn initial(name: String) -> Self {
        Self {
            display: Name { name },
            about: About::default(),
            colors: Colors::default(),
            list: MemberList {
                hide: false,
                members_visible: true,
            },
            profiles: Profiles::default(),
        }
    }

    fn check(&self, settings: Option<&Settings>) -> Result<(), ApiError> {
        let name = &self.display.name;
        if !sharing::text(name)
            || name.trim() != name
            || matches!(name.as_str(), "." | "..")
            || api::auth::clean_multiline(
                self.about.text.as_deref().unwrap_or_default(),
                ABOUT_MAX,
                "Description",
            )? != self.about.text
            || [&self.colors.name, &self.colors.banner]
                .into_iter()
                .flatten()
                .any(|c| !rchat_place::colors::valid(c))
        {
            return Err(invalid());
        }
        if let Some(settings) = settings {
            settings.check_profanity(api::ProfanityTarget::ServerNames, name)?;
            if let Some(text) = &self.about.text {
                settings.check_profanity(api::ProfanityTarget::ServerNames, text)?;
            }
        }
        Ok(())
    }

    async fn hosted(tx: &mut AnyConnection, server: &str) -> Result<Self, ApiError> {
        let row=sqlx::query(
            "SELECT display_name,description,icon_kind,name_color,banner_color,hide_members,members_visible,
                    profiles_mode,icon_image,CASE WHEN EXISTS(SELECT 1 FROM server_previews WHERE server=$1) THEN 1 ELSE 0 END
             FROM servers WHERE name=$1 AND COALESCE(password_hash,'')<>'!purging'"
        ).bind(server).fetch_optional(tx).await?.ok_or_else(not_found)?;
        let icon: Option<String> = row.try_get(2)?;
        let raw_mode: String = row.try_get(7)?;
        let mode = ProfilesMode::parse(&raw_mode);
        if mode.as_str() != raw_mode
            || row.try_get::<Option<String>, _>(8)?.is_some()
            || row.try_get::<i64, _>(9)? != 0
        {
            return Err(unavailable(
                "Shared servers require a supported profile mode, generated icon and default invitation preview.",
            ));
        }
        let icon = match icon.as_deref() {
            None | Some("letter") => IconKind::Letter,
            Some("identicon") => IconKind::Identicon,
            _ => return Err(unsupported()),
        };
        let view = Self {
            display: Name {
                name: row.try_get(0)?,
            },
            about: About {
                text: row.try_get(1)?,
                icon,
            },
            colors: Colors {
                name: row.try_get(3)?,
                banner: row.try_get(4)?,
            },
            list: MemberList {
                hide: row.try_get::<i64, _>(5)? != 0,
                members_visible: row.try_get::<i64, _>(6)? != 0,
            },
            profiles: Profiles { mode },
        };
        view.check(None)?;
        Ok(view)
    }

    /// An older checkpoint has only the signed genesis name. Default the
    /// presentation fields only when the corresponding register is absent.
    async fn signed(tx: &mut AnyConnection, room: &Room) -> Result<Self, ApiError> {
        let replay = replica(tx, &room.id, None).await?;
        let owner = room.owner.clone();
        work(move || {
            let mut acl = replay.restore()?;
            let sum = acl.fresh_summary();
            let ix = &acl.r.acl.ix;
            let genesis = &ix.ev[ix.genesis.ok_or_else(invalid)?];
            let name = genesis
                .c
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(invalid)?;
            if sum["rules"] != engine::RULES
                || sum["owners"] != json!([owner])
                || genesis.c.get("shared").and_then(|s| s["name"].as_str()) != Some(name)
            {
                return Err(invalid());
            }
            let mut view = Self::initial(name.to_owned());
            if !sum["profiles"].is_null() {
                view.apply("profile_mode", &json!({"mode":sum["profiles"]}))?;
            }
            for (kind, key) in [
                ("settings", "settings"),
                ("about", "about"),
                ("colors", "colors"),
                ("member_list", "memberList"),
            ] {
                if !sum[key].is_null() {
                    view.apply(kind, &sum[key])?;
                }
            }
            view.check(None)?;
            Ok(view)
        })
        .await
    }

    fn apply(&mut self, kind: &str, body: &Value) -> Result<(), ApiError> {
        fn read<T: serde::de::DeserializeOwned + Serialize>(body: &Value) -> Result<T, ApiError> {
            let typed: T = serde_json::from_value(body.clone()).map_err(|_| invalid())?;
            if serde_json::to_value(&typed).map_err(ApiError::internal)? != *body {
                return Err(invalid());
            }
            Ok(typed)
        }
        match kind {
            "settings" => self.display = read(body)?,
            "about" => self.about = read(body)?,
            "colors" => self.colors = read(body)?,
            "member_list" => self.list = read(body)?,
            "profile_mode" => self.profiles = read(body)?,
            _ => return Err(invalid()),
        }
        Ok(())
    }

    async fn store(
        &self,
        tx: &mut AnyConnection,
        room: &Room,
        settings: &Settings,
    ) -> Result<(), ApiError> {
        self.check(Some(settings))?;
        if room.local_home() {
            return Err(not_found());
        }
        let changed=sqlx::query(
            "UPDATE servers SET display_name=$2,description=$3,icon_kind=$4,name_color=$5,banner_color=$6,hide_members=$7,members_visible=$8,profiles_mode=$9
             WHERE name=$1 AND COALESCE(password_hash,'')<>'!purging'"
        ).bind(&room.server).bind(&self.display.name).bind(&self.about.text).bind(self.about.icon.as_str())
            .bind(&self.colors.name).bind(&self.colors.banner).bind(i64::from(self.list.hide)).bind(i64::from(self.list.members_visible))
            .bind(self.profiles.mode.as_str()).execute(&mut *tx).await?;
        if changed.rows_affected() != 1 || Self::hosted(tx, &room.server).await? != *self {
            return Err(invalid());
        }
        Ok(())
    }

    async fn publish(
        self,
        state: &AppState,
        tx: &mut AnyConnection,
        room: &Room,
        at: i64,
    ) -> Result<(), ApiError> {
        if !room.local_home() {
            return Err(not_found());
        }
        sharing::supported(tx, &room.server).await?;
        let next = Self::hosted(tx, &room.server).await?;
        if self == next {
            return Ok(());
        }
        let updates = [
            (
                "settings",
                self.display != next.display,
                json!(next.display),
            ),
            ("about", self.about != next.about, json!(next.about)),
            ("colors", self.colors != next.colors, json!(next.colors)),
            ("member_list", self.list != next.list, json!(next.list)),
            (
                "profile_mode",
                self.profiles != next.profiles,
                json!(next.profiles),
            ),
        ];
        for (kind, changed, body) in updates {
            if changed {
                Box::pin(sign(state, tx, room, &room.owner, kind, body, None, at)).await?;
            }
        }
        if Self::signed(tx, room).await? != next {
            return Err(invalid());
        }
        Ok(())
    }
}

pub(super) async fn seed(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
    at: i64,
) -> Result<(), ApiError> {
    View::signed(tx, room)
        .await?
        .publish(state, tx, room, at)
        .await
}

pub(super) fn validate(event: &Event) -> Result<(), ApiError> {
    let mut view = View::initial("Server".to_owned());
    view.apply(event.field("t"), &event.value["c"])?;
    view.check(None)
}

pub(super) async fn install(
    tx: &mut AnyConnection,
    room: &Room,
    settings: &Settings,
) -> Result<(), ApiError> {
    View::signed(tx, room)
        .await?
        .store(tx, room, settings)
        .await
}

pub(super) async fn receive(
    tx: &mut AnyConnection,
    room: &Room,
    event: &Event,
    settings: &Settings,
) -> Result<(), ApiError> {
    if room.local_home() || event.field("a") != room.owner {
        return Err(not_found());
    }
    let mut desired = View::hosted(tx, &room.server).await?;
    desired.apply(event.field("t"), &event.value["c"])?;
    append(tx, room, event, false, None).await?;
    if desired != View::signed(tx, room).await? {
        return Err(invalid());
    }
    desired.store(tx, room, settings).await
}

/// Only the display name changes while sharing. The caller uses this
/// observation to choose the routing key, then rechecks under its row lock.
pub(crate) async fn shared(db: &Db, server: &str) -> Result<bool, ApiError> {
    let mut conn = db.acquire().await?;
    Ok(frozen(&mut conn, server).await?)
}

#[must_use = "finish the owner-signed settings change before committing"]
pub(crate) struct Edit(Option<Box<(Room, View)>>);

pub(crate) async fn begin(
    state: &AppState,
    tx: &mut AnyConnection,
    server: &str,
    user: &User,
    expected: bool,
    unsupported_change: bool,
) -> Result<Edit, ApiError> {
    if frozen(tx, server).await? != expected {
        return Err(unavailable(
            "Sharing changed. Refresh the server before saving.",
        ));
    }
    if !expected {
        return Ok(Edit(None));
    }
    if unsupported_change {
        return Err(unavailable("Stop sharing before making this change."));
    }
    let (room, actor) = roles::acting(state, tx, server, user)
        .await?
        .ok_or_else(not_found)?;
    if actor != room.owner
        || access::ranks::rank_in(tx, server, &user.username)
            .await?
            .tier
            != rchat_perms::hier::Tier::Owner
    {
        return Err(not_found());
    }
    roles::check(tx, &room).await?;
    let before = View::signed(tx, &room).await?;
    if before != View::hosted(tx, server).await? {
        return Err(invalid());
    }
    Ok(Edit(Some(Box::new((room, before)))))
}

impl Edit {
    pub(crate) async fn finish(
        self,
        state: &AppState,
        tx: &mut AnyConnection,
    ) -> Result<(), ApiError> {
        if let Some(change) = self.0 {
            let (room, before) = *change;
            before
                .publish(state, tx, &room, state.clock.unix_ms())
                .await?;
        }
        Ok(())
    }
}

pub(super) async fn announce(state: &AppState, server: &str) {
    let columns = access::LITE_COLUMNS;
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {columns} FROM servers WHERE name=$1 AND COALESCE(password_hash,'')<>'!purging'"
    )))
    .bind(server)
    .fetch_optional(&state.db)
    .await;
    if let Ok(Some(row)) = row
        && let Ok(server) = access::lite_row(&state.db, &row, 0).await
    {
        state
            .hub
            .broadcast(crate::ws::WsEvent::ServerUpdated { server });
    }
}
