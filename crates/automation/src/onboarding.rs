//! Server onboarding: the config, its validation, and what a joiner still has to do. Times are
//! unix seconds.

use crate::grants::{self, DELETE_SERVER, KICK, MANAGE_ADMINS, self_service};
use crate::model::Id;
use crate::validate::{Check, Problem, Reason};
use rchat_perms::Mask;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// `members.gate`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub enum Gate {
    #[default]
    In,
    Pending,
    Held,
    RulesLock,
}

impl From<Gate> for u8 {
    fn from(g: Gate) -> u8 {
        match g {
            Gate::In => 0,
            Gate::Pending => 1,
            Gate::Held => 2,
            Gate::RulesLock => 3,
        }
    }
}

impl TryFrom<u8> for Gate {
    type Error = String;

    fn try_from(v: u8) -> Result<Gate, String> {
        match v {
            0 => Ok(Gate::In),
            1 => Ok(Gate::Pending),
            2 => Ok(Gate::Held),
            3 => Ok(Gate::RulesLock),
            other => Err(format!("unknown gate {other}")),
        }
    }
}

/// How members who are not let in yet see the server: everything read-only, or only the
/// waiting room.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema), schema(as = OnboardingPendingView))]
#[serde(rename_all = "snake_case")]
pub enum PendingView {
    #[default]
    ReadOnly,
    WaitingRoom,
}

/// A server's onboarding: what people do to join it and the welcome they see.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema), schema(as = OnboardingConfig))]
#[serde(default)]
pub struct Onboarding {
    /// Whether onboarding is on.
    pub enabled: bool,
    /// How members who are not let in yet see the server.
    pub pending_view: PendingView,
    /// The 1 to 5 text channels pending members see when `pending_view` is `waiting_room`.
    pub waiting_room: Vec<Id>,
    /// Whether pending members may send in the waiting room.
    pub waiting_talk: bool,
    /// What a member must meet before they are let in.
    pub requirements: Requirements,
    /// The rules members agree to.
    pub rules: Rules,
    /// Up to 15 questions.
    pub questions: Vec<Question>,
    /// Up to 5 application prompts, only with `requirements.approval`.
    pub application: Vec<Prompt>,
    /// Up to 50 text channels members see at first; empty shows every channel they can view.
    pub default_channels: Vec<Id>,
    /// The channel opened once a member is let in.
    pub land_channel: Option<Id>,
    /// What members see once they are let in.
    pub welcome: Welcome,
    /// Roles a choice may give although they carry permissions beyond Mention everyone.
    pub may_give: Vec<Id>,
    /// On a P2P server, the role that lets a member in: members without it wait. A hosted
    /// server keeps waiting members by their gate and names none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub member_role: Option<Id>,
}

/// What a member must meet before they are let in. 0 and false are off.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema), schema(as = OnboardingRequirements))]
#[serde(default)]
pub struct Requirements {
    /// How old the account must be, up to 525600 minutes.
    pub account_age_minutes: u32,
    /// How long the member must have been in the server, up to 10080 minutes.
    pub member_minutes: u32,
    /// Whether the account needs a backup phrase.
    pub backup_phrase: bool,
    /// Whether the account must sign in with single sign-on.
    pub sso: bool,
    /// Whether the member needs an authenticator on their account.
    pub totp: bool,
    /// Proof of work to do.
    pub pow_work: u64,
    /// Whether a moderator lets each member in.
    pub approval: bool,
}

/// The server's rules, which members agree to.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema), schema(as = OnboardingRules))]
#[serde(default)]
pub struct Rules {
    /// Goes up when the list of rules changes; set by the server.
    pub version: u32,
    /// Up to 1000 characters shown above the rules.
    pub intro: String,
    /// Up to 20 rules.
    pub items: Vec<Rule>,
}

/// One rule.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema), schema(as = OnboardingRule))]
#[serde(default)]
pub struct Rule {
    /// 1 to 16 of a-z, 0-9 and _, unique in the list.
    pub id: String,
    /// 1 to 300 characters.
    pub text: String,
}

/// Whether a question takes one choice or several.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema), schema(as = OnboardingPick))]
#[serde(rename_all = "snake_case")]
pub enum Pick {
    #[default]
    Single,
    Multiple,
}

/// Whether a question is asked before joining or after.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema), schema(as = OnboardingWhen))]
#[serde(rename_all = "snake_case")]
pub enum When {
    #[default]
    Before,
    After,
}

/// A question members answer by picking choices.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema), schema(as = OnboardingQuestion))]
#[serde(default)]
pub struct Question {
    /// 1 to 16 of a-z, 0-9 and _, unique in the list.
    pub id: String,
    /// 1 to 100 characters.
    pub title: String,
    /// Up to 200 characters.
    pub help: String,
    /// One choice or several.
    pub kind: Pick,
    /// Whether it must be answered.
    pub required: bool,
    /// Before joining or after.
    pub when: When,
    /// 1 to 25 choices.
    pub options: Vec<Choice>,
}

/// One answer to a question, with the roles it gives and the channels it shows.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema), schema(as = OnboardingChoice))]
#[serde(default)]
pub struct Choice {
    /// 1 to 16 of a-z, 0-9 and _, unique in the question.
    pub id: String,
    /// 1 to 50 characters.
    pub label: String,
    /// An emoji shown with it.
    pub emoji: Option<String>,
    /// Up to 100 characters.
    pub description: String,
    /// Up to 5 roles it gives.
    pub roles: Vec<Id>,
    /// Up to 10 text channels it shows.
    pub channels: Vec<Id>,
}

/// A question of the application, answered in text.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema), schema(as = OnboardingPrompt))]
#[serde(default)]
pub struct Prompt {
    /// 1 to 16 of a-z, 0-9 and _, unique in the list.
    pub id: String,
    /// 1 to 200 characters.
    pub text: String,
    /// Whether it must be answered.
    pub required: bool,
    /// The longest answer, 1 to 1000 characters.
    pub max: u16,
}

/// What members see once they are let in.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema), schema(as = OnboardingWelcome))]
#[serde(default)]
pub struct Welcome {
    /// Up to 300 characters.
    pub description: String,
    /// Up to 2000 characters of markdown.
    pub message: String,
    /// Up to 5 recommended channels.
    pub recommended: Vec<Recommended>,
    /// Up to 5 to-dos.
    pub todos: Vec<Todo>,
}

/// A channel the welcome recommends.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema), schema(as = OnboardingRecommended))]
#[serde(default)]
pub struct Recommended {
    /// A text channel.
    pub channel: Id,
    /// An emoji shown with it.
    pub emoji: Option<String>,
    /// Up to 100 characters.
    pub text: String,
}

/// What a to-do asks for.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema), schema(as = OnboardingTodoKind))]
#[serde(rename_all = "snake_case")]
pub enum TodoKind {
    ReadChannel,
    PostIn,
    PickRoles,
    #[default]
    Custom,
}

/// A to-do of the welcome.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema), schema(as = OnboardingTodo))]
#[serde(default)]
pub struct Todo {
    /// 1 to 16 of a-z, 0-9 and _, unique in the list.
    pub id: String,
    /// What it asks for.
    pub kind: TodoKind,
    /// The channel it names; needed to read or post in one.
    pub channel: Option<Id>,
    /// Up to 100 characters.
    pub text: String,
}

/// What a config may name: the server's text channels, its roles other than @everyone with
/// their current bits, and the bits and the viewable channels of the member saving it.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Server {
    pub text_channels: BTreeSet<Id>,
    pub roles: BTreeMap<Id, Mask>,
    pub owner_bits: Mask,
    /// The channels the member saving it can view. A channel they can't view is refused like
    /// one the server doesn't have.
    pub views: BTreeSet<Id>,
}

impl Server {
    fn text(&self, check: &mut Check, path: &str, id: &Id) {
        if !self.text_channels.contains(id) || !self.views.contains(id) {
            check.add(path, Reason::UnknownChannel);
        }
    }
}

fn unique(ids: &[Id]) -> Vec<Id> {
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        if !out.contains(id) {
            out.push(id.clone());
        }
    }
    out
}

fn trimmed(s: &str) -> String {
    s.trim().to_string()
}

/// The config as it is stored: text trimmed, id lists without repeats.
pub fn normalized(c: &Onboarding) -> Onboarding {
    let emoji = |e: &Option<String>| e.as_deref().map(trimmed).filter(|e| !e.is_empty());
    Onboarding {
        enabled: c.enabled,
        pending_view: c.pending_view,
        waiting_room: unique(&c.waiting_room),
        waiting_talk: c.waiting_talk,
        requirements: c.requirements,
        rules: Rules {
            version: c.rules.version,
            intro: trimmed(&c.rules.intro),
            items: c
                .rules
                .items
                .iter()
                .map(|r| Rule {
                    id: r.id.clone(),
                    text: trimmed(&r.text),
                })
                .collect(),
        },
        questions: c
            .questions
            .iter()
            .map(|q| Question {
                id: q.id.clone(),
                title: trimmed(&q.title),
                help: trimmed(&q.help),
                kind: q.kind,
                required: q.required,
                when: q.when,
                options: q
                    .options
                    .iter()
                    .map(|o| Choice {
                        id: o.id.clone(),
                        label: trimmed(&o.label),
                        emoji: emoji(&o.emoji),
                        description: trimmed(&o.description),
                        roles: unique(&o.roles),
                        channels: unique(&o.channels),
                    })
                    .collect(),
            })
            .collect(),
        application: c
            .application
            .iter()
            .map(|p| Prompt {
                id: p.id.clone(),
                text: trimmed(&p.text),
                required: p.required,
                max: p.max,
            })
            .collect(),
        default_channels: unique(&c.default_channels),
        land_channel: c.land_channel.clone(),
        welcome: Welcome {
            description: trimmed(&c.welcome.description),
            message: trimmed(&c.welcome.message),
            recommended: c
                .welcome
                .recommended
                .iter()
                .map(|r| Recommended {
                    channel: r.channel.clone(),
                    emoji: emoji(&r.emoji),
                    text: trimmed(&r.text),
                })
                .collect(),
            todos: c
                .welcome
                .todos
                .iter()
                .map(|t| Todo {
                    id: t.id.clone(),
                    kind: t.kind,
                    channel: t.channel.clone(),
                    text: trimmed(&t.text),
                })
                .collect(),
        },
        may_give: unique(&c.may_give),
        member_role: c.member_role.clone(),
    }
}

