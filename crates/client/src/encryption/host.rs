use super::{files::Files, network::Network};
use crate::{Client, Error, Result};
use rchat_e2ee::device::{
    api::{Directory, ReAuth},
    core::Core,
    host::{Host, Local, Reauth},
    sync::{Event, Hooks, Site},
};
use rchat_settings::{
    Number,
    items::{E2EE_CATCHUP_MAX_MIB, E2EE_KEYPACKAGE_DAYS, E2EE_KEYPACKAGES_PER_DEVICE},
};
use std::{cell::RefCell, rc::Rc, time::Duration};

pub(super) struct Native {
    pub files: Files,
    pub net: Network,
}

impl Host for Native {
    type Store = Files;
    type Vault = Files;
    type Net = Network;

    fn store(&self) -> &Files {
        &self.files
    }
    fn vault(&self) -> &Files {
        &self.files
    }
    fn net(&self) -> &Network {
        &self.net
    }
    fn now_ms(&self) -> u64 {
        self.net.0.server_time_ms().max(0) as u64
    }
    fn device_now_ms(&self) -> u64 {
        self.net.0.now_ms().max(0) as u64
    }
    fn random(&self, out: &mut [u8]) {
        rchat_crypto::random::fill(out).expect("the operating system must provide randomness")
    }
}

pub(super) struct Confirmation(pub crate::api::ReAuthBody);

impl Reauth for Confirmation {
    async fn reauth(&self) -> std::result::Result<ReAuth, Local> {
        serde_json::to_value(&self.0)
            .map(ReAuth)
            .map_err(|_| Local::new("invalid confirmation"))
    }
}

pub(super) async fn discovery(client: &Client) -> Result<Site> {
    let info = client.api().instance().send().await?.value;
    if !info.e2ee {
        return Err(Error::Encrypted);
    }
    let limits = info.limits.e2ee.ok_or(Error::Decode)?;
    let settings = client.api().get_settings().send().await?.value;
    let accepts =
        |setting: &Number<u32>, value: i64| (setting.min()..=setting.max()).contains(&value);
    if !accepts(&E2EE_KEYPACKAGES_PER_DEVICE, limits.keypackages_per_device)
        || !accepts(&E2EE_KEYPACKAGE_DAYS, limits.keypackage_days)
        || !accepts(&E2EE_CATCHUP_MAX_MIB, limits.catchup_max_mib)
    {
        return Err(Error::Decode);
    }
    Ok(Site {
        host: info.host.to_ascii_lowercase(),
        ds_key: info.e2ee_ds_key.flatten(),
        compliance_key: settings.e2ee_compliance_key,
        catchup_max_mib: limits.catchup_max_mib as u64,
        keypackages_per_device: limits.keypackages_per_device as u32,
        keypackage_days: limits.keypackage_days as u32,
    })
}

pub(super) struct Driver {
    pub core: Rc<Core<Native>>,
    pub site: RefCell<Site>,
}

impl Hooks for Driver {
    type Trust = Core<Native>;
    fn site(&self) -> Site {
        self.site.borrow().clone()
    }
    async fn refresh_site(&self) {
        if let Ok(site) = discovery(&self.core.host().net.0).await {
            *self.site.borrow_mut() = site;
        }
    }
    fn trust(&self) -> &Self::Trust {
        &self.core
    }
    async fn saw_directory(&self, username: &str, dir: &Directory) {
        let _ = self.core.see_trust(username, dir).await;
    }
    fn emit(&self, _: Event) {}
    async fn wait(&self, ms: u64) {
        tokio::time::sleep(Duration::from_millis(ms)).await;
    }
    fn random(&self) -> f64 {
        rand::random()
    }
}
