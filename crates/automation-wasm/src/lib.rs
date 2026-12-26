//! The onboarding and automation rules for the web client (`rchat-automation`), as the server
//! links them natively. Compound values cross as JSON. Input that can't be read gets the answer
//! that does nothing: `false`, no value, or an empty list.

use rchat_automation::access::{self, Rank, Reach, Run, Standing, Tie, Tier};
use rchat_automation::detect::{self, Env, Memory};
use rchat_automation::eval::{self, Verdict};
use rchat_automation::model::Automation;
use rchat_automation::model::Id;
use rchat_automation::onboarding::{self, Facts, Onboarding, Part, Rules};
use rchat_automation::panel::{self, Change, Event, Mode, Press, Want};
use rchat_automation::runner::{self, Post};
use rchat_automation::schedule::{self, Clock, Day, Schedule, Zone};
use rchat_automation::template::{self, Vars};
use rchat_automation::validate;
use rchat_automation::{grants, guard, keywords, links, regex, undo};
use rchat_perms::Mask;
use rchat_perms::rules::from_wire;
use serde::{Deserialize, Serialize};
use wasm_bindgen::prelude::*;

#[wasm_bindgen(start)]
pub fn init_panic_hook() {
    console_error_panic_hook::set_once();
}

fn read<'a, T: Deserialize<'a>>(json: &'a str) -> Option<T> {
    serde_json::from_str(json).ok()
}

fn write<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".to_string())
}

/// A rank as the client's permission rules name it.
#[derive(Deserialize)]
struct StoredRank {
    tier: String,
    #[serde(default)]
    pos: Option<i64>,
    #[serde(default)]
    tie: Option<String>,
}

impl StoredRank {
    fn rank(&self) -> Rank<'_> {
        let tier = match self.tier.as_str() {
            "plain" => Tier::Plain,
            "role" => Tier::Role,
            "admin" => Tier::Admin,
            "owner" => Tier::Owner,
            "staff" => Tier::Staff,
            _ => Tier::Outside,
        };
        match (tier, self.pos) {
            (Tier::Role, Some(pos)) => Rank {
                tier,
                pos,
                tie: Tie::Str(self.tie.as_deref().unwrap_or("")),
                admin_mask: 0,
            },
            (tier, _) => Rank::of(tier),
        }
    }
}

#[derive(Deserialize)]
struct StoredStanding {
    #[serde(default)]
    bits: u32,
    rank: StoredRank,
}

impl StoredStanding {
    fn standing(&self, rules: i64) -> Standing<'_> {
        Standing {
            bits: from_wire(self.bits, rules),
            rank: self.rank.rank(),
        }
    }
}

#[derive(Deserialize)]
struct StoredRun {
    rules: i64,
    needs: u32,
    author: StoredStanding,
    runner: StoredStanding,
    #[serde(default)]
    target: Option<StoredStanding>,
    #[serde(default)]
    role: Option<StoredRank>,
}

/// Whether a member's device carries out a P2P doc's action on a member, or with no target on the
/// server or a channel: the doc's author and the runner each hold the needed bits and outrank the
/// target and, for a role change, the role. Bits are wire bits of `rules`.
#[wasm_bindgen]
pub fn automation_may_run(run: &str) -> bool {
    let Some(run) = read::<StoredRun>(run) else {
        return false;
    };
    access::may_run(&Run {
        reach: match (&run.role, &run.target) {
            (Some(_), _) => Reach::Grant,
            (None, Some(_)) => Reach::Member,
            (None, None) => Reach::Place,
        },
        needs: from_wire(run.needs, run.rules),
        owner: run.author.standing(run.rules),
        actor: None,
        target: run.target.as_ref().map(|t| ((), t.standing(run.rules))),
        picked: false,
        runner: Some(run.runner.standing(run.rules)),
        role: run.role.as_ref().map(StoredRank::rank),
        guard: false,
    })
}

fn refusal(r: grants::Refusal) -> &'static str {
    match r {
        grants::Refusal::GivesPermissions => "gives_permissions",
        grants::Refusal::OwnerCantGrant => "owner_cant_grant",
    }
}

/// Why a role can't be given by a press, an answer or an auto-role, if it can't. Bits are wire
/// bits of `rules`.
#[wasm_bindgen]
pub fn automation_self_service(
    role_bits: u32,
    may_give: bool,
    giver_bits: u32,
    rules: f64,
) -> Option<String> {
    let bits = |wire: u32| -> Mask { from_wire(wire, rules as i64) };
    grants::self_service(bits(role_bits), may_give, bits(giver_bits)).map(|r| refusal(r).into())
}

/// The deterministic topological order of the events held, as a JSON list of ids.
#[wasm_bindgen]
pub fn automation_topo_order(events: &str) -> String {
    write(&read::<Vec<Event>>(events).map_or_else(Vec::new, |events| panel::topo_order(&events)))
}

#[derive(Deserialize)]
struct StoredWant {
    mode: Mode,
    want: Want<String>,
    held: Vec<String>,
    panel: Vec<String>,
    role: String,
}

