//! Resolve all profile sources for a page of authors in one writer query.
//! The same account row supplies each uid, preference and exception. Do not
//! fan out a separate account lookup or load auto-join lists for every post.

use super::{Effective, Layers, Settings, account, caps, site};
use crate::api::placeholders;
use sqlx::{AnyConnection, Row};
use std::collections::HashMap;

pub(crate) struct SocialAccount {
    pub(crate) uid: i64,
    pub(crate) preferences: Option<String>,
    pub(crate) access: Effective,
}

#[derive(Default)]
struct Entry {
    uid: i64,
    preferences: Option<String>,
    layers: Layers,
}

pub(crate) async fn accounts(
    conn: &mut AnyConnection,
    names: &[&str],
    settings: &Settings,
) -> sqlx::Result<HashMap<String, SocialAccount>> {
    if names.is_empty() {
        return Ok(HashMap::new());
    }
    let sql=format!(
        "WITH who AS (
              SELECT username,uid,profile_id FROM users
              WHERE username IN ({}) AND uid>0 AND suspended_at IS NULL AND password_hash <> '!purging'
         ), selected AS (
              SELECT w.username,p.id,CASE WHEN p.is_default=1 THEN 'default' ELSE 'profile' END AS src
              FROM who w JOIN profiles p ON p.is_default=1 OR p.id=w.profile_id
         )
         SELECT 'user' AS src,'' AS key,'' AS value,w.username,w.uid,p.preferences
         FROM who w LEFT JOIN social_preferences p ON p.uid=w.uid AND p.username=w.username
         UNION ALL SELECT s.src,v.key,v.value,s.username,NULL,NULL
             FROM selected s JOIN profile_values v ON v.profile_id=s.id
         UNION ALL SELECT 'exception',v.key,v.value,w.username,NULL,NULL
             FROM who w JOIN user_policy v ON v.uid=w.uid
         UNION ALL SELECT 'missing','','',w.username,NULL,NULL FROM who w
             WHERE w.profile_id IS NOT NULL AND NOT EXISTS(
                 SELECT 1 FROM selected s WHERE s.username=w.username AND s.id=w.profile_id
             )",
        placeholders(1,names.len())
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
    for name in names {
        query = query.bind(*name);
    }
    let mut entries = HashMap::<String, Entry>::new();
    for row in query.fetch_all(&mut *conn).await? {
        let entry = entries.entry(row.try_get(3)?).or_default();
        if row.try_get::<String, _>(0)? == "user" {
            entry.uid = row.try_get(4)?;
            entry.preferences = row.try_get(5)?;
        } else {
            entry.layers.read(row)?;
        }
    }
    let mut result = HashMap::with_capacity(entries.len());
    for (name, entry) in entries {
        if entry.uid <= 0 {
            continue;
        }
        let mut layers = entry.layers;
        layers.restricted = caps::restrict(
            conn,
            &name,
            &layers.defaults,
            &layers.profile,
            &layers.exceptions,
        )
        .await?;
        let access = layers.resolve(site(settings, None), &account(entry.uid, false));
        result.insert(
            name,
            SocialAccount {
                uid: entry.uid,
                preferences: entry.preferences,
                access,
            },
        );
    }
    Ok(result)
}
