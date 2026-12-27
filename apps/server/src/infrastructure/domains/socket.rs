//! An upgrade starts a new task. Carry just the domain id and shared
//! catalog, and switch to the session's domain after normal authentication.
use super::{Domain, Domains, current, request_id};
use crate::{state::AppState, ws::WsEvent};
use std::cell::Cell;
use std::sync::Arc;

tokio::task_local! {
    static SOCKET: SocketDomain;
}

pub(crate) struct SocketDomain {
    domains: Domains,
    id: Cell<i64>,
}

impl SocketDomain {
    pub(crate) fn capture(state: &AppState) -> Self {
        Self {
            domains: state.domains.clone(),
            id: Cell::new(request_id()),
        }
    }

    pub(crate) async fn run<F: Future>(self, f: F) -> F::Output {
        SOCKET.scope(self, super::caps::socket(f)).await
    }
}

pub(super) fn selected() -> Option<Arc<Domain>> {
    SOCKET
        .try_with(|s| s.domains.snapshot().by_id.get(&s.id.get()).cloned())
        .ok()
        .flatten()
}

pub(crate) fn socket_session(id: Option<i64>) -> bool {
    SOCKET
        .try_with(|socket| {
            let catalog = socket.domains.snapshot();
            let Some(primary) = &catalog.primary else {
                return true;
            };
            let id = id.unwrap_or(primary.id);
            if !catalog.by_id.contains_key(&id) {
                return false;
            }
            socket.id.set(id);
            true
        })
        .unwrap_or(true)
}

pub(crate) fn socket_active() -> bool {
    SOCKET
        .try_with(|s| s.id.get() == 0 || s.domains.snapshot().by_id.contains_key(&s.id.get()))
        .unwrap_or(true)
}

/// Only the outgoing frame is customized. The original site event is also
/// used for local cache invalidation and must not acquire one socket's values.
pub(crate) async fn socket_event(state: &AppState, event: &WsEvent) -> Option<WsEvent> {
    let domain = current()?;
    if domain.settings.is_empty() && domain.assets.is_empty() && !super::caps::bound() {
        return None;
    }
    match event {
        WsEvent::SettingsChanged { settings } => Some(WsEvent::SettingsChanged {
            settings: super::public_settings(state, settings.clone()).await,
        }),
        WsEvent::BrandChanged { .. } => Some(WsEvent::BrandChanged {
            brand: super::brand_for(state).await.view(),
        }),
        _ => None,
    }
}
