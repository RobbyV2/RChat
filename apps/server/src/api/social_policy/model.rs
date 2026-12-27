//! Personal choices are separate from effective permissions. A disabled
//! site or account switch can never be re-enabled by a saved preference.

use crate::api::{ApiError, Settings};
use rchat_access_policy::{Effective, Switch};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Effective controls for hosted posts, timelines and external delivery.
#[derive(Default, Clone, Copy, Debug, Serialize, ToSchema)]
pub(crate) struct SocialPolicy {
    /// The site and the account allow hosted profile posts.
    pub(crate) profile_posts: bool,
    /// Allow signed-out readers to see eligible public posts.
    pub(crate) guest_posts: bool,
    /// Allow posts explicitly marked public to appear outside a private profile.
    pub(crate) public_posts: bool,
    /// Allow media on hosted profile posts.
    pub(crate) post_media: bool,
    /// Include eligible public posts in the profile RSS feed.
    pub(crate) post_rss: bool,
    /// Allow profile follows.
    pub(crate) post_follows: bool,
    /// Allow replies to eligible profile posts.
    pub(crate) post_replies: bool,
    /// Allow sharing eligible posts as boosts.
    pub(crate) post_boosts: bool,
    /// Allow favorites on eligible profile posts.
    pub(crate) post_favorites: bool,
    /// Show social timelines to this account.
    pub(crate) social_feed: bool,
    /// Allow the account to choose a personalized order.
    pub(crate) social_ranking: bool,
    /// Include eligible recommendations in the account's personalized timeline.
    pub(crate) recommendations: bool,
    /// Allow this account to use ActivityPub. No publication is implied.
    pub(crate) activitypub: bool,
    /// Allow video attachments when post media is available.
    pub(crate) post_video: bool,
    /// Allow audio attachments when post media is available.
    pub(crate) post_audio: bool,
    /// Allow hashtags and topics on hosted profile posts.
    pub(crate) post_tags: bool,
    /// Allow text search over visible posts. Topic search also requires tags.
    pub(crate) post_search: bool,
    /// Allow polls and votes on eligible posts.
    pub(crate) post_polls: bool,
    /// Receive activity notices for hosted posts.
    pub(crate) post_notices: bool,
    /// Allow private bookmarks for visible posts.
    pub(crate) post_bookmarks: bool,
    /// Allow eligible public posts that the author selected to be recommended.
    pub(crate) recommend_posts: bool,
    /// Consent to syndicating explicitly selected public posts through ActivityPub.
    pub(crate) activitypub_publish: bool,
    /// Consent to receiving eligible remote ActivityPub content.
    pub(crate) activitypub_receive: bool,
    /// Use chronological order by default. Always available while the feed is enabled.
    pub(crate) chronological: bool,
    /// Personal choices before instance, profile and domain restrictions.
    pub(crate) preferences: SocialPreferences,
    /// Which personal choices the current site and account policy permit.
    pub(crate) allowed: SocialPreferences,
}

// A null boolean is a malformed request. Omission has no effect.
fn boolean<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<bool>, D::Error> {
    bool::deserialize(deserializer).map(Some)
}

// The response, sparse PATCH and persisted defaults must use identical keys.
macro_rules! preferences {
    ($($field:ident = $initial:literal, $help:literal;)+) => {
        /// Saved personal choices or the maximum permissions available to this account.
        #[derive(Clone, Copy, Debug, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
        #[serde(deny_unknown_fields)]
        pub(crate) struct SocialPreferences {
            $(
                #[doc = $help]
                #[schema(required = true)]
                pub(crate) $field: bool,
            )+
        }

        impl Default for SocialPreferences {
            fn default() -> Self {
                Self { $($field: $initial,)+ }
            }
        }

        /// Personal choices to change. Supply one or more booleans and omit unchanged fields.
        #[derive(Default, Deserialize, ToSchema)]
        #[serde(deny_unknown_fields)]
        pub(crate) struct SocialPolicyPatch {
            $(
                #[doc = $help]
                #[serde(default, deserialize_with = "boolean")]
                #[schema(value_type = bool, required = false)]
                $field: Option<bool>,
            )+
        }

        impl SocialPolicyPatch {
            fn merge(
                &self,
                mut current: SocialPreferences,
                allowed: &SocialPreferences,
            ) -> Result<SocialPreferences, ApiError> {
                let mut submitted = false;
                $(
                    if let Some(value) = self.$field {
                        submitted = true;
                        if value && !current.$field && !allowed.$field {
                            return Err(ApiError::invalid(
                                "This setting is unavailable for your account",
                                stringify!($field),
                            ));
                        }
                        current.$field = value;
                    }
                )+
                if !submitted {
                    return Err(ApiError::invalid("Choose at least one setting", "preferences"));
                }
                Ok(current)
            }
        }
    };
}

