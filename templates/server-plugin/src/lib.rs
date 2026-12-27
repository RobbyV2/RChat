#![forbid(unsafe_code)]

use rchat_server_api::points::gate::Send1;
use rchat_server_api::prelude::*;

struct QuietChannels;

fn decide(name: Option<&str>) -> Narrowing {
    match name {
        Some(name) if name.starts_with("quiet-") => Narrowing::Deny,
        _ => Narrowing::Allow,
    }
}

impl Plugin for QuietChannels {
    fn about(&self) -> About {
        About::feature(
            "Quiet channels",
            "Refuse send actions in channels whose names start with quiet-.",
        )
    }

    fn register(&self, r: &mut Registrar) -> Result<(), Setup> {
        // Answer once per subject, in the order the host supplied them.
        r.narrow::<Send1, _, _>(|_ctx, ask| async move {
            ask.subjects
                .iter()
                .map(|subject| decide(subject.place().channel_name()))
                .collect()
        })
        .on_fail(OnFail::Deny);
        Ok(())
    }
}

rchat_server_api::plugin!(QuietChannels, "quiet_channels");

#[test]
fn only_channels_with_the_prefix_are_restricted() {
    assert_eq!(decide(Some("quiet-archive")), Narrowing::Deny);
    assert_eq!(decide(Some("not-quiet-archive")), Narrowing::Allow);
    assert_eq!(decide(Some("quiet")), Narrowing::Allow);
    assert_eq!(decide(None), Narrowing::Allow);
}