/// The change that brings what a member holds to what a press wants.
#[wasm_bindgen]
pub fn automation_apply_want(input: &str) -> String {
    write(
        &read::<StoredWant>(input).map_or_else(Change::default, |w| {
            panel::apply_want(&w.mode, &w.want, &w.held, &w.panel, w.role)
        }),
    )
}

/// The id of the latest press in the deterministic causal order.
#[wasm_bindgen]
pub fn automation_latest_press(presses: &str) -> Option<String> {
    let presses = read::<Vec<Press<String>>>(presses)?;
    panel::latest_press(&presses).map(|p| p.id.clone())
}

/// Whether a role op caused by press `cause` makes a runner reconcile.
#[wasm_bindgen]
pub fn automation_counters(presses: &str, cause: &str) -> bool {
    read::<Vec<Press<String>>>(presses).is_some_and(|presses| panel::counters(&presses, cause))
}

/// Whether the latest press has been the latest for long enough to act on.
#[wasm_bindgen]
pub fn automation_stable(presses: &str, now: f64) -> bool {
    read::<Vec<Press<String>>>(presses).is_some_and(|presses| panel::stable(&presses, now as i64))
}

/// The role ops a runner made for each member and panel in the last hour.
#[wasm_bindgen]
#[derive(Default)]
pub struct OpCap {
    cap: panel::OpCap,
}

#[wasm_bindgen]
impl OpCap {
    #[wasm_bindgen(constructor)]
    pub fn new() -> OpCap {
        OpCap::default()
    }

    /// Takes one op if the member has room on the panel.
    pub fn take(&mut self, member: &str, panel: &str, now: f64) -> bool {
        self.cap.take(member, panel, now as i64)
    }
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Checked {
    Ok(Box<Automation>),
    Problems(Vec<validate::Problem>),
}

/// The caps of a P2P server's docs and the timings its runners keep, as the shared rules hold
/// them.
#[wasm_bindgen]
pub fn automation_p2p_limits() -> String {
    let caps = validate::Caps::p2p();
    let onb = onboarding::Site::P2p.caps();
    write(&serde_json::json!({
        "perRoom": caps.automations_per_server,
        "keywords": caps.keywords_max,
        "regexes": caps.regex_max,
        "questions": onb.questions,
        "choices": onb.choices,
        "rules": onb.rules,
        "stableMs": panel::STABLE_MS,
        "opsPerHour": panel::OPS_PER_HOUR,
    }))
}

/// An automation as a hosted server checks it under the default limits (`validate::validate`),
/// or what is wrong with it. Channels, roles and the owner's permissions are the server's to
/// check.
#[wasm_bindgen]
pub fn automation_validate(body: &str) -> String {
    let Ok(a) = serde_json::from_str::<Automation>(body) else {
        return write(&Checked::Problems(vec![validate::Problem {
            path: String::new(),
            reason: validate::Reason::Missing,
        }]));
    };
    write(&match validate::validate(&a, &validate::Caps::default()) {
        Ok(_) => Checked::Ok(Box::new(a)),
        Err(problems) => Checked::Problems(problems),
    })
}

/// A P2P automation doc's body as a server under `rules` reads it: without the instance's
/// profanity preset, or what is wrong with it.
#[wasm_bindgen]
pub fn automation_validate_p2p(body: &str, rules: f64) -> String {
    let Ok(a) = serde_json::from_str::<Automation>(body) else {
        return write(&Checked::Problems(vec![validate::Problem {
            path: String::new(),
            reason: validate::Reason::Missing,
        }]));
    };
    let a = a.without_preset();
    write(&match validate::validate_p2p(&a, rules as i64) {
        Ok(_) => Checked::Ok(Box::new(a)),
        Err(problems) => Checked::Problems(problems),
    })
}

#[derive(Deserialize)]
struct StoredPost {
    #[serde(flatten)]
    post: Post,
    #[serde(default)]
    valid: bool,
}

/// The posts shown after slot collapse, and those labelled as an automation's. Each post says
/// whether its author is a valid runner where it was posted.
#[wasm_bindgen]
pub fn automation_collapse(posts: &str) -> String {
    let stored = read::<Vec<StoredPost>>(posts).unwrap_or_default();
    let valid: std::collections::HashSet<&str> = stored
        .iter()
        .filter(|p| p.valid)
        .map(|p| p.post.id.as_str())
        .collect();
    let posts: Vec<Post> = stored.iter().map(|p| p.post.clone()).collect();
    write(&runner::collapse(&posts, |p| valid.contains(p.id.as_str())))
}

/// The timed changes of a P2P room whose undo still owns their object: `touches` are the
/// changes of those objects in the order they took effect, each timed one naming its op.
#[wasm_bindgen]
pub fn automation_undo_owners(touches: &str) -> String {
    let touches = read::<Vec<undo::Touch<String>>>(touches).unwrap_or_default();
    let marks = undo::replay(touches);
    let mut owners: Vec<&String> = marks.owners().collect();
    owners.sort();
    write(&owners)
}

/// The index of the first entry of `list` that matches `text` outside the allow list.
#[wasm_bindgen]
pub fn automation_keywords_find(text: &str, list: &str, allow: &str) -> Option<u32> {
    let list = read::<Vec<String>>(list)?;
    let allow = read::<Vec<String>>(allow)?;
    keywords::find(text, &list, &allow).map(|hit| hit.entry as u32)
}

/// Why a regex pattern is refused, if it is.
#[wasm_bindgen]
pub fn automation_regex_check(pattern: &str) -> Option<String> {
    regex::check(pattern).err().map(|bad| {
        match bad {
            regex::Bad::Empty => "empty",
            regex::Bad::TooLong => "too_long",
            regex::Bad::Invalid => "invalid",
            regex::Bad::TooBig => "too_big",
        }
        .to_string()
    })
}

#[derive(Serialize)]
struct StoredLink {
    url: String,
    host: String,
    invite: bool,
}

/// The links of a text, as a link guard reads them.
#[wasm_bindgen]
pub fn automation_links(text: &str) -> String {
    let found: Vec<StoredLink> = links::find(text)
        .into_iter()
        .map(|links::Link { url, host, invite }| StoredLink { url, host, invite })
        .collect();
    write(&found)
}

#[wasm_bindgen]
extern "C" {
    /// A time zone of the device's time zone database.
    pub type Offsets;

    /// Seconds east of UTC at a unix time, or NaN when the device can't tell.
    #[wasm_bindgen(structural, method)]
    fn at(this: &Offsets, seconds: f64) -> f64;
}

struct Device<'a>(&'a Offsets);