pub const EMOJI_MAX: usize = 32;

/// Where a config applies. A P2P server takes fewer questions, choices and rules, names its
/// channels and roles by text ids, and has none of the instance's facts to ask for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Site {
    Hosted,
    P2p,
}

/// How many questions, choices of one question and rules a config may hold.
pub struct Caps {
    pub questions: usize,
    pub choices: usize,
    pub rules: usize,
}

impl Site {
    pub fn caps(self) -> Caps {
        match self {
            Site::Hosted => Caps {
                questions: 15,
                choices: 25,
                rules: 20,
            },
            Site::P2p => Caps {
                questions: 10,
                choices: 10,
                rules: 10,
            },
        }
    }
}

/// What the ids of a config are checked against: the server when it is known, and the kind of
/// id the site uses.
struct Refs<'a> {
    server: Option<&'a Server>,
    site: Site,
}

impl Refs<'_> {
    fn kind(&self, check: &mut Check, path: &str, id: &Id) -> bool {
        match (self.site, id) {
            (Site::P2p, Id::Num(_)) => {
                check.add(path, Reason::BadId);
                false
            }
            (Site::P2p, Id::Str(_)) | (Site::Hosted, _) => true,
        }
    }

    fn channel(&self, check: &mut Check, path: &str, id: &Id) {
        if let (true, Some(server)) = (self.kind(check, path, id), self.server) {
            server.text(check, path, id);
        }
    }

    fn channels(&self, check: &mut Check, path: &str, ids: &[Id]) {
        for (i, id) in ids.iter().enumerate() {
            self.channel(check, &format!("{path}.{i}"), id);
        }
    }

    fn role(&self, check: &mut Check, path: &str, id: &Id) -> Option<Mask> {
        match (self.kind(check, path, id), self.server) {
            (true, Some(server)) => match server.roles.get(id) {
                Some(&bits) => Some(bits),
                None => {
                    check.add(path, Reason::UnknownRole);
                    None
                }
            },
            (_, _) => None,
        }
    }
}

fn emoji(check: &mut Check, path: &str, emoji: &Option<String>) {
    if let Some(e) = emoji {
        check.text(path, e, 1, EMOJI_MAX);
    }
}

/// Every problem of a config, measured on its `normalized` form. Every channel it names must be
/// a text channel the member saving it can view (`Server::views`). Roles a choice gives must
/// exist and pass the self-service rule with their current bits.
pub fn validate(config: &Onboarding, server: &Server) -> Vec<Problem> {
    check(config, Some(server), Site::Hosted)
}

/// `validate` for a P2P server, with its limits: ids are text, and the instance's facts
/// (account age, a backup phrase, SSO and proof of work) can't be asked for.
pub fn validate_p2p(config: &Onboarding, server: &Server) -> Vec<Problem> {
    check(config, Some(server), Site::P2p)
}

fn check(config: &Onboarding, server: Option<&Server>, site: Site) -> Vec<Problem> {
    let c = normalized(config);
    let refs = Refs { server, site };
    let caps = site.caps();
    let mut check = Check::default();
    let waiting = match c.pending_view {
        PendingView::WaitingRoom => 1,
        PendingView::ReadOnly => 0,
    };
    check.count("waiting_room", c.waiting_room.len(), waiting, 5);
    refs.channels(&mut check, "waiting_room", &c.waiting_room);
    let r = &c.requirements;
    check.range(
        "requirements.account_age_minutes",
        u64::from(r.account_age_minutes),
        0,
        525_600,
    );
    check.range(
        "requirements.member_minutes",
        u64::from(r.member_minutes),
        0,
        10_080,
    );
    if site == Site::P2p {
        let Requirements {
            account_age_minutes,
            member_minutes: _,
            backup_phrase,
            sso,
            totp,
            pow_work,
            approval: _,
        } = *r;
        for (path, asked) in [
            ("requirements.account_age_minutes", account_age_minutes != 0),
            ("requirements.backup_phrase", backup_phrase),
            ("requirements.sso", sso),
            ("requirements.totp", totp),
            ("requirements.pow_work", pow_work != 0),
        ] {
            if asked {
                check.add(path, Reason::NotAllowed);
            }
        }
    }
    check.text("rules.intro", &c.rules.intro, 0, 1000);
    check.count("rules.items", c.rules.items.len(), 0, caps.rules);
    check.ids("rules.items", c.rules.items.iter().map(|r| r.id.as_str()));
    for (i, rule) in c.rules.items.iter().enumerate() {
        check.text(&format!("rules.items.{i}.text"), &rule.text, 1, 300);
    }
    check.count("questions", c.questions.len(), 0, caps.questions);
    check.ids("questions", c.questions.iter().map(|q| q.id.as_str()));
    for (i, q) in c.questions.iter().enumerate() {
        let at = format!("questions.{i}");
        check.text(&format!("{at}.title"), &q.title, 1, 100);
        check.text(&format!("{at}.help"), &q.help, 0, 200);
        check.count(&format!("{at}.options"), q.options.len(), 1, caps.choices);
        check.ids(
            &format!("{at}.options"),
            q.options.iter().map(|o| o.id.as_str()),
        );
        for (j, o) in q.options.iter().enumerate() {
            let at = format!("{at}.options.{j}");
            check.text(&format!("{at}.label"), &o.label, 1, 50);
            emoji(&mut check, &format!("{at}.emoji"), &o.emoji);
            check.text(&format!("{at}.description"), &o.description, 0, 100);
            check.count(
                &format!("{at}.roles"),
                config.questions[i].options[j].roles.len(),
                0,
                5,
            );
            check.count(
                &format!("{at}.channels"),
                config.questions[i].options[j].channels.len(),
                0,
                10,
            );
            refs.channels(&mut check, &format!("{at}.channels"), &o.channels);
            for (k, role) in o.roles.iter().enumerate() {
                let path = format!("{at}.roles.{k}");
                let Some(bits) = refs.role(&mut check, &path, role) else {
                    continue;
                };
                let owner = server.map_or(0, |s| s.owner_bits);
                if let Some(refusal) = grantable(&c, role, bits, owner) {
                    check.add(
                        &path,
                        match refusal {
                            grants::Refusal::GivesPermissions => Reason::GivesPermissions,
                            grants::Refusal::OwnerCantGrant => Reason::OwnerCantGrant,
                        },
                    );
                }
            }
        }
    }
    check.count("application", c.application.len(), 0, 5);
    if !c.application.is_empty() && !r.approval {
        check.add("application", Reason::NotAllowed);
    }
    check.ids("application", c.application.iter().map(|p| p.id.as_str()));
    for (i, p) in c.application.iter().enumerate() {
        check.text(&format!("application.{i}.text"), &p.text, 1, 200);
        check.range(&format!("application.{i}.max"), u64::from(p.max), 1, 1000);
    }
    check.count("default_channels", c.default_channels.len(), 0, 50);
    refs.channels(&mut check, "default_channels", &c.default_channels);
    if let Some(id) = &c.land_channel {
        refs.channel(&mut check, "land_channel", id);
    }
    let w = &c.welcome;
    check.text("welcome.description", &w.description, 0, 300);
    check.text("welcome.message", &w.message, 0, 2000);
    check.count("welcome.recommended", w.recommended.len(), 0, 5);
    for (i, rec) in w.recommended.iter().enumerate() {
        let at = format!("welcome.recommended.{i}");
        refs.channel(&mut check, &format!("{at}.channel"), &rec.channel);
        emoji(&mut check, &format!("{at}.emoji"), &rec.emoji);
        check.text(&format!("{at}.text"), &rec.text, 0, 100);
    }
    check.count("welcome.todos", w.todos.len(), 0, 5);
    check.ids("welcome.todos", w.todos.iter().map(|t| t.id.as_str()));
    for (i, todo) in w.todos.iter().enumerate() {
        let at = format!("welcome.todos.{i}");
        check.text(&format!("{at}.text"), &todo.text, 0, 100);
        let needs_channel = matches!(todo.kind, TodoKind::ReadChannel | TodoKind::PostIn);
        match &todo.channel {
            None if needs_channel => check.add(&format!("{at}.channel"), Reason::Missing),
            None => {}
            Some(id) => refs.channel(&mut check, &format!("{at}.channel"), id),
        }
    }
    for (i, role) in c.may_give.iter().enumerate() {
        refs.role(&mut check, &format!("may_give.{i}"), role);
    }
    match (&c.member_role, site) {
        (Some(_), Site::Hosted) => check.add("member_role", Reason::NotAllowed),
        (Some(role), Site::P2p) => {
            refs.role(&mut check, "member_role", role);
        }
        (None, _) => {}
    }
    check.done()
}

/// The free text of a config with the path of each, for a filter the place applies to its
/// own words.
pub fn texts(c: &Onboarding) -> Vec<(String, &str)> {
    let mut out = vec![("rules.intro".to_string(), c.rules.intro.as_str())];
    for (i, r) in c.rules.items.iter().enumerate() {
        out.push((format!("rules.items.{i}.text"), &r.text));
    }
    for (i, q) in c.questions.iter().enumerate() {
        out.push((format!("questions.{i}.title"), &q.title));
        out.push((format!("questions.{i}.help"), &q.help));
        for (j, o) in q.options.iter().enumerate() {
            out.push((format!("questions.{i}.options.{j}.label"), &o.label));
            out.push((
                format!("questions.{i}.options.{j}.description"),
                &o.description,
            ));
        }
    }
    for (i, p) in c.application.iter().enumerate() {
        out.push((format!("application.{i}.text"), &p.text));
    }
    out.push(("welcome.description".to_string(), &c.welcome.description));
    out.push(("welcome.message".to_string(), &c.welcome.message));
    for (i, r) in c.welcome.recommended.iter().enumerate() {
        out.push((format!("welcome.recommended.{i}.text"), &r.text));
    }
    for (i, t) in c.welcome.todos.iter().enumerate() {
        out.push((format!("welcome.todos.{i}.text"), &t.text));
    }
    out.retain(|(_, text)| !text.is_empty());
    out
}

