use crate::api::access::DmWrite;
use crate::api::{ApiError, ProfanityTarget, Settings};

/// Message text as its destination decided it: passed by the instance's profanity filter for
/// a server channel, a webhook or a guest, or exempt from it in a DM. Only `screened` and
/// `exempt` make one; the message write takes it.
pub struct Text(String);

impl Text {
    /// `content` once the instance filter passes it as a message.
    pub fn screened(settings: &Settings, content: String) -> Result<Text, ApiError> {
        settings.check_profanity(ProfanityTarget::Messages, &content)?;
        Ok(Text(content))
    }

    /// `content` written in a DM, which the instance filter never reads.
    pub fn exempt(_: &DmWrite, content: String) -> Text {
        Text(content)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }

    #[cfg(test)]
    pub(crate) fn fixture(content: &str) -> Text {
        Text(content.to_string())
    }
}
