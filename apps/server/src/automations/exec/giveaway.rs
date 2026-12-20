//! A post owns its rules and its deadline. A finish job is never tied to the continued
//! existence or standing of its owner. Each round commits its draw and reply together.
use super::{Acted, Detail, Outcome, Run, RunOutcome, Skip, posts};
use crate::api::{
    ApiError,
    access::{PressRight, Proof, resolve_channel},
    audit,
    messages::{begin_message_write, load_broadcast},
    pings::{self, PingScope},
    seal::{store_parts, stored_parts},
};
use crate::automations::{
    author_key, automation_of,
    chain::Chain,
    queue::{self, Job, Kind, NewJob},
};
use crate::crypt::body::{Parts, Scope};
use crate::db::{self, User};
use crate::state::AppState;
use crate::ws::{At, Updated, WsEvent};
use rchat_automation::{
    eval::{Event, Id, Member},
    giveaway,
    model::{Automation, ButtonStyle, Component, Kit, Press},
    validate,
};
use rchat_content::follows::Writer;
use sqlx::{AnyConnection, Row};

pub(crate) const ENTER: &str = "giveaway_enter";
pub(crate) const LEAVE: &str = "giveaway_leave";

pub(super) async fn post(run: &Run<'_>, aid: &str) -> Result<Acted, ApiError> {
    let Some(Kit::Giveaway {
        prize,
        winners,
        ends_at,
        channel: Id::Num(channel),
        ..
    }) = &run.automation.kit
    else {
        return Ok(Acted::Skipped(Skip::Invalid));
    };
    if *ends_at <= run.at {
        return Ok(Acted::Skipped(Skip::Expired));
    }
    let components = vec![vec![
        Component::Button {
            cid: ENTER.into(),
            label: "Enter".into(),
            emoji: None,
            style: ButtonStyle::Primary,
            press: Press::Run,
        },
        Component::Button {
            cid: LEAVE.into(),
            label: "Leave".into(),
            emoji: None,
            style: ButtonStyle::Plain,
            press: Press::Run,
        },
    ]];
    let prize = prize.replace('{', "{{").replace('}', "}}");
    let text = format!(
        "Giveaway - {prize}\n\n{winners} {} - Ends <t:{ends_at}:F>",
        if *winners == 1 { "winner" } else { "winners" }
    );
    posts::post(
        run,
        aid,
        posts::Into {
            channel: *channel,
            thread: None,
            reply: None,
        },
        posts::Parts {
            text: &text,
            embed: None,
            components: &components,
        },
        false,
    )
    .await
}

/// Store a copy of the entry conditions with the message. A later edit to the automation
/// cannot move the deadline, change the prize or change who can win this particular draw.
pub(super) async fn start(
    conn: &mut AnyConnection,
    message: i64,
    at: i64,
    automation: i64,
    server: &str,
    chain: &Chain,
    kit: &Kit,
) -> sqlx::Result<()> {
    let Kit::Giveaway {
        ends_at,
        requirements,
        winners,
        ..
    } = kit
    else {
        return Ok(());
    };
    let rules = serde_json::json!({"name":"Giveaway","trigger":{"type":"component","panel":ENTER},
        "conditions":requirements,"actions":[{"type":"notify","aid":"a","text":"Entered"}]});
    let saved = serde_json::json!({"winners":winners,"rules":rules});
    sqlx::query("INSERT INTO giveaways(message_id,kit,ends_at) VALUES($1,$2,$3)")
        .bind(message)
        .bind(saved.to_string())
        .bind(*ends_at)
        .execute(&mut *conn)
        .await?;
    queue::insert(
        conn,
        &NewJob {
            server: Some(server),
            username: None,
            automation: Some(automation),
            kind: Kind::Finish,
            payload: &serde_json::json!({"giveaway":message,"round":1}),
            cause: &chain.cause,
            due_at: *ends_at,
            dedupe: Some(&format!("giveaway:{message}:deadline")),
        },
        at,
    )
    .await?;
    Ok(())
}