/// The parts a P2P server keeps its config in, one signed doc each.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    /// Whether onboarding is on, how pending members see the server, what they must do, and the
    /// application.
    Requirements,
    Rules,
    /// The questions and the roles marked as given with their permissions.
    Questions,
    /// The welcome screen, the default channels and the landing channel.
    Welcome,
}

impl Part {
    pub const ALL: [Part; 4] = [
        Part::Requirements,
        Part::Rules,
        Part::Questions,
        Part::Welcome,
    ];
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Admission {
    enabled: bool,
    pending_view: PendingView,
    waiting_room: Vec<Id>,
    waiting_talk: bool,
    account_age_minutes: u32,
    member_minutes: u32,
    backup_phrase: bool,
    sso: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    totp: bool,
    pow_work: u64,
    approval: bool,
    application: Vec<Prompt>,
    #[serde(skip_serializing_if = "Option::is_none")]
    member_role: Option<Id>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Asked {
    items: Vec<Question>,
    may_give: Vec<Id>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Landing {
    description: String,
    message: String,
    recommended: Vec<Recommended>,
    todos: Vec<Todo>,
    default_channels: Vec<Id>,
    land_channel: Option<Id>,
}

fn body<T: Serialize>(value: T) -> serde_json::Value {
    serde_json::to_value(value).unwrap_or(serde_json::Value::Null)
}

/// The body of `part` of a config, as a P2P doc carries it.
pub fn part_body(c: &Onboarding, part: Part) -> serde_json::Value {
    let c = c.clone();
    match part {
        Part::Requirements => body(Admission {
            enabled: c.enabled,
            pending_view: c.pending_view,
            waiting_room: c.waiting_room,
            waiting_talk: c.waiting_talk,
            account_age_minutes: c.requirements.account_age_minutes,
            member_minutes: c.requirements.member_minutes,
            backup_phrase: c.requirements.backup_phrase,
            sso: c.requirements.sso,
            totp: c.requirements.totp,
            pow_work: c.requirements.pow_work,
            approval: c.requirements.approval,
            application: c.application,
            member_role: c.member_role,
        }),
        Part::Rules => body(c.rules),
        Part::Questions => body(Asked {
            items: c.questions,
            may_give: c.may_give,
        }),
        Part::Welcome => body(Landing {
            description: c.welcome.description,
            message: c.welcome.message,
            recommended: c.welcome.recommended,
            todos: c.welcome.todos,
            default_channels: c.default_channels,
            land_channel: c.land_channel,
        }),
    }
}

fn parsed<T: serde::de::DeserializeOwned>(body: &serde_json::Value) -> Result<T, Vec<Problem>> {
    let unread = || {
        vec![Problem {
            path: String::new(),
            reason: Reason::Missing,
        }]
    };
    match body.is_object() {
        true => serde_json::from_value(body.clone()).map_err(|_| unread()),
        false => Err(unread()),
    }
}

/// `part` of a P2P doc read on its own: a config that holds only that part, normalized, or what
/// is wrong with it. Unknown fields are ignored; a known field that can't be read refuses the
/// part. Ids aren't looked up here: a channel or role the server lacks drops out where the
/// config is used.
pub fn read_part(part: Part, body: &serde_json::Value) -> Result<Onboarding, Vec<Problem>> {
    let mut c = Onboarding::default();
    match part {
        Part::Requirements => {
            let a: Admission = parsed(body)?;
            c.enabled = a.enabled;
            c.pending_view = a.pending_view;
            c.waiting_room = a.waiting_room;
            c.waiting_talk = a.waiting_talk;
            c.requirements = Requirements {
                account_age_minutes: a.account_age_minutes,
                member_minutes: a.member_minutes,
                backup_phrase: a.backup_phrase,
                sso: a.sso,
                totp: a.totp,
                pow_work: a.pow_work,
                approval: a.approval,
            };
            c.application = a.application;
            c.member_role = a.member_role;
        }
        Part::Rules => c.rules = parsed(body)?,
        Part::Questions => {
            let q: Asked = parsed(body)?;
            c.questions = q.items;
            c.may_give = q.may_give;
        }
        Part::Welcome => {
            let w: Landing = parsed(body)?;
            c.welcome = Welcome {
                description: w.description,
                message: w.message,
                recommended: w.recommended,
                todos: w.todos,
            };
            c.default_channels = w.default_channels;
            c.land_channel = w.land_channel;
        }
    }
    match check(&c, None, Site::P2p) {
        problems if problems.is_empty() => Ok(normalized(&c)),
        problems => Err(problems),
    }
}

/// One config from the parts a P2P server holds, each as `read_part` gave it. A part it lacks
/// keeps the defaults.
pub fn assemble<'a>(parts: impl IntoIterator<Item = (Part, &'a Onboarding)>) -> Onboarding {
    let mut c = Onboarding::default();
    for (part, from) in parts {
        let from = from.clone();
        match part {
            Part::Requirements => {
                c.enabled = from.enabled;
                c.pending_view = from.pending_view;
                c.waiting_room = from.waiting_room;
                c.waiting_talk = from.waiting_talk;
                c.requirements = from.requirements;
                c.application = from.application;
                c.member_role = from.member_role;
            }
            Part::Rules => c.rules = from.rules,
            Part::Questions => {
                c.questions = from.questions;
                c.may_give = from.may_give;
            }
            Part::Welcome => {
                c.welcome = from.welcome;
                c.default_channels = from.default_channels;
                c.land_channel = from.land_channel;
            }
        }
    }
    c
}

/// Whether onboarding may give `role` now, with the role's current bits.
pub fn grantable(
    c: &Onboarding,
    role: &Id,
    role_bits: Mask,
    owner_bits: Mask,
) -> Option<grants::Refusal> {
    self_service(role_bits, c.may_give.contains(role), owner_bits)
}

/// Whether the normalized rule list changed, which bumps `rules.version`.
pub fn rules_changed(before: &Rules, after: &Rules) -> bool {
    let list = |r: &Rules| -> Vec<(String, String)> {
        r.items
            .iter()
            .map(|i| (i.id.clone(), trimmed(&i.text)))
            .collect()
    };
    list(before) != list(after)
}

/// The work a server asks for, inside the instance's range. 0 stays off.
pub fn clamp_pow(work: u64, general: u64, max: u64) -> u64 {
    match work {
        0 => 0,
        work => work.max(general).min(max),
    }
}

/// Whether a re-prompt may put this member under a rules lock: never staff.
pub fn may_lock(is_admin: bool, rank_bits: Mask) -> bool {
    !is_admin && rank_bits & (MANAGE_ADMINS | KICK | DELETE_SERVER) == 0
}

/// Who put a member on hold.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HoldKind {
    Moderator,
    Automation,
    ApprovalWindow,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Hold {
    pub kind: HoldKind,
    pub by: Option<String>,
    pub at: i64,
}

fn no_cap() -> u64 {
    u64::MAX
}

/// What is known about a member when their state is computed.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Facts {
    pub now: i64,
    pub gate: Gate,
    pub account_created_at: i64,
    pub joined_at: i64,
    pub has_phrase: bool,
    pub has_sso: bool,
    #[serde(default)]
    pub has_totp: bool,
    pub pow_at: Option<i64>,
    /// Whether the instance's proof of work is on.
    pub pow_enabled: bool,
    /// Whether the instance exempts this caller.
    pub pow_exempt: bool,
    /// The current general challenge cost.
    #[serde(default)]
    pub pow_work_min: u64,
    /// The instance's `pow_work_max`.
    #[serde(default = "no_cap")]
    pub pow_work_max: u64,
    pub rules_version: Option<u32>,
    pub answered: Vec<String>,
    pub application_filled: Vec<String>,
    pub approved: bool,
    /// The approval-window latch.
    pub approval_required: bool,
    pub managed: bool,
    pub grandfathered: bool,
    pub hold: Option<Hold>,
}

/// One thing a member still has to do before they are let in.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Missing {
    Held {
        hold: HoldKind,
        by: Option<String>,
        at: i64,
    },
    AccountAge {
        ready_at: i64,
    },
    MemberTime {
        ready_at: i64,
    },
    BackupPhrase,
    Sso,
    Totp,
    Pow {
        work: u64,
    },
    Rules {
        version: u32,
    },
    Questions {
        ids: Vec<String>,
    },
    Application {
        ids: Vec<String>,
    },
    Approval,
}

fn rules_behind(c: &Onboarding, f: &Facts) -> bool {
    !c.rules.items.is_empty() && f.rules_version.is_none_or(|v| v < c.rules.version)
}

