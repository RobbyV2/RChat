//! Who may hold a leaf in an encrypted group, checked before every merge and over the whole tree
//! of a Welcome. A device leaf is approved when its account's identity key certifies the key it
//! signs with; unapproved ones pass with holds, anything else stops the group.

use std::collections::HashMap;
use std::future::Future;

use super::api::{Device, Directory};
use super::application;
use super::core::Core;
use super::host::Host;
use crate::codec::{self, Identity, Kind, NO_USERNAME, RChatGroup};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PolicyLeaf {
    /// The leaf's index; `None` for a leaf a commit adds, which has none until it merges.
    pub leaf: Option<u32>,
    pub kind: Kind,
    pub username: String,
    pub device: String,
    /// base64url
    pub signature_pub: String,
    /// The commit changed this leaf's credential or signature key.
    pub changed_key: bool,
}

/// What this device trusts about other accounts. Without a stored value the directory's is
/// used.
pub trait TrustView {
    fn aek(&self, username: &str) -> Option<String>;
    fn acked(&self, device: &str) -> bool;
    fn approved_only(&self, username: &str) -> bool;
}

/// Trusts nothing beyond the directory.
pub struct DirectoryTrust;

impl TrustView for DirectoryTrust {
    fn aek(&self, _: &str) -> Option<String> {
        None
    }

    fn acked(&self, _: &str) -> bool {
        false
    }

    fn approved_only(&self, _: &str) -> bool {
        false
    }
}

pub struct PolicyCtx<'a, T: TrustView> {
    pub gid: &'a str,
    pub group: &'a RChatGroup,
    /// The DM's participants; `None` for a server's group.
    pub dm_participants: Option<&'a [String]>,
    /// The server's last verified notice says it is public.
    pub server_public_now: bool,
    pub trust: &'a T,
    pub self_username: &'a str,
    pub self_device: &'a str,
    /// This device's signature key, base64url.
    pub self_key: &'a str,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Holds {
    /// Verified application names keyed by the device awaiting acknowledgement.
    pub dm_applications: Vec<(String, String)>,
    /// Devices of the DM peer awaiting acknowledgement.
    pub dm_unapproved: Vec<String>,
    /// Unapproved leaves of this account, other than this device.
    pub own_unapproved: Vec<PolicyLeaf>,
    pub server_unapproved: u32,
}

/// Why a leaf stops the group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rule {
    /// A commit changed a leaf's credential or key.
    ChangedKey = 1,
    /// The credential names nobody.
    Identity = 2,
    /// An application leaf without a current signed selection for this group.
    Application = 3,
    /// A guest in a DM, or in a server that is not public.
    Guest = 4,
    /// A compliance member the group does not name.
    Compliance = 5,
    /// Someone other than the DM's participants.
    Outsider = 6,
    /// An unapproved device of an account that lets only approved devices read.
    ApprovedOnly = 7,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Ok(Holds),
    Stop(Rule),
}

fn verify(sig: &str, msg: &[u8], key: &str) -> bool {
    match (codec::unb64u(sig), codec::unb64u(key)) {
        (Some(s), Some(k)) => crate::profile::verify(&k, msg, &s),
        _ => false,
    }
}

/// Whether `d`'s certificate verifies under the identity key `aek` (base64url) for a leaf of
/// `kind`.
pub fn cert_verifies(kind: Kind, d: &Device, aek: &str) -> bool {
    if application::marked(d) {
        return kind == Kind::Device && application::checked(&d.username, d, aek).is_some();
    }
    let (Some(cert), Some(sig), Some(history)) = (
        d.cert.as_ref(),
        codec::unb64u(&d.signature_pub),
        codec::unb64u(&d.history_pub),
    ) else {
        return false;
    };
    codec::cert_bytes(
        kind,
        &d.username,
        &d.id,
        &sig,
        &history,
        cert.issued_at,
        cert.identity_seq,
    )
    .is_ok_and(|bytes| verify(&cert.sig, &bytes, aek))
}

// The device of `dir` behind the leaf, certified under `key`.
fn certified(dir: &Directory, leaf: &PolicyLeaf, key: &str, live: bool) -> bool {
    let Some(d) = dir.devices.iter().find(|x| x.id == leaf.device) else {
        return false;
    };
    if d.signature_pub != leaf.signature_pub || (live && d.state == "revoked") {
        return false;
    }
    let named = Device {
        username: leaf.username.clone(),
        ..d.clone()
    };
    cert_verifies(leaf.kind, &named, key)
}