impl Zone for Device<'_> {
    fn offset(&self, at: i64) -> Option<i32> {
        let seconds = self.0.at(at as f64);
        (seconds.is_finite() && seconds.abs() <= 86_400.0).then_some(seconds as i32)
    }
}

/// The first slot of a schedule after `after`, in the zone the device gives. No value when
/// there is none or the schedule can't be read.
#[wasm_bindgen]
pub fn automation_schedule_next(schedule: &str, offsets: &Offsets, after: f64) -> Option<f64> {
    let s = read::<Schedule>(schedule)?;
    schedule::next(&s, &Device(offsets), after as i64).map(|slot| slot as f64)
}

/// The slot a device owes at `now` for a schedule set at `since` (`schedule::owed`), in the zone
/// the device gives.
#[wasm_bindgen]
pub fn automation_schedule_owed(
    schedule: &str,
    offsets: &Offsets,
    since: f64,
    now: f64,
) -> Option<f64> {
    let s = read::<Schedule>(schedule)?;
    schedule::owed(&s, &Device(offsets), since as i64, now as i64).map(|slot| slot as f64)
}

#[derive(Deserialize)]
struct StoredComponentPress {
    body: serde_json::Value,
    aid: String,
    cid: String,
    #[serde(default)]
    values: Vec<String>,
    #[serde(default)]
    held: Vec<Id>,
}

/// What a press on component `cid` of the post that action `aid` of the automation `body` made
/// comes to for a member who holds `held`: `{pressed, want}` (`panel::pressed`,
/// `panel::want_of`), in the automation's panel mode. A body, action or component that can't be
/// read is `missing`.
#[wasm_bindgen]
pub fn automation_component_press(input: &str) -> String {
    let missing = || write(&serde_json::json!({"pressed": panel::Pressed::Missing}));
    let Some(StoredComponentPress {
        body,
        aid,
        cid,
        values,
        held,
    }) = read::<StoredComponentPress>(input)
    else {
        return missing();
    };
    let Ok(automation) = serde_json::from_value::<Automation>(body) else {
        return missing();
    };
    let Some(components) = panel::components_for(&automation, &aid) else {
        return missing();
    };
    let pressed = panel::pressed(&components, &automation.panel_mode(), &cid, &values, &held);
    let want = panel::want_of(&pressed, &held);
    write(&serde_json::json!({"pressed": pressed, "want": want}))
}

#[derive(Deserialize)]
struct CommandRun {
    body: serde_json::Value,
    #[serde(default)]
    arg: String,
    #[serde(default)]
    args: std::collections::BTreeMap<String, String>,
}

fn command_args(
    body: serde_json::Value,
) -> Option<(Automation, Vec<rchat_automation::model::Arg>)> {
    let automation = serde_json::from_value::<Automation>(body).ok()?;
    match &automation.trigger {
        rchat_automation::model::Trigger::Command { args, .. } => {
            let args = args.clone();
            Some((automation, args))
        }
        _ => None,
    }
}

/// The arguments a run of the command of automation `body` gives (`command::checked`):
/// `{ok: {name: value}}`, or `{arg, text}` for the first that doesn't fit. A body that is no
/// command answers with an empty `arg`.
#[wasm_bindgen]
pub fn automation_command_args(input: &str) -> String {
    let no = || write(&serde_json::json!({"arg": "", "text": "Not a command"}));
    let Some(run) = read::<CommandRun>(input) else {
        return no();
    };
    let Some((_, args)) = command_args(run.body) else {
        return no();
    };
    match rchat_automation::command::checked(&args, &run.args) {
        Ok(ok) => write(&serde_json::json!({ "ok": ok })),
        Err(problem) => write(&serde_json::json!({"arg": problem.arg(), "text": problem.text()})),
    }
}

