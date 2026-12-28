mod apps;

use super::*;
use crate::limits::relay as max;
use prost::Message;

pub(crate) fn username(name: &str) -> bool {
    chars(name, max::ACCOUNT)
        && !name.trim().is_empty()
        && !name.contains('@')
        && !name.chars().any(char::is_control)
}

pub(crate) fn server(name: &str) -> bool {
    chars(name, max::SERVER) && !matches!(name, "" | "." | "..") && !name.contains('\0')
}

fn id(value: &[u8]) -> bool {
    value.len() == max::ROOM_ID
}

fn ids(values: &[Vec<u8>]) -> bool {
    values.len() <= max::EVENTS && values.iter().all(|value| id(value))
}

fn events(values: &[Vec<u8>]) -> bool {
    values.len() <= max::EVENTS
        && values
            .iter()
            .all(|value| !value.is_empty() && value.len() <= max::BODY)
}

fn frames(values: &[Vec<u8>]) -> bool {
    values.len() <= max::FRAMES
        && values
            .iter()
            .all(|v| !v.is_empty() && v.len() <= max::FRAME)
}

fn mime(value: &str) -> bool {
    value.len() <= max::MIME && value.bytes().all(|b| (0x20..=0x7e).contains(&b))
}

macro_rules! link_requests {
    ($($request:ty),+ $(,)?) => {
        $(impl Ranged for $request {
            fn in_range(&self) -> bool {
                !self.statement.is_empty() && self.statement.len() <= 64 * 1024
            }
        })+
    };
}

link_requests!(
    LinksServiceOfferRequest,
    LinksServiceDescribeRequest,
    LinksServiceAcceptRequest,
    LinksServicePauseRequest,
    LinksServiceEndRequest,
    LinksServiceSendRequest,
);

impl Ranged for Person {
    fn in_range(&self) -> bool {
        username(&self.username)
            && chars(&self.display_name, max::ACCOUNT)
            && (self.avatar_sha256.is_empty() || self.avatar_sha256.len() == SHA256_BYTES)
            && self.identicon_bg.is_none_or(|rgb| rgb <= 0xffffff)
    }
}

impl Ranged for JoinRequest {
    fn in_range(&self) -> bool {
        use join_request::How;
        username(&self.username)
            && server(&self.server)
            && self
                .person
                .as_ref()
                .is_some_and(|p| p.username == self.username && p.in_range())
            && match self.how.as_ref() {
                Some(How::Password(bytes)) => bytes.len() <= max::SECRET,
                Some(How::Code(code)) => code.len() <= max::SECRET,
                Some(How::Open(_)) | None => true,
            }
    }
}

impl Ranged for JoinResponse {
    fn in_range(&self) -> bool {
        short(&self.reason)
            && self.server.len() <= max::BODY
            && (self.bind_ik.is_empty() || self.bind_ik.len() == 32)
    }
}

impl Ranged for LeaveRequest {
    fn in_range(&self) -> bool {
        username(&self.username) && server(&self.server)
    }
}

impl Ranged for CallRequest {
    const REPEATED: &'static [(u32, usize)] = &[(3, max::PATH_PARAMS)];

    fn in_range(&self) -> bool {
        username(&self.username)
            && (1..=max::OPERATION).contains(&self.operation.len())
            && self
                .operation
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            && self.path.len() <= max::PATH_PARAMS
            && self
                .path
                .iter()
                .all(|(k, v)| short(k) && v.len() <= max::PATH_VALUE)
            && self.query.len() <= max::QUERY
            && !self.query.chars().any(char::is_control)
            && self.body.len() <= max::BODY
            && (self.once.is_empty() || self.once.len() == max::ONCE)
    }
}

impl Ranged for CallResponse {
    const REPEATED: &'static [(u32, usize)] = &[(3, 2)];

    fn in_range(&self) -> bool {
        (200..=599).contains(&self.status)
            && self.body.len() <= max::BODY
            && self.headers.len() <= 2
            && self
                .headers
                .iter()
                .all(|(name, value)| match name.as_str() {
                    "content-type" => matches!(
                        value.as_str(),
                        "application/json" | "application/json; charset=utf-8" | api::MEDIA_TYPE
                    ),
                    "retry-after" => {
                        value.len() <= 10
                            && value.bytes().all(|b| b.is_ascii_digit())
                            && value.parse::<u32>().is_ok()
                    }
                    _ => false,
                })
    }
}

