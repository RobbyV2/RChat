use super::*;
use rchat_access_policy::{Profile as Layer, Site, resolve::Warning};

pub(super) type Ids = BTreeMap<String, i64>;

/// The stable key of a page-created profile is shared with export. File keys
/// stay attached after retirement so an archived row can be referenced again.
pub(super) struct Stored {
    pub id: i64,
    pub name: String,
    pub label: Option<String>,
    pub message: Option<String>,
    pub archived: bool,
    file: bool,
    keyed: bool,
    pub values: Rows,
    pub listed: BTreeSet<String>,
    pub auto: BTreeSet<String>,
}

pub(super) async fn stored(conn: &mut AnyConnection) -> anyhow::Result<BTreeMap<String, Stored>> {
    let mut by_id = BTreeMap::new();
    let mut taken = BTreeSet::from(["default".to_owned()]);
    for r in sqlx::query("SELECT id,name,label,message,archived_at,source,is_default,config_key FROM profiles ORDER BY id").fetch_all(&mut *conn).await? {
        let id: i64 = r.try_get(0)?;
        let key:Option<String> = if r.try_get::<i64,_>(6)?==1 {Some("default".into())} else {r.try_get(7)?};
        if let Some(k) = &key {taken.insert(k.clone());}
        let keyed = key.is_some();
        by_id.insert(id,(key,Stored {
            keyed,
            id,name:r.try_get(1)?,label:r.try_get(2)?,message:r.try_get(3)?,
            archived:r.try_get::<Option<i64>,_>(4)?.is_some(),file:r.try_get::<String,_>(5)?=="file",
            values:Rows::new(), listed:BTreeSet::new(), auto:BTreeSet::new(),
        }));
    }
    for r in sqlx::query("SELECT profile_id,key,value FROM profile_values")
        .fetch_all(&mut *conn)
        .await?
    {
        if let Some((_, p)) = by_id.get_mut(&r.try_get::<i64, _>(0)?) {
            let raw: String = r.try_get(2)?;
            p.values.insert(
                r.try_get(1)?,
                serde_json::from_str(&raw).unwrap_or(Value::Null),
            );
        }
    }
    for r in sqlx::query("SELECT profile_id,server,listed,auto_join FROM profile_servers")
        .fetch_all(&mut *conn)
        .await?
    {
        if let Some((_, p)) = by_id.get_mut(&r.try_get::<i64, _>(0)?) {
            if r.try_get::<i64, _>(2)? != 0 {
                p.listed.insert(r.try_get(1)?);
            }
            if r.try_get::<i64, _>(3)? != 0 {
                p.auto.insert(r.try_get(1)?);
            }
        }
    }
    Ok(by_id
        .into_iter()
        .map(|(id, (key, p))| {
            let key = key.unwrap_or_else(|| export_key("profile", id, &mut taken));
            (key, p)
        })
        .collect())
}

/// Read just the named keys, even on installations with many servers.
pub(super) async fn server_names(
    conn: &mut AnyConnection,
    keys: BTreeSet<String>,
) -> sqlx::Result<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    let keys = keys.into_iter().collect::<Vec<_>>();
    for chunk in keys.chunks(500) {
        let sql = format!(
            "SELECT name,display_name FROM servers WHERE name IN ({}) AND COALESCE(password_hash,'') <> '!purging'",
            crate::api::placeholders(1, chunk.len())
        );
        let mut q = sqlx::query(sqlx::AssertSqlSafe(sql));
        for name in chunk {
            q = q.bind(name);
        }
        for row in q.fetch_all(&mut *conn).await? {
            out.insert(row.try_get(0)?, row.try_get(1)?);
        }
    }
    Ok(out)
}

const LISTS: [&str; 2] = ["servers_listed", "servers_auto_join"];