/// The role a run of the command of automation `body` picked through its choice `arg`, as text;
/// no value for none.
#[wasm_bindgen]
pub fn automation_command_role(input: &str) -> Option<String> {
    let run = read::<CommandRun>(input)?;
    let (automation, _) = command_args(run.body)?;
    let ev = rchat_automation::eval::Event {
        kind: "command".into(),
        args: run.args,
        ..rchat_automation::eval::Event::default()
    };
    match rchat_automation::command::role_of(&automation.trigger, &run.arg, &ev)? {
        Id::Num(n) => Some(n.to_string()),
        Id::Str(s) => Some(s),
    }
}

#[derive(Deserialize)]
struct PostOf {
    body: serde_json::Value,
    aid: String,
}

/// The components the posts of action `aid` of automation `body` carry: a message's own, or its
/// role panel's; an empty list when it has none.
#[wasm_bindgen]
pub fn automation_post_components(input: &str) -> String {
    let rows = read::<PostOf>(input)
        .and_then(|p| {
            let automation = serde_json::from_value::<Automation>(p.body).ok()?;
            panel::components_for(&automation, &p.aid)
        })
        .unwrap_or_default();
    write(&rows)
}

#[derive(Deserialize)]
struct CardOf {
    event: rchat_automation::eval::Event,
    #[serde(default)]
    channel: Option<String>,
    #[serde(default)]
    text: Option<String>,
}

/// The text of a log or alert card for `event` (`card::card`); empty when the input can't be read.
#[wasm_bindgen]
pub fn automation_card(input: &str) -> String {
    read::<CardOf>(input)
        .map(|c| rchat_automation::card::card(&c.event, c.channel.as_deref(), c.text.as_deref()))
        .unwrap_or_default()
}

/// The buttons for one alert, with the member or message that each one targets.
#[wasm_bindgen]
pub fn automation_moderation(input: &str) -> String {
    let rows = read::<rchat_automation::eval::Event>(input)
        .map(|event| rchat_automation::card::moderation_components(&event))
        .unwrap_or_default();
    write(&rows)
}

/// The minute, item and run-history limits of a peer card.
#[wasm_bindgen]
pub fn automation_gather(
    made: u32,
    known: bool,
    previous: &str,
    count: u32,
    item: &str,
    max: u32,
) -> String {
    use rchat_automation::budget::{Gathered, Gatherer, RUN_IDS};
    let cap = rchat_automation::validate::Caps::p2p().cards_per_minute;
    let summary = Gatherer::route(made.into(), known, cap.into()) == Gathered::Summarized;
    write(&serde_json::json!({
        "summary": summary,
        "ids": RUN_IDS,
        "text": Gatherer::render(previous, count.into(), item, summary, max as usize)
    }))
}

/// A template with its values put in as inert text.
#[wasm_bindgen]
pub fn automation_render(text: &str, vars: &str) -> String {
    template::render(text, &read::<Vars>(vars).unwrap_or_default())
}

/// A template with the UTF-16 offsets of substituted values, for private replies.
#[wasm_bindgen]
pub fn automation_render_spans(text: &str, vars: &str) -> String {
    write(&template::render_spans(
        text,
        &read::<Vars>(vars).unwrap_or_default(),
    ))
}

/// What a member still has to do before they are let in, as a JSON list. No value when the
/// config or the facts can't be read.
#[wasm_bindgen]
pub fn automation_missing(config: &str, facts: &str) -> Option<String> {
    let config = read::<Onboarding>(config)?;
    let facts = read::<Facts>(facts)?;
    Some(write(&onboarding::missing(&config, &facts)))
}

#[derive(Deserialize)]
struct StoredPress {
    mode: Mode,
    held: Vec<String>,
    panel: Vec<String>,
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    values: Option<Vec<String>>,
    #[serde(default)]
    picked: bool,
}

/// What a press on a panel's button (`role`) or a pick in its menu (`values`) changes.
#[wasm_bindgen]
pub fn automation_press(input: &str) -> String {
    write(
        &read::<StoredPress>(input).map_or_else(Change::default, |p| match (p.role, p.values) {
            (Some(role), _) => panel::press(&p.mode, &p.held, &p.panel, role, p.picked),
            (None, Some(values)) => panel::select(&p.mode, &p.held, &p.panel, &values, p.picked),
            (None, None) => Change::default(),
        }),
    )
}