impl Ranged for UploadRequest {
    fn in_range(&self) -> bool {
        username(&self.username)
            && server(&self.server)
            && self.upload.len() <= max::UPLOAD
            && self.data.len() <= max::BODY
            && self.name.len() <= max::FILENAME
            && mime(&self.mime)
            && self
                .offset
                .checked_add(self.data.len() as u64)
                .is_some_and(|end| end <= self.size && self.last == (end == self.size))
            && (self.last || !self.data.is_empty())
            && (self.offset == 0 || !self.upload.is_empty())
    }
}

impl Ranged for UploadResponse {
    fn in_range(&self) -> bool {
        self.upload.len() <= max::UPLOAD && self.media.is_none_or(|media| media > 0)
    }
}

impl Ranged for MediaRequest {
    fn in_range(&self) -> bool {
        username(&self.username)
            && self.media > 0
            && self.max as usize <= max::BODY
            && self.offset.checked_add(u64::from(self.max)).is_some()
    }
}

impl Ranged for MediaResponse {
    fn in_range(&self) -> bool {
        self.data.len() <= max::BODY
            && self.data.len() as u64 <= self.size
            && self.sha256.len() == SHA256_BYTES
            && mime(&self.mime)
    }
}

impl Ranged for RealtimeRequest {
    const REPEATED: &'static [(u32, usize)] = &[(1, max::FRAMES)];

    fn in_range(&self) -> bool {
        self.frames.len() <= max::FRAMES
            && self.frames.iter().all(|f| {
                username(&f.username)
                    && f.conn.len() == max::CONN
                    && (1..=max::FRAME).contains(&f.msg.len())
            })
    }
}

impl Ranged for RealtimeResponse {
    const REPEATED: &'static [(u32, usize)] = &[(1, max::FRAMES)];

    fn in_range(&self) -> bool {
        self.refused.len() <= max::FRAMES
            && self
                .refused
                .iter()
                .all(|r| (r.index as usize) < max::FRAMES && short(&r.reason))
    }
}

impl Ranged for PeopleRequest {
    const REPEATED: &'static [(u32, usize)] = &[(1, max::PEOPLE), (2, max::PEOPLE)];

    fn in_range(&self) -> bool {
        self.people.len() <= max::PEOPLE
            && self.people.iter().all(Ranged::in_range)
            && self.presence.len() <= max::PEOPLE
            && self.presence.iter().all(|p| username(&p.username))
    }
}

impl Ranged for BindRequest {
    fn in_range(&self) -> bool {
        username(&self.username) && server(&self.server) && self.binding.len() <= max::BINDING
    }
}

impl Ranged for Item {
    const REPEATED: &'static [(u32, usize)] = &[(3, max::TO)];

    fn in_range(&self) -> bool {
        self.seq != 0
            && (1..=max::BATCH).contains(&self.event.len())
            && (1..=max::TO).contains(&self.to.len())
            && self.to.iter().all(|conn| conn.len() == max::CONN)
    }
}

impl Ranged for PushRequest {
    const REPEATED: &'static [(u32, usize)] = &[(3, max::ITEMS)];

    fn check_child(_tag: u32, body: &[u8]) -> Result<(), Malformed> {
        check_counts::<Item>(body)
    }

    fn in_range(&self) -> bool {
        self.stream.len() == max::STREAM
            && self.epoch != 0
            && self.items.len() <= max::ITEMS
            && self.items.iter().all(Ranged::in_range)
            && self.encoded_len() <= max::BATCH
    }
}

impl Ranged for NoticeRequest {
    fn in_range(&self) -> bool {
        username(&self.username) && server(&self.server) && self.detail.len() <= max::NOTICE
    }
}

impl Ranged for PingDetail {
    fn in_range(&self) -> bool {
        self.channel > 0 && self.message > 0
    }
}

impl Ranged for OfferRequest {
    fn in_range(&self) -> bool {
        id(&self.room) && self.genesis.len() <= max::BODY && self.server.len() <= max::BODY
    }
}

