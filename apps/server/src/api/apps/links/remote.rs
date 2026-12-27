//! Remote consent is deliberately separate from local delivery. Nothing in
//! this table is a principal, an account, or a permission to send records.
use super::{
    Actor, AnyConnection, ApiError, App, AppLink, AppLinkRemote, AppState, Row, Settings, conflict,
    contract, not_found,
    statements::{self, Description},
    store,
};
use crate::{
    api::{SettingsExt as _, seal},
    db,
    fed::apps::{self as transport, Step},
};
use rchat_fed::call::Origin;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Statement {
    from: i64,
    to: i64,
    name: String,
    generation: i64,
    revision: i64,
    other_generation: i64,
    other_revision: i64,
    description: Option<Description>,
    reviewed: Option<Description>,
}

#[derive(Serialize, Deserialize)]
struct Agreement {
    #[serde(default)]
    audience: Option<String>,
    ours: Step,
    theirs: Step,
    generation: i64,
    revision: i64,
    ours_info: Option<Description>,
    theirs_info: Option<Description>,
}

impl Default for Agreement {
    fn default() -> Self {
        Self {
            audience: None,
            ours: Step::Offer,
            theirs: Step::Offer,
            generation: 0,
            revision: 0,
            ours_info: None,
            theirs_info: None,
        }
    }
}

pub(super) struct Offer {
    pub id: i64,
    name: String,
    origin: String,
    pub instance: String,
    peer: i64,
    owner: i64,
    revision: i64,
    agreement: Agreement,
}

impl Offer {
    pub fn consented(&self) -> bool {
        self.agreement.ours == Step::Accept && self.agreement.theirs == Step::Accept
    }

    fn closed(&self) -> bool {
        self.agreement.ours.stopped() || self.agreement.theirs.stopped()
    }

    pub(super) fn review(&self, app: &App, current: bool) -> AppLink {
        let a = &self.agreement;
        let mut link = AppLink {
            id: self.id,
            name: self.name.clone(),
            peer: self.peer,
            origin: Some(self.origin.clone()),
            revision: app.revision,
            peer_revision: a.revision,
            generation: a.generation,
            ..Default::default()
        };
        link.state = if self.closed() {
            if a.ours == Step::End || a.theirs == Step::End {
                "remote_ended"
            } else {
                "remote_paused"
            }
        } else if !current {
            "remote_stale"
        } else if let (Some(ours), Some(theirs)) = (&a.ours_info, &a.theirs_info) {
            link.title = theirs.title.clone();
            link.server = theirs.server.clone();
            link.sends = ours.routes(theirs);
            link.receives = theirs.routes(ours);
            link.approved = a.ours == Step::Accept;
            link.peer_approved = a.theirs == Step::Accept;
            if link.sends.is_empty() && link.receives.is_empty() {
                "remote_incompatible"
            } else if link.approved && link.peer_approved {
                "remote_consented"
            } else {
                "remote_review"
            }
        } else if a.generation == 0 {
            "remote_offered"
        } else if a.ours_info.is_some() {
            "remote_described"
        } else {
            "remote_paired"
        }
        .into();
        link
    }

    fn statement(&self, app: i64, step: Step) -> Statement {
        let a = &self.agreement;
        let paired = step != Step::Offer;
        Statement {
            from: app,
            to: self.peer,
            name: self.name.clone(),
            generation: self.id,
            revision: self.revision,
            other_generation: if paired { a.generation } else { 0 },
            other_revision: if paired { a.revision } else { 0 },
            description: if matches!(step, Step::Describe | Step::Accept) {
                a.ours_info.clone()
            } else {
                None
            },
            reviewed: if step == Step::Accept {
                a.theirs_info.clone()
            } else {
                None
            },
        }
    }

