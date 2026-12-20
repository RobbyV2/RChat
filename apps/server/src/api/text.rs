use crate::api::SettingsExt as _;
use crate::api::access::DmWrite;
use crate::api::polls::PollReq;
use crate::api::{ApiError, ProfanityTarget, Settings};
use crate::automations::guard::{After, Passed};

/// Message text the instance's profanity filter passed, on its way to a server channel's
/// guards, with the poll the message carries and the other words it shows. Only
/// `Text::screened` makes one.
pub struct Screened {
    text: String,
    poll: Option<PollReq>,
    shown: Vec<String>,
}

impl Screened {
    /// The message's poll: guards read its question and options with the text.
    pub fn with_poll(self, poll: Option<PollReq>) -> Screened {
        Screened { poll, ..self }
    }

    /// Words the message shows besides its text (a forwarded poll's): guards read them too.
    pub fn showing(self, shown: Vec<String>) -> Screened {
        Screened { shown, ..self }
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// Everything of the message that guards read: its text, its poll's question and options,
    /// and the other words it shows, a line each.
    pub(crate) fn read(&self) -> std::borrow::Cow<'_, str> {
        let poll = self.poll.iter().flat_map(|p| {
            std::iter::once(p.question.as_str()).chain(p.options.iter().map(|o| o.text.as_str()))
        });
        let more: Vec<&str> = poll.chain(self.shown.iter().map(String::as_str)).collect();
        match more.is_empty() {
            true => std::borrow::Cow::Borrowed(&self.text),
            false => std::borrow::Cow::Owned(
                std::iter::once(self.text.as_str())
                    .chain(more)
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
        }
    }

    pub(crate) fn into_parts(self) -> (String, Option<PollReq>) {
        (self.text, self.poll)
    }
}

/// A message's text and poll as its destination decided them: let through by a server channel's
/// guards after the instance's filter (a member, a webhook, a follow or an automation), or
/// exempt from both in a DM. Only `guarded` and `exempt` make one; the message writes take it,
/// and a poll reaches them no other way.
pub struct Text {
    content: String,
    poll: Option<PollReq>,
    after: Option<After>,
    observed: bool,
}

/// What a message write takes out of a `Text`.
pub struct TextParts {
    pub content: String,
    pub poll: Option<PollReq>,
    /// What the guards run once the message is stored.
    pub after: Option<After>,
    /// Whether the guards took the send into the detector windows already.
    pub observed: bool,
}

impl Text {
    /// `content` once the instance filter passes it as a message.
    pub fn screened(settings: &Settings, content: String) -> Result<Screened, ApiError> {
        settings.check_profanity(ProfanityTarget::Messages, &content)?;
        Ok(Screened {
            text: content,
            poll: None,
            shown: Vec::new(),
        })
    }

    /// The text and poll a channel's guards let through, with what they run once it is stored.
    pub fn guarded(passed: Passed) -> Text {
        let (content, poll, after, observed) = passed.into_parts();
        Text {
            content,
            poll,
            after,
            observed,
        }
    }

    /// `content` and `poll` written in a DM, which the instance filter never reads.
    pub fn exempt(_: &DmWrite, content: String, poll: Option<PollReq>) -> Text {
        Text {
            content,
            poll,
            after: None,
            observed: false,
        }
    }

    pub fn as_str(&self) -> &str {
        &self.content
    }

    pub fn into_parts(self) -> TextParts {
        let Text {
            content,
            poll,
            after,
            observed,
        } = self;
        TextParts {
            content,
            poll,
            after,
            observed,
        }
    }

    #[cfg(test)]
    pub(crate) fn fixture(content: &str) -> Text {
        Text {
            content: content.to_string(),
            poll: None,
            after: None,
            observed: false,
        }
    }
}