impl Ranged for OfferResponse {
    fn in_range(&self) -> bool {
        short(&self.reason)
    }
}

impl Ranged for HeadsRequest {
    const REPEATED: &'static [(u32, usize)] = &[(2, max::EVENTS), (3, max::EVENTS)];

    fn in_range(&self) -> bool {
        id(&self.room) && ids(&self.acl) && ids(&self.content)
    }
}

impl Ranged for HeadsResponse {
    const REPEATED: &'static [(u32, usize)] = &[(2, max::EVENTS), (3, max::EVENTS)];

    fn in_range(&self) -> bool {
        ids(&self.acl) && ids(&self.content)
    }
}

impl Ranged for WantRequest {
    const REPEATED: &'static [(u32, usize)] = &[(2, max::EVENTS)];

    fn in_range(&self) -> bool {
        id(&self.room) && ids(&self.ids)
    }
}

impl Ranged for WantResponse {
    const REPEATED: &'static [(u32, usize)] = &[(2, max::EVENTS)];

    fn in_range(&self) -> bool {
        events(&self.events)
    }
}

impl Ranged for RoomsServicePushRequest {
    const REPEATED: &'static [(u32, usize)] = &[(2, max::EVENTS)];

    fn in_range(&self) -> bool {
        id(&self.room) && events(&self.events)
    }
}

impl Ranged for RoomsServicePushResponse {
    const REPEATED: &'static [(u32, usize)] =
        &[(1, max::EVENTS), (2, max::EVENTS), (3, max::EVENTS)];

    fn in_range(&self) -> bool {
        ids(&self.stored)
            && ids(&self.later)
            && ids(&self.refused)
            && self.stored.len() + self.later.len() + self.refused.len() <= max::EVENTS
    }
}

impl Ranged for ContentRequest {
    fn in_range(&self) -> bool {
        id(&self.room)
            && self.channel.len() <= max::PATH_VALUE
            && (self.before.is_empty() || id(&self.before))
            && self.limit as usize <= max::EVENTS
    }
}

impl Ranged for ContentResponse {
    const REPEATED: &'static [(u32, usize)] = &[(2, max::EVENTS)];

    fn in_range(&self) -> bool {
        events(&self.events) && (self.before.is_empty() || id(&self.before))
    }
}

impl Ranged for FileRequest {
    fn in_range(&self) -> bool {
        id(&self.room)
            && self.sha256.len() == SHA256_BYTES
            && self.max as usize <= max::BODY
            && self.offset.checked_add(u64::from(self.max)).is_some()
    }
}

impl Ranged for FileResponse {
    fn in_range(&self) -> bool {
        self.data.len() <= max::BODY && self.data.len() as u64 <= self.size
    }
}

impl Ranged for CheckpointRequest {
    fn in_range(&self) -> bool {
        id(&self.room) && (self.frontier.is_empty() || id(&self.frontier))
    }
}

impl Ranged for CheckpointResponse {
    fn in_range(&self) -> bool {
        self.data.len() <= max::BODY && (self.frontier.is_empty() || id(&self.frontier))
    }
}

impl Ranged for RoomsServiceRealtimeRequest {
    const REPEATED: &'static [(u32, usize)] = &[(2, max::FRAMES)];

    fn in_range(&self) -> bool {
        id(&self.room) && frames(&self.frames)
    }
}

impl Ranged for CustodyRequest {
    fn in_range(&self) -> bool {
        id(&self.room)
            && self.ik.len() == 32
            && self.keys.len() <= max::CUSTODY
            && self.record.len() <= max::CUSTODY
            && self.sig.len() <= max::CUSTODY
    }
}

impl Ranged for CustodyResponse {
    fn in_range(&self) -> bool {
        self.record.len() <= max::CUSTODY && self.sig.len() <= max::CUSTODY
    }
}

impl Ranged for RoomsServiceLeaveRequest {
    fn in_range(&self) -> bool {
        id(&self.room)
    }
}

impl Ranged for RoomsServiceLeaveResponse {
    fn in_range(&self) -> bool {
        // This reply contains only a boolean. The envelope bounds the body.
        true
    }
}
