//! One device's MLS engine: its KeyPackages and the groups it is in.

use crate::Error;
use crate::codec::{Identity, RChatGroup};
use crate::profile::{
    RCHAT_EXT, SUITE, SignatureKeys, capabilities, create_config, join_config, key_shaped, lifetime,
};
use crate::store::Mem;
use openmls::prelude::tls_codec::{Deserialize as _, Serialize as _, VLBytes};
use openmls::prelude::{
    BasicCredential, CredentialWithKey, Extensions, GroupContext, GroupId, KeyPackage, LeafNode,
    LeafNodeIndex, LeafNodeParameters, MlsGroup, MlsMessageBodyIn, MlsMessageIn, MlsMessageOut,
    ProcessedMessageContent, Proposal, ProposalOrRefType, ProposalType, ProtocolVersion,
    QueuedProposal, RatchetTreeIn, Sender, StagedCommit, StagedWelcome,
};
use openmls_traits::OpenMlsProvider;
use openmls_traits::random::OpenMlsRand;
use std::collections::BTreeMap;

/// A group id: 16 bytes.
pub type Gid = [u8; 16];

/// Who holds a leaf.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Holder {
    pub identity: Identity,
    /// The leaf's signature key, with its suite id.
    pub signature_pub: Vec<u8>,
}

/// A leaf of a group's tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Leaf {
    pub index: u32,
    pub identity: Identity,
    /// The leaf's signature key, with its suite id.
    pub signature_pub: Vec<u8>,
}

/// What a commit changes, read before it is merged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Staged {
    /// The epoch the commit starts.
    pub epoch: u64,
    pub added: Vec<Holder>,
    /// Leaves whose keys the commit renews, the committer's among them when it has a path.
    pub updated: Vec<Leaf>,
    pub removed: Vec<u32>,
    /// The leaf that committed; `None` when a device joined with the commit.
    pub committer: Option<u32>,
    pub path: bool,
    /// The kinds of the proposals the commit carries itself and does not name by reference.
    pub by_value: Vec<String>,
    /// The proposals the commit names by reference.
    pub refs: Vec<Vec<u8>>,
    /// The leaves the commit removes by a proposal it carries itself.
    pub removes_by_value: Vec<u32>,
}

/// The secrets a device keeps for an epoch.
#[derive(Clone, PartialEq, Eq)]
pub struct Exports {
    pub epoch: u64,
    pub content: [u8; 32],
    pub ephemeral: [u8; 32],
    pub call: [u8; 32],
}

/// A commit this device made, and what goes to the delivery service with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitOut {
    pub commit: Vec<u8>,
    /// The group as it is after the commit, with its external key and without its tree.
    pub group_info: Vec<u8>,
    pub welcome: Option<Vec<u8>>,
    pub staged: Staged,
}

/// What a handshake message turned out to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Incoming {
    /// A proposal, now stored.
    Proposal { r#ref: Vec<u8> },
    /// A commit, held until it is merged or discarded.
    Commit(Staged),
}

/// A group a device joined by Welcome.
#[derive(Clone, PartialEq, Eq)]
pub struct Joined {
    pub gid: Gid,
    pub ext: RChatGroup,
    /// The signature keys of the group's external senders.
    pub external_senders: Vec<Vec<u8>>,
    pub exports: Exports,
}

pub(crate) fn refused<E>(_: E) -> Error {
    Error::Mls
}

/// A signature key read out of a group, which holds only keys of the profile's suite.
pub(crate) fn key(bytes: &[u8]) -> Result<Vec<u8>, Error> {
    match key_shaped(bytes) {
        true => Ok(bytes.to_vec()),
        false => Err(Error::Identity),
    }
}

pub(crate) fn holder(leaf: &LeafNode) -> Result<Holder, Error> {
    Ok(Holder {
        identity: Identity::parse(leaf.credential().serialized_content())?,
        signature_pub: key(leaf.signature_key().as_slice())?,
    })
}

