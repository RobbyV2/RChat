use serde::{Deserialize, Serialize};

/// Why someone was pinged.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(rename_all = "lowercase")]
pub enum PingKind {
    /// `@username` in a message.
    Mention,
    /// A reply to the recipient's message.
    Reply,
    /// A reaction to the recipient's message.
    Reaction,
    /// A friend request from `actor` (scope `friends`, no message).
    #[serde(rename = "friend_request")]
    FriendRequest,
    /// `actor` accepted the recipient's friend request (scope `friends`, no message).
    #[serde(rename = "friend_accept")]
    FriendAccept,
}

impl PingKind {
    pub fn as_str(self) -> &'static str {
        match self {
            PingKind::Mention => "mention",
            PingKind::Reply => "reply",
            PingKind::Reaction => "reaction",
            PingKind::FriendRequest => "friend_request",
            PingKind::FriendAccept => "friend_accept",
        }
    }
}

/// Who a group mention addresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(rename_all = "lowercase")]
pub enum GroupKind {
    /// `@everyone`: every member who can view the channel.
    Everyone,
    /// `@here`: the members who were online and could view the channel when it was sent.
    Here,
    /// `@role name`: the members with the role who can view the channel.
    Role,
}

impl GroupKind {
    pub fn as_str(self) -> &'static str {
        match self {
            GroupKind::Everyone => "everyone",
            GroupKind::Here => "here",
            GroupKind::Role => "role",
        }
    }

    pub fn parse(s: &str) -> Option<GroupKind> {
        match s {
            "everyone" => Some(GroupKind::Everyone),
            "here" => Some(GroupKind::Here),
            "role" => Some(GroupKind::Role),
            _ => None,
        }
    }
}