// The newest account record says only approved devices may read, signed by the account's key.
fn approved_only(dir: Option<&Directory>, username: &str, aek: Option<&str>) -> bool {
    let (Some(rec), Some(aek)) = (dir.and_then(|d| d.account.as_ref()), aek) else {
        return false;
    };
    rec.approved_only
        && codec::account_bytes(username, true, rec.at).is_ok_and(|m| verify(&rec.sig, &m, aek))
}

/// Checks `leaves` against the group's rules. `directory` answers an account's directory entry
/// (`-` for the compliance member), or `None` when it has none or the lookup failed; each
/// account is looked up once.
pub async fn check_leaves<T, F, Fut, H: Host>(
    core: &Core<H>,
    leaves: &[PolicyLeaf],
    ctx: &PolicyCtx<'_, T>,
    directory: F,
) -> Verdict
where
    T: TrustView,
    F: Fn(String) -> Fut,
    Fut: Future<Output = Option<Directory>>,
{
    let mut holds = Holds::default();
    let mut dirs: HashMap<String, Option<Directory>> = HashMap::new();
    let dm = ctx.dm_participants.is_some();
    for leaf in leaves {
        if leaf.changed_key {
            return Verdict::Stop(Rule::ChangedKey);
        }
        let named = Identity {
            kind: leaf.kind,
            username: leaf.username.clone(),
            device_id: leaf.device.clone(),
        };
        if Identity::parse(&named.to_bytes()).is_err() {
            return Verdict::Stop(Rule::Identity);
        }
        match leaf.kind {
            Kind::Guest => {
                if dm || !ctx.group.public || !ctx.server_public_now {
                    return Verdict::Stop(Rule::Guest);
                }
                continue;
            }
            Kind::Compliance => {
                let key = codec::b64u(&ctx.group.compliance_key);
                let flagged = ctx.group.compliance && !ctx.group.compliance_key.is_empty();
                if !flagged {
                    return Verdict::Stop(Rule::Compliance);
                }
                if !dirs.contains_key(NO_USERNAME) {
                    let found = directory(NO_USERNAME.to_owned()).await;
                    dirs.insert(NO_USERNAME.to_owned(), found);
                }
                let ok = dirs[NO_USERNAME]
                    .as_ref()
                    .is_some_and(|dir| certified(dir, leaf, &key, false));
                if !ok {
                    return Verdict::Stop(Rule::Compliance);
                }
                continue;
            }
            Kind::Device => {}
        }
        if let Some(people) = ctx.dm_participants
            && !people.contains(&leaf.username)
        {
            return Verdict::Stop(Rule::Outsider);
        }
        if leaf.username == ctx.self_username && leaf.device == ctx.self_device {
            if leaf.signature_pub == ctx.self_key {
                continue;
            }
            return Verdict::Stop(Rule::ChangedKey);
        }
        if !dirs.contains_key(&leaf.username) {
            let found = directory(leaf.username.clone()).await;
            dirs.insert(leaf.username.clone(), found);
        }
        let dir = dirs[&leaf.username].as_ref();
        let aek = ctx
            .trust
            .aek(&leaf.username)
            .or_else(|| dir.and_then(|d| d.identity_pub.clone()));
        let listed = dir.and_then(|d| d.devices.iter().find(|d| d.id == leaf.device));
        if core.knows_application(&leaf.device) || listed.is_some_and(application::marked) {
            core.withhold_application(&leaf.device);
            let Some(grant) = listed
                .filter(|d| d.signature_pub == leaf.signature_pub)
                .and_then(|d| application::checked(&leaf.username, d, aek.as_deref()?))
            else {
                return Verdict::Stop(Rule::Application);
            };
            let names_group = grant.chats().names(ctx.gid, dm);
            let name = grant.application().name.clone();
            if !core.remember_application(grant).await.unwrap_or(false) || !names_group {
                return Verdict::Stop(Rule::Application);
            }
            if dm && leaf.username != ctx.self_username && !ctx.trust.acked(&leaf.device) {
                holds.dm_applications.push((leaf.device.clone(), name));
                holds.dm_unapproved.push(leaf.device.clone());
            }
            continue;
        }
        if let (Some(dir), Some(aek)) = (dir, aek.as_deref())
            && certified(dir, leaf, aek, true)
        {
            continue;
        }
        if ctx.trust.approved_only(&leaf.username)
            || approved_only(dir, &leaf.username, aek.as_deref())
        {
            return Verdict::Stop(Rule::ApprovedOnly);
        }
        if leaf.username == ctx.self_username {
            holds.own_unapproved.push(leaf.clone());
        } else if !dm {
            holds.server_unapproved += 1;
        } else if !ctx.trust.acked(&leaf.device) {
            holds.dm_unapproved.push(leaf.device.clone());
        }
    }
    Verdict::Ok(holds)
}