fn part_of(name: &str) -> Option<Part> {
    serde_json::from_value(serde_json::Value::String(name.to_string())).ok()
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum PartRead {
    Ok(serde_json::Value),
    Problems(Vec<validate::Problem>),
}

/// One part of a P2P server's onboarding doc read on its own: its body normalized, or what is
/// wrong with it.
#[wasm_bindgen]
pub fn automation_onboarding_part(part: &str, body: &str) -> String {
    let unread = || {
        PartRead::Problems(vec![validate::Problem {
            path: String::new(),
            reason: validate::Reason::Missing,
        }])
    };
    let (Some(part), Some(body)) = (part_of(part), read::<serde_json::Value>(body)) else {
        return write(&unread());
    };
    write(&match onboarding::read_part(part, &body) {
        Ok(c) => PartRead::Ok(onboarding::part_body(&c, part)),
        Err(problems) => PartRead::Problems(problems),
    })
}

/// The config of a P2P server from the bodies of its parts by name. A part that can't be read
/// keeps the defaults.
#[wasm_bindgen]
pub fn automation_onboarding_assemble(parts: &str) -> String {
    let bodies = read::<serde_json::Map<String, serde_json::Value>>(parts).unwrap_or_default();
    let read: Vec<(Part, Onboarding)> = bodies
        .iter()
        .filter_map(|(name, body)| {
            let part = part_of(name)?;
            Some((part, onboarding::read_part(part, body).ok()?))
        })
        .collect();
    write(&onboarding::assemble(read.iter().map(|(p, c)| (*p, c))))
}

/// The bodies of a config's parts by name, normalized, as a P2P server posts them. No value when
/// the config can't be read.
#[wasm_bindgen]
pub fn automation_onboarding_split(config: &str) -> Option<String> {
    let c = onboarding::normalized(&read::<Onboarding>(config)?);
    let parts: serde_json::Map<String, serde_json::Value> = Part::ALL
        .into_iter()
        .map(|part| {
            let name = serde_json::to_value(part)
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_default();
            (name, onboarding::part_body(&c, part))
        })
        .collect();
    Some(write(&parts))
}

/// What a P2P server's config may name, with wire bits of `rules`.
#[derive(Deserialize)]
struct StoredServer {
    rules: i64,
    text_channels: Vec<String>,
    roles: std::collections::BTreeMap<String, u32>,
    owner_bits: u32,
    views: Vec<String>,
}

/// What is wrong with a config a member of a P2P server saves, as a JSON list.
#[wasm_bindgen]
pub fn automation_onboarding_validate_p2p(config: &str, server: &str) -> String {
    let (Some(config), Some(server)) = (read::<Onboarding>(config), read::<StoredServer>(server))
    else {
        return write(&[validate::Problem {
            path: String::new(),
            reason: validate::Reason::Missing,
        }]);
    };
    let ids = |list: Vec<String>| list.into_iter().map(Id::Str).collect();
    let server = onboarding::Server {
        text_channels: ids(server.text_channels),
        roles: server
            .roles
            .into_iter()
            .map(|(id, bits)| (Id::Str(id), from_wire(bits, server.rules)))
            .collect(),
        owner_bits: from_wire(server.owner_bits, server.rules),
        views: ids(server.views),
    };
    write(&onboarding::validate_p2p(&config, &server))
}

/// Whether the normalized rule list changed between two rule parts, which bumps the rules
/// version.
#[wasm_bindgen]
pub fn automation_onboarding_rules_changed(before: &str, after: &str) -> bool {
    match (read::<Rules>(before), read::<Rules>(after)) {
        (Some(before), Some(after)) => onboarding::rules_changed(&before, &after),
        (_, _) => true,
    }
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum AnswersRead<T> {
    Ok(T),
    Problems(Vec<validate::Problem>),
}

fn checked_answers<'a, T: Deserialize<'a> + Serialize>(
    config: &str,
    answers: &'a str,
    check: fn(&Onboarding, &T) -> Result<T, Vec<validate::Problem>>,
) -> String {
    let (Some(config), Some(answers)) = (read::<Onboarding>(config), read::<T>(answers)) else {
        return write(&AnswersRead::<T>::Problems(vec![validate::Problem {
            path: String::new(),
            reason: validate::Reason::Missing,
        }]));
    };
    write(&match check(&config, &answers) {
        Ok(kept) => AnswersRead::Ok(kept),
        Err(problems) => AnswersRead::Problems(problems),
    })
}

/// A member's picks as the config takes them, or what is wrong with them.
#[wasm_bindgen]
pub fn automation_onboarding_answers(config: &str, answers: &str) -> String {
    checked_answers(config, answers, onboarding::check_answers)
}

/// A member's application with blank answers removed and each prompt's limit checked.
#[wasm_bindgen]
pub fn automation_onboarding_application(config: &str, application: &str) -> String {
    checked_answers(config, application, onboarding::check_application)
}

/// The rules version a member is asked to agree to by banner, or no value when they aren't behind
/// it or the config or the facts can't be read.
#[wasm_bindgen]
pub fn automation_onboarding_rules_due(config: &str, facts: &str) -> Option<u32> {
    onboarding::rules_due(&read::<Onboarding>(config)?, &read::<Facts>(facts)?)
}

/// What an automation saved in a server may name, with wire bits of `rules` on a P2P server
/// (`rules` given) and hosted bits otherwise.
#[derive(Deserialize)]
struct StoredPlace {
    #[serde(default)]
    rules: Option<i64>,
    text_channels: Vec<Id>,
    #[serde(default)]
    voice_channels: Vec<Id>,
    #[serde(default)]
    categories: Vec<Id>,
    roles: std::collections::BTreeMap<String, u64>,
    owner_bits: u64,
    views: Vec<Id>,
}

impl StoredPlace {
    fn bits(&self, bits: u64) -> Mask {
        match self.rules {
            Some(rules) => u32::try_from(bits).map_or(0, |wire| from_wire(wire, rules)),
            None => bits as Mask,
        }
    }

    /// An id as the place names it: hosted ids are numbers, also when they come as text.
    fn id(&self, raw: &Id) -> Id {
        match (self.rules, raw) {
            (None, Id::Str(text)) => text.parse().map_or_else(|_| raw.clone(), Id::Num),
            (_, _) => raw.clone(),
        }
    }

    fn ids(&self, list: &[Id]) -> std::collections::BTreeSet<Id> {
        list.iter().map(|raw| self.id(raw)).collect()
    }

    fn refs(&self) -> validate::Refs {
        validate::Refs {
            text_channels: self.ids(&self.text_channels),
            voice_channels: self.ids(&self.voice_channels),
            categories: self.ids(&self.categories),
            roles: self
                .roles
                .iter()
                .map(|(role, bits)| (self.id(&Id::Str(role.clone())), self.bits(*bits)))
                .collect(),
            owner_bits: self.bits(self.owner_bits),
            views: self.ids(&self.views),
        }
    }
}

fn unread() -> Vec<validate::Problem> {
    vec![validate::Problem {
        path: String::new(),
        reason: validate::Reason::Missing,
    }]
}

/// What a save checks, on a hosted server and in a P2P one alike (`validate::check_save`): the
/// automation as it is saved, or what is wrong with it. A hosted server is checked with the
/// default limits.
#[wasm_bindgen]
pub fn automation_check_save(body: &str, place: &str) -> String {
    let (Ok(a), Some(place)) = (
        serde_json::from_str::<Automation>(body),
        read::<StoredPlace>(place),
    ) else {
        return write(&Checked::Problems(unread()));
    };
    let caps = validate::Caps::default();
    let at = match place.rules {
        Some(rules) => validate::Saving::P2p { rules },
        None => validate::Saving::Hosted(&caps),
    };
    write(&match validate::check_save(&a, at, &place.refs()) {
        Ok(_) => Checked::Ok(Box::new(a)),
        Err(problems) => Checked::Problems(problems),
    })
}

/// The actions of an automation whose needs the member of `place` doesn't hold, as a JSON list
/// of problems.
#[wasm_bindgen]
pub fn automation_check_needs(body: &str, place: &str) -> String {
    let (Ok(a), Some(place)) = (
        serde_json::from_str::<Automation>(body),
        read::<StoredPlace>(place),
    ) else {
        return write(&unread());
    };
    write(&validate::check_needs_at(
        &a,
        place.refs().owner_bits,
        place.rules.is_some(),
    ))
}

/// Unique channel ids as the settings page addresses them on either kind of server.
#[wasm_bindgen]
pub fn automation_channel_refs(body: &str) -> String {
    let Some(a) = read::<Automation>(body) else {
        return "[]".into();
    };
    write(
        &validate::channel_refs(&a)
            .iter()
            .map(Id::to_string)
            .collect::<Vec<_>>(),
    )
}

/// An automation with the roles it names as `roles` maps them (`Automation::map_roles`), or no
/// value when it can't be carried or read.
#[wasm_bindgen]
pub fn automation_map_roles(body: &str, roles: &str) -> Option<String> {
    let a = serde_json::from_str::<Automation>(body).ok()?;
    let roles = read::<std::collections::BTreeMap<String, String>>(roles)?;
    let map = roles
        .into_iter()
        .map(|(from, to)| (Id::Str(from), Id::Str(to)))
        .collect();
    Some(write(&a.map_roles(&map)?))
}

#[derive(Deserialize)]
struct StoredLocal {
    day: Day,
    at: Clock,
}

/// One device's draws and the local time of the automation's zone, as the caller gives them.
struct Given {
    draws: Vec<u8>,
    local: Option<(Day, Clock)>,
}

impl Env for Given {
    fn draw(&mut self) -> u8 {
        match self.draws.is_empty() {
            true => 100,
            false => self.draws.remove(0),
        }
    }

    fn local(&self, _tz: &str, _at: i64) -> Option<(Day, Clock)> {
        self.local
    }
}

#[derive(Deserialize)]
struct StoredFire {
    id: Id,
    body: Automation,
    /// The P2P rules version: the doc is read as a P2P server reads it and member bits are its
    /// wire bits. `None` reads it as a hosted server does.
    #[serde(default)]
    rules: Option<i64>,
    event: eval::Event,
    #[serde(default)]
    draws: Vec<u8>,
    #[serde(default)]
    local: Option<StoredLocal>,
    #[serde(default)]
    counters: Vec<StoredCounter>,
}

#[derive(Deserialize)]
struct StoredCounter {
    name: String,
    target: String,
    value: i64,
}

#[derive(Deserialize)]
struct StoredDry {
    id: Id,
    body: Automation,
    /// The P2P rules version: the doc and the bits are read as a P2P server reads them. `None`
    /// reads them as a hosted server does.
    #[serde(default)]
    rules: Option<i64>,
    event: eval::Event,
    #[serde(default)]
    draws: Vec<u8>,
    #[serde(default)]
    local: Option<StoredLocal>,
    /// What the automation's owner holds.
    #[serde(default)]
    owner_bits: f64,
}

/// The preset gallery (`presets::gallery`), in order: each preset's automations as the builder
/// fills them in, with channel and role ids 0.
#[wasm_bindgen]
pub fn automation_presets() -> String {
    write(&rchat_automation::presets::gallery())
}

/// What an automation would do on a sample event, with nothing done (`dry::dry_run`). A body
/// or an event that can't be read, or a body the rules refuse, does nothing.
#[wasm_bindgen]
pub fn automation_dry_run(input: &str) -> String {
    let Some(StoredDry {
        id,
        body,
        rules,
        mut event,
        draws,
        local,
        owner_bits,
    }) = read::<StoredDry>(input)
    else {
        return write(&rchat_automation::dry::DryRun::default());
    };
    let wire = |bits: f64| u32::try_from(bits as i64).unwrap_or(0);
    let (body, compiled, owner) = match rules {
        Some(rules) => {
            let body = body.without_preset();
            let compiled = validate::validate_p2p(&body, rules);
            if let Some(m) = &mut event.member {
                m.bits = from_wire(u32::try_from(m.bits).unwrap_or(0), rules);
            }
            (body, compiled, from_wire(wire(owner_bits), rules))
        }
        None => {
            let compiled = validate::validate(&body, &validate::Caps::default());
            (body, compiled, owner_bits as Mask)
        }
    };
    let Ok(compiled) = compiled else {
        return write(&rchat_automation::dry::DryRun::default());
    };
    let env = Given {
        draws,
        local: local.map(|l| (l.day, l.at)),
    };
    write(&rchat_automation::dry::dry_run(
        &id, &body, &compiled, &event, env, owner,
    ))
}

/// The detector windows of this device (`detect::Memory`), and the evaluator over them.
#[wasm_bindgen]
#[derive(Default)]
pub struct Detectors {
    memory: Memory,
}

#[wasm_bindgen]
impl Detectors {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Detectors {
        Detectors::default()
    }

    /// Takes an event of `scope` (a server or room) into the windows, once, before automations are
    /// evaluated on it.
    pub fn observe(&mut self, scope: &str, event: &str) {
        if let Some(ev) = read::<eval::Event>(event) {
            self.memory.observe(scope, &ev);
        }
    }

    /// The `join_rate` events the joins of `scope` make at `at` for the triggers of `bodies`, as
    /// `[{key, event}]`.
    pub fn join_rates(&self, scope: &str, at: f64, bodies: &str) -> String {
        let bodies: Vec<Automation> = read::<Vec<serde_json::Value>>(bodies)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|b| serde_json::from_value(b).ok())
            .collect();
        let rates = self
            .memory
            .join_rates(scope, at as i64, bodies.iter().map(|a| &a.trigger));
        write(
            &rates
                .into_iter()
                .map(|(key, event)| serde_json::json!({"key": key, "event": event}))
                .collect::<Vec<_>>(),
        )
    }

    /// Whether an event fires an automation, with each condition's result (`eval::Verdict`). A
    /// body or an event that can't be read fires nothing.
    pub fn fires(&mut self, scope: &str, input: &str) -> String {
        let Some(StoredFire {
            id,
            body,
            rules,
            mut event,
            draws,
            local,
            counters,
        }) = read::<StoredFire>(input)
        else {
            return write(&Verdict::default());
        };
        let (body, compiled) = match rules {
            Some(rules) => {
                let body = body.without_preset();
                let compiled = validate::validate_p2p(&body, rules);
                if let Some(m) = &mut event.member {
                    m.bits = from_wire(u32::try_from(m.bits).unwrap_or(0), rules);
                }
                (body, compiled)
            }
            None => {
                let compiled = validate::validate(&body, &validate::Caps::default());
                (body, compiled)
            }
        };
        let Ok(compiled) = compiled else {
            return write(&Verdict::default());
        };
        let mut detectors = detect::Detectors {
            memory: &mut self.memory,
            scope,
            env: Given {
                draws,
                local: local.map(|l| (l.day, l.at)),
            },
        };
        let values = counters
            .into_iter()
            .map(|c| ((c.name, c.target), c.value))
            .collect::<std::collections::BTreeMap<_, _>>();
        let mut stores = eval::WithCounters {
            stores: &mut detectors,
            values: &values,
        };
        write(&eval::fires(&id, &body, &compiled, &event, &mut stores))
    }
}

#[derive(Deserialize)]
struct StoredDoc {
    id: Id,
    body: Automation,
}

#[derive(Deserialize)]
struct StoredGuards {
    docs: Vec<StoredDoc>,
    /// The P2P rules version; `None` reads the docs as a hosted server does.
    #[serde(default)]
    rules: Option<i64>,
}

#[derive(Deserialize)]
struct StoredCheck {
    event: eval::Event,
    #[serde(default)]
    local: Option<StoredLocal>,
}

/// The guards of one server or room, compiled once: their docs that pass the shared rules, and
/// one scan over all their keywords and patterns.
#[wasm_bindgen]
pub struct Guards {
    rules: Option<i64>,
    guards: Vec<(Id, Automation, validate::Compiled)>,
    set: Option<validate::GuardSet>,
}

#[wasm_bindgen]
impl Guards {
    /// `{docs: [{id, body}], rules}`. Docs that are not guards or that the rules refuse are left
    /// out.
    #[wasm_bindgen(constructor)]
    pub fn new(input: &str) -> Guards {
        let Some(StoredGuards { docs, rules }) = read::<StoredGuards>(input) else {
            return Guards {
                rules: None,
                guards: Vec::new(),
                set: None,
            };
        };
        let caps = match rules {
            Some(_) => validate::Caps::p2p(),
            None => validate::Caps::default(),
        };
        let guards: Vec<(Id, Automation, validate::Compiled)> = docs
            .into_iter()
            .filter(|d| d.body.trigger.is_guard())
            .filter_map(|StoredDoc { id, body }| {
                let (body, compiled) = match rules {
                    Some(rules) => {
                        let body = body.without_preset();
                        let compiled = validate::validate_p2p(&body, rules);
                        (body, compiled)
                    }
                    None => {
                        let compiled = validate::validate(&body, &caps);
                        (body, compiled)
                    }
                };
                Some((id, body, compiled.ok()?))
            })
            .collect();
        let pairs: Vec<(Id, &Automation)> =
            guards.iter().map(|(id, a, _)| (id.clone(), a)).collect();
        let set = validate::GuardSet::of(&pairs, &caps).ok();
        Guards { rules, guards, set }
    }

    /// How many guards it holds.
    pub fn len(&self) -> usize {
        self.guards.len()
    }

    pub fn is_empty(&self) -> bool {
        self.guards.is_empty()
    }

    /// The verdict on `{event, local}` (`guard::Verdict`), seeing the message alone: no windows of
    /// other messages, no draws. An event that can't be read is allowed and flags nothing.
    pub fn verdict(&self, input: &str) -> String {
        let Some(StoredCheck { mut event, local }) = read::<StoredCheck>(input) else {
            return write(&guard::Verdict::default());
        };
        if let (Some(rules), Some(m)) = (self.rules, &mut event.member) {
            m.bits = from_wire(u32::try_from(m.bits).unwrap_or(0), rules);
        }
        let scanned = match (&self.set, event.content.as_ref()) {
            (Some(set), Some(content)) if !content.encrypted => content
                .text
                .as_deref()
                .map(|t| eval::Scanned::of(&set.scan(t))),
            (_, _) => None,
        };
        let guards: Vec<guard::Guard<'_>> = self
            .guards
            .iter()
            .map(|(id, automation, compiled)| guard::Guard {
                id,
                automation,
                compiled,
            })
            .collect();
        let mut alone = guard::Alone {
            local: local.map(|l| (l.day, l.at)),
        };
        write(&guard::verdict(
            &guards,
            &event,
            scanned.as_ref(),
            &mut alone,
        ))
    }
}

/// A reader's replay of the held, admitted events in one P2P room. It never accepts a count
/// supplied by a peer. Only the local reader marks which keys are just arriving.
#[wasm_bindgen]
pub struct CounterHistory {
    history: rchat_automation::counters::History,
    rules: i64,
}

#[wasm_bindgen]
impl CounterHistory {
    #[wasm_bindgen(constructor)]
    pub fn new(docs: &str, rules: f64) -> CounterHistory {
        let rules = rules as i64;
        CounterHistory {
            history: rchat_automation::counters::History::new(
                read(docs).unwrap_or_default(),
                rules,
            ),
            rules,
        }
    }

    pub fn derive(&mut self, facts: &str, fresh: &str, now: f64) -> String {
        let mut facts = read::<Vec<serde_json::Value>>(facts)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|f| serde_json::from_value::<rchat_automation::counters::Fact>(f).ok())
            .collect::<Vec<_>>();
        for fact in &mut facts {
            if let Some(m) = &mut fact.event.member {
                m.bits = from_wire(u32::try_from(m.bits).unwrap_or(0), self.rules);
            }
        }
        let fresh = read(fresh).unwrap_or_default();
        write(&rchat_automation::counters::derive(
            &mut self.history,
            facts,
            &fresh,
            now as i64,
        ))
    }
}

