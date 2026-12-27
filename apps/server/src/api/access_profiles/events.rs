//! Publish only after commit. The name selects a fanout topic and the
//! immutable uid prevents delivery to a later account with the same name.
use crate::ws::WsEvent;
use rchat_wire::event::PolicyScope;

pub(crate) fn account(uid: i64, username: &str) -> WsEvent {
    WsEvent::PolicyChanged {
        scope: PolicyScope::Account,
        uid: Some(uid),
        username: Some(username.to_owned()),
        profile_id: None,
    }
}

pub(crate) fn profile(id: i64, default: bool) -> WsEvent {
    if default {
        return all();
    }
    WsEvent::PolicyChanged {
        scope: PolicyScope::Profile,
        profile_id: Some(id),
        username: None,
        uid: None,
    }
}

pub(crate) fn all() -> WsEvent {
    WsEvent::PolicyChanged {
        scope: PolicyScope::All,
        profile_id: None,
        username: None,
        uid: None,
    }
}

pub(crate) fn admin(uid: i64, username: &str, admin: bool) -> WsEvent {
    WsEvent::SiteAdminChanged {
        uid: Some(uid),
        username: Some(username.to_owned()),
        admin,
    }
}