preferences! {
    guest_posts = true, "Allow signed-out readers to see eligible public posts.";
    public_posts = true, "Allow posts explicitly marked public to appear outside a private profile.";
    post_media = true, "Allow media on hosted profile posts.";
    post_rss = true, "Include eligible public posts in the profile RSS feed.";
    post_follows = true, "Allow profile follows.";
    post_replies = true, "Allow replies to eligible profile posts.";
    post_boosts = true, "Allow sharing eligible posts as boosts.";
    post_favorites = true, "Allow favorites on eligible profile posts.";
    social_feed = true, "Show social timelines to this account.";
    social_ranking = true, "Allow the account to choose a personalized order.";
    recommendations = true, "Include eligible recommendations in the account's personalized timeline.";
    activitypub = false, "Allow this account to use ActivityPub. No publication is implied.";
    post_video = true, "Allow video attachments when post media is available.";
    post_audio = true, "Allow audio attachments when post media is available.";
    post_tags = true, "Allow hashtags and topics on hosted profile posts.";
    post_search = true, "Allow text search over visible posts. Topic search also requires tags.";
    post_polls = true, "Allow polls and votes on eligible posts.";
    post_notices = true, "Receive activity notices for hosted posts.";
    post_bookmarks = true, "Allow private bookmarks for visible posts.";
    recommend_posts = false, "Allow eligible public posts that the author selected to be recommended.";
    activitypub_publish = false, "Consent to syndicating explicitly selected public posts through ActivityPub.";
    activitypub_receive = false, "Consent to receiving eligible remote ActivityPub content.";
    chronological = true, "Use chronological order by default. Always available while the feed is enabled.";
}

impl SocialPolicyPatch {
    pub(super) fn apply(
        self,
        current: SocialPreferences,
        allowed: &SocialPreferences,
    ) -> Result<SocialPreferences, ApiError> {
        let mut next = self.merge(current, allowed)?;
        if !next.activitypub {
            if self.activitypub_publish == Some(true) || self.activitypub_receive == Some(true) {
                return Err(ApiError::invalid("Enable ActivityPub first", "activitypub"));
            }
            // Revoking ActivityPub also revokes both individual grants.
            next.activitypub_publish = false;
            next.activitypub_receive = false;
        }
        if !next.public_posts || !next.guest_posts {
            if self.activitypub_publish == Some(true) {
                return Err(ApiError::invalid(
                    "Public posts and guest viewing are required to publish remotely",
                    "activitypub_publish",
                ));
            }
            if self.recommend_posts == Some(true) {
                return Err(ApiError::invalid(
                    "Public posts and guest viewing are required for recommendations",
                    "recommend_posts",
                ));
            }
            next.activitypub_publish = false;
            next.recommend_posts = false;
        }
        if self.chronological == Some(false) && (!allowed.social_ranking || !next.social_ranking) {
            return Err(ApiError::invalid(
                "Personalized ranking is unavailable",
                "chronological",
            ));
        }
        if !next.social_ranking {
            next.chronological = true;
        }
        Ok(next)
    }
}

