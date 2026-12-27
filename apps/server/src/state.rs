use std::sync::Arc;

use s3::Bucket;

use crate::bus::Bus;
use crate::db::Db;
use crate::instance::Instance;
use crate::limits::Limits;
use crate::ws::Hub;

#[derive(Clone)]
pub struct AppState {
    pub(crate) hidden: crate::infrastructure::hidden::Config,
    pub(crate) waku: crate::infrastructure::waku::Config,
    pub(crate) filecoin: crate::infrastructure::stores::tiers::warm::Provider,
    pub(crate) ipfs: crate::infrastructure::stores::public::Kubo,
    pub(crate) mesh_downlink: bool,
    pub(crate) domains: crate::infrastructure::domains::Domains,
    pub(crate) cards: crate::infrastructure::cards::Config,
    pub(crate) copy_config: Arc<crate::infrastructure::CopyConfig>,
    pub db: Db,
    pub hub: Hub,
    pub(crate) app_signals: Arc<crate::api::apps::Signals>,
    pub(crate) app_pools: crate::api::apps::placement::Pools,
    pub(crate) remote_streams: Arc<crate::fed::servers::stream::Runtime>,
    pub s3: Option<crate::config::MediaStore>,
    pub(crate) named_stores: Arc<crate::infrastructure::placement::buckets::Stores>,
    pub bus: Option<Bus>,
    reader: Db,
    pub(crate) replicas: Arc<crate::db::replica::Replicas>,
    pub instance: Arc<Instance>,
    pub limits: Arc<Limits>,
    pub sso: Arc<crate::sso::Sso>,
    pub(crate) session_locations: Option<Arc<maxminddb::Reader<Vec<u8>>>>,
    pub crypt: Arc<crate::crypt::ring::Ring>,
    pub(crate) push: Arc<crate::api::push::Runtime>,
    pub(crate) follows: Arc<crate::api::follows::Runtime>,
    pub(crate) bridge: Arc<crate::api::bridge::Runtime>,
    pub(crate) moves: Arc<crate::api::device_move::Runtime>,
    pub(crate) registration: Arc<crate::api::registration::Attempts>,
    pub(crate) protection_counts: Arc<crate::api::admin_users::protection_counts::CountCache>,
    pub(crate) trust: Arc<crate::api::trust::TrustState>,
    pub(crate) proxy: Arc<crate::api::applications::proxy::Config>,
    pub(crate) proxy_assertions: Arc<crate::api::oauth::proxy::Assertions>,
    pub(crate) oauth_keys: Arc<crate::api::oauth::keys::Cache>,
    pub automations: Arc<crate::automations::Runtime>,
    pub(crate) server_plugins: Option<Arc<crate::server_plugins::Runtime>>,
    pub clock: crate::clock::Clock,
    /// The compliance archive, on the copy that runs the compliance service.
    pub(crate) compliance: Option<Arc<crate::e2ee::compliance::Archive>>,
    /// The media server, on the copy that runs it.
    pub(crate) sfu: Option<Arc<crate::sfu::Sfu>>,
    pub(crate) relay: Option<Arc<crate::relay::Relay>>,
}

impl AppState {
    pub fn new(
        db: Db,
        hub: Hub,
        s3: Option<crate::config::MediaStore>,
        bus: Option<Bus>,
        instance: Arc<Instance>,
    ) -> AppState {
        let reader = crate::db::reader(&db);
        let crypt = crate::db::ring(&db);
        let limits = Arc::new(crate::db::opened_limits(&db));
        AppState {
            mesh_downlink: false,
            hidden: Default::default(),
            waku: Default::default(),
            filecoin: Default::default(),
            ipfs: Default::default(),
            domains: Default::default(),
            cards: Default::default(),
            copy_config: Arc::default(),
            db,
            hub,
            s3,
            named_stores: Default::default(),
            bus,
            reader,
            replicas: Arc::default(),
            instance,
            limits: limits.clone(),
            sso: Arc::new(crate::sso::Sso::off()),
            session_locations: None,
            crypt,
            push: Arc::default(),
            follows: Arc::default(),
            bridge: Arc::default(),
            moves: Arc::default(),
            trust: Arc::default(),
            oauth_keys: Arc::default(),
            proxy: Arc::default(),
            proxy_assertions: Arc::default(),
            registration: Arc::default(),
            app_signals: Arc::default(),
            app_pools: Default::default(),
            remote_streams: Arc::default(),
            protection_counts: Arc::default(),
            automations: Arc::default(),
            server_plugins: None,
            clock: crate::clock::Clock::system(),
            compliance: None,
            sfu: None,
            relay: None,
        }
        .with_limits(limits)
    }

