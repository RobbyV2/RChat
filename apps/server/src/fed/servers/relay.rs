//! A closed operation table on both ends. A protocol message never supplies
//! a URL, a session, a guest grant or a header to a hosted handler.
use super::*;
use axum::{
    body::to_bytes,
    extract::{Query, RawQuery},
    http::Uri,
};
use rchat_fed::pb::{CallRequest, CallResponse, Ranged};
use sha2::{Digest, Sha256};

use crate::{
    api::{MaybeAuthed, access::Proof, messages, pins, polls, reactions},
    crypt::copies,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Operation {
    Server,
    Members,
    History,
    Search,
    Send,
    Thread,
    Reply,
    React,
    Unreact,
    Pins,
    Pin,
    Unpin,
    Poll,
    Vote,
    Retract,
    AddOption,
    Close,
    Reopen,
    Voters,
    Edit,
    Delete,
}

impl Operation {
    pub(super) fn id(self) -> &'static str {
        match self {
            Self::Server => "get_server",
            Self::Members => "list_members",
            Self::History => "channel_messages",
            Self::Search => "search_messages",
            Self::Send => "send_channel_message",
            Self::Thread => "thread_messages",
            Self::Reply => "send_thread_message",
            Self::React => "add_reaction",
            Self::Unreact => "remove_reaction",
            Self::Pins => "channel_pins",
            Self::Pin => "pin_message",
            Self::Unpin => "unpin_message",
            Self::Poll => "get_poll",
            Self::Vote => "vote",
            Self::Retract => "retract_vote",
            Self::AddOption => "add_option",
            Self::Close => "close_poll",
            Self::Reopen => "reopen_poll",
            Self::Voters => "list_voters",
            Self::Edit => "edit_message",
            Self::Delete => "delete_message",
        }
    }

    pub(super) fn write(self) -> bool {
        !matches!(
            self,
            Self::Server
                | Self::Members
                | Self::History
                | Self::Search
                | Self::Thread
                | Self::Pins
                | Self::Poll
                | Self::Voters
        )
    }

    fn parse(req: &CallRequest) -> Result<Self, ApiError> {
        let op = [
            Self::Server,
            Self::Members,
            Self::History,
            Self::Search,
            Self::Send,
            Self::Thread,
            Self::Reply,
            Self::React,
            Self::Unreact,
            Self::Pins,
            Self::Pin,
            Self::Unpin,
            Self::Poll,
            Self::Vote,
            Self::Retract,
            Self::AddOption,
            Self::Close,
            Self::Reopen,
            Self::Voters,
            Self::Edit,
            Self::Delete,
        ]
        .into_iter()
        .find(|op| op.id() == req.operation)
        .ok_or_else(not_found)?;
        let write = op.write();
        if write != !req.once.is_empty()
            || (write && !req.query.is_empty())
            || (!matches!(
                op,
                Self::Send | Self::Reply | Self::Edit | Self::Vote | Self::AddOption
            ) && !req.body.is_empty())
        {
            return Err(not_found());
        }
        let keys: &[&str] = match op {
            Self::Server | Self::Members => &["name"],
            Self::React | Self::Unreact => &["id", "emoji"],
            _ => &["id"],
        };
        if keys.len() != req.path.len() || !keys.iter().all(|k| req.path.contains_key(*k)) {
            return Err(not_found());
        }
        Ok(op)
    }
}

struct Target {
    op: Operation,
    server: String,
    id: i64,
    channel: Option<i64>,
    user: User,
}

async fn target(state: &AppState, peer: &Peer, req: &CallRequest) -> Result<Target, ApiError> {
    let op = Operation::parse(req)?;
    let db = &state.db;
    let user = peer.person(db, &req.username).await?;
    capacity::relay(state, format!("member\n{}", user.username)).await?;
    // The holder maps the channel or message to its actual server. A second,
    // unrelated membership on the same instance grants no access here.
    let id = match req.path.get("id") {
        None => 0,
        Some(n) => n
            .parse::<i64>()
            .ok()
            .filter(|i| *i > 0)
            .ok_or_else(not_found)?,
    };
    let (server, channel) = match op {
        Operation::Server | Operation::Members => (req.path["name"].to_lowercase(), None),
        Operation::Send | Operation::History | Operation::Pins | Operation::Search => {
            let channel = access::resolve_channel(db, id, Some(&user), &Proof::none()).await?;
            (
                channel.server().member()?.name().to_string(),
                Some(channel.id()),
            )
        }
        _ => {
            let msg = access::resolve_message(db, id, Some(&user), &Proof::none()).await?;
            let channel = msg.channel().ok_or_else(not_found)?;
            (
                channel.server().member()?.name().to_string(),
                Some(channel.id()),
            )
        }
    };
    let opened = access::resolve_server(db, &server, Some(&user), &Proof::none()).await?;
    opened.member()?;
    let rules = membership(&mut *db.acquire().await?, &server, &peer.0).await?;
    rules
        .check(
            &peer.0,
            state.limits.fed_remote_members_per_server,
            0,
            Status::Member,
        )
        .map_err(|_| not_found())?;
    Ok(Target {
        channel,
        op,
        server,
        id,
        user,
    })
}