impl SocialPolicy {
    pub(super) fn resolve(
        site: &Settings,
        account: Option<&Effective>,
        prefs: SocialPreferences,
    ) -> Self {
        let on = |flag, setting: bool| setting && account.is_none_or(|a| a.enabled(flag));
        let profile_posts = on(Switch::ProfilePosts, site.profile_posts);
        let mut allowed = SocialPreferences {
            guest_posts: profile_posts && on(Switch::GuestPosts, site.guest_posts),
            public_posts: profile_posts && on(Switch::PublicPosts, site.public_posts),
            post_media: profile_posts && on(Switch::PostMedia, site.post_media),
            post_rss: profile_posts && on(Switch::PostRss, site.post_rss),
            post_follows: profile_posts && on(Switch::PostFollows, site.post_follows),
            post_replies: profile_posts && on(Switch::PostReplies, site.post_replies),
            post_boosts: profile_posts && on(Switch::PostBoosts, site.post_boosts),
            post_favorites: profile_posts && on(Switch::PostFavorites, site.post_favorites),
            social_feed: profile_posts && on(Switch::SocialFeed, site.social_feed),
            social_ranking: profile_posts && on(Switch::SocialRanking, site.social_ranking),
            recommendations: profile_posts && on(Switch::Recommendations, site.recommendations),
            activitypub: profile_posts && on(Switch::Activitypub, site.activitypub),
            post_video: profile_posts && on(Switch::PostVideo, site.post_video),
            post_audio: profile_posts && on(Switch::PostAudio, site.post_audio),
            post_tags: profile_posts && on(Switch::PostTags, site.post_tags),
            post_search: profile_posts && on(Switch::PostSearch, site.post_search),
            post_polls: profile_posts && on(Switch::PostPolls, site.post_polls),
            post_notices: profile_posts && on(Switch::PostNotices, site.post_notices),
            post_bookmarks: profile_posts && on(Switch::PostBookmarks, site.post_bookmarks),
            recommend_posts: false,
            activitypub_publish: false,
            activitypub_receive: false,
            chronological: true,
        };
        allowed.guest_posts &= allowed.public_posts
            && site.guests_enabled
            && crate::infrastructure::domains::guests_allowed();
        allowed.post_rss &= allowed.guest_posts;
        allowed.post_video &= allowed.post_media;
        allowed.post_audio &= allowed.post_media;
        allowed.social_ranking &= allowed.social_feed;
        allowed.recommendations &= allowed.social_ranking;
        allowed.recommend_posts = allowed.guest_posts && allowed.recommendations;
        allowed.activitypub_publish = allowed.activitypub && allowed.guest_posts;
        allowed.activitypub_receive = allowed.activitypub;
        let mut effective = Self {
            profile_posts,
            guest_posts: allowed.guest_posts && prefs.guest_posts,
            public_posts: allowed.public_posts && prefs.public_posts,
            post_media: allowed.post_media && prefs.post_media,
            post_rss: allowed.post_rss && prefs.post_rss,
            post_follows: allowed.post_follows && prefs.post_follows,
            post_replies: allowed.post_replies && prefs.post_replies,
            post_boosts: allowed.post_boosts && prefs.post_boosts,
            post_favorites: allowed.post_favorites && prefs.post_favorites,
            social_feed: allowed.social_feed && prefs.social_feed,
            social_ranking: allowed.social_ranking && prefs.social_ranking,
            recommendations: allowed.recommendations && prefs.recommendations,
            activitypub: allowed.activitypub && prefs.activitypub,
            post_video: allowed.post_video && prefs.post_video,
            post_audio: allowed.post_audio && prefs.post_audio,
            post_tags: allowed.post_tags && prefs.post_tags,
            post_search: allowed.post_search && prefs.post_search,
            post_polls: allowed.post_polls && prefs.post_polls,
            post_notices: allowed.post_notices && prefs.post_notices,
            post_bookmarks: allowed.post_bookmarks && prefs.post_bookmarks,
            recommend_posts: allowed.recommend_posts && prefs.recommend_posts,
            activitypub_publish: allowed.activitypub_publish && prefs.activitypub_publish,
            activitypub_receive: allowed.activitypub_receive && prefs.activitypub_receive,
            chronological: allowed.chronological && prefs.chronological,
            preferences: prefs,
            allowed,
        };
        effective.guest_posts &= effective.public_posts;
        effective.post_rss &= effective.guest_posts;
        effective.post_video &= effective.post_media;
        effective.post_audio &= effective.post_media;
        effective.social_ranking &= effective.social_feed;
        effective.recommendations &= effective.social_ranking;
        effective.recommend_posts &= effective.guest_posts;
        effective.activitypub_publish &= effective.activitypub && effective.guest_posts;
        effective.activitypub_receive &= effective.activitypub;
        effective.chronological |= !effective.social_ranking;
        effective
    }
}