struct Eligibility {
    count: usize,
    rules: Automation,
    compiled: validate::Compiled,
}
impl Eligibility {
    fn read(state: &AppState, raw: &str) -> Option<Self> {
        let mut kit: serde_json::Value = serde_json::from_str(raw).ok()?;
        let count = usize::try_from(kit["winners"].as_u64()?).ok()?.clamp(1, 20);
        let rules: Automation = serde_json::from_value(kit["rules"].take()).ok()?;
        let compiled = validate::validate(&rules, &state.limits.automation_caps()).ok()?;
        Some(Self {
            count,
            rules,
            compiled,
        })
    }
    async fn accepts(
        &self,
        state: &AppState,
        conn: &mut AnyConnection,
        draw: &Draw,
        user: &str,
    ) -> sqlx::Result<bool> {
        if self.rules.conditions.is_empty() {
            return Ok(true);
        }
        let mut event = Event {
            kind: "component".into(),
            component: Some(ENTER.into()),
            at: draw.at,
            channel: Some(Id::Num(draw.channel)),
            message: Some(Id::Num(draw.message)),
            member: Some(Member {
                name: user.into(),
                ..Member::default()
            }),
            ..Event::default()
        };
        Ok(super::evaluate(
            state,
            conn,
            &draw.server,
            draw.automation,
            &self.rules,
            &self.compiled,
            &mut event,
        )
        .await?
        .fires)
    }
}

struct Draw {
    message: i64,
    channel: i64,
    server: String,
    automation: i64,
    at: i64,
}

/// A run button with the same id on another message remains an ordinary button.
pub(crate) async fn enter(
    state: &AppState,
    right: &PressRight<'_>,
    username: &str,
    leave: bool,
) -> Result<Option<&'static str>, ApiError> {
    let message = right.message_id();
    let mut tx = db::begin_write(&state.db).await?;
    db::lock_server(&mut tx, right.server()).await?;
    let Some(row)=sqlx::query("SELECT g.ends_at,g.round_no,g.requested,g.kit FROM giveaways g JOIN automation_posts p ON p.message_id=g.message_id WHERE g.message_id=$1 AND p.server=$2")
      .bind(message).bind(right.server()).fetch_optional(&mut *tx).await? else {return Ok(None)};
    let at = db::db_now(&mut tx).await?;
    if row.try_get::<i64, _>(0)? <= at
        || row.try_get::<i64, _>(1)? > 0
        || row.try_get::<i64, _>(2)? > 0
    {
        return Ok(Some("This giveaway has ended."));
    }
    if leave {
        sqlx::query("DELETE FROM component_entries WHERE message_id=$1 AND username=$2")
            .bind(message)
            .bind(username)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        return Ok(Some("You left the giveaway."));
    }
    let rules = Eligibility::read(state, &row.try_get::<String, _>(3)?)
        .ok_or_else(crate::api::access::not_found)?;
    let draw = Draw {
        message,
        channel: right.channel_id(),
        server: right.server().into(),
        automation: right.automation(),
        at,
    };
    if !rules.accepts(state, &mut tx, &draw, username).await? {
        return Ok(Some("You do not meet the requirements for this giveaway."));
    }
    let added=sqlx::query("INSERT INTO component_entries(message_id,username,entered_at) SELECT $1,$2,$3 WHERE EXISTS(SELECT 1 FROM members WHERE server=$4 AND username=$2 AND gate=0) ON CONFLICT DO NOTHING")
        .bind(message).bind(username).bind(at).bind(right.server()).execute(&mut *tx).await?.rows_affected();
    tx.commit().await?;
    Ok(Some(if added == 1 {
        "You entered the giveaway."
    } else {
        "You are already entered."
    }))
}