pub(super) async fn servers(conn: &mut AnyConnection, f: &mut File) -> anyhow::Result<()> {
    let mut keys = BTreeSet::new();
    let mut defaults = f.settings.get("default_servers").map(|v| {
        v.split(',')
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>()
    });
    if let Some(list) = &defaults {
        keys.extend(list.iter().cloned());
    }
    let mut domain_defaults = BTreeMap::new();
    for (key, domain) in &f.domains {
        if let Some(list) = domain
            .defaults()
            .map_err(|e| f.notes.failure(&format!("domains.{key}"), "settings", e))?
        {
            keys.extend(list.iter().cloned());
            domain_defaults.insert(key.clone(), list);
        }
    }
    for p in f.profiles.values() {
        keys.extend(p.servers_listed.iter().chain(&p.servers_auto_join).cloned());
    }
    for c in f.codes.values() {
        keys.extend(c.servers.iter().cloned());
    }
    for options in f.users.values().filter_map(|u| u.exceptions.as_ref()) {
        for key in LISTS {
            if let Some(Value::Array(list)) = options.get(key) {
                keys.extend(list.iter().filter_map(Value::as_str).map(str::to_owned));
            }
        }
    }
    keys.extend(f.placement.server_keys());
    let servers = server_names(conn, keys).await?;
    let mut check = |section: &str, key: &str, list: &mut Vec<String>| {
        let mut seen = BTreeSet::new();
        list.retain(|s| {
            if !servers.contains_key(s) {
                f.notes.warn(
                    section,
                    key,
                    format!("{key}: no server with the key {s}, skipped"),
                );
                false
            } else {
                seen.insert(s.clone())
            }
        });
    };
    f.placement.check_servers(&mut check);
    if let Some(list) = &mut defaults {
        check("settings", "default_servers", list);
        f.settings
            .insert("default_servers".to_owned(), list.join(","));
    }
    for (key, mut list) in domain_defaults {
        check(&format!("domains.{key}"), "default_servers", &mut list);
        if let Some(domain) = f.domains.get_mut(&key) {
            domain.set_defaults(list);
        }
    }
    for (key, p) in &mut f.profiles {
        let section = format!("profiles.{key}");
        for (field, list) in [
            (LISTS[0], &mut p.servers_listed),
            (LISTS[1], &mut p.servers_auto_join),
        ] {
            let supplied = !list.is_empty();
            check(&section, field, list);
            // Skipping every unknown server still means an explicit empty
            // list, otherwise we could silently join Default's servers.
            if key != "default" && supplied && list.is_empty() {
                p.values.insert(field.to_owned(), json!([]));
            }
        }
    }
    for (key, c) in &mut f.codes {
        check(
            &format!("registration_codes.{key}"),
            "servers",
            &mut c.servers,
        );
        c.servers.sort();
    }
    for (name, user) in &mut f.users {
        if let Some(options) = &mut user.exceptions {
            for key in LISTS {
                if let Some(v) = options.get_mut(key) {
                    let mut list: Vec<String> = serde_json::from_value(v.clone())?;
                    check(&format!("users.{name}.exceptions"), key, &mut list);
                    *v = json!(list);
                }
            }
        }
    }
    Ok(())
}

pub(super) fn id(ids: &Ids, key: Option<&str>) -> Option<i64> {
    key.filter(|&k| k != "default")
        .and_then(|k| ids.get(k))
        .copied()
}

