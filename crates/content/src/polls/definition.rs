use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const QUESTION_MAX: usize = 300;
pub const OPTION_MAX: usize = 100;
pub const OPTIONS_MIN: usize = 2;
pub const OPTIONS_MAX: usize = 20;
/// Shortest and longest poll deadline, in seconds from creation.
pub const DURATION_MIN: i64 = 60;
pub const DURATION_MAX: i64 = 30 * 86400;

/// What kind of vote a poll takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum PollKind {
    /// Pick one option.
    Single,
    /// Pick between `min_choices` and `max_choices` options.
    Multiple,
    /// Rank some or all options; counted by instant runoff.
    Ranked,
    /// Give a score from 1 to `scale`; no options.
    Rating,
    /// Yes, No or Abstain (fixed options).
    YesNo,
}

impl PollKind {
    pub fn as_str(self) -> &'static str {
        match self {
            PollKind::Single => "single",
            PollKind::Multiple => "multiple",
            PollKind::Ranked => "ranked",
            PollKind::Rating => "rating",
            PollKind::YesNo => "yes_no",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "single" => Some(PollKind::Single),
            "multiple" => Some(PollKind::Multiple),
            "ranked" => Some(PollKind::Ranked),
            "rating" => Some(PollKind::Rating),
            "yes_no" => Some(PollKind::YesNo),
            _ => None,
        }
    }

    /// Kinds whose options the author writes (and members may add to).
    pub fn written(self) -> bool {
        matches!(
            self,
            PollKind::Single | PollKind::Multiple | PollKind::Ranked
        )
    }
}

/// Who may see the counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum ShowResults {
    /// Everyone who can read the poll.
    Always,
    /// Those who voted, and everyone once the poll is closed. When votes can be changed, a
    /// voter may take their vote back after seeing the counts.
    AfterVote,
    /// Everyone, once the poll is closed.
    AfterClose,
}

impl ShowResults {
    pub fn as_str(self) -> &'static str {
        match self {
            ShowResults::Always => "always",
            ShowResults::AfterVote => "after_vote",
            ShowResults::AfterClose => "after_close",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "always" => Some(ShowResults::Always),
            "after_vote" => Some(ShowResults::AfterVote),
            "after_close" => Some(ShowResults::AfterClose),
            _ => None,
        }
    }
}

fn yes() -> bool {
    true
}

fn always() -> ShowResults {
    ShowResults::Always
}

/// One option of a new poll.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct PollOptionReq {
    /// The option text, 1 to 100 characters after trimming. Options of one poll must differ
    /// (ignoring case).
    #[cfg_attr(feature = "schema", schema(example = "Pizza"))]
    pub text: String,
    /// Optional emoji shown before the text: one emoji of the Unicode emoji list.
    #[serde(default)]
    pub emoji: Option<String>,
}

/// A poll to post as a message (`SendReq.poll`). Polls must be enabled in the destination.
/// The message text is the question.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct PollReq {
    /// The question, 1 to 300 characters after trimming.
    #[cfg_attr(feature = "schema", schema(example = "Where do we eat?"))]
    pub question: String,
    /// What kind of vote it takes.
    pub kind: PollKind,
    /// 2 to 20 options for `single`, `multiple` and `ranked`; must be empty for `rating` and
    /// `yes_no` (which get Yes, No and Abstain).
    #[serde(default)]
    pub options: Vec<PollOptionReq>,
    /// Votes are anonymous: nobody can list who voted for what, and live updates go out in
    /// 5-second steps. This holds against API users; someone with the database and the password
    /// pepper (unless `PASSWORD_PEPPER` is set outside it) could still link votes to accounts.
    /// Defaults to `false`.
    #[serde(default)]
    pub anonymous: bool,
    /// Defaults to `always`.
    #[serde(default = "always")]
    pub show_results: ShowResults,
    /// Voters may change or take back their vote while the poll is open. Defaults to `true`.
    #[serde(default = "yes")]
    #[cfg_attr(feature = "schema", schema(default = true))]
    pub allow_change: bool,
    /// Members who can vote may add options (up to 20 in total) while the poll is open; only for
    /// `single`, `multiple` and `ranked`. Defaults to `false`.
    #[serde(default)]
    pub allow_add: bool,
    /// For `multiple`: fewest options a vote must pick, 1 to the number of options. Default 1.
    #[serde(default)]
    pub min_choices: Option<i64>,
    /// For `multiple`: most options a vote may pick, `min_choices` to the number of options.
    /// Defaults to the number of options.
    #[serde(default)]
    pub max_choices: Option<i64>,
    /// For `rating`: 5 or 10. Default 5.
    #[serde(default)]
    pub scale: Option<i64>,
    /// Close the poll this many seconds after posting, 60 to 2592000 (30 days). Omit for no
    /// deadline.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schema(example = 86400))]
    pub duration_seconds: Option<i64>,
}

