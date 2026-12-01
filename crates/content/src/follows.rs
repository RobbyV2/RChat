//! Shared admission rules for channel posts.

use serde::Deserialize;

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

    #[test]
    fn intake_cases() {
        let cases: Vec<Case> =
            serde_json::from_str(include_str!("../../../assets/follow_cases.json"))
                .expect("intake cases");
        for case in cases {
            assert_eq!(case.intake.takes(case.writer), case.allowed);
        }
    }
}
