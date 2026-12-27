//! Only the catalog's cap controls and limits can affect another profile.
//! Preserve the normal resolver's precedence, including damaged stored values.
use std::collections::{BTreeMap, BTreeSet};

use rchat_access_policy::{
    Limit, Rows, Switch,
    catalog::{self, Class},
};
use rchat_wire::Level;
use serde_json::Value;

use super::invalid;

#[derive(Default, Debug)]
pub(super) struct Rules {
    closed: BTreeSet<Switch>,
    words: BTreeMap<&'static str, &'static str>,
    limits: BTreeMap<Limit, u32>,
}

impl Rules {
    /// A failed public projection cannot change site-level safety floors or
    /// account controls, even when a domain profile becomes unreadable.
    pub(super) fn deny() -> Self {
        Self {
            closed: Switch::ALL
                .iter()
                .copied()
                .filter(|flag| flag.spec().class == Class::Cap)
                .collect(),
            words: BTreeMap::from([("profile_visibility", "shared"), ("letters_remote", "off")]),
            limits: BTreeMap::new(),
        }
    }

    pub(super) fn read(&mut self, key: &str, raw: &str) -> sqlx::Result<()> {
        if let Some(&flag) = Switch::ALL
            .iter()
            .find(|s| s.spec().key == key && s.spec().class == Class::Cap)
        {
            if !serde_json::from_str::<bool>(raw).map_err(|_| invalid())? {
                self.closed.insert(flag);
            }
        } else if let Some(word) = catalog::WORDS
            .iter()
            .find(|w| w.key == key && w.class == Class::Cap)
        {
            let text = serde_json::from_str::<String>(raw).map_err(|_| invalid())?;
            let value = word
                .choices
                .iter()
                .copied()
                .find(|w| *w == text)
                .ok_or_else(invalid)?;
            if word.choices.first().copied() != Some(value) {
                self.words.insert(word.key, value);
            }
        } else if let Some(&id) = Limit::ALL.iter().find(|l| l.spec().key == key) {
            let value = serde_json::from_str::<u32>(raw).map_err(|_| invalid())?;
            if !id.spec().valid(value, true) {
                return Err(invalid());
            }
            if value != 0 || !id.spec().zero_unlimited {
                self.limits.insert(id, value);
            }
        }
        Ok(())
    }

    pub(super) fn closes(&self, flag: Switch) -> bool {
        self.closed.contains(&flag)
    }

    pub(super) fn limit(&self, id: Limit, value: u32) -> u32 {
        self.limits
            .get(&id)
            .map_or(value, |&n| id.spec().lower(value, n))
    }

    pub(super) fn visibility(&self) -> Level {
        self.words
            .get("profile_visibility")
            .and_then(|raw| Level::parse(raw))
            .unwrap_or(Level::Everyone)
    }

    pub(super) fn public(&self, site: &mut crate::api::Settings) {
        site.calls &= !self.closes(Switch::Calls);
        site.p2p &= !self.closes(Switch::P2p);
        site.p2p_attachments &= !self.closes(Switch::P2pAttachments);
        site.p2p_backup &= !self.closes(Switch::P2pBackup);
        site.incoming_webhooks &= !self.closes(Switch::IncomingWebhooks);
        site.outgoing_webhooks &= !self.closes(Switch::OutgoingWebhooks);
        site.fed_directory &= !self.closes(Switch::FedDirectory);
        site.e2ee &= !self.closes(Switch::E2ee);
        // These are feature ceilings. Author consent and the audience of
        // each post are checked separately when the feature is used.
        site.profile_posts &= !self.closes(Switch::ProfilePosts);
        site.guest_posts &= !self.closes(Switch::GuestPosts);
        site.public_posts &= !self.closes(Switch::PublicPosts);
        site.post_media &= !self.closes(Switch::PostMedia);
        site.post_rss &= !self.closes(Switch::PostRss);
        site.post_follows &= !self.closes(Switch::PostFollows);
        site.post_replies &= !self.closes(Switch::PostReplies);
        site.post_boosts &= !self.closes(Switch::PostBoosts);
        site.post_favorites &= !self.closes(Switch::PostFavorites);
        site.social_feed &= !self.closes(Switch::SocialFeed);
        site.social_ranking &= !self.closes(Switch::SocialRanking);
        site.recommendations &= !self.closes(Switch::Recommendations);
        site.activitypub &= !self.closes(Switch::Activitypub);
        site.post_video &= !self.closes(Switch::PostVideo);
        site.post_audio &= !self.closes(Switch::PostAudio);
        site.post_tags &= !self.closes(Switch::PostTags);
        site.post_search &= !self.closes(Switch::PostSearch);
        site.post_polls &= !self.closes(Switch::PostPolls);
        site.post_notices &= !self.closes(Switch::PostNotices);
        site.post_bookmarks &= !self.closes(Switch::PostBookmarks);
        site.profile_visibility = site.profile_visibility.min(self.visibility());
    }

    /// A separate, transient final layer. Keep the actual exception rows
    /// intact for the administrator, exports, comparisons and subsequent edits.
    /// The ordinary resolver still applies site ceilings and missing-profile
    /// denials after selecting this layer.
    pub(super) fn combine(
        &self,
        defaults: &Rows,
        profile: &Rows,
        exceptions: &Rows,
    ) -> Option<Rows> {
        if self.closed.is_empty() && self.words.is_empty() && self.limits.is_empty() {
            return None;
        }
        let mut result = exceptions.clone();
        for flag in &self.closed {
            let key = flag.spec().key;
            let prior = exceptions
                .get(key)
                .or_else(|| profile.get(key))
                .or_else(|| defaults.get(key));
            if prior.is_none_or(|v| v.as_bool() == Some(true)) {
                super::note(*flag);
                result.insert(key.to_owned(), Value::Bool(false));
            }
        }
        for word in catalog::WORDS {
            let Some(&cap) = self.words.get(word.key) else {
                continue;
            };
            let previous = exceptions
                .get(word.key)
                .or_else(|| profile.get(word.key))
                .or_else(|| defaults.get(word.key));
            let rank = |v: &str| word.choices.iter().position(|w| *w == v);
            // An invalid account value already means the most closed option.
            let before = previous.map_or(Some(0), |v| v.as_str().and_then(rank));
            if before.is_some_and(|i| rank(cap).is_some_and(|j| j > i)) {
                result.insert(word.key.to_owned(), Value::String(cap.to_owned()));
            }
        }
        for (&id, &ceiling) in &self.limits {
            let spec = id.spec();
            // Default profile numeric rows are ignored by the shared resolver.
            let previous = exceptions.get(spec.key).or_else(|| profile.get(spec.key));
            let limit = spec.for_account(previous.map(Value::to_string).as_deref(), ceiling);
            result.insert(spec.key.to_owned(), Value::from(limit));
        }
        Some(result)
    }
}