fn page(query: &str) -> Result<Query<messages::PageQuery>, ApiError> {
    let uri = format!("/?{query}")
        .parse::<Uri>()
        .map_err(|_| not_found())?;
    Query::try_from_uri(&uri).map_err(|_| ApiError::invalid("Invalid message page", "query"))
}

async fn send_body(
    state: &AppState,
    server: &str,
    user: &User,
    raw: &[u8],
    channel: i64,
) -> Result<Json<messages::SendReq>, ApiError> {
    let body: messages::SendReq =
        serde_json::from_slice(raw).map_err(|_| ApiError::invalid("Invalid message", "body"))?;
    if body.p2p.is_some() || body.forward_of.is_some() || body.e2ee.is_some() {
        return Err(not_found());
    }
    // Only files relayed by this actor for this server may cross the boundary.
    if let Some(id) = body.media_id.as_deref() {
        files::check_attachment(state, server, user, id, channel).await?;
    }
    Ok(Json(body))
}

async fn run(state: AppState, target: Target, req: &CallRequest) -> Result<Response, ApiError> {
    let Target {
        channel,
        op,
        server,
        id,
        user,
    } = target;
    let state = State(state);
    let headers = HeaderMap::new();
    let raw = req
        .json_body()
        .ok_or_else(|| ApiError::invalid("Invalid Protobuf document", "body"))?;
    Ok(match op {
        Operation::Server => {
            hosted::get_server(state, MaybeAuthed(Some(user)), headers, Path(server))
                .await?
                .into_response()
        }
        Operation::Members => {
            let mut roster = hosted::list_members(
                state.clone(),
                MaybeAuthed(Some(user)),
                headers,
                Path(server.clone()),
                RawQuery(Some(req.query.clone())),
            )
            .await?;
            // Local "always show" server settings cannot override a person's
            // offline preference across instances. Remote presence is visible
            // only on the particular server reached through the relay.
            let hidden: Vec<_> = roster
                .0
                .iter()
                .filter(|m| m.online && !state.hub.shown_anywhere(&m.user.username))
                .map(|m| &m.user.username)
                .collect();
            if !hidden.is_empty() {
                let sql = format!(
                    "SELECT p.name FROM fed_people p WHERE p.gone_at IS NULL
                    AND NOT EXISTS(SELECT 1 FROM users u WHERE u.username=p.name)
                    AND p.name IN ({})",
                    api::placeholders(1, hidden.len())
                );
                let mut query = sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(sql));
                for name in hidden {
                    query = query.bind(name);
                }
                let remote: std::collections::HashSet<_> =
                    query.fetch_all(&state.db).await?.into_iter().collect();
                for m in &mut roster.0 {
                    let name = &m.user.username;
                    m.online &= state.hub.shown_anywhere(name)
                        || (remote.contains(name) && state.hub.is_online(&server, name));
                }
            }
            roster.into_response()
        }
        Operation::Search => super::search::run(state, user, &server, id, &req.query).await?,
        Operation::History => messages::channel_messages(
            state,
            MaybeAuthed(Some(user)),
            headers,
            Path(id),
            page(&req.query)?,
        )
        .await?
        .into_response(),
        Operation::Thread => messages::thread_messages(
            state,
            MaybeAuthed(Some(user)),
            headers,
            Path(id),
            page(&req.query)?,
        )
        .await?
        .into_response(),
        Operation::Send | Operation::Reply => {
            let body =
                send_body(&state, &server, &user, &raw, channel.ok_or_else(not_found)?).await?;
            if op == Operation::Send {
                Box::pin(messages::send_channel_message(
                    state,
                    Path(id),
                    Authed(user),
                    body,
                ))
                .await?
                .into_response()
            } else {
                Box::pin(messages::send_thread_message(
                    state,
                    Path(id),
                    Authed(user),
                    body,
                ))
                .await?
                .into_response()
            }
        }
        Operation::React => {
            reactions::add_reaction(state, Path((id, req.path["emoji"].clone())), Authed(user))
                .await?
                .into_response()
        }
        Operation::Unreact => {
            reactions::remove_reaction(state, Path((id, req.path["emoji"].clone())), Authed(user))
                .await?
                .into_response()
        }
        Operation::Edit => {
            let body = serde_json::from_slice(&raw)
                .map_err(|_| ApiError::invalid("Invalid message", "body"))?;
            Box::pin(messages::edit_message(
                state,
                Path(id),
                Authed(user),
                Json(body),
            ))
            .await?
            .into_response()
        }
        Operation::Delete => messages::delete_message(state, Path(id), Authed(user))
            .await?
            .into_response(),
        Operation::Pins => pins::channel_pins(state, MaybeAuthed(Some(user)), headers, Path(id))
            .await?
            .into_response(),
        Operation::Pin => Box::pin(pins::pin_message(state, Path(id), Authed(user)))
            .await?
            .into_response(),
        Operation::Unpin => Box::pin(pins::unpin_message(state, Path(id), Authed(user)))
            .await?
            .into_response(),
        Operation::Poll => polls::get_poll(state, MaybeAuthed(Some(user)), headers, Path(id))
            .await?
            .into_response(),
        Operation::Vote => {
            let body = serde_json::from_slice(&raw)
                .map_err(|_| ApiError::invalid("Invalid vote", "body"))?;
            Box::pin(polls::vote(state, Path(id), Authed(user), Json(body)))
                .await?
                .into_response()
        }
        Operation::Retract => Box::pin(polls::retract_vote(state, Path(id), Authed(user)))
            .await?
            .into_response(),
        Operation::Close => Box::pin(polls::close_poll(state, Path(id), Authed(user)))
            .await?
            .into_response(),
        Operation::Reopen => Box::pin(polls::reopen_poll(state, Path(id), Authed(user)))
            .await?
            .into_response(),
        Operation::AddOption => {
            let body = serde_json::from_slice(&raw)
                .map_err(|_| ApiError::invalid("Invalid option", "body"))?;
            Box::pin(polls::add_option(state, Path(id), Authed(user), Json(body)))
                .await?
                .into_response()
        }
        Operation::Voters => {
            let uri = format!("/?{}", req.query)
                .parse::<Uri>()
                .map_err(|_| not_found())?;
            let query = Query::try_from_uri(&uri)
                .map_err(|_| ApiError::invalid("Invalid voter page", "query"))?;
            let api::Paged(items, next) =
                polls::list_voters(state, MaybeAuthed(Some(user)), headers, Path(id), query)
                    .await?;
            Json(member::RemoteVoters { items, next }).into_response()
        }
    })
}

