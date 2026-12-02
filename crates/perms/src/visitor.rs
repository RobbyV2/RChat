use crate::Mask;
use crate::masks::{GUEST_CHAT, GUEST_VOICE, READ_LINK};

/// The site's guest switches.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Site {
    pub guests: bool,
    pub chat: bool,
    pub voice: bool,
}

/// What a server or a room lets visitors do.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct PlaceOptIn {
    pub read: bool,
    pub chat: bool,
    pub voice: bool,
}

/// The most any visitor holds anywhere.
pub const MAX: Mask = READ_LINK | GUEST_CHAT | GUEST_VOICE;

fn both(site: bool, place: bool, bits: Mask) -> Mask {
    match site && place {
        true => bits,
        false => 0,
    }
}

/// The most a visitor holds in a place: viewing and reading where the place is read by
/// visitors, and for a guest the sending and the voice that the site and the place have both
/// turned on. Someone signed in who is not a member only reads.
pub fn caps(site: Site, place: PlaceOptIn, signed_in: bool) -> Mask {
    let Site {
        guests,
        chat,
        voice,
    } = site;
    if !place.read {
        return 0;
    }
    let guest = guests && !signed_in;
    READ_LINK
        | both(guest && chat, place.chat, GUEST_CHAT)
        | both(guest && voice, place.voice, GUEST_VOICE)
}

#[cfg(test)]
mod tests {
    use super::{MAX, PlaceOptIn, Site, caps};
    use crate::masks::{GUEST_CHAT, GUEST_VOICE, READ_LINK};

    const ALL: Site = Site {
        guests: true,
        chat: true,
        voice: true,
    };
    const OPEN: PlaceOptIn = PlaceOptIn {
        read: true,
        chat: true,
        voice: true,
    };

    #[test]
    fn sending_and_voice_need_the_site_and_the_place_and_no_account() {
        assert_eq!(caps(ALL, OPEN, false), MAX);
        assert_eq!(caps(ALL, OPEN, true), READ_LINK);
        assert_eq!(caps(Site::default(), OPEN, false), READ_LINK);
        assert_eq!(
            caps(
                Site {
                    guests: false,
                    ..ALL
                },
                OPEN,
                false
            ),
            READ_LINK
        );
        assert_eq!(
            caps(
                Site {
                    voice: false,
                    ..ALL
                },
                OPEN,
                false
            ),
            READ_LINK | GUEST_CHAT
        );
        assert_eq!(
            caps(
                ALL,
                PlaceOptIn {
                    chat: false,
                    ..OPEN
                },
                false
            ),
            READ_LINK | GUEST_VOICE
        );
        assert_eq!(
            caps(
                ALL,
                PlaceOptIn {
                    read: false,
                    ..OPEN
                },
                false
            ),
            0
        );
    }
}
