//! The signed statement contains a projection of the contract, never a
//! definition, a record id, a list of people or any record values.
use super::{
    AnyConnection, ApiError, App, AppLinkRoute, Settings, contract, delivery, not_found, review,
};
use crate::api::{SettingsExt as _, features::Feature};
use serde::{Deserialize, Serialize};

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Description {
    pub title: String,
    pub server: String,
    pub sends: Vec<AppLinkRoute>,
    pub accepts: Vec<AppLinkRoute>,
}

fn plain(s: &str, max: usize) -> bool {
    !s.is_empty() && s.len() <= max && !s.chars().any(crate::api::names::hidden_char)
}

impl Description {
    pub fn valid(&self) -> bool {
        let route = |r: &AppLinkRoute| {
            contract::identifier(&r.collection)
                && (1..=32).contains(&r.fields.len())
                && r.fields.iter().all(|k| contract::identifier(k))
                && r.fields.windows(2).all(|w| w[0] < w[1])
        };
        // Accept binds both statements inside a 64 KiB message.
        serde_json::to_vec(self).is_ok_and(|bytes| bytes.len() <= 30 * 1024)
            && plain(&self.title, 160)
            && plain(&self.server, 255)
            && (1..=8).contains(&(self.sends.len() + self.accepts.len()))
            && self.sends.iter().all(|r| {
                route(r)
                    && r.into.is_empty()
                    && r.readers.is_empty()
                    && r.members.is_none()
                    && r.records.is_some_and(|n| (0..=200).contains(&n))
                    && plain(&r.see, 8192)
            })
            && self.accepts.iter().all(|r| {
                route(r)
                    && contract::identifier(&r.into)
                    && r.see.is_empty()
                    && r.records.is_none()
                    && r.members
                        .is_some_and(|n| (0..=9_007_199_254_740_991).contains(&n))
                    && plain(&r.readers, 8192)
            })
            && [&self.sends, &self.accepts].iter().all(|list| {
                list.iter()
                    .enumerate()
                    .all(|(i, r)| !list[..i].iter().any(|v| v.collection == r.collection))
            })
    }

    // Counts are exact for the declared set. An incomplete or different set
    // requires a new review before delivery.
    pub fn routes(&self, destination: &Self) -> Vec<AppLinkRoute> {
        self.sends
            .iter()
            .filter_map(|send| {
                let accepted = destination
                    .accepts
                    .iter()
                    .find(|r| r.collection == send.collection && r.fields == send.fields)?;
                Some(AppLinkRoute {
                    into: accepted.into.clone(),
                    readers: accepted.readers.clone(),
                    members: accepted.members,
                    ..send.clone()
                })
            })
            .collect()
    }
}

pub(super) async fn describe(
    conn: &mut AnyConnection,
    app: &App,
    name: &str,
    settings: &Settings,
    now: i64,
) -> Result<Description, ApiError> {
    let declaration = contract::get(app, name).ok_or_else(not_found)?;
    let link = delivery::principal(name, now);
    let mut result = Description {
        title: app.definition["name"]
            .as_str()
            .ok_or_else(not_found)?
            .to_owned(),
        server: app.server.clone(),
        sends: Vec::new(),
        accepts: Vec::new(),
    };
    for sent in declaration.sends {
        if !["create", "update"]
            .iter()
            .any(|e| contract::emits(&app.definition, &sent.collection, name, e))
        {
            continue;
        }
        let source = contract::named(&app.definition["collections"], &sent.collection)
            .ok_or_else(not_found)?;
        let mut route = AppLinkRoute {
            collection: sent.collection,
            fields: sent.fields,
            into: String::new(),
            see: source["see"].as_str().ok_or_else(not_found)?.to_owned(),
            readers: String::new(),
            records: None,
            members: None,
        };
        route.fields.sort();
        route.records = review::record_count(conn, app, &link, &route).await?;
        result.sends.push(route);
    }
    for mut accepted in declaration.accepts {
        let target = contract::named(&app.definition["collections"], &accepted.into)
            .ok_or_else(not_found)?;
        let rule = target["see"].as_str().ok_or_else(not_found)?;
        accepted.fields.sort();
        result.accepts.push(AppLinkRoute {
            collection: accepted.collection,
            fields: accepted.fields,
            into: accepted.into,
            see: String::new(),
            readers: rule.to_owned(),
            records: None,
            members: review::audience(conn, app, rule, now, settings.on(Feature::ServerOnboarding))
                .await?,
        });
    }
    Ok(result)
}