async fn answer(
    result: Result<Response, ApiError>,
    document: bool,
) -> Result<CallResponse, ApiError> {
    let response = match result {
        Ok(response) => response,
        Err(e) if e.status() == StatusCode::NOT_FOUND || e.status() == StatusCode::UNAUTHORIZED => {
            not_found().into_response()
        }
        Err(e) => e.into_response(),
    };
    let status = u32::from(response.status().as_u16());
    let mut out = CallResponse {
        status,
        ..Default::default()
    };
    for key in [header::CONTENT_TYPE, header::RETRY_AFTER] {
        if let Some(value) = response.headers().get(&key).and_then(|v| v.to_str().ok()) {
            out.headers
                .insert(key.as_str().to_string(), value.to_string());
        }
    }
    out.body = to_bytes(response.into_body(), BODY)
        .await
        .map_err(ApiError::internal)?
        .to_vec();
    if document {
        out.prefer_document();
    }
    if !out.in_range() || out.encoded_len() > BODY {
        return Err(refusal("busy", Some(1)));
    }
    Ok(out)
}

const CACHE: copies::Column = copies::Column {
    table: "fed_relay_once",
    column: "response",
};

/// Claim before dispatch, including across workers. Other attempts may read
/// the finished answer or wait. A lost worker never triggers a second write
/// inside the replay window. Cache entries are bound to the entire request.
struct Once<'a> {
    host: &'a str,
    key: &'a [u8],
    digest: [u8; 32],
}

