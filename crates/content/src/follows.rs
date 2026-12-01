//! Shared admission rules for channel posts.

use serde::Deserialize;

mod publication;
pub use publication::may_publish;
mod subscription;
pub use subscription::{
    Cap, Counts, End, Inputs, Limits, OwnerSees, Pause, State, caps, channel_limit, state,
};

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Writer {
    Member,
    Guest,
    Frame,
    Webhook,
    Follow,
    Edit,
}

#[derive(Clone, Copy, Deserialize)]
pub struct Intake {
    pub members: bool,
    pub webhooks: bool,
    pub followed: bool,
}

impl Intake {
    pub fn takes(self, writer: Writer) -> bool {
        match writer {
            Writer::Member | Writer::Guest | Writer::Frame => self.members,
            Writer::Webhook => self.webhooks,
            Writer::Follow => self.followed,
            Writer::Edit => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Deserialize)]
    struct Case {
        intake: Intake,
        writer: Writer,
        allowed: bool,
    }

    #[derive(Deserialize)]
    struct PublishCase {
        author: bool,
        may_send: bool,
        moderates: bool,
        allowed: bool,
    }

    #[derive(Deserialize)]
    struct Cases {
        intake: Vec<Case>,
        publish: Vec<PublishCase>,
    }

    #[test]
    fn channel_posting_and_publication_cases() {
        let cases: Cases = serde_json::from_str(include_str!("../../../assets/follow_cases.json"))
            .expect("intake cases");
        for case in cases.intake {
            assert_eq!(case.intake.takes(case.writer), case.allowed);
        }
        for case in cases.publish {
            assert_eq!(
                may_publish(case.author, case.may_send, case.moderates),
                case.allowed
            );
        }
    }
}