#[wasm_bindgen]
pub fn automation_level(xp: f64) -> u32 {
    rchat_automation::levels::level(xp as i64)
}

#[wasm_bindgen]
pub fn automation_leaderboard(input: &str) -> String {
    write(&read(input).and_then(rchat_automation::levels::leaderboard))
}

/// Staff safety reads only admitted changes, in the resolved ACL order.
#[wasm_bindgen]
pub fn automation_staff_windows(rows: &str, fresh: &str) -> String {
    write(&rchat_automation::safety::peer::windows(
        read(rows).unwrap_or_default(),
        &read(fresh).unwrap_or_default(),
    ))
}

#[derive(Deserialize)]
struct GiveawayInput {
    entries: Vec<String>,
    n: usize,
    seed: String,
    #[serde(default)]
    past: Vec<String>,
}

#[wasm_bindgen]
pub fn automation_giveaway_draw(input: &str) -> String {
    let Some(input) = read::<GiveawayInput>(input) else {
        return "[]".into();
    };
    let Some(seed) = rchat_automation::giveaway::seed_from_hex(&input.seed) else {
        return "[]".into();
    };
    let winners = if input.past.is_empty() {
        rchat_automation::giveaway::draw(&input.entries, input.n, &seed)
    } else {
        rchat_automation::giveaway::reroll(&input.entries, &input.past, input.n, &seed)
    };
    write(&winners)
}

#[wasm_bindgen]
pub fn automation_quarantines(rows: &str, member_role: &str) -> String {
    write(&rchat_automation::safety::peer::holds(
        read(rows).unwrap_or_default(),
        member_role,
    ))
}