/// A choice in an encrypted poll. Added choices use the signed option event's ID.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WireOption {
    pub id: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emoji: Option<String>,
}

/// The poll carried with the message whose text is its question. Deadlines use Unix seconds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PollDef {
    pub kind: PollKind,
    pub options: Vec<WireOption>,
    pub anonymous: bool,
    pub results: ShowResults,
    pub allow_change: bool,
    pub allow_add: bool,
    pub min: i64,
    pub max: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closes_at: Option<i64>,
}

/// The normalized draft. Its deadline remains relative until the message is posted.
pub struct Prepared {
    pub question: String,
    pub kind: PollKind,
    pub options: Vec<PollOptionReq>,
    pub anonymous: bool,
    pub results: ShowResults,
    pub allow_change: bool,
    pub allow_add: bool,
    pub min: i64,
    pub max: i64,
    pub scale: Option<i64>,
    pub duration: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Invalid {
    pub message: &'static str,
    pub field: &'static str,
}

const fn invalid(message: &'static str, field: &'static str) -> Invalid {
    Invalid { message, field }
}

pub fn option_text(text: &str) -> Result<&str, Invalid> {
    let text = text.trim();
    if text.is_empty() {
        return Err(invalid("Options cannot be empty", "options"));
    }
    if text.chars().count() > OPTION_MAX {
        return Err(invalid(
            "An option must be at most 100 characters",
            "an_option",
        ));
    }
    Ok(text)
}

pub fn option_emoji(emoji: Option<&str>) -> Result<Option<String>, Invalid> {
    match emoji.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(s) => crate::emoji::canonical(s)
            .map(|e| Some(e.to_owned()))
            .ok_or_else(|| invalid("Not an emoji", "emoji")),
    }
}

impl PollReq {
    /// Normalize a draft before either transport posts it. Content filtering belongs to its place.
    pub fn validate(self) -> Result<Prepared, Invalid> {
        let question = self.question.trim();
        if question.is_empty() {
            return Err(invalid("The question cannot be empty", "question"));
        }
        if question.chars().count() > QUESTION_MAX {
            return Err(invalid(
                "The question must be at most 300 characters",
                "the_question",
            ));
        }
        let kind = self.kind;
        let options = if kind.written() {
            if !(OPTIONS_MIN..=OPTIONS_MAX).contains(&self.options.len()) {
                return Err(invalid("A poll needs 2 to 20 options", "options"));
            }
            let mut seen = HashSet::new();
            let mut options = Vec::with_capacity(self.options.len());
            for option in self.options {
                let text = option_text(&option.text)?;
                if !seen.insert(text.to_lowercase()) {
                    return Err(invalid("Options must be different", "options"));
                }
                options.push(PollOptionReq {
                    text: text.to_owned(),
                    emoji: option_emoji(option.emoji.as_deref())?,
                });
            }
            options
        } else if !self.options.is_empty() {
            return Err(invalid("This kind of poll has no options", "options"));
        } else if kind == PollKind::YesNo {
            ["Yes", "No", "Abstain"]
                .into_iter()
                .map(|text| PollOptionReq {
                    text: text.to_owned(),
                    emoji: None,
                })
                .collect()
        } else {
            Vec::new()
        };
        let n = options.len() as i64;
        let (min, max) = if kind == PollKind::Multiple {
            let min = self.min_choices.unwrap_or(1);
            let max = self.max_choices.unwrap_or(n);
            if min < 1 || min > n || max < min || max > n {
                return Err(invalid("Invalid number of choices", "max_choices"));
            }
            (min, max)
        } else {
            (1, 1)
        };
        let scale = match (kind, self.scale) {
            (PollKind::Rating, None) => Some(5),
            (PollKind::Rating, Some(s @ (5 | 10))) => Some(s),
            (PollKind::Rating, Some(_)) => {
                return Err(invalid("The scale must be 5 or 10", "scale"));
            }
            _ => None,
        };
        if self.allow_add && !kind.written() {
            return Err(invalid(
                "Options cannot be added to this kind of poll",
                "allow_add",
            ));
        }
        if let Some(d) = self.duration_seconds
            && !(DURATION_MIN..=DURATION_MAX).contains(&d)
        {
            return Err(invalid(
                "The deadline must be 1 minute to 30 days away",
                "duration_seconds",
            ));
        }
        Ok(Prepared {
            question: question.to_owned(),
            kind,
            options,
            anonymous: self.anonymous,
            results: self.show_results,
            allow_change: self.allow_change,
            allow_add: self.allow_add,
            min,
            max,
            scale,
            duration: self.duration_seconds,
        })
    }
}