    // Only a signed push from the exact peer can advance their half. Neither a
    // retry nor a later Offer replaces an immutable statement for this review.
    fn accept(&mut self, app: i64, step: Step, msg: Statement, retired: i64) -> bool {
        if self.closed()
            || msg.to != app
            || msg.from != self.peer
            || msg.name != self.name
            || msg.generation <= retired
            || !(1..=9_007_199_254_740_991).contains(&msg.revision)
            || !(1..=9_007_199_254_740_991).contains(&msg.generation)
        {
            return false;
        }
        let a = &mut self.agreement;
        if a.generation != 0 && (a.generation != msg.generation || a.revision != msg.revision) {
            return false;
        }
        let bound = msg.other_generation == self.id && msg.other_revision == self.revision;
        let blind = msg.other_generation == 0 && msg.other_revision == 0;
        match step {
            Step::Offer
                if blind
                    && a.generation == 0
                    && msg.description.is_none()
                    && msg.reviewed.is_none() => {}
            Step::Describe
                if bound
                    && a.generation != 0
                    && a.theirs == Step::Offer
                    && msg.description.as_ref().is_some_and(Description::valid)
                    && msg.reviewed.is_none() =>
            {
                a.theirs_info = msg.description;
            }
            Step::Accept
                if bound
                    && a.theirs == Step::Describe
                    && a.ours_info.is_some()
                    && a.ours_info == msg.reviewed
                    && a.theirs_info == msg.description => {}
            Step::Pause | Step::End
                if (bound || blind) && msg.description.is_none() && msg.reviewed.is_none() => {}
            _ => return false,
        }
        a.generation = msg.generation;
        a.revision = msg.revision;
        a.theirs = step;
        true
    }

    async fn save(&self, conn: &mut AnyConnection, app: i64) -> Result<(), ApiError> {
        let data = serde_json::to_string(&self.agreement).map_err(ApiError::internal)?;
        if sqlx::query("UPDATE app_remote_offers SET agreement=$1,closed=$2 WHERE app=$3 AND id=$4")
            .bind(data)
            .bind(i64::from(self.closed()))
            .bind(app)
            .bind(self.id)
            .execute(&mut *conn)
            .await?
            .rows_affected()
            != 1
        {
            return Err(conflict());
        }
        if self.closed() {
            // No retry may reuse a withdrawn approval. The signed offer
            // generation is retired separately, even across new pairings.
            sqlx::query("DELETE FROM app_link_outbox WHERE offer=$1")
                .bind(self.id)
                .execute(&mut *conn)
                .await?;
            sqlx::query("DELETE FROM app_link_inbox WHERE offer=$1")
                .bind(self.id)
                .execute(&mut *conn)
                .await?;
        }
        if self.closed() && self.agreement.generation > 0 {
            sqlx::query("INSERT INTO app_remote_tombstones(app,name,origin,instance,peer,generation)
                VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT(app,name,origin,instance,peer)
                DO UPDATE SET generation=excluded.generation WHERE app_remote_tombstones.generation<excluded.generation")
                .bind(app).bind(&self.name).bind(&self.origin).bind(&self.instance)
                .bind(self.peer).bind(self.agreement.generation).execute(conn).await?;
        }
        Ok(())
    }

    pub(super) async fn current(
        &self,
        conn: &mut AnyConnection,
        app: &App,
        settings: &Settings,
        now: i64,
    ) -> Result<bool, ApiError> {
        if self.revision != app.revision
            || !store::current_owner(conn, app, self.owner, now).await?
        {
            return Ok(false);
        }
        if let Some(info) = &self.agreement.ours_info {
            if self.agreement.audience.is_none()
                || self.agreement.audience != store::witness(conn, app, settings, info, now).await?
            {
                return Ok(false);
            }
            // Counts describe the approval instant. New source rows must not
            // invalidate the approval that expressly authorizes their emit.
            if self.consented() {
                return Ok(info.server == app.server && app.definition["name"] == info.title);
            }
            let observed = statements::describe(conn, app, &self.name, settings, now).await?;
            return Ok(&observed == info);
        }
        Ok(true)
    }
}

pub(super) async fn offers(conn: &mut AnyConnection, app: i64) -> Result<Vec<Offer>, ApiError> {
    sqlx::query(
        "SELECT id,name,origin,instance,peer,owner_uid,revision,agreement
        FROM app_remote_offers WHERE app=$1 ORDER BY id",
    )
    .bind(app)
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|row| {
        Ok(Offer {
            id: row.try_get("id")?,
            name: row.try_get("name")?,
            origin: row.try_get("origin")?,
            instance: row.try_get("instance")?,
            peer: row.try_get("peer")?,
            owner: row.try_get("owner_uid")?,
            revision: row.try_get("revision")?,
            agreement: serde_json::from_str(&row.try_get::<String, _>("agreement")?)
                .map_err(ApiError::internal)?,
        })
    })
    .collect()
}

