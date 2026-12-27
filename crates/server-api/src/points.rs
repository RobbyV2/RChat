//! Point markers: one type per point and major. A kind a point doesn't take is a compile
//! error; a removed point stays as a tombstone that implements no `Point`, with its
//! deprecation note naming the replacement.

use std::time::Duration;

use crate::{After, Around, Before, Event, Narrow, NarrowAsk, Narrowing, Point};

macro_rules! marker {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        pub struct $name;
        impl crate::declared::Marker for $name {}
    };
}

pub mod message {
    use super::*;
    use crate::{Deleted, MessageDraft, MessageDto, MessageEdit};

    marker! {
        /// message.create@1: a message about to be stored, after the gate and core validation.
        Create1
    }

    impl Point for Create1 {
        const ID: &'static str = "message.create";
        const MAJOR: u32 = 1;
        const DEADLINE: Duration = Duration::from_millis(1000);
        type Input = MessageDraft;
        type Output = MessageDto;

        /// Each plugin's extension data at most 2 KiB, a message's in all at most 16 KiB.
        fn input_ok(draft: &MessageDraft) -> bool {
            let ext = draft.__ext_all();
            ext.iter()
                .all(|(_, v)| v.len() <= crate::dto::EXT_MAX_BYTES)
                && ext.iter().map(|(_, v)| v.len()).sum::<usize>() <= crate::dto::EXT_MAX_TOTAL
        }

        fn permits_input(before: &MessageDraft, after: &MessageDraft, plugin: &str) -> bool {
            before.changed_by(plugin, after) && Self::input_ok(after)
        }
    }
    impl Before for Create1 {}
    impl Around for Create1 {}
    impl Event for Create1 {}

    marker! {
        /// An author's edit, after the gate, with its event after the write.
        Edit1
    }

    impl Point for Edit1 {
        const ID: &'static str = "message.edit";
        const MAJOR: u32 = 1;
        const DEADLINE: Duration = Duration::from_millis(1000);
        type Input = MessageEdit;
        type Output = MessageEdit;

        fn permits_input(before: &MessageEdit, after: &MessageEdit, _: &str) -> bool {
            before.same_edit(after)
        }
    }
    impl Before for Edit1 {}
    impl Event for Edit1 {}

    marker! {
        /// message.deleted@1: after a member's or an automation's delete commits. A site admin
        /// acting through instance powers runs no point.
        Deleted1
    }

    impl Point for Deleted1 {
        const ID: &'static str = "message.deleted";
        const MAJOR: u32 = 1;
        const DEADLINE: Duration = Duration::from_millis(1000);
        type Input = Deleted;
        type Output = Deleted;
    }
    impl Event for Deleted1 {}

    /// The removed message.send@1 marker implements no `Point`.
    #[deprecated(
        since = "1.0.0",
        note = "message.send@1 was removed in API 1.0. Use message.create@1: body() is now text()"
    )]
    pub struct Send1;
}

pub mod channel {
    use super::*;
    use crate::{ChannelCreated, ChannelDeleted, ChannelDraft};

    marker! {
        /// Channel management has been authorized. Only a successful commit triggers events.
        Create1
    }
    impl Point for Create1 {
        const ID: &'static str = "channel.create";
        const MAJOR: u32 = 1;
        const DEADLINE: Duration = Duration::from_secs(1);
        type Input = ChannelDraft;
        type Output = ChannelCreated;

        fn permits_input(before: &ChannelDraft, after: &ChannelDraft, _: &str) -> bool {
            before.same_creation(after)
        }
    }
    impl Before for Create1 {}
    impl Event for Create1 {}

    marker! { Deleted1 }
    impl Point for Deleted1 {
        const ID: &'static str = "channel.deleted";
        const MAJOR: u32 = 1;
        const DEADLINE: Duration = Duration::from_secs(1);
        type Input = ChannelDeleted;
        type Output = ChannelDeleted;
    }
    impl Event for Deleted1 {}
}

pub mod instance {
    use super::*;

    marker! {
        /// This copy is listening. A failed start never emits this event.
        Started1
    }
    impl Point for Started1 {
        const ID: &'static str = "instance.started";
        const MAJOR: u32 = 1;
        const DEADLINE: Duration = Duration::from_secs(5);
        type Input = ();
        type Output = ();
    }
    impl Event for Started1 {}

    marker! {
        /// Shutdown has begun. Flush within the remaining shutdown budget.
        Stopping1
    }
    impl Point for Stopping1 {
        const ID: &'static str = "instance.stopping";
        const MAJOR: u32 = 1;
        const DEADLINE: Duration = Duration::from_secs(5);
        type Input = ();
        type Output = ();
    }
    impl Event for Stopping1 {}
}

pub mod settings {
    use super::*;
    use crate::SettingChanged;

    marker! {
        /// Delivered only to the plugin that owns this control.
        Changed1
    }
    impl Point for Changed1 {
        const ID: &'static str = "settings.changed";
        const MAJOR: u32 = 1;
        const DEADLINE: Duration = Duration::from_secs(1);
        type Input = SettingChanged;
        type Output = SettingChanged;
    }
    impl Event for Changed1 {}
}

pub mod gate {
    use super::*;
    use crate::{PlaceRef, Seal};

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    #[non_exhaustive]
    pub enum SendAction {
        Send,
        Edit,
        React,
        Pin,
        Thread,
        Poll,
        Upload,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    #[non_exhaustive]
    pub struct SendSubject {
        place: PlaceRef,
        action: SendAction,
    }

    impl SendSubject {
        #[doc(hidden)]
        pub fn issue(_seal: &'static Seal, place: PlaceRef, action: SendAction) -> Self {
            Self { place, action }
        }

