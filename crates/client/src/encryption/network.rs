use crate::{Client, Error, RawBody};
use rchat_e2ee::device::{
    api,
    host::{Answer, Local, Net, NetError},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(super) struct Network(pub(super) Client, pub(super) Option<String>);

fn failed(error: Error) -> NetError {
    match error {
        Error::Api(e) => NetError::Status(e.api.status),
        _ => NetError::Local(Local::new("device request failed")),
    }
}

impl Network {
    async fn request(
        &self,
        name: &str,
        path: Option<(&str, String)>,
        query: Value,
        body: RawBody,
    ) -> Answer<Vec<u8>> {
        let parts: BTreeMap<String, String> =
            path.into_iter().map(|(k, v)| (k.into(), v)).collect();
        let call = self
            .0
            .api()
            .call(name, &parts, &query, body)
            .map_err(failed)?;
        Ok(call.send().await.map_err(failed)?.value)
    }
}

macro_rules! result {
    ([], $bytes:expr) => {{
        let _ = $bytes;
        Ok(())
    }};
    ([$t:ty], $bytes:expr) => {
        crate::call::json::<$t>($bytes).map_err(failed)
    };
}

macro_rules! routes {
    ($($name:ident($($arg:ident: $ty:ty),*) -> [$($out:ty)?] = $op:literal, $path:expr, $query:expr $(, $payload:ident)?;)*) => {
        impl Net for Network {
            async fn me(&self) -> Answer<api::E2eeMe> {
                let name=if self.1.is_some() {"e2ee_application_state"} else {"e2ee_me"};
                let bytes=self.request(name,None,json!({}),RawBody::Empty).await?;
                if self.1.is_some() {
                    let device=crate::call::json::<api::DeviceState>(bytes).map_err(failed)?;
                    Ok(api::E2eeMe{account:None,device:Some(device)})
                } else {
                    crate::call::json(bytes).map_err(failed)
                }
            }

            async fn announce_certificates(&self, id:&str, version:u8) -> Answer<()> {
                if self.1.is_some(){ return Ok(()); }
                self.request("e2ee_rename_device",Some(("id",id.into())),json!({}),RawBody::Json(json!({"cert_versions":version}))).await?;
                Ok(())
            }

            $(
                async fn $name(&self, $($arg: $ty),*) -> Answer<routes!(@output $($out)?)> {
                    let body = routes!(@payload $($payload)?);
                    let bytes = self.request(concat!("e2ee_", $op), $path, $query, body).await?;
                    result!([$($out)?], bytes)
                }
            )*

            async fn tree(&self, gid: &str, epoch: u64) -> Answer<Vec<u8>> {
                self.request("e2ee_tree", Some(("gid", gid.into())), json!({"epoch":epoch}), RawBody::Empty).await
            }
        }
    };
    (@output $out:ty) => { $out };
    (@output) => { () };
    (@payload) => { RawBody::Empty };
    (@payload $body:ident) => {
        RawBody::Json(serde_json::to_value($body).map_err(|_| Local::new("invalid device request"))?)
    };
}

routes! {
    put_identity(body: &api::IdentityPut) -> [api::IdentityOut] = "put_identity", None, json!({}), body;
    register_device(body: &api::DeviceNew) -> [api::DeviceOut] = "register_device", None, json!({}), body;
    bind_challenge(id: &str) -> [api::BindChallenge] = "bind_challenge", Some(("id", id.into())), json!({});
    bind(id: &str, body: &api::BindReq) -> [] = "bind", Some(("id", id.into())), json!({}), body;
    directory(username: &str) -> [api::Directory] = "user_devices", Some(("username", username.into())), json!({});
    approve(id: &str, body: &api::ApproveReq) -> [api::DeviceOut] = "approve", Some(("id", id.into())), json!({}), body;
    approval(id: &str) -> [api::Approval] = "approval", Some(("id", id.into())), json!({});
    share(id: &str) -> [api::Share] = "share", Some(("id", id.into())), json!({});
    revoke(id: &str, body: &api::RevokeReq) -> [] = "revoke", Some(("id", id.into())), json!({}), body;
    put_account(body: &api::AccountRecord) -> [] = "put_account", None, json!({}), body;
    group(gid: &str) -> [api::GroupView] = "group", Some(("gid", gid.into())), json!({});
    handshakes(gid: &str, after: u64) -> [Vec<api::Handshake>] = "handshakes", Some(("gid", gid.into())), json!({"after":after});
    welcomes() -> [Vec<api::Welcome>] = "welcomes", None, json!({});
    delete_welcome(id: u64) -> [] = "delete_welcome", Some(("id", id.to_string())), json!({});
    group_info(gid: &str, resync: bool) -> [api::GroupInfoOut] = "group_info", Some(("gid", gid.into())), if resync { json!({"resync":1}) } else { json!({}) };
    create_group(gid: &str, body: &api::GroupPut) -> [] = "create_group", Some(("gid", gid.into())), json!({}), body;
    commit(gid: &str, body: &api::CommitReq) -> [api::CommitOut] = "commit", Some(("gid", gid.into())), json!({}), body;
    external_commit(gid: &str, body: &api::ExternalReq) -> [api::ExternalOut] = "external_commit", Some(("gid", gid.into())), json!({}), body;
    self_update(gid: &str) -> [api::Slot] = "self_update", Some(("gid", gid.into())), json!({});
    leave(gid: &str) -> [] = "leave", Some(("gid", gid.into())), json!({});
    problem(gid: &str, body: &api::ProblemReq) -> [] = "problem", Some(("gid", gid.into())), json!({}), body;
    upload_key_packages(device: &str, body: &api::KeyPackagesUp) -> [] = "upload_keypackages", Some(("id", device.into())), json!({}), body;
}