fn leaf_at(index: u32, leaf: &LeafNode) -> Result<Leaf, Error> {
    let Holder {
        identity,
        signature_pub,
    } = holder(leaf)?;
    Ok(Leaf {
        index,
        identity,
        signature_pub,
    })
}

fn kind(t: ProposalType) -> &'static str {
    match t {
        ProposalType::Add => "add",
        ProposalType::Update => "update",
        ProposalType::Remove => "remove",
        ProposalType::PreSharedKey => "psk",
        ProposalType::Reinit => "reinit",
        ProposalType::ExternalInit => "external_init",
        ProposalType::GroupContextExtensions => "group_context_extensions",
        _ => "other",
    }
}

/// Reads what a staged commit changes. `leaf` finds a leaf of the tree the commit applies to.
pub(crate) fn staged(
    commit: &StagedCommit,
    sender: &Sender,
    exists: impl Fn(u32) -> bool,
) -> Result<Staged, Error> {
    let committer = match sender {
        Sender::Member(index) => Some(index.u32()),
        Sender::NewMemberCommit => None,
        Sender::External(_) | Sender::NewMemberProposal => return Err(Error::Mls),
    };
    let added = commit
        .add_proposals()
        .map(|a| holder(a.add_proposal().key_package().leaf_node()))
        .collect::<Result<_, _>>()?;
    let mut updated = commit
        .update_proposals()
        .map(|u| match u.sender() {
            Sender::Member(index) => leaf_at(index.u32(), u.update_proposal().leaf_node()),
            _ => Err(Error::Mls),
        })
        .collect::<Result<Vec<_>, _>>()?;
    if let (Some(index), Some(node)) = (committer, commit.update_path_leaf_node()) {
        updated.push(leaf_at(index, node)?);
    }
    let by_value = |p: &&QueuedProposal| p.proposal_or_ref_type() == ProposalOrRefType::Proposal;
    let removes = |own: bool| -> Vec<u32> {
        commit
            .queued_proposals()
            .filter(|p| !own || by_value(p))
            .filter_map(|p| match p.proposal() {
                Proposal::Remove(remove) => Some(remove.removed().u32()),
                _ => None,
            })
            .collect()
    };
    if !removes(false).into_iter().all(&exists) {
        return Err(Error::Mls);
    }
    Ok(Staged {
        epoch: commit.epoch().as_u64(),
        added,
        updated,
        removed: removes(false),
        committer,
        path: commit.update_path_leaf_node().is_some(),
        by_value: commit
            .queued_proposals()
            .filter(by_value)
            .map(|p| kind(p.proposal().proposal_type()).to_string())
            .collect(),
        refs: commit
            .queued_proposals()
            .filter(|p| !by_value(p))
            .map(|p| p.proposal_reference_ref().as_slice().to_vec())
            .collect(),
        removes_by_value: removes(true),
    })
}