        pub fn place(&self) -> &PlaceRef {
            &self.place
        }

        pub fn action(&self) -> SendAction {
            self.action
        }
    }

    marker! {
        Send1
    }

    impl Point for Send1 {
        const ID: &'static str = "gate.send";
        const MAJOR: u32 = 1;
        const DEADLINE: Duration = Duration::from_millis(50);
        type Input = NarrowAsk<SendSubject>;
        type Output = Vec<Narrowing>;
    }
    impl Narrow for Send1 {
        type Subject = SendSubject;
    }

    marker! {
        Join1
    }

    impl Point for Join1 {
        const ID: &'static str = "gate.join";
        const MAJOR: u32 = 1;
        const DEADLINE: Duration = Duration::from_millis(50);
        type Input = NarrowAsk<PlaceRef>;
        type Output = Vec<Narrowing>;
    }
    impl Narrow for Join1 {
        type Subject = PlaceRef;
    }

    marker! {
        /// gate.view@1: may a viewer see a server or channel the core gate allowed? Narrow only.
        /// The deadline is per 50 subjects of a batch.
        View1
    }

    impl Point for View1 {
        const ID: &'static str = "gate.view";
        const MAJOR: u32 = 1;
        const DEADLINE: Duration = Duration::from_millis(50);
        type Input = NarrowAsk<PlaceRef>;
        type Output = Vec<Narrowing>;
    }
    impl Narrow for View1 {
        type Subject = PlaceRef;
    }
}

pub mod reaction {
    use super::*;
    use crate::MessageDto;

    marker! {
        /// reaction.add@1 lets a check refuse the proposed emoji. After and
        /// event handlers run once for a newly committed reaction.
        Add1
    }

    impl Point for Add1 {
        const ID: &'static str = "reaction.add";
        const MAJOR: u32 = 1;
        const DEADLINE: Duration = Duration::from_millis(500);
        type Input = MessageDto;
        type Output = MessageDto;

        fn permits_input(before: &MessageDto, after: &MessageDto, _: &str) -> bool {
            before.same_reaction(after)
        }
    }
    impl Before for Add1 {}
    impl Event for Add1 {}
    impl After for Add1 {
        fn same_identity(before: &MessageDto, after: &MessageDto) -> bool {
            before.same_reaction(after)
        }
    }
}

pub mod http {
    use super::*;
    use crate::OpBody;

    marker! {
        /// http.op@1 on the ungated operation `me` (GET /api/v1/me): after (2xx) and event. The
        /// body is projected through the operation's documented schema before any handler.
        Me1
    }

    impl Point for Me1 {
        const ID: &'static str = "http.op.me";
        const MAJOR: u32 = 1;
        const DEADLINE: Duration = Duration::from_millis(500);
        type Input = OpBody;
        type Output = OpBody;
    }
    impl After for Me1 {
        fn same_identity(before: &OpBody, after: &OpBody) -> bool {
            before.__call() == after.__call()
        }
    }
    impl Event for Me1 {}
}

pub mod perms {
    use super::*;
    use crate::EffectivePerms;

    marker! {
        /// perms.effective@1: after the gate computed a member's rights in a server they can see,
        /// a handler may add capabilities from the safe list. Runs once per member and server, only
        /// for members (never guests, outsiders, banned members, or a site admin's instance powers),
        /// and only in servers whose owner turned the plugin on there.
        Effective1
    }

    impl Point for Effective1 {
        const ID: &'static str = "perms.effective";
        const MAJOR: u32 = 1;
        const DEADLINE: Duration = Duration::from_millis(50);
        type Input = EffectivePerms;
        type Output = EffectivePerms;
    }
    impl After for Effective1 {
        fn same_identity(before: &EffectivePerms, after: &EffectivePerms) -> bool {
            before.viewer() == after.viewer()
                && before.place() == after.place()
                && after.bits() == before.bits()
                && before.caps().iter().all(|c| after.caps().contains(c))
        }
    }
}

pub mod routes {
    use super::*;
    use crate::{Gated, PlaceRef, Replace};

    marker! {
        /// routes@1: a plugin route under `/api/v1/servers/{server}/x/<id>/...`
        /// that takes a channel. The host resolves it through the gate and the narrow chain and
        /// hands the handler a `Gated` bound to this request; the handler answers the body.
        Place1
    }

    impl Point for Place1 {
        const ID: &'static str = "routes.place";
        const MAJOR: u32 = 1;
        const DEADLINE: Duration = Duration::from_millis(200);
        type Input = Gated<PlaceRef>;
        type Output = String;
    }
    impl Replace for Place1 {}
}

pub mod apps {
    use super::*;

    marker! {
        /// apps.engine@1: an Apps engine's manifest (its `engine.json`).
        /// Provide only, through `Registrar::provide_engine`.
        Engine1
    }

    impl Point for Engine1 {
        const ID: &'static str = "apps.engine";
        const MAJOR: u32 = 1;
        const DEADLINE: Duration = Duration::from_millis(1000);
        type Input = ();
        type Output = ();
    }
}

/// The unstable tier (`@0`), only with the `unstable` feature. A plugin that uses it without
/// declaring the feature builds in a set where another plugin turned it on, and fails when
/// `check` builds it alone.
#[cfg(feature = "unstable")]
pub mod raw {
    use super::*;

    marker! {
        /// http.op@0: before on any non-blocked operation, raw.
        HttpOp0
    }

    impl Point for HttpOp0 {
        const ID: &'static str = "http.op";
        const MAJOR: u32 = 0;
        const DEADLINE: Duration = Duration::from_millis(2000);
        type Input = String;
        type Output = String;
    }
    impl Before for HttpOp0 {}
}