pub(super) async fn list(
    state: &AppState,
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    settings: &Settings,
    uid: i64,
) -> Result<Vec<AppLink>, ApiError> {
    let mut links = Vec::new();
    for item in offers(conn, app.id).await? {
        if !actor.owner && !item.consented() {
            continue;
        }
        let mut current = false;
        if !item.closed()
            && (!actor.owner || item.owner == uid)
            && transport::available(state, settings)
            && let Ok(peer) = transport::origin(state, &item.origin)
            && transport::identity(conn, &peer)
                .await
                .is_ok_and(|id| id == item.instance)
        {
            current = item.current(conn, app, settings, actor.now).await?;
        }
        let mut link = item.review(app, current);
        if !actor.owner {
            if link.state != "remote_consented" {
                continue;
            }
            link.generation = 0;
            link.peer_revision = 0;
            link.sends.clear();
            link.receives.clear();
        }
        links.push(link);
    }
    Ok(links)
}

pub(super) struct Pending {
    peer: Origin,
    instance: String,
    step: Step,
    bytes: Vec<u8>,
}

impl Pending {
    #[cfg(test)]
    pub(super) fn statement_for_test(self) -> Vec<u8> {
        self.bytes
    }

    pub async fn send(self, state: &AppState) -> Result<(), ApiError> {
        transport::send(state, &self.peer, &self.instance, self.step, self.bytes).await
    }
}

async fn start(
    conn: &mut AnyConnection,
    app: &App,
    uid: i64,
    input: &AppLinkRemote,
    instance: &str,
) -> Result<(), ApiError> {
    if input.peer <= 0
        || input.peer_revision != 0
        || input.generation != 0
        || contract::get(app, &input.name).is_none()
        || store::offers(conn, app.id)
            .await?
            .iter()
            .any(|o| o.name == input.name)
    {
        return Err(conflict());
    }
    sqlx::query("DELETE FROM app_remote_offers WHERE app=$1 AND name=$2 AND closed=1")
        .bind(app.id)
        .bind(&input.name)
        .execute(&mut *conn)
        .await?;
    if offers(conn, app.id).await?.len() >= contract::MAX_LINKS {
        return Err(conflict());
    }
    let data = serde_json::to_string(&Agreement::default()).map_err(ApiError::internal)?;
    if sqlx::query(
        "INSERT INTO app_remote_offers(app,name,origin,instance,peer,owner_uid,revision,agreement)
        VALUES($1,$2,$3,$4,$5,$6,$7,$8) ON CONFLICT(app,name) DO NOTHING",
    )
    .bind(app.id)
    .bind(&input.name)
    .bind(&input.origin)
    .bind(instance)
    .bind(input.peer)
    .bind(uid)
    .bind(app.revision)
    .bind(data)
    .execute(conn)
    .await?
    .rows_affected()
        != 1
    {
        return Err(conflict());
    }
    Ok(())
}

pub(super) async fn decide(
    state: &AppState,
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    settings: &Settings,
    uid: i64,
    input: &AppLinkRemote,
) -> Result<Option<Pending>, ApiError> {
    let step = match input.decision.as_str() {
        "offer" => Step::Offer,
        "describe" => Step::Describe,
        "approve" => Step::Accept,
        "pause" => Step::Pause,
        "end" => Step::End,
        _ => return Err(not_found()),
    };
    let peer = transport::origin(state, &input.origin).ok();
    let instance = if transport::available(state, settings)
        && let Some(origin) = &peer
    {
        transport::identity(conn, origin).await.ok()
    } else {
        None
    };
    if !step.stopped() {
        app.match_revision(input.revision)?;
        let allowed = instance.as_deref().ok_or_else(not_found)?;
        if step == Step::Offer && input.id.is_none() {
            start(conn, app, uid, input, allowed).await?;
        } else if input.id.is_none() {
            return Err(conflict());
        }
    } else if input.id.is_none() {
        return Err(conflict());
    }
    let mut item = offers(conn, app.id)
        .await?
        .into_iter()
        .find(|o| {
            o.name == input.name
                && o.peer == input.peer
                && o.origin == input.origin
                && input.id.is_none_or(|id| id == o.id)
        })
        .ok_or_else(not_found)?;
    let trusted = instance.as_ref() == Some(&item.instance);
    if step.stopped() {
        if item.agreement.ours == Step::End && step != Step::End {
            return Err(conflict());
        }
        item.agreement.ours = step;
    } else {
        if !trusted
            || item.closed()
            || item.owner != uid
            || !item.current(conn, app, settings, actor.now).await?
            || item.agreement.generation != input.generation
            || item.agreement.revision != input.peer_revision
        {
            return Err(conflict());
        }
        match step {
            Step::Offer => (),
            Step::Describe if item.agreement.ours_info.is_some() => (),
            Step::Describe if item.agreement.generation > 0 => {
                let info = statements::describe(conn, app, &item.name, settings, actor.now).await?;
                if !info.valid() {
                    return Err(conflict());
                }
                item.agreement.audience = Some(
                    store::witness(conn, app, settings, &info, actor.now)
                        .await?
                        .ok_or_else(conflict)?,
                );
                item.agreement.ours_info = Some(info);
                if item.agreement.ours == Step::Offer {
                    item.agreement.ours = Step::Describe;
                }
            }
            Step::Accept
                if matches!(
                    item.review(app, true).state.as_str(),
                    "remote_review" | "remote_consented"
                ) =>
            {
                item.agreement.ours = Step::Accept;
            }
            _ => return Err(conflict()),
        }
    }
    item.save(conn, app.id).await?;
    let Some(peer) = peer.filter(|_| trusted) else {
        return Ok(None);
    };
    let bytes = serde_json::to_vec(&item.statement(app.id, step)).map_err(ApiError::internal)?;
    if bytes.len() > 64 * 1024 {
        return Err(ApiError::invalid(
            "The description exceeds the link message limit.",
            "name",
        ));
    }
    Ok(Some(Pending {
        peer,
        instance: item.instance,
        step,
        bytes,
    }))
}

