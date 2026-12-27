//! Keep local row ids stable on rename, move and replay. A binding is
//! removed by its hosted row's foreign key when the row is deleted.
use super::*;

#[derive(Clone, Copy)]
enum Binding {
    Category,
    Separator,
}

impl Binding {
    async fn bind(
        self,
        tx: &mut AnyConnection,
        room: &Room,
        local: i64,
        wire: &str,
    ) -> sqlx::Result<()> {
        let sql = match self {
            Self::Category => "INSERT INTO fed_room_categories(room,category,cat) VALUES($1,$2,$3)",
            Self::Separator => {
                "INSERT INTO fed_room_separators(room,separator,sep) VALUES($1,$2,$3)"
            }
        };
        sqlx::query(sql)
            .bind(&room.id)
            .bind(local)
            .bind(wire)
            .execute(tx)
            .await?;
        Ok(())
    }

    async fn wire(
        self,
        tx: &mut AnyConnection,
        room: &Room,
        local: i64,
        wire: Option<String>,
        allocate: bool,
    ) -> Result<String, ApiError> {
        if let Some(wire) = wire {
            return Ok(wire);
        }
        if !allocate {
            return Err(invalid());
        }
        let wire = b64u(&random::array::<16>().map_err(ApiError::internal)?);
        self.bind(tx, room, local, &wire).await?;
        Ok(wire)
    }

    async fn local(
        self,
        tx: &mut AnyConnection,
        room: &Room,
        wire: &str,
    ) -> sqlx::Result<Option<i64>> {
        let sql = match self {
            Self::Category => "SELECT m.category FROM fed_room_categories m JOIN channel_categories c ON c.id=m.category
                 WHERE m.room=$1 AND m.cat=$2 AND c.server=$3",
            Self::Separator => "SELECT m.separator FROM fed_room_separators m JOIN channel_separators s ON s.id=m.separator
                 WHERE m.room=$1 AND m.sep=$2 AND s.server=$3",
        };
        sqlx::query_scalar(sql)
            .bind(&room.id)
            .bind(wire)
            .bind(&room.server)
            .fetch_optional(tx)
            .await
    }
}

impl Layout {
    pub async fn hosted(
        tx: &mut AnyConnection,
        room: &Room,
        allocate: bool,
    ) -> Result<Self, ApiError> {
        if sqlx::query("SELECT 1 FROM category_perms WHERE server=$1 LIMIT 1")
            .bind(&room.server)
            .fetch_optional(&mut *tx)
            .await?
            .is_some()
        {
            return Err(unsupported());
        }
        let mut out = Self::default();
        let mut ids = BTreeMap::new();
        let rows = sqlx::query(
            "SELECT c.id,m.cat,c.name,c.position,c.style FROM channel_categories c
             LEFT JOIN fed_room_categories m ON m.category=c.id AND m.room=$1 WHERE c.server=$2",
        )
        .bind(&room.id)
        .bind(&room.server)
        .fetch_all(&mut *tx)
        .await?;
        for row in rows {
            let local: i64 = row.try_get(0)?;
            let wire = Binding::Category
                .wire(tx, room, local, row.try_get(1)?, allocate)
                .await?;
            let body = json!({"id":wire,"name":row.try_get::<String,_>(2)?,"pos":row.try_get::<i64,_>(3)?,"style":row.try_get::<String,_>(4)?});
            out.categories.insert(wire.clone(), body);
            ids.insert(local, wire);
        }
        let category =
            |local: Option<i64>| local.map(|id| ids.get(&id).ok_or_else(invalid)).transpose();
        let rows = sqlx::query(
            "SELECT s.id,m.sep,s.label,s.position,s.style,s.category_id FROM channel_separators s
             LEFT JOIN fed_room_separators m ON m.separator=s.id AND m.room=$1 WHERE s.server=$2",
        )
        .bind(&room.id)
        .bind(&room.server)
        .fetch_all(&mut *tx)
        .await?;
        for row in rows {
            let wire = Binding::Separator
                .wire(tx, room, row.try_get(0)?, row.try_get(1)?, allocate)
                .await?;
            let body = json!({"id":wire,"label":row.try_get::<String,_>(2)?,"pos":row.try_get::<i64,_>(3)?,"style":row.try_get::<String,_>(4)?,"cat":category(row.try_get(5)?)?});
            out.separators.insert(wire, body);
        }
        let rows = sqlx::query(
            "SELECT m.ch,c.category_id,c.perm_sync,c.position FROM channels c
             LEFT JOIN fed_room_channels m ON m.channel=c.id AND m.room=$1 WHERE c.server=$2",
        )
        .bind(&room.id)
        .bind(&room.server)
        .fetch_all(&mut *tx)
        .await?;
        for row in rows {
            let wire = row.try_get::<Option<String>, _>(0)?.ok_or_else(invalid)?;
            let body = json!({"ch":wire,"cat":category(row.try_get(1)?)?,"sync":row.try_get::<i64,_>(2)?!=0,"pos":row.try_get::<i64,_>(3)?});
            out.channels.insert(wire, body);
        }
        out.validate()?;
        Ok(out)
    }

