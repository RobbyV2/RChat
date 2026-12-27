//! The class of each API request: what a trust token pays for it. A route without a line here
//! is a read or a write by its method, which needs a token.

use axum::http::Method;

/// Why a route needs no token.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Why {
    /// A client reads it before it can solve.
    Bootstrap,
    /// Another service calls it and can't solve. Its path or its own token is the credential.
    OtherService,
    /// A browser navigation, which carries no header.
    Navigation,
    /// An image a page loads by its address, which carries no header.
    Image,
    /// The API documents, behind their own token.
    Docs,
    /// A socket with its own ticket and caps, whose upgrade carries no header.
    Socket,
}

impl Why {
    pub fn word(self) -> &'static str {
        match self {
            Why::Bootstrap => "bootstrap",
            Why::OtherService => "other_service",
            Why::Navigation => "navigation",
            Why::Image => "image",
            Why::Docs => "docs",
            Why::Socket => "socket",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Read,
    Write,
    Create,
    Search,
    Upload,
    /// Paid by callers without a session. With one, the request needs no token.
    Media,
    /// The socket pays in its first frame and then rent.
    Realtime,
    /// A single charge when issuing a relay ticket.
    RelayTicket,
    Signin,
    /// A sign-in class request that spends every attempt its token has left.
    Register,
    Bulk(BulkRoute),
    Exempt(Why),
}

/// Where the gate reads the size of a bulk request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BulkRoute {
    Messages,
    MediaBatch,
    MediaRange,
    Changes,
    SingleChange,
}

impl Class {
    /// The name in the class settings and the cost table. Sign-up is in the sign-in class.
    pub fn word(self) -> &'static str {
        match self {
            Class::Read => "read",
            Class::Write => "write",
            Class::Create => "create",
            Class::Search => "search",
            Class::Upload => "upload",
            Class::Media => "media",
            Class::Realtime | Class::RelayTicket => "realtime",
            Class::Signin | Class::Register => "signin",
            Class::Bulk(_) => "bulk",
            Class::Exempt(_) => "exempt",
        }
    }
}

/// The class of `method` on `path`, the path under the API root (`/servers/lobby/channels`).
pub fn classify(method: &Method, path: &str) -> Class {
    let segments: Vec<&str> = path
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    let read = matches!(*method, Method::GET | Method::HEAD);
    let post = *method == Method::POST;
    let put = *method == Method::PUT;
    match (read, post, put, segments.as_slice()) {
        (true, _, _, ["health" | "ready" | "instance" | "settings" | "brand"])
        | (true, _, _, ["auth", "words", _] | ["network", "self"])
        | (_, _, _, ["pow", ..]) => Class::Exempt(Why::Bootstrap),
        (_, _, _, ["webhooks", _, _] | ["webhooks", _, _, "messages", _])
        | (_, true, _, ["auth", "oidc", _, "backchannel_logout"])
        | (true, _, _, ["internal", "bridge", "link"]) => Class::Exempt(Why::OtherService),
        (_, true, _, ["p2p", "hooks", _, last]) if *last != "token" => {
            Class::Exempt(Why::OtherService)
        }
        (true, _, _, ["auth", "oidc", _, "start" | "callback"] | ["widgets", _, "framing"]) => {
            Class::Exempt(Why::Navigation)
        }
        (
            true,
            _,
            _,
            ["applications", _, "icon"]
            | ["avatars", _]
            | ["avatars", _, _]
            | ["avatars", _, _, "animated"],
        ) => Class::Exempt(Why::Image),
        (true, _, _, ["openapi.json"] | ["swagger-ui", ..]) => Class::Exempt(Why::Docs),
        (true, _, _, ["sfu", "ws"] | ["move", "relay"] | ["p2p", "pipe"] | ["relay", "stream"]) => {
            Class::Exempt(Why::Socket)
        }
        (true, _, _, ["ws"] | ["ws", "g", _]) => Class::Realtime,
        (_, true, _, ["relay", "ticket"]) => Class::RelayTicket,
        (true, _, _, ["bulk", "media", _]) => Class::Bulk(BulkRoute::MediaRange),
        (true, _, _, ["bulk", _, "messages"]) => Class::Bulk(BulkRoute::Messages),
        (true, _, _, ["bulk", _, "changes"]) => Class::Bulk(BulkRoute::SingleChange),
        (_, true, _, ["bulk", "media"]) => Class::Bulk(BulkRoute::MediaBatch),
        (_, true, _, ["bulk", "changes"]) => Class::Bulk(BulkRoute::Changes),
        (_, true, _, ["auth", "register"]) => Class::Register,
        (
            _,
            true,
            _,
            ["auth", "login" | "recovery" | "move" | "second_factor"]
            | ["auth", "recovery", "challenge"]
            | ["auth", "registration", "check"]
            | ["auth", "handoff"]
            | ["auth", "oidc" | "forward" | "handoff", "exchange"]
            | ["auth", "oidc", "exchange", "confirmation"]
            | ["servers", _, "guest_access"]
            | ["widgets", _, "guest-access"],
        ) => Class::Signin,
        (
            true,
            _,
            _,
            ["search" | "server_search"]
            | ["users" | "gifs", "search"]
            | ["p2p", "listing_search"]
            | ["servers", _, "available"]
            | ["servers", _, "members", "search"],
        ) => Class::Search,
        (
            true,
            _,
            _,
            ["media", _]
            | ["users", _, "posts", _, "media"]
            | ["remote", _, "media", _]
            | ["messages", _, "embeds", _, "image"]
            | ["link_previews", "image"]
            | ["gifs", "file"],
        ) => Class::Media,
        // The request body carries filters only. This route never writes.
        (_, true, _, ["apps", _, "query"]) => Class::Read,
        (_, true, _, ["apps", _, "sheets", _, "import"])
        | (_, true, _, ["media"] | ["remote", _, "media"])
        | (
            _,
            _,
            true,
            ["me", "p2p_backup", _]
            | ["me", "avatar"]
            | ["applications", _, "icon"]
            | ["servers", _, "icon"]
            | ["servers", _, "profile", "avatar"],
        ) => Class::Upload,
        (
            _,
            true,
            _,
            ["applications" | "servers" | "dms" | "config_shares" | "reports"]
            | ["servers" | "dms", _, "apps"]
            | ["me", "tokens"]
            | ["friends", "requests"]
            | ["messages", "bulk_delete"]
            | ["bridge", "join"]
            | ["p2p", "hooks" | "out_hooks"]
            | ["p2p", "hooks", _, "token"]
            | ["p2p", "out_hooks", _, "secret" | "test"]
            | [
                "servers",
                _,
                "channels" | "categories" | "separators" | "roles" | "passwords" | "webhooks"
                | "outgoing_webhooks" | "widgets" | "automations" | "join",
            ]
            | ["servers", _, "webhooks", _, "token"]
            | ["servers", _, "outgoing_webhooks", _, "secret" | "test"],
        ) => Class::Create,
        (true, _, _, _) => Class::Read,
        (false, _, _, _) => Class::Write,
    }
}

#[cfg(test)]
mod tests;