/// Called only following the federation transport's signature, replay, audience,
/// method, negotiation and allowlist checks. An unmatched offer creates no data.
pub(crate) async fn receive(
    state: &AppState,
    peer: &Origin,
    step: Step,
    bytes: &[u8],
) -> Result<(), ApiError> {
    if step == Step::Send {
        return super::relay::receive(state, peer, bytes).await;
    }
    let msg: Statement = serde_json::from_slice(bytes).map_err(|_| not_found())?;
    if !contract::identifier(&msg.name)
        || msg.to <= 0
        || msg.from <= 0
        || db::ring(&state.db).required()
    {
        return Err(not_found());
    }
    let settings = Settings::cached(&state.db).await;
    if !transport::available(state, &settings) {
        return Err(not_found());
    }
    let (mut tx, app, mut item) = locked(state, peer, msg.to, msg.from, &msg.name).await?;
    let now = state.clock.unix_ms();
    let instance = item.instance.clone();
    if !step.stopped() && !item.current(&mut tx, &app, &settings, now).await? {
        return Err(not_found());
    }
    let retired: Option<i64> = sqlx::query_scalar(
        "SELECT generation FROM app_remote_tombstones WHERE app=$1 AND name=$2 AND origin=$3 AND instance=$4 AND peer=$5")
        .bind(app.id).bind(&item.name).bind(&item.origin).bind(&instance).bind(item.peer).fetch_optional(&mut *tx).await?;
    if item.accept(app.id, step, msg, retired.unwrap_or(0)) {
        item.save(&mut tx, app.id).await?;
    }
    tx.commit().await?;
    Ok(())
}

