use crate::api::Settings;
use crate::api::access::switches::On;
use rchat_settings::features::{GuestChat, GuestVoice};

pub(crate) trait GuestSwitch {
    fn guest_chat(&self) -> Option<On<'_, GuestChat>>;
    fn guest_voice(&self) -> Option<On<'_, GuestVoice>>;
}

impl GuestSwitch for Settings {
    fn guest_chat(&self) -> Option<On<'_, GuestChat>> {
        On::at_site(self)
    }

    fn guest_voice(&self) -> Option<On<'_, GuestVoice>> {
        On::at_site(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_switch_needs_the_guest_switch_and_its_own() {
        let with = |guests, chat, voice| Settings {
            guests_enabled: guests,
            guest_chat_enabled: chat,
            guest_voice_enabled: voice,
            ..Settings::DENY
        };
        assert!(Settings::DENY.guest_chat().is_none());
        assert!(Settings::DENY.guest_voice().is_none());
        assert!(with(false, true, true).guest_chat().is_none());
        assert!(with(false, true, true).guest_voice().is_none());
        assert!(with(true, true, false).guest_chat().is_some());
        assert!(with(true, true, false).guest_voice().is_none());
        assert!(with(true, false, true).guest_chat().is_none());
        assert!(with(true, false, true).guest_voice().is_some());
    }
}