/// Reading the stored round under the server lock also protects a reroll from a late
/// deadline worker, including after effect keys age out.
pub(crate) async fn finish(state: &AppState, job: &Job, now: i64) -> Result<RunOutcome, ApiError> {
    let (Some(server), Some(message), Some(round)) = (
        &job.server,
        job.payload["giveaway"].as_i64(),
        job.payload["round"].as_i64(),
    ) else {
        return Ok(RunOutcome::Done);
    };
    let row=sqlx::query("SELECT m.channel_id,m.author FROM messages m JOIN automation_posts p ON p.message_id=m.id JOIN giveaways g ON g.message_id=m.id WHERE m.id=$1 AND p.server=$2 AND g.round_no=$3")
        .bind(message).bind(server).bind(round-1).fetch_optional(&state.db).await?;
    let Some(row) = row else {
        return Ok(RunOutcome::Done);
    };
    let Some(automation) = automation_of(&row.try_get::<String, _>(1)?) else {
        return Ok(RunOutcome::Done);
    };
    let channel: i64 = row.try_get(0)?;
    let draw = Draw {
        message,
        channel,
        server: server.clone(),
        automation,
        at: now,
    };
    let (mut tx, _, writer) =
        begin_message_write(&state.db, Some(channel), None, Writer::Member, false).await?;
    db::lock_server(&mut tx, server).await?;
    let Some(row)=sqlx::query("SELECT g.kit,g.ends_at,g.requested,p.cause,p.answers,m.webhook_name FROM giveaways g JOIN automation_posts p ON p.message_id=g.message_id JOIN messages m ON m.id=p.message_id WHERE g.message_id=$1 AND g.round_no=$2 AND p.server=$3 AND m.channel_id=$4")
        .bind(message).bind(round-1).bind(server).bind(channel).fetch_optional(&mut *tx).await? else{return Ok(RunOutcome::Done)};
    let requested = row.try_get::<i64, _>(2)?;
    let manual = job.payload["manual"] == true;
    if manual && requested != round
        || !manual && (requested > 0 || round != 1 || now < row.try_get::<i64, _>(1)?)
    {
        return Ok(RunOutcome::Done);
    }
    let Some((Some(Scope::Channel(ch)), author, mut opened)) =
        stored_parts(db::ring(&state.db), &mut tx, message).await?
    else {
        return Ok(RunOutcome::Done);
    };
    if opened.unreadable || ch != channel || author != author_key(automation) {
        return Ok(RunOutcome::Done);
    }
    let rules = Eligibility::read(state, &row.try_get::<String, _>(0)?)
        .ok_or_else(crate::api::access::not_found)?;
    let entries:Vec<String>=sqlx::query_scalar("SELECT e.username FROM component_entries e JOIN members m ON m.username=e.username AND m.server=$2 AND m.gate=0 WHERE e.message_id=$1 AND e.won_in IS NULL ORDER BY e.username")
       .bind(message).bind(server).fetch_all(&mut *tx).await?;
    let mut eligible = Vec::with_capacity(entries.len());
    for name in entries {
        if rules.accepts(state, &mut tx, &draw, &name).await? {
            eligible.push(name)
        }
    }
    let seed = rand::random::<[u8; 32]>();
    let winners = giveaway::draw(&eligible, rules.count, &seed);
    let seed = giveaway::seed_to_hex(&seed);
    if queue::effect(&mut tx, &format!("giveaway:{message}:round:{round}"), now)
        .await?
        .is_none()
    {
        return Ok(RunOutcome::Done);
    }
    for user in &winners {
        sqlx::query("UPDATE component_entries SET won_in=$1 WHERE message_id=$2 AND username=$3")
            .bind(round)
            .bind(message)
            .bind(user)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query("UPDATE giveaways SET round_no=$1,requested=0,seed=$2 WHERE message_id=$3")
        .bind(round)
        .bind(&seed)
        .bind(message)
        .execute(&mut *tx)
        .await?;
    let winner_text = if winners.is_empty() {
        "No eligible entrants left.".to_string()
    } else {
        format!(
            "Congratulations, {}!",
            winners
                .iter()
                .map(|w| format!("@{w}"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    let title = opened.parts.content.lines().next().unwrap_or("Giveaway");
    opened.parts.content = format!("{title}\n\nEnded - Draw {round} - {winner_text}");
    store_parts(&mut tx, writer.as_ref(), message, &author, &opened.parts).await?;
    sqlx::query("UPDATE messages SET edited_at=$1 WHERE id=$2")
        .bind(now)
        .bind(message)
        .execute(&mut *tx)
        .await?;
    // Only the fixed result text may be posted by this job. No manager- or entrant-supplied
    // message body, links or embeds can be sent after the automation is disabled.
    let name: String = row
        .try_get::<Option<String>, _>(5)?
        .unwrap_or_else(|| "Giveaway".into());
    let reply:i64=sqlx::query_scalar("INSERT INTO messages(channel_id,author,content,reply_to,webhook_name,webhook_avatar,created_at,no_previews) VALUES($1,$2,'',$3,$4,'identicon',$5,1) RETURNING id")
        .bind(channel).bind(&author).bind(message).bind(&name).bind(now).fetch_one(&mut *tx).await?;
    store_parts(
        &mut tx,
        writer.as_ref(),
        reply,
        &author,
        &Parts::text(&winner_text),
    )
    .await?;
    sqlx::query(
        "INSERT INTO automation_posts(message_id,server,cause,answers) VALUES($1,$2,$3,$4)",
    )
    .bind(reply)
    .bind(server)
    .bind(row.try_get::<String, _>(3)?)
    .bind(row.try_get::<Option<String>, _>(4)?)
    .execute(&mut *tx)
    .await?;
    let actor = if manual {
        audit::Actor::recorded(
            job.payload["actor"].as_str().unwrap_or_default(),
            job.payload["staff"] == true,
        )
    } else {
        audit::Actor::automation(&super::Acts {
            id: automation,
            name: name.clone(),
            owner: String::new(),
            cards: Default::default(),
        })
    };
    let action = if round == 1 {
        audit::Action::GiveawayEnd
    } else {
        audit::Action::GiveawayReroll
    };
    audit::record(
        &mut tx,
        audit::Entry::new(server, &actor, action)
            .automation(automation, &name)
            .details(
                audit::Details::new()
                    .set("message_id", message)
                    .set("round", round)
                    .set("seed", seed.clone())
                    .set("eligible", eligible.len() as i64),
            ),
    )
    .await?;
    super::record(
        &mut tx,
        automation,
        now,
        Outcome::Ok,
        &Detail {
            job: "finish",
            event: Some(format!("giveaway:{message}:{round}")),
            seed: Some(seed),
            done: vec!["draw".into()],
            ..Detail::default()
        },
        true,
    )
    .await?;
    tx.commit().await?;
    state.hub.broadcast(WsEvent::MessageUpdated {
        server: Some(server.clone()),
        channel_id: Some(channel),
        update: Updated::stub(message, None, Some(now)),
        dm_users: Vec::new(),
    });
    if let Some(sent) = load_broadcast(&state.db, reply).await? {
        state.hub.broadcast(WsEvent::Message {
            at: At {
                server: Some(server.clone()),
                channel_id: Some(channel),
                dm_id: None,
                dm_users: None,
            },
            message: Box::new(sent.clone()),
        });
        let poster = User::stand_in(author, name, "!automation", db::AvatarKind::Identicon, None);
        // Resolve a channel view for the recipient checks. The posting decision was already
        // made when the original automation scheduled its finish.
        for winner in &winners {
            if let Some(user) = db::get_user(&state.db, winner).await?
                && let Ok(view) =
                    resolve_channel(&state.db, channel, Some(&user.plain()), &Proof::none()).await
            {
                pings::ping_message_for(
                    state,
                    PingScope::Channel(&view),
                    &sent,
                    &poster,
                    None,
                    &pings::UserMentions::Only(winners.clone()),
                )
                .await;
                break;
            }
        }
    }
    Ok(RunOutcome::Done)
}