    pub async fn project(
        &self,
        state: &AppState,
        tx: &mut AnyConnection,
        room: &Room,
        settings: &Settings,
        before: &Self,
    ) -> Result<(), ApiError> {
        if self.categories.len() as i64 > state.limits.server_categories_max
            || self.separators.len() as i64 > state.limits.server_separators_max
        {
            return Err(unsupported());
        }
        for change in self.changes(before)? {
            change.apply(state, tx, room, settings).await?;
        }
        if Self::hosted(tx, room, false).await? != *self {
            return Err(invalid());
        }
        Ok(())
    }
}

impl Change {
    async fn apply(
        &self,
        state: &AppState,
        tx: &mut AnyConnection,
        room: &Room,
        settings: &Settings,
    ) -> Result<(), ApiError> {
        let v = &self.body;
        let field = |key: &str| v[key].as_str().ok_or_else(invalid);
        let server = &room.server;
        if v["gone"] == true {
            let (binding, sql) = match self.kind {
                "category" => (
                    Binding::Category,
                    "DELETE FROM channel_categories WHERE server=$1 AND id=$2",
                ),
                "chsep" => (
                    Binding::Separator,
                    "DELETE FROM channel_separators WHERE server=$1 AND id=$2",
                ),
                _ => return Err(invalid()),
            };
            let id = binding
                .local(tx, room, field("id")?)
                .await?
                .ok_or_else(invalid)?;
            sqlx::query(sql).bind(server).bind(id).execute(tx).await?;
            return Ok(());
        }
        let pos = v["pos"].as_i64().ok_or_else(invalid)?;
        let cat = match v["cat"].as_str() {
            Some(id) => Some(
                Binding::Category
                    .local(tx, room, id)
                    .await?
                    .ok_or_else(invalid)?,
            ),
            None => None,
        };
        if self.kind == "chcat" {
            let sync = i64::from(v["sync"].as_bool().ok_or_else(invalid)?);
            let changed=sqlx::query(
                "UPDATE channels SET category_id=$1,perm_sync=$2,position=$3
                 WHERE server=$4 AND id=(SELECT channel FROM fed_room_channels WHERE room=$5 AND ch=$6)"
            ).bind(cat).bind(sync).bind(pos).bind(server).bind(&room.id).bind(field("ch")?).execute(tx).await?;
            if changed.rows_affected() != 1 {
                return Err(invalid());
            }
            return Ok(());
        }
        let id = field("id")?;
        let style = field("style")?;
        match self.kind {
            "category" => {
                let name = field("name")?;
                settings.check_profanity(api::ProfanityTarget::CategoryNames, name)?;
                if let Some(local) = Binding::Category.local(tx, room, id).await? {
                    sqlx::query("UPDATE channel_categories SET name=$1,position=$2,style=$3 WHERE server=$4 AND id=$5")
                        .bind(name).bind(pos).bind(style).bind(server).bind(local).execute(tx).await?;
                } else {
                    let local=sqlx::query_scalar("INSERT INTO channel_categories(name,position,style,server,created_at) VALUES($1,$2,$3,$4,$5) RETURNING id")
                        .bind(name).bind(pos).bind(style).bind(server).bind(state.clock.unix()).fetch_one(&mut *tx).await?;
                    Binding::Category.bind(tx, room, local, id).await?;
                }
            }
            "chsep" => {
                let label = field("label")?;
                if !label.is_empty() {
                    settings.check_profanity(api::ProfanityTarget::CategoryNames, label)?;
                }
                if let Some(local) = Binding::Separator.local(tx, room, id).await? {
                    sqlx::query("UPDATE channel_separators SET label=$1,position=$2,style=$3,category_id=$4 WHERE server=$5 AND id=$6")
                        .bind(label).bind(pos).bind(style).bind(cat).bind(server).bind(local).execute(tx).await?;
                } else {
                    let local=sqlx::query_scalar("INSERT INTO channel_separators(label,position,style,category_id,server,created_at) VALUES($1,$2,$3,$4,$5,$6) RETURNING id")
                        .bind(label).bind(pos).bind(style).bind(cat).bind(server).bind(state.clock.unix()).fetch_one(&mut *tx).await?;
                    Binding::Separator.bind(tx, room, local, id).await?;
                }
            }
            _ => return Err(invalid()),
        }
        Ok(())
    }
}