/// The binding and the external senders a group's context carries.
pub(crate) fn binding(
    extensions: &Extensions<GroupContext>,
) -> Result<(RChatGroup, Vec<Vec<u8>>), Error> {
    let ext = extensions.unknown(RCHAT_EXT).ok_or(Error::Group)?;
    let senders = extensions
        .external_senders()
        .map(|senders| {
            senders
                .iter()
                .map(|sender| {
                    // A sender is written with its signature key first.
                    let bytes = sender.tls_serialize_detached().map_err(refused)?;
                    let key = VLBytes::tls_deserialize(&mut bytes.as_slice()).map_err(refused)?;
                    self::key(key.as_slice())
                })
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()?
        .unwrap_or_default();
    Ok((RChatGroup::decode(&ext.0)?, senders))
}

pub(crate) fn gid_of(id: &GroupId) -> Result<Gid, Error> {
    id.as_slice().try_into().map_err(|_| Error::Group)
}

pub(crate) fn message(bytes: &[u8]) -> Result<MlsMessageIn, Error> {
    MlsMessageIn::tls_deserialize_exact(bytes).map_err(|_| Error::Message)
}

pub(crate) fn tree_in(bytes: &[u8]) -> Result<RatchetTreeIn, Error> {
    RatchetTreeIn::tls_deserialize_exact(bytes).map_err(|_| Error::Message)
}

pub(crate) fn sent(message: &MlsMessageOut) -> Result<Vec<u8>, Error> {
    message.to_bytes().map_err(refused)
}

struct Group {
    mem: Mem,
    mls: MlsGroup,
    /// A commit of another member, read and not yet merged.
    incoming: Option<StagedCommit>,
}

impl Group {
    fn exports(&self) -> Result<Exports, Error> {
        let export = |label: &str| -> Result<[u8; 32], Error> {
            let secret = self
                .mls
                .export_secret(self.mem.crypto(), label, &[], 32)
                .map_err(refused)?;
            secret.try_into().map_err(|_| Error::Mls)
        };
        Ok(Exports {
            epoch: self.mls.epoch().as_u64(),
            content: export("rchat content v1")?,
            ephemeral: export("rchat ephemeral v1")?,
            call: export("rchat call v1")?,
        })
    }

    fn has(&self, index: u32) -> bool {
        self.mls.member_at(LeafNodeIndex::new(index)).is_some()
    }
}

/// One device: its signature key, its KeyPackages and its groups.
pub struct Device {
    identity: Identity,
    secret: [u8; 32],
    signer: SignatureKeys,
    packages: Mem,
    groups: BTreeMap<Gid, Group>,
    /// Groups joined by a commit the delivery service has not accepted yet.
    joining: BTreeMap<Gid, Group>,
}

impl Device {
    /// A device with the signature key of the seed `signer`, or a new one.
    pub fn new(identity: Identity, signer: Option<[u8; 32]>) -> Result<Device, Error> {
        let packages = Mem::default();
        let secret = match signer {
            Some(secret) => secret,
            None => packages.rand().random_array().map_err(refused)?,
        };
        let signer = SignatureKeys::from_seed(&secret);
        Ok(Device {
            identity,
            secret,
            signer,
            packages,
            groups: BTreeMap::new(),
            joining: BTreeMap::new(),
        })
    }

    pub fn identity(&self) -> &Identity {
        &self.identity
    }

    /// The seed of the signature key.
    pub fn signer_secret(&self) -> [u8; 32] {
        self.secret
    }

    /// The signature key, with its suite id.
    pub fn signature_pub(&self) -> Vec<u8> {
        self.signer.public().to_vec()
    }

    /// Signs with the leaf signature key; the signature starts with its suite id. Callers put
    /// their own label in `msg`.
    pub fn sign(&self, msg: &[u8]) -> Vec<u8> {
        self.signer.sign_bytes(msg)
    }

    fn credential(&self) -> CredentialWithKey {
        CredentialWithKey {
            credential: BasicCredential::new(self.identity.to_bytes()).into(),
            signature_key: self.signer.public().into(),
        }
    }

    /// Makes `n` KeyPackages at `now` (seconds) to last `days`, and keeps their secrets.
    pub fn key_packages(
        &mut self,
        n: usize,
        last_resort: bool,
        now: u64,
        days: u32,
    ) -> Result<Vec<Vec<u8>>, Error> {
        let lifetime = lifetime(now, days)?;
        (0..n)
            .map(|_| {
                let builder = KeyPackage::builder()
                    .leaf_node_capabilities(capabilities())
                    .key_package_lifetime(lifetime);
                let builder = if last_resort {
                    builder.mark_as_last_resort()
                } else {
                    builder
                };
                let bundle = builder
                    .build(SUITE, &self.packages, &self.signer, self.credential())
                    .map_err(refused)?;
                bundle
                    .key_package()
                    .tls_serialize_detached()
                    .map_err(refused)
            })
            .collect()
    }

    /// The secrets of the KeyPackages not used yet, to keep across restarts.
    pub fn export_packages(&self) -> Vec<u8> {
        self.packages.blob(&[])
    }

    pub fn import_packages(&mut self, blob: &[u8]) -> Result<(), Error> {
        let (tag, packages) = Mem::from_blob(blob)?;
        if !tag.is_empty() {
            return Err(Error::Stored);
        }
        self.packages = packages;
        Ok(())
    }

    /// Starts a group with this device as its only member and the delivery service's key
    /// `ds_pub` (of the profile's suite) as its external sender. Returns the group's info, with
    /// its external key and without its tree, and the tree.
    pub fn create_group(
        &mut self,
        gid: Gid,
        ext: &RChatGroup,
        ds_pub: &[u8],
    ) -> Result<(Vec<u8>, Vec<u8>), Error> {
        if self.groups.contains_key(&gid) || !key_shaped(ds_pub) {
            return Err(Error::Group);
        }
        let mem = Mem::default();
        let config = create_config(ds_pub, &ext.encode())?;
        let mls = MlsGroup::new_with_group_id(
            &mem,
            &self.signer,
            &config,
            GroupId::from_slice(&gid),
            self.credential(),
        )
        .map_err(refused)?;
        let info = mls
            .export_group_info(mem.crypto(), &self.signer, false)
            .map_err(refused)?;
        let tree = mls
            .export_ratchet_tree()
            .tls_serialize_detached()
            .map_err(refused)?;
        let out = (sent(&info)?, tree);
        self.groups.insert(
            gid,
            Group {
                mem,
                mls,
                incoming: None,
            },
        );
        Ok(out)
    }

    /// Joins the group a Welcome invites one of this device's KeyPackages to, with the tree the
    /// delivery service serves.
    pub fn join_welcome(&mut self, welcome: &[u8], tree: &[u8]) -> Result<Joined, Error> {
        let MlsMessageBodyIn::Welcome(welcome) = message(welcome)?.extract() else {
            return Err(Error::Message);
        };
        let before = self.packages.entries();
        let mem = Mem::with(before.clone());
        let mls = StagedWelcome::build_from_welcome(&mem, &join_config(), welcome)
            .map_err(refused)?
            .with_ratchet_tree(tree_in(tree)?)
            .skip_lifetime_validation()
            .build()
            .map_err(refused)?
            .into_group(&mem)
            .map_err(refused)?;
        let gid = gid_of(mls.group_id())?;
        let (ext, external_senders) = binding(mls.extensions())?;
        // A KeyPackage the join used up is gone from the device; the others stay with it only.
        let after = mem.entries();
        for key in before.keys() {
            if after.contains_key(key) {
                mem.remove(key);
            } else {
                self.packages.remove(key);
            }
        }
        let group = Group {
            mem,
            mls,
            incoming: None,
        };
        let exports = group.exports()?;
        self.groups.insert(gid, group);
        Ok(Joined {
            gid,
            ext,
            external_senders,
            exports,
        })
    }

    /// Joins, or joins again, with a commit of this device's own. The group counts as joined
    /// once `confirm` says the delivery service accepted the commit.
    pub fn external_join(&mut self, group_info: &[u8], tree: &[u8]) -> Result<CommitOut, Error> {
        let MlsMessageBodyIn::GroupInfo(info) = message(group_info)?.extract() else {
            return Err(Error::Message);
        };
        let mem = Mem::default();
        let (mls, bundle) = MlsGroup::external_commit_builder()
            .with_ratchet_tree(tree_in(tree)?)
            .with_config(join_config())
            .skip_lifetime_validation()
            .build_group(&mem, info, self.credential())
            .map_err(refused)?
            .leaf_node_parameters(
                LeafNodeParameters::builder()
                    .with_capabilities(capabilities())
                    .build(),
            )
            .load_psks(mem.storage())
            .map_err(refused)?
            .create_group_info(true)
            .build(mem.rand(), mem.crypto(), &self.signer, |_| true)
            .map_err(refused)?
            .finalize(&mem)
            .map_err(refused)?;
        let gid = gid_of(mls.group_id())?;
        let index = mls.own_leaf_index().u32();
        let own = mls.own_leaf_node().ok_or(Error::Mls)?;
        let out = CommitOut {
            commit: sent(bundle.commit())?,
            group_info: sent(&bundle.clone().into_group_info_msg().ok_or(Error::Mls)?)?,
            welcome: None,
            staged: Staged {
                epoch: mls.epoch().as_u64(),
                added: Vec::new(),
                updated: vec![leaf_at(index, own)?],
                removed: Vec::new(),
                committer: None,
                path: true,
                by_value: vec!["external_init".to_string()],
                refs: Vec::new(),
                removes_by_value: Vec::new(),
            },
        };
        self.joining.insert(
            gid,
            Group {
                mem,
                mls,
                incoming: None,
            },
        );
        Ok(out)
    }

    fn group(&mut self, gid: &Gid) -> Result<&mut Group, Error> {
        self.groups.get_mut(gid).ok_or(Error::NoGroup)
    }

    /// Reads a handshake message of a group. A proposal is stored; a commit is held until
    /// `merge` or `discard`.
    pub fn stage(&mut self, gid: &Gid, msg: &[u8]) -> Result<Incoming, Error> {
        let group = self.group(gid)?;
        let protocol = message(msg)?
            .try_into_protocol_message()
            .map_err(|_| Error::Message)?;
        let processed = group
            .mls
            .process_message(&group.mem, protocol)
            .map_err(refused)?;
        let sender = processed.sender().clone();
        match processed.into_content() {
            ProcessedMessageContent::ProposalMessage(proposal) => {
                let r#ref = proposal.proposal_reference_ref().as_slice().to_vec();
                group
                    .mls
                    .store_pending_proposal(group.mem.storage(), *proposal)
                    .map_err(refused)?;
                Ok(Incoming::Proposal { r#ref })
            }
            ProcessedMessageContent::StagedCommitMessage(commit) => {
                let summary = staged(&commit, &sender, |i| group.has(i))?;
                group.incoming = Some(*commit);
                Ok(Incoming::Commit(summary))
            }
            _ => Err(Error::Message),
        }
    }

    /// Merges the commit `stage` read. A commit that removes this device ends the group here.
    pub fn merge(&mut self, gid: &Gid) -> Result<Exports, Error> {
        let group = self.group(gid)?;
        let commit = group.incoming.take().ok_or(Error::Mls)?;
        group
            .mls
            .merge_staged_commit(&group.mem, commit)
            .map_err(refused)?;
        if !group.mls.is_active() {
            self.groups.remove(gid);
            return Err(Error::Removed);
        }
        group.exports()
    }

    /// Drops a commit `stage` read, a commit of this device's own that was not accepted, or a
    /// join that was not accepted.
    pub fn discard(&mut self, gid: &Gid) {
        self.joining.remove(gid);
        if let Some(group) = self.groups.get_mut(gid) {
            group.incoming = None;
            let _ = group.mls.clear_pending_commit(group.mem.storage());
        }
    }

    fn commit(&mut self, gid: &Gid, refs: &[Vec<u8>], path: bool) -> Result<CommitOut, Error> {
        let signer = &self.signer;
        let group = self.groups.get_mut(gid).ok_or(Error::NoGroup)?;
        let known = group
            .mls
            .pending_proposals()
            .filter(|p| {
                refs.iter()
                    .any(|r| r == p.proposal_reference_ref().as_slice())
            })
            .count();
        if known != refs.len() {
            return Err(Error::Mls);
        }
        let bundle = group
            .mls
            .commit_builder()
            .consume_proposal_store(true)
            .force_self_update(path)
            .load_psks(group.mem.storage())
            .map_err(refused)?
            .create_group_info(true)
            .build(group.mem.rand(), group.mem.crypto(), signer, |p| {
                refs.iter()
                    .any(|r| r == p.proposal_reference_ref().as_slice())
            })
            .map_err(refused)?
            .stage_commit(&group.mem)
            .map_err(refused)?;
        let pending = group.mls.pending_commit().ok_or(Error::Mls)?;
        let sender = Sender::Member(group.mls.own_leaf_index());
        let summary = staged(pending, &sender, |i| group.has(i))?;
        Ok(CommitOut {
            commit: sent(bundle.commit())?,
            group_info: sent(&bundle.clone().into_group_info_msg().ok_or(Error::Mls)?)?,
            welcome: bundle
                .welcome()
                .map(|w| {
                    sent(&MlsMessageOut::from_welcome(
                        w.clone(),
                        ProtocolVersion::Mls10,
                    ))
                })
                .transpose()?,
            staged: summary,
        })
    }

    /// Commits exactly the stored proposals `refs` names, with a path when `path` says so or the
    /// proposals need one. The commit takes effect at `confirm`.
    pub fn commit_refs(
        &mut self,
        gid: &Gid,
        refs: &[Vec<u8>],
        path: bool,
    ) -> Result<CommitOut, Error> {
        self.commit(gid, refs, path)
    }

    /// Commits `refs` with new keys for this device's own leaf.
    pub fn self_update(&mut self, gid: &Gid, refs: &[Vec<u8>]) -> Result<CommitOut, Error> {
        self.commit(gid, refs, true)
    }

    /// Takes effect of this device's own commit or join once the delivery service accepted it.
    pub fn confirm(&mut self, gid: &Gid) -> Result<Exports, Error> {
        if let Some(group) = self.joining.remove(gid) {
            let exports = group.exports()?;
            self.groups.insert(*gid, group);
            return Ok(exports);
        }
        let group = self.group(gid)?;
        group
            .mls
            .merge_pending_commit(&group.mem)
            .map_err(refused)?;
        group.incoming = None;
        group.exports()
    }

    /// The secrets of the epoch the group is in.
    pub fn exports(&self, gid: &Gid) -> Result<Exports, Error> {
        self.groups.get(gid).ok_or(Error::NoGroup)?.exports()
    }

    pub fn epoch(&self, gid: &Gid) -> Option<u64> {
        self.groups.get(gid).map(|g| g.mls.epoch().as_u64())
    }

    /// This device's own leaf in the group.
    pub fn own_leaf(&self, gid: &Gid) -> Option<u32> {
        self.groups.get(gid).map(|g| g.mls.own_leaf_index().u32())
    }

    pub fn members(&self, gid: &Gid) -> Result<Vec<Leaf>, Error> {
        let group = self.groups.get(gid).ok_or(Error::NoGroup)?;
        group
            .mls
            .members()
            .map(|m| {
                Ok(Leaf {
                    index: m.index.u32(),
                    identity: Identity::parse(m.credential.serialized_content())?,
                    signature_pub: key(&m.signature_key)?,
                })
            })
            .collect()
    }

    /// The group's binding and the signature keys of its external senders.
    pub fn binding(&self, gid: &Gid) -> Result<(RChatGroup, Vec<Vec<u8>>), Error> {
        binding(self.groups.get(gid).ok_or(Error::NoGroup)?.mls.extensions())
    }

    /// The stored proposals of the group, by reference.
    pub fn pending(&self, gid: &Gid) -> Vec<Vec<u8>> {
        self.groups
            .get(gid)
            .map(|g| {
                g.mls
                    .pending_proposals()
                    .map(|p| p.proposal_reference_ref().as_slice().to_vec())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// One group's state, to keep across restarts. A commit read and not merged is not in it.
    pub fn export_group(&self, gid: &Gid) -> Result<Vec<u8>, Error> {
        Ok(self.groups.get(gid).ok_or(Error::NoGroup)?.mem.blob(gid))
    }

    pub fn import_group(&mut self, blob: &[u8]) -> Result<Gid, Error> {
        let (tag, mem) = Mem::from_blob(blob)?;
        let gid: Gid = tag.as_slice().try_into().map_err(|_| Error::Stored)?;
        let mls = MlsGroup::load(mem.storage(), &GroupId::from_slice(&gid))
            .map_err(|_| Error::Stored)?
            .ok_or(Error::Stored)?;
        self.groups.insert(
            gid,
            Group {
                mem,
                mls,
                incoming: None,
            },
        );
        Ok(gid)
    }

    pub fn forget(&mut self, gid: &Gid) {
        self.groups.remove(gid);
        self.joining.remove(gid);
    }
}