/// What the member still has to do, in the order it is shown. Empty means admitted.
pub fn missing(c: &Onboarding, f: &Facts) -> Vec<Missing> {
    let rules = || Missing::Rules {
        version: c.rules.version,
    };
    match f.gate {
        Gate::Held => {
            return vec![match &f.hold {
                Some(h) => Missing::Held {
                    hold: h.kind,
                    by: h.by.clone(),
                    at: h.at,
                },
                None => Missing::Held {
                    hold: HoldKind::Moderator,
                    by: None,
                    at: 0,
                },
            }];
        }
        Gate::RulesLock => {
            return match rules_behind(c, f) {
                true => vec![rules()],
                false => vec![],
            };
        }
        Gate::In | Gate::Pending => {}
    }
    if !c.enabled || f.managed || f.grandfathered {
        return vec![];
    }
    let r = &c.requirements;
    let mut out = Vec::new();
    let age = f.account_created_at + i64::from(r.account_age_minutes) * 60;
    if r.account_age_minutes > 0 && f.now < age {
        out.push(Missing::AccountAge { ready_at: age });
    }
    let member = f.joined_at + i64::from(r.member_minutes) * 60;
    if r.member_minutes > 0 && f.now < member {
        out.push(Missing::MemberTime { ready_at: member });
    }
    if r.backup_phrase && !f.has_phrase {
        out.push(Missing::BackupPhrase);
    }
    if r.sso && !f.has_sso {
        out.push(Missing::Sso);
    }
    if r.totp && !f.has_totp {
        out.push(Missing::Totp);
    }
    if r.pow_work > 0 && f.pow_enabled && !f.pow_exempt && f.pow_at.is_none() {
        out.push(Missing::Pow {
            work: r.pow_work.max(f.pow_work_min).min(f.pow_work_max),
        });
    }
    if rules_behind(c, f) {
        out.push(rules());
    }
    let questions: Vec<String> = c
        .questions
        .iter()
        .filter(|q| q.required && q.when == When::Before && !f.answered.contains(&q.id))
        .map(|q| q.id.clone())
        .collect();
    if !questions.is_empty() {
        out.push(Missing::Questions { ids: questions });
    }
    if r.approval || f.approval_required {
        let application: Vec<String> = c
            .application
            .iter()
            .filter(|p| p.required && !f.application_filled.contains(&p.id))
            .map(|p| p.id.clone())
            .collect();
        if !application.is_empty() {
            out.push(Missing::Application { ids: application });
        }
        if !f.approved {
            out.push(Missing::Approval);
        }
    }
    out
}

/// The rules version a member is asked to agree to, by banner, while they are behind it: every
/// member of a server with onboarding on and rules, members who were there before it included.
pub fn rules_due(c: &Onboarding, f: &Facts) -> Option<u32> {
    (c.enabled && rules_behind(c, f)).then_some(c.rules.version)
}

/// What "Check now", the sweep or any recompute may do: admit a pending member and release a
/// rules lock. It never touches a hold.
pub fn recompute(c: &Onboarding, f: &Facts) -> Gate {
    match f.gate {
        Gate::Held => Gate::Held,
        Gate::In => Gate::In,
        gate => match missing(c, f).is_empty() {
            true => Gate::In,
            false => gate,
        },
    }
}

/// A moderator's Let in: it clears a hold and satisfies approval. With `anyway` it overrides
/// every other requirement too.
pub fn let_in(c: &Onboarding, f: &Facts, anyway: bool) -> Gate {
    if anyway {
        return Gate::In;
    }
    let after = Facts {
        gate: match f.gate {
            Gate::Held => Gate::Pending,
            gate => gate,
        },
        hold: None,
        approved: true,
        ..f.clone()
    };
    match (missing(c, &after).is_empty(), after.gate) {
        (true, _) => Gate::In,
        (false, Gate::RulesLock) => Gate::RulesLock,
        (false, _) => Gate::Pending,
    }
}

/// The approval-window latch: joining while the window is open sets `approval_required` for
/// good.
pub fn latched(joined_at: i64, window_until: Option<i64>) -> bool {
    window_until.is_some_and(|until| joined_at < until)
}

/// The gate as the access gate reads it: with `server_onboarding` off, pending and rules locks
/// read as in and holds still apply. The stored value never changes with the switch.
pub fn effective_gate(stored: Gate, switch_on: bool) -> Gate {
    match (switch_on, stored) {
        (true, gate) => gate,
        (false, Gate::Held) => Gate::Held,
        (false, _) => Gate::In,
    }
}

/// A member's picks: the choice ids per question id.
pub type Answers = BTreeMap<String, Vec<String>>;

/// A member's application: the text per prompt id.
pub type Application = BTreeMap<String, String>;

/// `answers` as `c` takes them: each question and choice exists, a question with one choice has
/// at most one pick, and picks keep the order of the choices without repeats. A question with no
/// pick is left out.
pub fn check_answers(c: &Onboarding, answers: &Answers) -> Result<Answers, Vec<Problem>> {
    let mut check = Check::default();
    let mut out = Answers::new();
    for (id, picks) in answers {
        let Some(q) = c.questions.iter().find(|q| &q.id == id) else {
            check.add(&format!("answers.{id}"), Reason::BadId);
            continue;
        };
        for pick in picks
            .iter()
            .filter(|p| !q.options.iter().any(|o| &&o.id == p))
        {
            check.add(&format!("answers.{id}.{pick}"), Reason::BadId);
        }
        let kept: Vec<String> = q
            .options
            .iter()
            .filter(|o| picks.contains(&o.id))
            .map(|o| o.id.clone())
            .collect();
        if q.kind == Pick::Single && kept.len() > 1 {
            check.add(&format!("answers.{id}"), Reason::TooMany);
        }
        if !kept.is_empty() {
            out.insert(id.clone(), kept);
        }
    }
    match check.done() {
        problems if problems.is_empty() => Ok(out),
        problems => Err(problems),
    }
}

/// `application` as `c` takes it: each prompt exists and each answer, trimmed, fits the prompt.
/// An empty answer is left out.
pub fn check_application(
    c: &Onboarding,
    application: &Application,
) -> Result<Application, Vec<Problem>> {
    let mut check = Check::default();
    let mut out = Application::new();
    for (id, text) in application {
        let Some(p) = c.application.iter().find(|p| &p.id == id) else {
            check.add(&format!("application.{id}"), Reason::BadId);
            continue;
        };
        let text = trimmed(text);
        check.text(&format!("application.{id}"), &text, 0, usize::from(p.max));
        if !text.is_empty() {
            out.insert(id.clone(), text);
        }
    }
    match check.done() {
        problems if problems.is_empty() => Ok(out),
        problems => Err(problems),
    }
}

/// The questions `answers` answers, for `Facts::answered`.
pub fn answered(answers: &Answers) -> Vec<String> {
    answers.keys().cloned().collect()
}

/// The roles the picks give, in the order of the config, each once.
pub fn answer_roles(c: &Onboarding, answers: &Answers) -> Vec<Id> {
    let mut out: Vec<Id> = Vec::new();
    for q in &c.questions {
        let Some(picks) = answers.get(&q.id) else {
            continue;
        };
        for o in q.options.iter().filter(|o| picks.contains(&o.id)) {
            for role in &o.roles {
                if !out.contains(role) {
                    out.push(role.clone());
                }
            }
        }
    }
    out
}

/// How the roles onboarding gave change with new answers: the roles to give (a pick gives them
/// now and onboarding did not give them before) and the roles to take back (onboarding gave
/// them and no pick gives them now). `before` holds only what onboarding gave, so a role given
/// any other way is never taken back.
pub fn role_change(c: &Onboarding, answers: &Answers, before: &[Id]) -> (Vec<Id>, Vec<Id>) {
    let now = answer_roles(c, answers);
    let give = now
        .iter()
        .filter(|r| !before.contains(r))
        .cloned()
        .collect();
    let take = before
        .iter()
        .filter(|r| !now.contains(r))
        .cloned()
        .collect();
    (give, take)
}