impl Prepared {
    /// Turn a normalized draft into the stored definition. Initial option IDs are local to its poll.
    pub fn definition(&self, posted: i64) -> Option<PollDef> {
        let closes_at = match self.duration {
            Some(duration) => Some(posted.checked_add(duration)?),
            None => None,
        };
        Some(PollDef {
            kind: self.kind,
            options: self
                .options
                .iter()
                .enumerate()
                .map(|(n, o)| WireOption {
                    id: (n + 1).to_string(),
                    text: o.text.clone(),
                    emoji: o.emoji.clone(),
                })
                .collect(),
            anonymous: self.anonymous,
            results: self.results,
            allow_change: self.allow_change,
            allow_add: self.allow_add,
            min: self.min,
            max: self.max,
            scale: self.scale,
            closes_at,
        })
    }
}

/// Validate a stored definition against the same draft rules, keeping the sender's option IDs.
/// An unrecognized definition leaves its question visible as ordinary message text.
pub fn validate_def(question: &str, def: PollDef, posted: i64) -> Option<PollDef> {
    if def.options.len() > OPTIONS_MAX {
        return None;
    }
    let mut ids = HashSet::new();
    for option in &def.options {
        if option.id.is_empty() || option.id.len() > 64 || !ids.insert(&option.id) {
            return None;
        }
    }
    let duration_seconds = match def.closes_at {
        Some(deadline) => Some(deadline.checked_sub(posted)?),
        None => None,
    };
    let req = PollReq {
        question: question.to_owned(),
        kind: def.kind,
        options: if def.kind.written() {
            def.options
                .iter()
                .map(|o| PollOptionReq {
                    text: o.text.clone(),
                    emoji: o.emoji.clone(),
                })
                .collect()
        } else {
            Vec::new()
        },
        anonymous: def.anonymous,
        show_results: def.results,
        allow_change: def.allow_change,
        allow_add: def.allow_add,
        min_choices: Some(def.min),
        max_choices: Some(def.max),
        scale: def.scale,
        duration_seconds,
    };
    let checked = req.validate().ok()?;
    if def.min != checked.min
        || def.max != checked.max
        || def.scale != checked.scale
        || def.options.len() != checked.options.len()
    {
        return None;
    }
    if !def.kind.written()
        && def
            .options
            .iter()
            .zip(&checked.options)
            .any(|(a, b)| a.text != b.text || a.emoji != b.emoji)
    {
        return None;
    }
    let options = def
        .options
        .into_iter()
        .zip(checked.options)
        .map(|(wire, option)| WireOption {
            id: wire.id,
            text: option.text,
            emoji: option.emoji,
        })
        .collect();
    Some(PollDef { options, ..def })
}
