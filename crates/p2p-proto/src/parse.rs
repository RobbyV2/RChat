//! What reading something a peer sent answers.
//!
//! A session counts strikes and drops a peer that collects too many, so a strike needs a reason,
//! and there are four: a known field that is malformed, a signature that does not verify, more
//! of something than any honest client sends, and a request or answer the sender is not entitled
//! to. A format, layer, op, kind or field this version does not know is none of them.

/// Why a peer is struck.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StrikeKind {
    Malformed,
    Signature,
    Volume,
    Unentitled,
}

impl StrikeKind {
    pub fn name(self) -> &'static str {
        match self {
            StrikeKind::Malformed => "malformed",
            StrikeKind::Signature => "signature",
            StrikeKind::Volume => "volume",
            StrikeKind::Unentitled => "unentitled",
        }
    }
}

/// A reason to count against a peer. Only this crate makes one, in its readers, its signature
/// checks, its rate limits and its entitlement rules: a handler gets typed values and has no way
/// to strike on its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Strike {
    kind: StrikeKind,
    what: &'static str,
}

impl Strike {
    /// A known field, frame or message that is malformed.
    pub(crate) fn malformed(field: &'static str) -> Strike {
        Strike {
            kind: StrikeKind::Malformed,
            what: field,
        }
    }

    /// A signature that does not verify.
    #[cfg_attr(not(test), expect(dead_code))]
    pub(crate) fn signature(of: &'static str) -> Strike {
        Strike {
            kind: StrikeKind::Signature,
            what: of,
        }
    }

    /// More of something than any honest client sends.
    #[cfg_attr(not(test), expect(dead_code))]
    pub(crate) fn volume(of: &'static str) -> Strike {
        Strike {
            kind: StrikeKind::Volume,
            what: of,
        }
    }

    /// A request or answer the sender is not entitled to.
    #[cfg_attr(not(test), expect(dead_code))]
    pub(crate) fn unentitled(request: &'static str) -> Strike {
        Strike {
            kind: StrikeKind::Unentitled,
            what: request,
        }
    }

    pub fn kind(&self) -> StrikeKind {
        self.kind
    }

    /// The field, frame, message or request it is about.
    pub fn what(&self) -> &'static str {
        self.what
    }
}

/// What a reader made of well-formed input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Read<T> {
    Known(T),
    /// Of a format, layer, op or kind this version does not know: dropped at no cost.
    Newer,
}

impl<T> Read<T> {
    pub fn known(self) -> Option<T> {
        match self {
            Read::Known(v) => Some(v),
            Read::Newer => None,
        }
    }

    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> Read<U> {
        match self {
            Read::Known(v) => Read::Known(f(v)),
            Read::Newer => Read::Newer,
        }
    }
}

/// The value read, nothing for what a newer version sends, or the strike a malformed known field
/// earns.
pub type Parsed<T> = Result<Read<T>, Strike>;

/// The room a frame names, for the frames that say nothing else this version reads.
pub fn read_room(frame: &serde_json::Value) -> Parsed<&str> {
    frame
        .as_object()
        .and_then(|fields| fields.get("room"))
        .and_then(serde_json::Value::as_str)
        .map(Read::Known)
        .ok_or(Strike::malformed("room"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_reason_names_its_kind_and_subject() {
        let all = [
            (
                Strike::malformed("frame"),
                StrikeKind::Malformed,
                "malformed",
            ),
            (
                Strike::signature("event"),
                StrikeKind::Signature,
                "signature",
            ),
            (Strike::volume("heads"), StrikeKind::Volume, "volume"),
            (
                Strike::unentitled("hello"),
                StrikeKind::Unentitled,
                "unentitled",
            ),
        ];
        for (strike, kind, name) in all {
            assert_eq!(strike.kind(), kind);
            assert_eq!(strike.kind().name(), name);
        }
        assert_eq!(Strike::malformed("frame").what(), "frame");
    }

    #[test]
    fn a_frame_names_its_room_whatever_else_it_carries() {
        let frame = serde_json::json!({"room": "r", "later": [1, 2]});
        assert_eq!(read_room(&frame), Ok(Read::Known("r")));
        for bad in [
            serde_json::json!({"room": 7}),
            serde_json::json!({}),
            serde_json::json!("r"),
            serde_json::json!(null),
        ] {
            assert_eq!(read_room(&bad), Err(Strike::malformed("room")));
        }
    }

    #[test]
    fn input_of_a_newer_version_is_no_strike() {
        let read: Parsed<u8> = Ok(Read::Newer);
        assert_eq!(read, Ok(Read::Newer));
        assert_eq!(Read::Known(2).map(|n| n + 1), Read::Known(3));
        assert_eq!(Read::<u8>::Newer.known(), None);
    }
}