/// The earliest time a sweep could admit, when only timers are left.
pub fn sweep_at(missing: &[Missing]) -> Option<i64> {
    missing
        .iter()
        .map(|m| match m {
            Missing::AccountAge { ready_at } | Missing::MemberTime { ready_at } => Some(*ready_at),
            _ => None,
        })
        .collect::<Option<Vec<i64>>>()?
        .into_iter()
        .max()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grants::{DELETE_SERVER, KICK, MANAGE_ADMINS, MENTION_EVERYONE};

    fn cfg(requirements: Requirements) -> Onboarding {
        Onboarding {
            enabled: true,
            requirements,
            ..Onboarding::default()
        }
    }

    fn facts() -> Facts {
        Facts {
            now: 1_000_000,
            gate: Gate::Pending,
            account_created_at: 0,
            joined_at: 1_000_000,
            has_phrase: false,
            has_sso: false,
            has_totp: false,
            pow_at: None,
            pow_enabled: true,
            pow_exempt: false,
            pow_work_min: 0,
            pow_work_max: u64::MAX,
            rules_version: None,
            answered: vec![],
            application_filled: vec![],
            approved: false,
            approval_required: false,
            managed: false,
            grandfathered: false,
            hold: None,
        }
    }

    fn rules() -> Rules {
        Rules {
            version: 3,
            intro: String::new(),
            items: vec![Rule {
                id: "a".into(),
                text: "Be kind".into(),
            }],
        }
    }

    fn question(id: &str, required: bool, when: When) -> Question {
        Question {
            id: id.into(),
            title: "What brings you here?".into(),
            help: String::new(),
            kind: Pick::Single,
            required,
            when,
            options: vec![Choice {
                id: "c1".into(),
                label: "Gaming".into(),
                emoji: None,
                description: String::new(),
                roles: vec![],
                channels: vec![],
            }],
        }
    }

    fn prompt(id: &str, required: bool) -> Prompt {
        Prompt {
            id: id.into(),
            text: "Tell us about you".into(),
            required,
            max: 500,
        }
    }

    fn everything() -> Onboarding {
        Onboarding {
            rules: rules(),
            application: vec![prompt("a1", true)],
            ..cfg(Requirements {
                backup_phrase: true,
                sso: true,
                pow_work: 1 << 20,
                approval: true,
                ..Requirements::default()
            })
        }
    }

    fn moderator_hold() -> Hold {
        Hold {
            kind: HoldKind::Moderator,
            by: Some("carol".into()),
            at: 5,
        }
    }

    #[test]
    fn nothing_configured_or_switched_off_admits() {
        assert_eq!(missing(&cfg(Requirements::default()), &facts()), []);
        let off = Onboarding {
            enabled: false,
            ..cfg(Requirements {
                backup_phrase: true,
                ..Requirements::default()
            })
        };
        assert_eq!(missing(&off, &facts()), []);
    }

    #[test]
    fn time_requirements_carry_ready_times_and_resolve_by_themselves() {
        let c = cfg(Requirements {
            account_age_minutes: 60 * 24,
            member_minutes: 10,
            ..Requirements::default()
        });
        let f = Facts {
            account_created_at: 1_000_000 - 3600,
            ..facts()
        };
        let out = missing(&c, &f);
        assert_eq!(
            out,
            [
                Missing::AccountAge {
                    ready_at: 1_000_000 - 3600 + 86_400
                },
                Missing::MemberTime {
                    ready_at: 1_000_600
                },
            ]
        );
        assert_eq!(sweep_at(&out), Some(1_000_000 - 3600 + 86_400));
        let later = Facts {
            now: 1_000_000 - 3600 + 86_400,
            ..f
        };
        assert_eq!(missing(&c, &later), []);
    }

    #[test]
    fn each_check_alone() {
        let phrase = cfg(Requirements {
            backup_phrase: true,
            ..Requirements::default()
        });
        assert_eq!(missing(&phrase, &facts()), [Missing::BackupPhrase]);
        let sso = cfg(Requirements {
            sso: true,
            ..Requirements::default()
        });
        assert_eq!(missing(&sso, &facts()), [Missing::Sso]);
        assert_eq!(
            missing(
                &sso,
                &Facts {
                    has_sso: true,
                    ..facts()
                }
            ),
            []
        );
        let totp = cfg(Requirements {
            totp: true,
            ..Requirements::default()
        });
        assert_eq!(missing(&totp, &facts()), [Missing::Totp]);
        assert_eq!(
            missing(
                &totp,
                &Facts {
                    has_totp: true,
                    ..facts()
                }
            ),
            []
        );
        let pow = cfg(Requirements {
            pow_work: 1 << 20,
            ..Requirements::default()
        });
        assert_eq!(missing(&pow, &facts()), [Missing::Pow { work: 1 << 20 }]);
        assert_eq!(
            missing(
                &pow,
                &Facts {
                    pow_at: Some(5),
                    ..facts()
                }
            ),
            []
        );
    }

    #[test]
    fn pow_is_waived_while_it_is_off_and_passes_for_exempt_callers() {
        let pow = cfg(Requirements {
            pow_work: 1 << 20,
            ..Requirements::default()
        });
        assert_eq!(
            missing(
                &pow,
                &Facts {
                    pow_enabled: false,
                    ..facts()
                }
            ),
            []
        );
        assert_eq!(
            missing(
                &pow,
                &Facts {
                    pow_exempt: true,
                    ..facts()
                }
            ),
            []
        );
    }

    #[test]
    fn pow_work_is_clamped_to_the_instances_maximum_at_every_check() {
        let pow = cfg(Requirements {
            pow_work: 1 << 20,
            ..Requirements::default()
        });
        let lowered = Facts {
            pow_work_max: 1 << 16,
            ..facts()
        };
        assert_eq!(missing(&pow, &lowered), [Missing::Pow { work: 1 << 16 }]);
        assert_eq!(clamp_pow(1 << 20, 1 << 10, 1 << 16), 1 << 16);
        assert_eq!(clamp_pow(5, 1 << 10, 1 << 16), 1 << 10);
        assert_eq!(clamp_pow(0, 1 << 10, 1 << 16), 0);
        assert_eq!(clamp_pow(1 << 12, 1 << 10, 1 << 16), 1 << 12);
        assert_eq!(clamp_pow(1 << 12, 1 << 14, 1 << 13), 1 << 13);
    }

    #[test]
    fn rules_need_the_current_version() {
        let c = Onboarding {
            rules: rules(),
            ..cfg(Requirements::default())
        };
        let behind = Facts {
            rules_version: Some(2),
            ..facts()
        };
        assert_eq!(missing(&c, &behind), [Missing::Rules { version: 3 }]);
        assert_eq!(missing(&c, &facts()), [Missing::Rules { version: 3 }]);
        let current = Facts {
            rules_version: Some(3),
            ..facts()
        };
        assert_eq!(missing(&c, &current), []);
    }

    #[test]
    fn only_required_before_questions_hold_admission() {
        let c = Onboarding {
            questions: vec![
                question("q1", true, When::Before),
                question("q2", true, When::After),
                question("q3", false, When::Before),
            ],
            ..cfg(Requirements::default())
        };
        assert_eq!(
            missing(&c, &facts()),
            [Missing::Questions {
                ids: vec!["q1".into()]
            }]
        );
        let answered = Facts {
            answered: vec!["q1".into()],
            ..facts()
        };
        assert_eq!(missing(&c, &answered), []);
    }

    #[test]
    fn approval_with_its_application() {
        let c = Onboarding {
            application: vec![prompt("a1", true), prompt("a2", false)],
            ..cfg(Requirements {
                approval: true,
                ..Requirements::default()
            })
        };
        let out = missing(&c, &facts());
        assert_eq!(
            out,
            [
                Missing::Application {
                    ids: vec!["a1".into()]
                },
                Missing::Approval
            ]
        );
        assert_eq!(sweep_at(&out), None);
        assert_eq!(sweep_at(&[]), None);
        let done = Facts {
            application_filled: vec!["a1".into()],
            approved: true,
            ..facts()
        };
        assert_eq!(missing(&c, &done), []);
    }

    #[test]
    fn managed_memberships_and_grandfathered_members_skip_everything() {
        let managed = Facts {
            managed: true,
            ..facts()
        };
        assert_eq!(missing(&everything(), &managed), []);
        let grandfathered = Facts {
            grandfathered: true,
            ..facts()
        };
        assert_eq!(missing(&everything(), &grandfathered), []);
    }

    #[test]
    fn everything_at_once_comes_in_the_order_it_is_shown() {
        let c = Onboarding {
            questions: vec![question("q1", true, When::Before)],
            ..everything()
        };
        let c = Onboarding {
            requirements: Requirements {
                account_age_minutes: 10,
                member_minutes: 5,
                ..c.requirements
            },
            ..c
        };
        let f = Facts {
            account_created_at: 1_000_000,
            ..facts()
        };
        let kinds: Vec<String> = missing(&c, &f)
            .iter()
            .map(|m| {
                serde_json::to_value(m).expect("json")["kind"]
                    .as_str()
                    .expect("kind")
                    .to_string()
            })
            .collect();
        assert_eq!(
            kinds,
            [
                "account_age",
                "member_time",
                "backup_phrase",
                "sso",
                "pow",
                "rules",
                "questions",
                "application",
                "approval"
            ]
        );
    }

    #[test]
    fn a_held_member_who_meets_every_requirement_is_not_let_back_in() {
        let f = Facts {
            gate: Gate::Held,
            hold: Some(moderator_hold()),
            grandfathered: true,
            ..facts()
        };
        assert_eq!(
            missing(&everything(), &f),
            [Missing::Held {
                hold: HoldKind::Moderator,
                by: Some("carol".into()),
                at: 5
            }]
        );
        assert_eq!(recompute(&everything(), &f), Gate::Held);
        let plain = Facts {
            gate: Gate::Held,
            hold: Some(moderator_hold()),
            ..facts()
        };
        assert_eq!(recompute(&cfg(Requirements::default()), &plain), Gate::Held);
        let unrecorded = Facts {
            gate: Gate::Held,
            ..facts()
        };
        assert_eq!(
            missing(&cfg(Requirements::default()), &unrecorded),
            [Missing::Held {
                hold: HoldKind::Moderator,
                by: None,
                at: 0
            }]
        );
    }

    #[test]
    fn a_hold_works_on_a_server_with_onboarding_off() {
        let off = Onboarding::default();
        assert!(!off.enabled);
        let f = Facts {
            gate: Gate::Held,
            hold: Some(Hold {
                kind: HoldKind::Automation,
                by: None,
                at: 1,
            }),
            ..facts()
        };
        assert_eq!(
            missing(&off, &f),
            [Missing::Held {
                hold: HoldKind::Automation,
                by: None,
                at: 1
            }]
        );
        assert_eq!(recompute(&off, &f), Gate::Held);
    }

    #[test]
    fn let_in_clears_the_hold_and_satisfies_approval() {
        let c = cfg(Requirements {
            approval: true,
            backup_phrase: true,
            ..Requirements::default()
        });
        let held = Facts {
            gate: Gate::Held,
            hold: Some(moderator_hold()),
            ..facts()
        };
        assert_eq!(let_in(&c, &held, false), Gate::Pending);
        let with_phrase = Facts {
            has_phrase: true,
            ..held.clone()
        };
        assert_eq!(let_in(&c, &with_phrase, false), Gate::In);
        assert_eq!(let_in(&c, &held, true), Gate::In);
        let locked = Facts {
            gate: Gate::RulesLock,
            rules_version: Some(2),
            ..facts()
        };
        assert_eq!(let_in(&everything(), &locked, false), Gate::RulesLock);
    }

    #[test]
    fn the_approval_window_latch_outlives_the_window() {
        assert!(latched(100, Some(200)));
        assert!(!latched(300, Some(200)));
        assert!(!latched(100, None));
        let f = Facts {
            approval_required: true,
            now: 10_000_000,
            ..facts()
        };
        let plain = cfg(Requirements::default());
        assert_eq!(missing(&plain, &f), [Missing::Approval]);
        assert_eq!(recompute(&plain, &f), Gate::Pending);
    }

    #[test]
    fn the_switch_off_reads_pending_and_rules_locks_as_in_and_keeps_holds() {
        assert_eq!(effective_gate(Gate::Pending, false), Gate::In);
        assert_eq!(effective_gate(Gate::RulesLock, false), Gate::In);
        assert_eq!(effective_gate(Gate::Held, false), Gate::Held);
        assert_eq!(effective_gate(Gate::Pending, true), Gate::Pending);
        assert_eq!(effective_gate(Gate::In, true), Gate::In);
    }

    #[test]
    fn a_rules_lock_asks_only_for_the_rules() {
        let locked = Facts {
            gate: Gate::RulesLock,
            grandfathered: true,
            rules_version: Some(2),
            ..facts()
        };
        assert_eq!(
            missing(&everything(), &locked),
            [Missing::Rules { version: 3 }]
        );
        let agreed = Facts {
            rules_version: Some(3),
            ..locked
        };
        assert_eq!(missing(&everything(), &agreed), []);
        assert_eq!(recompute(&everything(), &agreed), Gate::In);
    }

    #[test]
    fn recompute_never_moves_a_member_who_is_in() {
        let f = Facts {
            gate: Gate::In,
            ..facts()
        };
        assert_eq!(recompute(&everything(), &f), Gate::In);
        assert_eq!(recompute(&everything(), &facts()), Gate::Pending);
    }

    #[test]
    fn staff_are_never_put_under_a_rules_lock() {
        assert!(may_lock(false, 0));
        assert!(may_lock(false, MENTION_EVERYONE));
        assert!(!may_lock(true, 0));
        for bit in [MANAGE_ADMINS, KICK, DELETE_SERVER] {
            assert!(!may_lock(false, bit));
        }
    }

    #[test]
    fn gates_and_missing_have_the_stored_shapes() {
        assert_eq!(serde_json::to_string(&Gate::RulesLock).expect("json"), "3");
        assert_eq!(serde_json::from_str::<Gate>("2").expect("gate"), Gate::Held);
        assert!(serde_json::from_str::<Gate>("4").is_err());
        assert_eq!(
            serde_json::to_string(&Missing::Held {
                hold: HoldKind::ApprovalWindow,
                by: None,
                at: 9
            })
            .expect("json"),
            r#"{"kind":"held","hold":"approval_window","by":null,"at":9}"#
        );
        let empty: Onboarding = serde_json::from_str("{}").expect("config");
        assert_eq!(empty, Onboarding::default());
        assert_eq!(empty.pending_view, PendingView::ReadOnly);
    }

    fn server() -> Server {
        Server {
            text_channels: (1..=60).map(Id::Num).collect(),
            roles: [
                (10, 0),
                (11, MENTION_EVERYONE),
                (12, KICK),
                (13, MANAGE_ADMINS),
            ]
            .into_iter()
            .map(|(id, bits)| (Id::Num(id), bits))
            .collect(),
            owner_bits: 4095 & !DELETE_SERVER,
            views: (1..=60).map(Id::Num).collect(),
        }
    }

    /// The saver can't view text channel 40, and views 70, a voice channel.
    fn hidden() -> Server {
        Server {
            views: (1..=60)
                .filter(|id| *id != 40)
                .chain([70])
                .map(Id::Num)
                .collect(),
            ..server()
        }
    }

    fn full() -> Onboarding {
        let mut q = question("q1", true, When::Before);
        q.options[0].roles = vec![Id::Num(10), Id::Num(11)];
        q.options[0].channels = vec![Id::Num(2), Id::Num(3)];
        Onboarding {
            enabled: true,
            pending_view: PendingView::WaitingRoom,
            waiting_room: vec![Id::Num(1)],
            waiting_talk: true,
            requirements: Requirements {
                account_age_minutes: 525_600,
                member_minutes: 10_080,
                backup_phrase: true,
                totp: false,
                sso: true,
                pow_work: 1 << 20,
                approval: true,
            },
            rules: rules(),
            questions: vec![q],
            application: vec![prompt("a1", true)],
            default_channels: vec![Id::Num(2), Id::Num(3)],
            land_channel: Some(Id::Num(2)),
            welcome: Welcome {
                description: "A place for pixel art.".into(),
                message: "Hello".into(),
                recommended: vec![Recommended {
                    channel: Id::Num(2),
                    emoji: None,
                    text: "Read the rules first".into(),
                }],
                todos: vec![
                    Todo {
                        id: "t1".into(),
                        kind: TodoKind::ReadChannel,
                        channel: Some(Id::Num(2)),
                        text: "Read the rules".into(),
                    },
                    Todo {
                        id: "t2".into(),
                        kind: TodoKind::Custom,
                        channel: None,
                        text: "Say hi".into(),
                    },
                ],
            },
            may_give: vec![],
            member_role: None,
        }
    }

    fn problems(c: &Onboarding) -> Vec<String> {
        validate(c, &server()).into_iter().map(|p| p.path).collect()
    }

    #[test]
    fn a_full_config_at_every_limit_is_valid() {
        let mut c = full();
        assert_eq!(validate(&c, &server()), []);
        c.waiting_room = (1..=5).map(Id::Num).collect();
        c.rules.intro = "i".repeat(1000);
        c.rules.items = (0..20)
            .map(|i| Rule {
                id: format!("r{i}"),
                text: "t".repeat(300),
            })
            .collect();
        c.rules.items[0].id = "a_1234567890abcd".into();
        c.questions = (0..15)
            .map(|i| Question {
                title: "t".repeat(100),
                help: "h".repeat(200),
                options: (0..25)
                    .map(|j| Choice {
                        id: format!("c{j}"),
                        label: "l".repeat(50),
                        emoji: Some("🎮".into()),
                        description: "d".repeat(100),
                        roles: vec![Id::Num(10); 1],
                        channels: (1..=10).map(Id::Num).collect(),
                    })
                    .collect(),
                ..question(&format!("q{i}"), false, When::After)
            })
            .collect();
        c.questions[0].options[0].roles = vec![Id::Num(10), Id::Num(11)];
        c.application = (0..5)
            .map(|i| Prompt {
                text: "p".repeat(200),
                max: 1000,
                ..prompt(&format!("a{i}"), true)
            })
            .collect();
        c.default_channels = (1..=50).map(Id::Num).collect();
        c.welcome.description = "d".repeat(300);
        c.welcome.message = "m".repeat(2000);
        c.welcome.recommended = (1..=5)
            .map(|channel| Recommended {
                channel: Id::Num(channel),
                emoji: Some("📜".into()),
                text: "t".repeat(100),
            })
            .collect();
        c.welcome.todos = (0..5)
            .map(|i| Todo {
                id: format!("t{i}"),
                kind: TodoKind::PickRoles,
                channel: None,
                text: "t".repeat(100),
            })
            .collect();
        assert_eq!(validate(&c, &server()), []);
    }

    #[test]
    fn every_limit_edge_is_refused_one_past() {
        let over = |edit: &dyn Fn(&mut Onboarding), path: &str| {
            let mut c = full();
            edit(&mut c);
            assert_eq!(problems(&c), [path], "{path}");
        };
        over(&|c| c.waiting_room = vec![], "waiting_room");
        over(
            &|c| c.waiting_room = (1..=6).map(Id::Num).collect(),
            "waiting_room",
        );
        over(
            &|c| c.requirements.account_age_minutes = 525_601,
            "requirements.account_age_minutes",
        );
        over(
            &|c| c.requirements.member_minutes = 10_081,
            "requirements.member_minutes",
        );
        over(&|c| c.rules.intro = "i".repeat(1001), "rules.intro");
        over(
            &|c| {
                c.rules.items = (0..21)
                    .map(|i| Rule {
                        id: format!("r{i}"),
                        text: "t".into(),
                    })
                    .collect()
            },
            "rules.items",
        );
        over(
            &|c| c.rules.items[0].text = String::new(),
            "rules.items.0.text",
        );
        over(
            &|c| c.rules.items[0].text = "t".repeat(301),
            "rules.items.0.text",
        );
        over(&|c| c.rules.items[0].id = String::new(), "rules.items.0.id");
        over(
            &|c| c.rules.items[0].id = "a".repeat(17),
            "rules.items.0.id",
        );
        over(&|c| c.rules.items[0].id = "A".into(), "rules.items.0.id");
        over(
            &|c| {
                let twin = c.rules.items[0].clone();
                c.rules.items.push(twin)
            },
            "rules.items.1.id",
        );
        over(
            &|c| {
                c.questions = (0..16)
                    .map(|i| question(&format!("q{i}"), false, When::After))
                    .collect()
            },
            "questions",
        );
        over(
            &|c| c.questions[0].title = String::new(),
            "questions.0.title",
        );
        over(
            &|c| c.questions[0].title = "t".repeat(101),
            "questions.0.title",
        );
        over(
            &|c| c.questions[0].help = "h".repeat(201),
            "questions.0.help",
        );
        over(&|c| c.questions[0].options = vec![], "questions.0.options");
        over(
            &|c| {
                let o = c.questions[0].options[0].clone();
                c.questions[0].options = (0..26)
                    .map(|i| Choice {
                        id: format!("c{i}"),
                        ..o.clone()
                    })
                    .collect()
            },
            "questions.0.options",
        );
        over(
            &|c| c.questions[0].options[0].label = String::new(),
            "questions.0.options.0.label",
        );
        over(
            &|c| c.questions[0].options[0].label = "l".repeat(51),
            "questions.0.options.0.label",
        );
        over(
            &|c| c.questions[0].options[0].description = "d".repeat(101),
            "questions.0.options.0.description",
        );
        over(
            &|c| c.questions[0].options[0].roles = vec![Id::Num(10); 6],
            "questions.0.options.0.roles",
        );
        over(
            &|c| c.questions[0].options[0].channels = (1..=11).map(Id::Num).collect(),
            "questions.0.options.0.channels",
        );
        over(
            &|c| {
                let twin = c.questions[0].clone();
                c.questions.push(twin)
            },
            "questions.1.id",
        );
        over(
            &|c| c.application = (0..6).map(|i| prompt(&format!("a{i}"), false)).collect(),
            "application",
        );
        over(
            &|c| c.application[0].text = String::new(),
            "application.0.text",
        );
        over(
            &|c| c.application[0].text = "p".repeat(201),
            "application.0.text",
        );
        over(&|c| c.application[0].max = 0, "application.0.max");
        over(&|c| c.application[0].max = 1001, "application.0.max");
        over(&|c| c.requirements.approval = false, "application");
        over(
            &|c| c.default_channels = (1..=51).map(Id::Num).collect(),
            "default_channels",
        );
        over(
            &|c| c.welcome.description = "d".repeat(301),
            "welcome.description",
        );
        over(&|c| c.welcome.message = "m".repeat(2001), "welcome.message");
        over(
            &|c| {
                let r = c.welcome.recommended[0].clone();
                c.welcome.recommended = vec![r; 6]
            },
            "welcome.recommended",
        );
        over(
            &|c| c.welcome.recommended[0].text = "t".repeat(101),
            "welcome.recommended.0.text",
        );
        over(
            &|c| {
                c.welcome.todos = (0..6)
                    .map(|i| Todo {
                        id: format!("t{i}"),
                        kind: TodoKind::Custom,
                        channel: None,
                        text: "t".into(),
                    })
                    .collect()
            },
            "welcome.todos",
        );
        over(
            &|c| c.welcome.todos[1].text = "t".repeat(101),
            "welcome.todos.1.text",
        );
        over(
            &|c| c.welcome.todos[0].channel = None,
            "welcome.todos.0.channel",
        );
    }

    #[test]
    fn every_bad_reference_is_named() {
        let bad = |edit: &dyn Fn(&mut Onboarding), path: &str| {
            let mut c = full();
            edit(&mut c);
            assert_eq!(problems(&c), [path], "{path}");
        };
        bad(&|c| c.waiting_room = vec![Id::Num(99)], "waiting_room.0");
        bad(
            &|c| c.default_channels = vec![Id::Num(2), Id::Num(99)],
            "default_channels.1",
        );
        bad(&|c| c.land_channel = Some(Id::Num(99)), "land_channel");
        bad(
            &|c| c.questions[0].options[0].channels = vec![Id::Num(99)],
            "questions.0.options.0.channels.0",
        );
        bad(
            &|c| c.questions[0].options[0].roles = vec![Id::Num(99)],
            "questions.0.options.0.roles.0",
        );
        bad(
            &|c| c.welcome.recommended[0].channel = Id::Num(99),
            "welcome.recommended.0.channel",
        );
        bad(
            &|c| c.welcome.todos[0].channel = Some(Id::Num(99)),
            "welcome.todos.0.channel",
        );
        bad(&|c| c.may_give = vec![Id::Num(99)], "may_give.0");
    }

    /// Puts a channel id into one place of a config.
    type Put = dyn Fn(&mut Onboarding, i64);

    #[test]
    fn every_channel_check_takes_a_channel_the_saver_can_view_and_refuses_one_they_cant() {
        let places: [(&str, &Put); 8] = [
            ("waiting_room.1", &|c, id| {
                c.waiting_room = vec![Id::Num(1), Id::Num(id)]
            }),
            ("questions.0.options.0.channels.1", &|c, id| {
                c.questions[0].options[0].channels = vec![Id::Num(2), Id::Num(id)]
            }),
            ("default_channels.0", &|c, id| {
                c.default_channels = vec![Id::Num(id), Id::Num(2)]
            }),
            ("land_channel", &|c, id| c.land_channel = Some(Id::Num(id))),
            ("welcome.recommended.0.channel", &|c, id| {
                c.welcome.recommended[0].channel = Id::Num(id)
            }),
            ("welcome.todos.0.channel", &|c, id| {
                c.welcome.todos[0].channel = Some(Id::Num(id))
            }),
            ("welcome.todos.0.channel", &|c, id| {
                c.welcome.todos[0].kind = TodoKind::PostIn;
                c.welcome.todos[0].channel = Some(Id::Num(id))
            }),
            ("welcome.todos.1.channel", &|c, id| {
                c.welcome.todos[1].channel = Some(Id::Num(id))
            }),
        ];
        for (path, put) in places {
            let run = |id| {
                let mut c = full();
                put(&mut c, id);
                validate(&c, &hidden())
            };
            let refused = [Problem {
                path: path.into(),
                reason: Reason::UnknownChannel,
            }];
            assert_eq!(run(41), [], "{path} takes a channel the saver can view");
            assert_eq!(run(40), refused, "{path} refuses one they can't view");
            assert_eq!(run(70), refused, "{path} refuses a voice channel they view");
            assert_eq!(run(99), refused, "{path} refuses one the server lacks");
        }
    }

    #[test]
    fn a_saver_who_views_no_channel_can_name_none() {
        let blind = Server {
            views: BTreeSet::new(),
            ..server()
        };
        let paths: Vec<String> = validate(&full(), &blind)
            .into_iter()
            .map(|p| {
                assert_eq!(p.reason, Reason::UnknownChannel, "{}", p.path);
                p.path
            })
            .collect();
        assert_eq!(
            paths,
            [
                "waiting_room.0",
                "questions.0.options.0.channels.0",
                "questions.0.options.0.channels.1",
                "default_channels.0",
                "default_channels.1",
                "land_channel",
                "welcome.recommended.0.channel",
                "welcome.todos.0.channel",
            ]
        );
    }

    #[test]
    fn a_choice_gives_only_roles_within_mention_everyone_unless_marked() {
        let mut c = full();
        c.questions[0].options[0].roles = vec![Id::Num(12)];
        let out = validate(&c, &server());
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].path, "questions.0.options.0.roles.0");
        assert_eq!(out[0].reason, Reason::GivesPermissions);
        c.may_give = vec![Id::Num(12)];
        assert_eq!(validate(&c, &server()), []);
        let mut weak = server();
        weak.owner_bits = MANAGE_ADMINS;
        let out = validate(&c, &weak);
        assert_eq!(out[0].reason, Reason::OwnerCantGrant);
        assert_eq!(grantable(&c, &Id::Num(12), KICK, 4095), None);
        assert_eq!(
            grantable(&full(), &Id::Num(12), KICK, 4095),
            Some(crate::grants::Refusal::GivesPermissions)
        );
    }

    #[test]
    fn text_is_trimmed_before_it_is_measured() {
        let mut c = full();
        c.rules.items[0].text = format!("  {}  ", "t".repeat(300));
        c.questions[0].title = "   ".into();
        assert_eq!(problems(&c), ["questions.0.title"]);
        let n = normalized(&c);
        assert_eq!(n.rules.items[0].text, "t".repeat(300));
    }

    #[test]
    fn the_rules_version_moves_only_when_the_normalized_list_changes() {
        let a = rules();
        let mut b = rules();
        b.items[0].text = "  Be kind ".into();
        b.intro = "New intro".into();
        assert!(!rules_changed(&a, &b));
        b.items[0].text = "Be kinder".into();
        assert!(rules_changed(&a, &b));
        let mut c = rules();
        c.items.push(Rule {
            id: "b".into(),
            text: "No spam".into(),
        });
        assert!(rules_changed(&a, &c));
    }

    fn p2p_server() -> Server {
        let ids = |r: std::ops::RangeInclusive<i64>| r.map(|i| Id::Str(format!("c{i}"))).collect();
        Server {
            text_channels: ids(1..=20),
            roles: [("plain", 0), ("pinger", MENTION_EVERYONE), ("mods", KICK)]
                .into_iter()
                .map(|(id, bits)| (Id::from(id), bits))
                .collect(),
            owner_bits: 4095,
            views: ids(1..=20),
        }
    }

    /// `full`, with text ids and without what only an instance can ask for.
    fn p2p_full() -> Onboarding {
        let mut c = full();
        let text = |id: &Id| match id {
            Id::Num(n) => Id::Str(format!("c{n}")),
            other => other.clone(),
        };
        c.waiting_room = c.waiting_room.iter().map(text).collect();
        c.default_channels = c.default_channels.iter().map(text).collect();
        c.land_channel = c.land_channel.as_ref().map(text);
        c.questions[0].options[0].channels = vec![Id::from("c2"), Id::from("c3")];
        c.questions[0].options[0].roles = vec![Id::from("plain"), Id::from("pinger")];
        c.welcome.recommended[0].channel = Id::from("c2");
        c.welcome.todos[0].channel = Some(Id::from("c2"));
        c.requirements = Requirements {
            member_minutes: 10,
            approval: true,
            ..Requirements::default()
        };
        c
    }

    fn p2p_paths(c: &Onboarding) -> Vec<String> {
        validate_p2p(c, &p2p_server())
            .into_iter()
            .map(|p| p.path)
            .collect()
    }

    #[test]
    fn a_p2p_config_takes_ten_questions_of_ten_choices_and_ten_rules() {
        let mut c = p2p_full();
        assert_eq!(p2p_paths(&c), Vec::<String>::new());
        c.rules.items = (0..10)
            .map(|i| Rule {
                id: format!("r{i}"),
                text: "t".into(),
            })
            .collect();
        let choice = c.questions[0].options[0].clone();
        c.questions = (0..10)
            .map(|i| Question {
                options: (0..10)
                    .map(|j| Choice {
                        id: format!("c{j}"),
                        ..choice.clone()
                    })
                    .collect(),
                ..question(&format!("q{i}"), false, When::After)
            })
            .collect();
        assert_eq!(p2p_paths(&c), Vec::<String>::new());
        let mut more = c.clone();
        more.rules.items.push(Rule {
            id: "r10".into(),
            text: "t".into(),
        });
        assert_eq!(p2p_paths(&more), ["rules.items"]);
        let mut more = c.clone();
        more.questions.push(question("q10", false, When::After));
        assert_eq!(p2p_paths(&more), ["questions"]);
        let mut more = c;
        more.questions[3].options.push(Choice {
            id: "c10".into(),
            ..choice
        });
        assert_eq!(p2p_paths(&more), ["questions.3.options"]);
    }

    #[test]
    fn a_p2p_config_asks_for_none_of_the_instances_facts() {
        let asked = |edit: &dyn Fn(&mut Requirements), path: &str| {
            let mut c = p2p_full();
            edit(&mut c.requirements);
            assert_eq!(
                validate_p2p(&c, &p2p_server()),
                [Problem {
                    path: path.into(),
                    reason: Reason::NotAllowed,
                }],
                "{path}"
            );
            assert_eq!(validate(&c, &p2p_server()), [], "{path} on an instance");
        };
        asked(
            &|r| r.account_age_minutes = 60,
            "requirements.account_age_minutes",
        );
        asked(&|r| r.backup_phrase = true, "requirements.backup_phrase");
        asked(&|r| r.sso = true, "requirements.sso");
        asked(&|r| r.totp = true, "requirements.totp");
        asked(&|r| r.pow_work = 1 << 20, "requirements.pow_work");
    }

    #[test]
    fn a_p2p_config_names_channels_and_roles_by_text_ids() {
        let mut c = p2p_full();
        c.default_channels = vec![Id::Num(2)];
        c.questions[0].options[0].roles = vec![Id::Num(10)];
        c.may_give = vec![Id::from("ghost")];
        let out = validate_p2p(&c, &p2p_server());
        assert_eq!(
            out,
            [
                Problem {
                    path: "questions.0.options.0.roles.0".into(),
                    reason: Reason::BadId,
                },
                Problem {
                    path: "default_channels.0".into(),
                    reason: Reason::BadId,
                },
                Problem {
                    path: "may_give.0".into(),
                    reason: Reason::UnknownRole,
                },
            ]
        );
        let mut c = p2p_full();
        c.questions[0].options[0].roles = vec![Id::from("mods")];
        assert_eq!(p2p_paths(&c), ["questions.0.options.0.roles.0"]);
        c.may_give = vec![Id::from("mods")];
        assert_eq!(p2p_paths(&c), Vec::<String>::new());
    }

    #[test]
    fn the_four_parts_carry_the_whole_config_and_assemble_back() {
        let c = normalized(&p2p_full());
        let read: Vec<(Part, Onboarding)> = Part::ALL
            .into_iter()
            .map(|part| (part, read_part(part, &part_body(&c, part)).expect("part")))
            .collect();
        assert_eq!(assemble(read.iter().map(|(p, c)| (*p, c))), c);
        let rules = &read[1].1;
        assert_eq!(rules.rules, c.rules);
        assert_eq!(rules.questions, []);
        assert!(!rules.enabled);
        assert_eq!(
            assemble(
                read.iter()
                    .filter(|(p, _)| *p != Part::Rules)
                    .map(|(p, c)| (*p, c))
            )
            .rules,
            Rules::default()
        );
        assert_eq!(assemble([]), Onboarding::default());
    }

    #[test]
    fn a_part_ignores_unknown_fields_and_a_bad_known_field_makes_it_inert() {
        let body = serde_json::json!({
            "approval": true,
            "member_minutes": 5,
            "later": {"x": 1},
        });
        let c = read_part(Part::Requirements, &body).expect("requirements");
        assert!(c.requirements.approval);
        assert_eq!(c.requirements.member_minutes, 5);
        let unread = [Problem {
            path: String::new(),
            reason: Reason::Missing,
        }];
        for (part, body) in [
            (Part::Requirements, serde_json::json!({"approval": "yes"})),
            (
                Part::Requirements,
                serde_json::json!({"member_minutes": -1}),
            ),
            (Part::Rules, serde_json::json!({"items": "many"})),
            (Part::Questions, serde_json::json!({"items": ["q"]})),
            (
                Part::Welcome,
                serde_json::json!({"todos": [{"kind": "dance"}]}),
            ),
            (Part::Welcome, serde_json::json!([])),
        ] {
            assert_eq!(read_part(part, &body), Err(unread.to_vec()), "{body}");
        }
        let over = serde_json::json!({
            "items": (0..11).map(|i| serde_json::json!({"id": format!("r{i}"), "text": "t"})).collect::<Vec<_>>(),
        });
        assert_eq!(
            read_part(Part::Rules, &over).map_err(|p| p[0].path.clone()),
            Err("rules.items".into())
        );
        let hosted = serde_json::json!({"sso": true});
        assert_eq!(
            read_part(Part::Requirements, &hosted).map_err(|p| p[0].reason),
            Err(Reason::NotAllowed)
        );
        let numbered = serde_json::json!({"default_channels": [5]});
        assert_eq!(
            read_part(Part::Welcome, &numbered).map_err(|p| p[0].reason),
            Err(Reason::BadId)
        );
        let unknown = serde_json::json!({"default_channels": ["gone"], "land_channel": "gone"});
        assert!(read_part(Part::Welcome, &unknown).is_ok());
        let marked = serde_json::json!({
            "items": [{"id": "q", "title": "Pick", "options": [{"id": "a", "label": "A", "roles": ["mods"]}]}],
        });
        assert!(read_part(Part::Questions, &marked).is_ok());
    }

    #[test]
    fn every_free_text_is_named_by_its_path() {
        let c = full();
        let paths: Vec<String> = texts(&c).into_iter().map(|(p, _)| p).collect();
        assert_eq!(
            paths,
            [
                "rules.items.0.text",
                "questions.0.title",
                "questions.0.options.0.label",
                "application.0.text",
                "welcome.description",
                "welcome.message",
                "welcome.recommended.0.text",
                "welcome.todos.0.text",
                "welcome.todos.1.text",
            ]
        );
        assert_eq!(texts(&c)[0].1, "Be kind");
    }

    fn picks(list: &[(&str, &[&str])]) -> Answers {
        list.iter()
            .map(|(q, p)| (q.to_string(), p.iter().map(|c| c.to_string()).collect()))
            .collect()
    }

    fn two_questions() -> Onboarding {
        let mut one = question("q1", true, When::Before);
        one.options.push(Choice {
            id: "c2".into(),
            label: "Art".into(),
            roles: vec![Id::Num(11)],
            ..Choice::default()
        });
        one.options[0].roles = vec![Id::Num(10), Id::Num(11)];
        let mut many = question("q2", false, When::After);
        many.kind = Pick::Multiple;
        many.options.push(Choice {
            id: "c2".into(),
            label: "More".into(),
            roles: vec![Id::Num(12)],
            ..Choice::default()
        });
        Onboarding {
            questions: vec![one, many],
            application: vec![prompt("a1", true)],
            ..Onboarding::default()
        }
    }

    #[test]
    fn answers_keep_known_picks_in_choice_order() {
        let c = two_questions();
        let given = picks(&[("q2", &["c2", "c1", "c2"]), ("q1", &[])]);
        assert_eq!(
            check_answers(&c, &given),
            Ok(picks(&[("q2", &["c1", "c2"])]))
        );
        let paths = |a: &Answers| {
            check_answers(&c, a)
                .err()
                .unwrap_or_default()
                .into_iter()
                .map(|p| (p.path, p.reason))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            paths(&picks(&[
                ("q1", &["c1", "c2"]),
                ("zz", &["c1"]),
                ("q2", &["no"])
            ])),
            [
                ("answers.q1".to_string(), Reason::TooMany),
                ("answers.q2.no".to_string(), Reason::BadId),
                ("answers.zz".to_string(), Reason::BadId),
            ]
        );
        assert_eq!(answered(&picks(&[("q1", &["c1"])])), ["q1"]);
    }

    #[test]
    fn an_application_is_trimmed_and_fits_its_prompts() {
        let c = two_questions();
        let app = |list: &[(&str, String)]| -> Application {
            list.iter()
                .map(|(k, v)| (k.to_string(), v.clone()))
                .collect()
        };
        assert_eq!(
            check_application(&c, &app(&[("a1", "  hi ".into())])),
            Ok(app(&[("a1", "hi".into())]))
        );
        assert_eq!(
            check_application(&c, &app(&[("a1", " ".into())])),
            Ok(app(&[]))
        );
        let wrong = |a: Application| check_application(&c, &a).err().map(|p| p[0].reason);
        assert_eq!(
            wrong(app(&[("a1", "x".repeat(501))])),
            Some(Reason::TooLong)
        );
        assert_eq!(wrong(app(&[("b", "x".into())])), Some(Reason::BadId));
    }

    #[test]
    fn changed_answers_give_and_take_back_only_what_onboarding_gave() {
        let c = two_questions();
        let first = picks(&[("q1", &["c1"])]);
        assert_eq!(answer_roles(&c, &first), [Id::Num(10), Id::Num(11)]);
        let (give, take) = role_change(&c, &first, &[]);
        assert_eq!((give, take), (vec![Id::Num(10), Id::Num(11)], vec![]));
        let next = picks(&[("q1", &["c2"]), ("q2", &["c2"])]);
        let (give, take) = role_change(&c, &next, &[Id::Num(10), Id::Num(11)]);
        assert_eq!((give, take), (vec![Id::Num(12)], vec![Id::Num(10)]));
        let (give, take) = role_change(&c, &Answers::new(), &[Id::Num(11)]);
        assert_eq!((give, take), (vec![], vec![Id::Num(11)]));
    }

    #[test]
    fn only_a_p2p_server_names_a_member_role() {
        let mut c = full();
        c.member_role = Some(Id::Num(10));
        assert!(problems(&c).contains(&"member_role".to_string()));
        let mut p2p = Onboarding {
            member_role: Some(Id::Str("member".into())),
            ..Onboarding::default()
        };
        let body = part_body(&p2p, Part::Requirements);
        assert_eq!(body["member_role"], "member");
        let read = read_part(Part::Requirements, &body).expect("the part");
        assert_eq!(read.member_role, p2p.member_role);
        p2p.member_role = None;
        assert!(
            part_body(&p2p, Part::Requirements)
                .get("member_role")
                .is_none()
        );
    }

    #[test]
    fn every_member_behind_the_rules_is_asked_by_banner() {
        let mut c = cfg(Requirements::default());
        c.rules = Rules {
            version: 3,
            intro: String::new(),
            items: vec![Rule {
                id: "kind".into(),
                text: "Be kind".into(),
            }],
        };
        let old = Facts {
            gate: Gate::In,
            grandfathered: true,
            rules_version: None,
            ..facts()
        };
        assert_eq!(rules_due(&c, &old), Some(3));
        assert_eq!(missing(&c, &old), [], "a banner, not a step");
        let agreed = Facts {
            rules_version: Some(3),
            ..old.clone()
        };
        assert_eq!(rules_due(&c, &agreed), None);
        c.enabled = false;
        assert_eq!(rules_due(&c, &old), None);
    }
}