pub(super) async fn reconcile(
    conn: &mut AnyConnection,
    f: &mut File,
    settings: &Settings,
    limits: &Limits,
    now: i64,
    changes: &mut Changes,
) -> anyhow::Result<Ids> {
    let old = stored(conn).await?;
    let mut ids: Ids = old.iter().map(|(k, p)| (k.clone(), p.id)).collect();
    let mut referenced = BTreeSet::new();
    let retained_caps =
        crate::infrastructure::domains::caps::retained(conn, f.domain_primary.as_deref()).await?;
    for (key, profile) in &old {
        if !profile.archived && retained_caps.contains(&profile.id) {
            referenced.insert(key.clone());
        }
    }
    let mut refer = |section: &str, field: &str, key: &str| {
        if !ids.contains_key(key) && !f.profiles.contains_key(key) {
            f.notes
                .error(section, field, format!("unknown profile {key}"));
        }
        referenced.insert(key.to_owned());
    };
    for (k, c) in &f.codes {
        if let Some(p) = &c.profile {
            refer(&format!("registration_codes.{k}"), "profile", p);
        }
    }
    for (k, u) in &f.users {
        if let Some(p) = &u.profile {
            refer(&format!("users.{k}"), "profile", p);
        }
    }
    for (key, domain) in &f.domains {
        if let Some(cap) = &domain.cap_profile {
            // A cap reference alone cannot silently unarchive an old profile.
            if f.profiles.contains_key(cap) || !old.get(cap).is_some_and(|p| p.archived) {
                refer(&format!("domains.{key}"), "cap_profile", cap);
            }
        }
    }
    // The sign-in resolver looks for an actual file key before a name. A
    // synthetic export key becomes usable only once the file defines it.
    let names = f
        .profiles
        .iter()
        .map(|(k, p)| (p.name.to_lowercase(), k))
        .chain(
            old.iter()
                .filter(|(k, _)| !f.profiles.contains_key(*k))
                .map(|(k, p)| (p.name.to_lowercase(), k)),
        )
        .collect::<HashMap<_, _>>();
    let mut sign_on = |section: &str, field: &str, target: &str| {
        if f.profiles.contains_key(target) || old.get(target).is_some_and(|p| p.keyed) {
            referenced.insert(target.to_owned());
        } else if let Some(&key) = names.get(&target.to_lowercase()) {
            referenced.insert(key.clone());
        } else {
            f.notes
                .error(section, field, format!("unknown profile {target}"));
        }
    };
    for r in f.rules.iter().flatten() {
        sign_on("sso", "group_profiles", &r.profile);
    }
    if let Some(target) = f.settings.get(sso_rules::UNMATCHED)
        && target != rchat_settings::items::SSO_UNMATCHED.default()
    {
        sign_on("settings", sso_rules::UNMATCHED, target);
    }
    let added = f.profiles.keys().filter(|k| !ids.contains_key(*k)).count();
    if added > 0 && ids.len() + added > limits.profiles_max as usize {
        f.notes.error(
            "profiles",
            "",
            "too many profiles, including archived profiles",
        );
    }
    let mut site = Site {
        settings: serde_json::from_value(json!(settings))?,
        limits: Rows::from([(
            "PROFILE_SERVERS_MAX".to_owned(),
            json!(limits.profile_servers_max),
        )]),
        defaults: f
            .profiles
            .get("default")
            .map(|p| p.values.clone())
            .or_else(|| old.get("default").map(|p| p.values.clone()))
            .unwrap_or_default(),
    };
    if let Some(p) = f.profiles.get("default") {
        site.defaults
            .insert(LISTS[0].into(), json!(p.servers_listed));
    } else if let Some(p) = old.get("default") {
        site.defaults.insert(LISTS[0].into(), json!(p.listed));
    }
    let account = rchat_identity::protections::Account {
        uid: 0,
        is_site_admin: false,
        totp_on: false,
        phrase_set: false,
        temp: None,
        passwordless: false,
        sso: None,
    };
    for (k, p) in &f.profiles {
        let section = format!("profiles.{k}");
        if old.iter().any(|(key, o)| {
            !f.profiles.contains_key(key) && o.name.to_lowercase() == p.name.to_lowercase()
        }) {
            f.notes.error(&section, "name", "profile name is taken");
        }
        for text in std::iter::once(&p.name)
            .chain(p.label.iter())
            .chain(p.message.iter())
        {
            if settings.blocks(crate::api::ProfanityTarget::ServerNames, text) {
                f.notes
                    .error(&section, "name", "profile text rejected by the site filter");
            }
        }
        let mut values = p.values.clone();
        if !p.servers_listed.is_empty() {
            values.insert(LISTS[0].into(), json!(p.servers_listed));
        }
        let effective = site.resolve(
            &account,
            if k == "default" {
                Layer::Default
            } else {
                Layer::Named(&values)
            },
            None,
        );
        if effective
            .warnings()
            .iter()
            .any(|w| matches!(w, Warning::Unenforceable(_)))
        {
            f.notes.error(
                &section,
                "",
                "enable the account protection before requiring it",
            );
        }
        if p.servers_auto_join.iter().any(|key| !effective.listed(key)) {
            f.notes.error(
                &section,
                LISTS[1],
                "list every server set to join automatically",
            );
        }
    }
    f.notes.check()?;
    // Free names first so two valid entries can trade names in one apply.
    for (k, p) in &f.profiles {
        if let Some(prev) = old.get(k)
            && prev.name.to_lowercase() != p.name.to_lowercase()
        {
            sqlx::query("UPDATE profiles SET name_key=$1 WHERE id=$2")
                .bind(format!("\u{1}config-{}", prev.id))
                .bind(prev.id)
                .execute(&mut *conn)
                .await?;
        }
    }
    for (k, p) in &f.profiles {
        let prev = old.get(k);
        let listed = p.servers_listed.iter().cloned().collect::<BTreeSet<_>>();
        let auto = p.servers_auto_join.iter().cloned().collect::<BTreeSet<_>>();
        let values_changed = prev.is_none_or(|o| o.values != p.values);
        let lists_changed = prev.is_none_or(|o| o.listed != listed || o.auto != auto);
        let meta_changed = prev.is_none_or(|o| {
            !o.file
                || o.archived
                || o.name != p.name
                || o.label != p.label
                || o.message != p.message
        });
        if !meta_changed && !values_changed && !lists_changed {
            continue;
        }
        let id = if let Some(o) = prev {
            if meta_changed {
                sqlx::query("UPDATE profiles SET name=$1,name_key=$2,label=$3,message=$4,source='file',config_key=$5,archived_at=NULL,updated_at=$6,rev=rev+1 WHERE id=$7")
                    .bind(&p.name).bind(p.name.to_lowercase()).bind(&p.label).bind(&p.message).bind(k).bind(now).bind(o.id).execute(&mut *conn).await?;
            }
            o.id
        } else {
            sqlx::query_scalar("INSERT INTO profiles(name,name_key,label,message,source,config_key,created_at,updated_at) VALUES($1,$2,$3,$4,'file',$5,$6,$6) RETURNING id")
                .bind(&p.name).bind(p.name.to_lowercase()).bind(&p.label).bind(&p.message).bind(k).bind(now).fetch_one(&mut *conn).await?
        };
        ids.insert(k.clone(), id);
        if prev.is_some() {
            // Accounts on many different profiles may be using this cap.
            let shared =
                k == "default" || crate::infrastructure::domains::caps::in_use(conn, id).await?;
            changes.profiles.push((id, shared));
        }
        if values_changed {
            for key in prev
                .iter()
                .flat_map(|o| o.values.keys())
                .filter(|key| !p.values.contains_key(*key))
            {
                sqlx::query("DELETE FROM profile_values WHERE profile_id=$1 AND key=$2")
                    .bind(id)
                    .bind(key)
                    .execute(&mut *conn)
                    .await?;
            }
            for (key, v) in &p.values {
                if prev.and_then(|o| o.values.get(key)) == Some(v) {
                    continue;
                }
                sqlx::query("INSERT INTO profile_values(profile_id,key,value) VALUES($1,$2,$3) ON CONFLICT(profile_id,key) DO UPDATE SET value=excluded.value")
                    .bind(id).bind(key).bind(v.to_string()).execute(&mut *conn).await?;
            }
        }
        if lists_changed {
            for server in prev
                .iter()
                .flat_map(|o| o.listed.union(&o.auto))
                .filter(|s| !listed.contains(*s) && !auto.contains(*s))
            {
                sqlx::query("DELETE FROM profile_servers WHERE profile_id=$1 AND server=$2")
                    .bind(id)
                    .bind(server)
                    .execute(&mut *conn)
                    .await?;
            }
            for server in listed.union(&auto) {
                sqlx::query("INSERT INTO profile_servers(profile_id,server,listed,auto_join) VALUES($1,$2,$3,$4) ON CONFLICT(profile_id,server) DO UPDATE SET listed=excluded.listed,auto_join=excluded.auto_join WHERE profile_servers.listed<>excluded.listed OR profile_servers.auto_join<>excluded.auto_join")
                    .bind(id).bind(server).bind(i64::from(listed.contains(server))).bind(i64::from(auto.contains(server))).execute(&mut *conn).await?;
            }
        }
        if prev.is_some() && (lists_changed || values_changed) {
            sqlx::query("INSERT INTO profile_jobs(profile_id,kind,created_at,total) SELECT $1,'apply',$2,COUNT(*) FROM users WHERE profile_id=$1 OR ($3=1 AND profile_id IS NULL) HAVING COUNT(*)>0")
                .bind(id).bind(now).bind(i64::from(k=="default")).execute(&mut *conn).await?;
        }
        let action = if prev.is_some() {
            "profile.update"
        } else {
            "profile.create"
        };
        instance_audit::record_config(
            conn,
            action,
            Some(&p.name),
            json!({"via":"file","id":id,"values":p.values,"listed":listed,"auto_join":auto}),
            now,
        )
        .await?;
    }
    // An omitted profile stays unlocked and live while this file refers to
    // it. Remember only those pending retirements, so later applies won't
    // re-archive a profile that an admin restored after retirement.
    const RETAINED: &str = "config:retained_profiles";
    let prior = db::instance::setting(&mut *conn, RETAINED).await?;
    let pending: BTreeSet<i64> = prior
        .as_deref()
        .map(serde_json::from_str)
        .transpose()?
        .unwrap_or_default();
    let mut retained = BTreeSet::new();
    for (k, o) in &old {
        if f.profiles.contains_key(k) {
            continue;
        }
        let keep = k == "default" || referenced.contains(k);
        let managed = o.file || pending.contains(&o.id) || (o.keyed && o.archived && keep);
        if managed && keep && k != "default" {
            retained.insert(o.id);
        }
        if managed && (o.file || o.archived == keep) {
            changes.profiles.push((o.id, k == "default"));
            let archived = (!keep).then_some(now);
            sqlx::query("UPDATE profiles SET archived_at=$1,source='site',rev=rev+1,updated_at=$2 WHERE id=$3")
                .bind(archived).bind(now).bind(o.id).execute(&mut *conn).await?;
            let action = if !keep {
                "profile.archive"
            } else if o.archived {
                "profile.unarchive"
            } else {
                "profile.update"
            };
            instance_audit::record_config(
                conn,
                action,
                Some(&o.name),
                json!({"via":"file","id":o.id,"locked":false}),
                now,
            )
            .await?;
        }
    }
    if retained != pending {
        if retained.is_empty() {
            sqlx::query("DELETE FROM settings WHERE key=$1")
                .bind(RETAINED)
                .execute(&mut *conn)
                .await?;
        } else {
            sqlx::query("INSERT INTO settings(key,value) VALUES($1,$2) ON CONFLICT(key) DO UPDATE SET value=excluded.value")
                .bind(RETAINED).bind(serde_json::to_string(&retained)?).execute(&mut *conn).await?;
        }
    }
    Ok(ids)
}