    /// The same state under `limits`. Its hub also takes their realtime part; the last state
    /// built on a hub sets the hub's limits.
    pub fn with_limits(self, limits: Arc<Limits>) -> AppState {
        self.hub.set_limits(limits.ws_limits());
        AppState { limits, ..self }
    }

    pub fn with_sso(self, sso: Arc<crate::sso::Sso>) -> Self {
        Self { sso, ..self }
    }

    /// The same state with the compliance service's archive.
    pub fn with_compliance(self, archive: Arc<crate::e2ee::compliance::Archive>) -> Self {
        Self {
            compliance: Some(archive),
            ..self
        }
    }

    /// The same state with the media server `sfu`.
    pub fn with_sfu(self, sfu: Option<Arc<crate::sfu::Sfu>>) -> Self {
        Self { sfu, ..self }
    }

    /// The same state on `clock`.
    pub fn with_clock(self, clock: crate::clock::Clock) -> Self {
        Self { clock, ..self }
    }

    pub fn with_crypt(self, crypt: Arc<crate::crypt::ring::Ring>) -> Self {
        Self { crypt, ..self }
    }

    /// Pins the credentials for one operation without blocking their renewal.
    pub(crate) fn bucket(&self) -> Option<Arc<Bucket>> {
        self.s3.as_ref().map(crate::config::MediaStore::current)
    }

    pub fn read(&self) -> Db {
        self.reader.clone()
    }

    pub(crate) async fn replica<'a, T, F>(
        &'a self,
        read: impl Fn(&'a Db) -> F,
    ) -> Result<T, crate::api::ApiError>
    where
        F: Future<Output = Result<T, crate::api::ApiError>>,
    {
        self.replicas.read(&self.reader, read).await
    }

    /// Pin the reader for a request. Public exports need the current primary
    /// when checking a visibility or consent change against the author's post.
    pub fn with_reader(self, reader: Db) -> AppState {
        AppState { reader, ..self }
    }

    /// The same state for another instance identity (its own addresses).
    #[cfg(test)]
    pub fn with_instance(self, instance: Arc<Instance>) -> AppState {
        AppState { instance, ..self }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::AppState;
    use crate::api::test_util::{done, temp_state};
    use crate::limits::Limits;

    #[tokio::test]
    async fn the_hub_takes_the_state_limits_and_the_pool_keeps_none() {
        let (state, path) = temp_state("state_limits").await;
        let limits = Arc::new(Limits {
            guest_grant_days: 2,
            voice_room_max: 3,
            ws_sockets_per_ip: 7,
            ..Limits::default()
        });
        let state = state.with_limits(limits.clone());
        assert_eq!(state.hub.limits(), limits.ws_limits());
        assert_eq!(state.hub.limits().voice_room_max, 3);
        let fresh = AppState::new(
            state.db.clone(),
            state.hub.clone(),
            None,
            None,
            state.instance.clone(),
        );
        let opened = crate::db::opened_limits(&state.db);
        assert_eq!(*fresh.limits, opened);
        assert_eq!(fresh.hub.limits(), opened.ws_limits());
        assert_eq!(state.limits, limits, "the first state keeps its own");
        done(fresh, path).await;
    }
}