pub(super) async fn locked(
    state: &AppState,
    peer: &Origin,
    to: i64,
    from: i64,
    name: &str,
) -> Result<(super::Tx, App, Offer), ApiError> {
    if db::ring(&state.db).required() {
        return Err(not_found());
    }
    let mut tx = db::begin_write(&state.db).await?;
    let instance = transport::identity(&mut tx, peer).await?;
    let server: String = sqlx::query_scalar(
        "SELECT a.server FROM app_remote_offers o JOIN installed_apps a ON a.id=o.app
         WHERE o.app=$1 AND o.peer=$2 AND o.name=$3 AND o.origin=$4 AND o.instance=$5
         AND a.server IS NOT NULL AND a.dm IS NULL AND o.closed=0",
    )
    .bind(to)
    .bind(from)
    .bind(name)
    .bind(peer.as_str())
    .bind(&instance)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_found)?;
    db::lock_server(&mut tx, &server).await?;
    let floor = seal::copy_place(
        &mut tx,
        db::is_sqlite(&state.db),
        seal::Source::Server(&server),
    )
    .await?;
    if floor.floor().is_some() {
        return Err(not_found());
    }
    let now = state.clock.unix_ms();
    let app = super::super::by_id(
        &mut tx,
        to,
        &server,
        None,
        &Actor {
            now,
            ..Default::default()
        },
    )
    .await?;
    let item = offers(&mut tx, app.id)
        .await?
        .into_iter()
        .find(|o| {
            o.name == name && o.origin == peer.as_str() && o.instance == instance && o.peer == from
        })
        .ok_or_else(not_found)?;
    if !store::current_owner(&mut tx, &app, item.owner, now).await? {
        return Err(not_found());
    }
    super::super::placement::require_primary(state, &mut tx, app.id).await?;
    Ok((tx, app, item))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer(id: i64, peer: i64) -> Offer {
        Offer {
            id,
            peer,
            owner: 10,
            name: "registrar".into(),
            origin: "https://other.example".into(),
            instance: "other".into(),
            revision: id + 1,
            agreement: Agreement::default(),
        }
    }

    fn description(sends: bool) -> Description {
        let route = super::super::AppLinkRoute {
            collection: "work".into(),
            fields: vec!["grade".into()],
            into: if sends { "" } else { "grades" }.into(),
            see: if sends { "me.link(\"registrar\")" } else { "" }.into(),
            readers: if sends { "" } else { "me.owner" }.into(),
            records: sends.then_some(2),
            members: (!sends).then_some(1),
        };
        Description {
            title: "School".into(),
            server: "classes".into(),
            sends: if sends { vec![route.clone()] } else { vec![] },
            accepts: if sends { vec![] } else { vec![route] },
        }
    }

    #[test]
    fn only_bound_immutable_descriptions_can_be_approved_and_stops_survive_reoffers() {
        let app = App {
            id: 1,
            revision: 11,
            ..Default::default()
        };
        let mut a = offer(10, 2);
        let mut b = offer(20, 1);
        assert!(!a.accept(1, Step::Accept, b.statement(2, Step::Accept), 0));
        assert!(!a.accept(1, Step::Offer, b.statement(3, Step::Offer), 0));
        assert!(a.accept(1, Step::Offer, b.statement(2, Step::Offer), 0));
        assert!(b.accept(2, Step::Offer, a.statement(1, Step::Offer), 0));
        a.agreement.ours_info = Some(description(true));
        b.agreement.ours_info = Some(description(false));
        let mut wrong = b.statement(2, Step::Describe);
        wrong.other_revision += 1;
        assert!(!a.accept(1, Step::Describe, wrong, 0));
        assert!(a.accept(1, Step::Describe, b.statement(2, Step::Describe), 0));
        assert!(b.accept(2, Step::Describe, a.statement(1, Step::Describe), 0));
        assert!(!a.accept(1, Step::Describe, b.statement(2, Step::Describe), 0));
        let mut changed = b.statement(2, Step::Accept);
        changed.reviewed.as_mut().unwrap().sends[0].records = Some(3);
        assert!(!a.accept(1, Step::Accept, changed, 0));
        let mut changed = b.statement(2, Step::Accept);
        changed.description.as_mut().unwrap().accepts[0].members = Some(99);
        assert!(!a.accept(1, Step::Accept, changed, 0));
        assert!(a.accept(1, Step::Accept, b.statement(2, Step::Accept), 0));
        assert_eq!(a.review(&app, true).state, "remote_review");
        a.agreement.ours = Step::Accept;
        assert_eq!(a.review(&app, true).state, "remote_consented");
        assert_eq!(a.review(&app, false).state, "remote_stale");
        assert!(a.accept(1, Step::Pause, b.statement(2, Step::Pause), 0));
        assert!(!a.accept(1, Step::Accept, b.statement(2, Step::Accept), 0));
        let mut replacement = offer(11, 2);
        assert!(!replacement.accept(1, Step::Offer, b.statement(2, Step::Offer), 20));
        assert!(!replacement.accept(1, Step::Accept, b.statement(2, Step::Accept), 20));
        let fresh = offer(21, 1);
        assert!(replacement.accept(1, Step::Offer, fresh.statement(2, Step::Offer), 20));
        assert!(!replacement.accept(1, Step::End, b.statement(2, Step::End), 20));
    }

    #[test]
    fn reject_unexpected_data_and_partial_counts() {
        let mut info = description(true);
        assert!(info.valid());
        info.sends[0].records = None;
        assert!(!info.valid());
        let mut value = serde_json::to_value(offer(10, 2).statement(1, Step::Offer)).unwrap();
        value["values"] = serde_json::json!({"grade":"A"});
        assert!(serde_json::from_value::<Statement>(value).is_err());
        let mut info = serde_json::to_value(description(false)).unwrap();
        info["accepts"][0]["record"] = serde_json::json!("hidden");
        assert!(serde_json::from_value::<Description>(info).is_err());
    }
}