impl Once<'_> {
    fn binding(&self) -> String {
        format!("{}/{}", self.host, hex::encode(self.key))
    }

    async fn claim(&self, state: &AppState) -> Result<Option<CallResponse>, ApiError> {
        let now = state.clock.unix();
        let mut tx = db::begin_write(&state.db).await?;
        sqlx::query("DELETE FROM fed_relay_once WHERE host=$1 AND once=$2 AND expires_at <= $3")
            .bind(self.host)
            .bind(self.key)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        let count = sqlx::query(
            "INSERT INTO fed_relay_once(host,once,digest,expires_at) VALUES($1,$2,$3,$4)
            ON CONFLICT(host,once) DO NOTHING",
        )
        .bind(self.host)
        .bind(self.key)
        .bind(self.digest.as_slice())
        .bind(now + 600)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if count == 1 {
            tx.commit().await?;
            return Ok(None);
        }
        let (saved, body, sealed): (Vec<u8>, Option<Vec<u8>>, i64) = sqlx::query_as(
            "SELECT digest,response,sealed FROM fed_relay_once WHERE host=$1 AND once=$2",
        )
        .bind(self.host)
        .bind(self.key)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        if saved != self.digest {
            return Err(not_found());
        }
        let body = body.ok_or_else(|| refusal("busy", Some(1)))?;
        let opened;
        let raw = if sealed != 0 {
            let opener = copies::Opener::of(&state.db, [body.as_slice()]).await?;
            opened = opener
                .open(CACHE, &self.binding(), &body)
                .ok_or_else(|| refusal("busy", Some(1)))?;
            opened.as_slice()
        } else {
            body.as_slice()
        };
        pb::decode_ranged(raw, BODY)
            .map(Some)
            .map_err(|_| refusal("busy", Some(1)))
    }

    async fn finish(&self, state: &AppState, response: &CallResponse) -> Result<(), ApiError> {
        let mut tx = db::begin_write(&state.db).await?;
        let sealer = copies::Sealer::of(&state.crypt, &mut tx)
            .await
            .map_err(ApiError::internal)?;
        let body = response.encode_to_vec();
        let (record, sealed) = match sealer {
            Some(s) => (s.seal(CACHE, &self.binding(), &body), 1_i64),
            None => (body, 0_i64),
        };
        sqlx::query("UPDATE fed_relay_once SET response=$4,sealed=$5 WHERE host=$1 AND once=$2 AND digest=$3")
            .bind(self.host).bind(self.key).bind(self.digest.as_slice()).bind(record).bind(sealed)
            .execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(())
    }
}

async fn dispatch(
    state: &AppState,
    peer: &Peer,
    req: &CallRequest,
    wire: &[u8],
) -> Result<CallResponse, ApiError> {
    permitted(&state.db, &peer.0, CALL, Dir::In).await?;
    let target = match target(state, peer, req).await {
        Ok(target) => target,
        Err(e) if e.failed() || e.status() == StatusCode::TOO_MANY_REQUESTS => return Err(e),
        Err(_) => return answer(Err(not_found()), req.document).await,
    };
    let once = target.op.write().then(|| Once {
        host: peer.0.authority(),
        key: &req.once,
        digest: Sha256::digest(wire).into(),
    });
    if let Some(key) = &once
        && let Some(result) = key.claim(state).await?
    {
        return Ok(result);
    }
    let response = answer(
        Box::pin(run(state.clone(), target, req)).await,
        req.document,
    )
    .await?;
    if let Some(key) = once {
        key.finish(state, &response).await?;
    }
    Ok(response)
}

pub(super) async fn call(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let (peer, req) = match authenticate::<CallRequest>(&state, &headers, &body, CALL).await {
        Ok(v) => v,
        Err(response) => return response,
    };
    match Box::pin(dispatch(&state, &peer, &req, &body)).await {
        Ok(response) => proto(response),
        Err(e) if e.failed() => e.into_response(),
        Err(e) => match answer(Err(e), req.document).await {
            Ok(response) => proto(response),
            Err(e) => e.into_response(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_relay_operation_keeps_its_arguments_in_both_formats() {
        use Operation::*;
        for op in [
            Server, Members, History, Search, Send, Thread, Reply, React, Unreact, Pins, Pin,
            Unpin, Poll, Vote, Retract, AddOption, Close, Reopen, Voters, Edit, Delete,
        ] {
            let mut req = CallRequest {
                username: "alex".into(),
                operation: op.id().into(),
                path: match op {
                    Server | Members => [("name".into(), "club@home".into())].into(),
                    React | Unreact => {
                        [("id".into(), "7".into()), ("emoji".into(), "🍒".into())].into()
                    }
                    _ => [("id".into(), "7".into())].into(),
                },
                query: match op {
                    Search => "q=one+two",
                    History | Thread | Voters => "limit=5",
                    _ => "",
                }
                .into(),
                body: match op {
                    Send | Reply => br#"{"content":"hi"}"#.to_vec(),
                    Edit => br#"{"content":"hi","media_alt":null}"#.to_vec(),
                    Vote => br#"{"options":[9223372036854775807]}"#.to_vec(),
                    AddOption => br#"{"text":"Soup"}"#.to_vec(),
                    _ => vec![],
                },
                once: if op.write() { vec![1; 16] } else { vec![] },
                document: false,
            };
            assert_eq!(Operation::parse(&req).unwrap(), op);
            let legacy = req.clone();
            req.prefer_document();
            let got: CallRequest = pb::decode_ranged(&req.encode_to_vec(), BODY).unwrap();
            assert!(got.document, "{}", op.id());
            assert_eq!(Operation::parse(&got).unwrap(), op);
            assert_eq!(got.path, legacy.path);
            assert_eq!(got.query, legacy.query);
            assert_eq!(got.once, legacy.once);
            assert_eq!(got.body.is_empty(), legacy.body.is_empty());
            assert_eq!(got.json_body().unwrap().as_ref(), legacy.body);
        }
    }
}
